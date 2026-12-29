//! The voice agent: talk to whisp and it answers aloud and does things on the Mac.
//!
//! Hold the agent's key and speak (or tap it, or say "wisp"). What you said is transcribed on
//! the Mac, a brain (Bedrock, or the Claude Code you have signed in) works out what to do with
//! whisp's tools, and it speaks only when it has something to tell. It keeps listening while
//! it transcribes, works and talks: talking over it makes it pause and it listens until you
//! finish. What the words may do then is in `meant.rs`: "stop" ends the task ("carry on" brings
//! it back), "no, the other file" goes to it (`meanwhile.rs`), a request made with its name or
//! the key waits its turn, and all other talk changes nothing. Escape stops it. After it
//! answers it keeps listening for a few seconds, so a reply needs no key.
//!
//! Long jobs (dev servers, builds) run in the background and whisp speaks up when they are
//! ready or stop. Nothing here runs until the agent is switched on (`whisp agent on`), and
//! when it waits it holds no model and no Claude Code process: only the key listener (and the
//! small wake word model, if that is on).

pub mod activity;
mod addresses;
mod after;
mod applescript;
pub mod appmap;
pub mod brain;
pub mod called;
pub mod claude_code;
mod commandline;
mod commands;
pub mod docs;
mod early;
pub mod everyday;
mod floor;
mod gesture;
mod goes_on;
pub mod instant;
mod listen;
pub mod mcp;
pub mod meetings;
pub mod meant;
pub mod meanwhile;
pub mod memory;
pub mod overhear;
pub mod owner;
mod paths;
mod pill;
pub mod policy;
pub mod projects;
pub mod question;
pub mod refusals;
pub mod screen_names;
pub mod seen;
pub mod shell;
pub mod speech;
pub mod tasks;
pub mod tools;
pub mod turn;
pub mod uiplan;
mod cutin;
pub(crate) mod ears;
pub mod wake;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use tokio::runtime::Runtime;

use crate::audio::{self, MicRecorder, SharedBuffer};
use crate::config::{self, Config};
use crate::live::display_level;
use crate::platform::{self, KeyEvent};
use crate::shortcut::{self as keys, Shortcuts};
use crate::stt::{self, Options, Transcriber};
use crate::{dictionary, overlay, samples};

use brain::{Brain, BedrockModel, Conversation};
use claude_code::{ClaudeCode, NotSignedIn};
use floor::Opened;
use gesture::Do;
use listen::{Begin, Ended, Listen, Step};
use meant::{Answer, Doing, How, Meant, Now};
use memory::Memory;
use overhear::{Around, Known, Said};
use owner::{Is, Print};
use policy::{Mode, Policy};
use question::{Question, Reply, Told};
use speech::{Hold, Speaker, Splitter};
use tasks::{Note, Tasks};
use tools::{Front, Toolbox};

/// How long whisp listens for a yes or no, twice. After that it is asked no more, and only the
/// card, the key and the name can still answer (`question.rs`).
const ANSWER_S: f32 = 10.0;

/// The agent's own folder: memory, background tasks, the app map, Claude Code's settings.
pub fn dir() -> PathBuf {
    config::user_dir().join("agent")
}

/// Everything a request needs, shared by the voice session and `whisp ask`.
struct Core {
    cfg: Arc<Config>,
    tools: Arc<Toolbox>,
    brain: Mutex<Box<dyn Brain>>,
    /// Set when the brain in use is Claude Code chosen by "auto", so it may fall back.
    may_fall_back: AtomicBool,
    /// What whisp did by rule, without the brain, since the brain's last turn.
    did: Mutex<Vec<String>>,
    rt: &'static Runtime,
}

impl Core {
    fn new(cfg: Arc<Config>, front: Arc<dyn Front>, notes: Sender<Note>, cancel: Arc<AtomicBool>, rt: &'static Runtime) -> Result<Arc<Self>> {
        let a = &cfg.agent;
        let home = dirs::home_dir().unwrap_or_default();
        let dir = dir();
        std::fs::create_dir_all(&dir)?;
        let project_roots = projects::roots(&a.project_roots, &home);
        // With none set, it may change files inside the user's projects only.
        let write_roots = if a.write_roots.is_empty() { project_roots.clone() } else { a.write_roots.clone() };
        let app_file = dir.join("app-map.json");
        let tools = Arc::new(Toolbox {
            policy: Policy::new(Mode::parse(&a.confirm), write_roots, home.clone()),
            screen: platform::screen(),
            tasks: Tasks::new(&dir.join("tasks"), notes),
            memory: Arc::new(Memory::open(&dir.join("agent-memory.json"))),
            apps: RwLock::new(appmap::AppMap::default()),
            project_roots,
            home: home.clone(),
            screenshots: a.screenshots,
            front,
            cancel,
            meanwhile: Default::default(),
            question: Default::default(),
            notes_dir: cfg.meeting.notes_dir.clone(),
            my_name: cfg.meeting.my_name.clone(),
        });
        // The app map is read from its file at once and rescanned when a day old.
        *tools.apps.write().unwrap_or_else(|e| e.into_inner()) = appmap::AppMap::load_or_scan(&app_file, &home);
        let brain = choose_brain(&cfg, tools.clone(), &system(&cfg, &tools), rt)?;
        log::info!("agent brain: {}", brain.label());
        let auto = a.brain.trim().eq_ignore_ascii_case("auto") && brain.label().starts_with("Claude Code");
        Ok(Arc::new(Self { cfg, tools, brain: Mutex::new(brain), may_fall_back: AtomicBool::new(auto), did: Mutex::new(Vec::new()), rt }))
    }

    fn fresh_system(&self) -> String {
        system(&self.cfg, &self.tools)
    }

    /// What the brain is told before what the user said: the moment, the app in front, and
    /// what is running in the background.
    fn context(&self) -> String {
        let now = chrono::Local::now().format("%A %-d %B %Y, %H:%M");
        let front = self.tools.screen.frontmost().unwrap_or_else(|_| "unknown".into());
        let tasks = self.tools.tasks.running();
        let tasks = if tasks.is_empty() { "none".to_owned() } else { shell::clip(&tasks.join(", "), 300) };
        let open = open_apps();
        let open = if open.is_empty() { String::new() } else { format!(" Apps open now: {}.", shell::clip(&open.join(", "), 400)) };
        // What whisp did by rule since the brain last heard anything: it was not there for it.
        let did = std::mem::take(&mut *self.did.lock().unwrap_or_else(|e| e.into_inner()));
        let did = if did.is_empty() { String::new() } else { format!(" Since your last turn whisp itself, at the user's spoken request, {}.", shell::clip(&did.join("; "), 400)) };
        format!("<context>Now: {now}. App in front: {front}.{open} Background tasks: {tasks}{did}</context>\n")
    }

    /// What a rule did, for the brain's next turn.
    fn keep_done(&self, done: &instant::Done) {
        let mut did = self.did.lock().unwrap_or_else(|e| e.into_inner());
        did.push(done.what.clone());
        let extra = did.len().saturating_sub(8);
        did.drain(..extra);
    }

    /// Runs one request through the brain. Falls back from Claude Code to Bedrock once when
    /// Claude Code turns out not to be signed in and the brain was chosen automatically.
    fn turn(&self, input: &str, out: &mut dyn FnMut(&str), cancel: &AtomicBool) -> Result<String> {
        let mut brain = self.brain.lock().unwrap_or_else(|e| e.into_inner());
        match brain.turn(input, out, cancel) {
            Err(e) if e.downcast_ref::<NotSignedIn>().is_some() && self.may_fall_back.swap(false, Ordering::Relaxed) => {
                log::warn!("{e}; using Bedrock instead");
                brain.shutdown();
                *brain = bedrock(&self.cfg, self.tools.clone(), self.fresh_system(), self.rt);
                brain.turn(input, out, cancel)
            }
            other => other,
        }
    }
}

/// The instructions, with what whisp knows now (apps, saved preferences, projects).
fn system(cfg: &Config, tools: &Toolbox) -> String {
    let apps = tools.apps.read().map(|a| a.render()).unwrap_or_default();
    let names: Vec<String> = projects::list(&tools.project_roots).into_iter().take(60).map(|p| p.name).collect();
    let mut p = brain::system_prompt(&cfg.meeting.my_name, &apps, &tools.memory.render(), &names.join(", "), tools.screenshots);
    let people = known_people(&crate::profiles::Profiles::load(), &crate::voices::Voices::load(), 80);
    if !people.is_empty() {
        p.push_str(&format!(
            "\nPeople they work with (from their meetings). A name you hear is often one of these misheard: take the \
             closest.\n{}\n",
            people.join(", ")
        ));
    }
    p
}

/// Names of the people the user meets, those met most first: Teams-named colleagues from
/// `people.json`, then the voices whisp knows. Only names (no team or company), never
/// placeholders like "Speaker 2".
fn known_people(profiles: &crate::profiles::Profiles, voices: &crate::voices::Voices, limit: usize) -> Vec<String> {
    let mut by_meetings: Vec<(&String, u32)> = profiles.people.iter().map(|(n, p)| (n, p.meetings)).collect();
    by_meetings.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut out: Vec<String> = Vec::new();
    for name in by_meetings.into_iter().map(|(n, _)| n).chain(voices.voices.keys()) {
        let name = name.split(" (").next().unwrap_or(name).trim();
        if name.is_empty() || crate::voices::wants_a_name(name) || out.iter().any(|o| o.eq_ignore_ascii_case(name)) {
            continue;
        }
        out.push(name.to_owned());
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn bedrock(cfg: &Config, tools: Arc<Toolbox>, system: String, rt: &'static Runtime) -> Box<dyn Brain> {
    let model = BedrockModel::new(rt, &cfg.llm, &cfg.agent.model, cfg.agent.think);
    Box::new(Conversation::new(model, system, tools))
}

fn choose_brain(cfg: &Config, tools: Arc<Toolbox>, system: &str, rt: &'static Runtime) -> Result<Box<dyn Brain>> {
    let a = &cfg.agent;
    let claude = |exe: PathBuf| -> Box<dyn Brain> {
        let mut cc = ClaudeCode::new(exe, &a.claude_code_model, a.think, system.to_owned(), tools.clone(), &dir());
        cc.user_settings = a.claude_code_user_settings;
        Box::new(cc)
    };
    match a.brain.trim().to_lowercase().as_str() {
        "bedrock" => Ok(bedrock(cfg, tools.clone(), system.to_owned(), rt)),
        "claude-code" | "claude_code" | "claude" => match claude_code::find_exe() {
            Some(exe) => Ok(claude(exe)),
            None => bail!("[agent] brain is \"claude-code\" but Claude Code is not installed (no `claude` found)"),
        },
        // A Mac with the Bedrock profile (the work one) stays on Bedrock; otherwise Claude Code.
        _ => Ok(match claude_code::find_exe().filter(|_| !crate::llm::bedrock_configured(&cfg.llm)) {
            Some(exe) => claude(exe),
            None => bedrock(cfg, tools.clone(), system.to_owned(), rt),
        }),
    }
}

fn push_level(levels: &mut Vec<f32>, level: f32) {
    levels.push(level);
    if levels.len() > overlay::LEVELS {
        levels.remove(0);
    }
}

/// Puts what whisp is doing on its card.
fn show_work(card: overlay::State) {
    if overlay_on() {
        overlay::work(Some(card));
    }
}

/// Says on the pill, for a moment, why nothing comes of what the user just did.
fn sorry(why: &str) {
    if overlay_on() {
        overlay::flash(overlay::State { phase: overlay::Phase::Failed, text: why.into(), ..Default::default() }, Duration::from_millis(1_800));
    }
}

/// Never in a test: tests of the overlay look at what is shown.
fn overlay_on() -> bool {
    !cfg!(test) && config::live().is_none_or(|c| c.dictation.overlay)
}

/// Turns audio into text with the dictation settings (language, words, replacements).
/// Only your voice is kept (as in dictation), and sounds Whisper writes down that are not
/// words ("*sad*", "[Music]", "Uh...") come back as nothing.
/// The apps with a window or a Dock icon right now: what the user is actually working in, which
/// says more about "my email" than what happens to be installed.
pub fn open_apps() -> Vec<String> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let never = AtomicBool::new(false);
    match shell::run_program("/usr/bin/lsappinfo", &["visibleProcessList"], Duration::from_secs(2), &never) {
        Ok(out) if out.code == Some(0) => visible_names(&out.text),
        _ => Vec::new(),
    }
}

/// The names in `lsappinfo visibleProcessList` ("ASN:0x0-0x1c01c-"Google_Chrome": …"): quoted,
/// with underscores for spaces.
fn visible_names(list: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in list.split('"').skip(1).step_by(2) {
        let name = name.replace('_', " ").trim().to_owned();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Words nobody pressed a key or said the name for, in a voice that isn't surely the owner's, count
/// only when Whisper is this sure of them: a rustle or a keyboard comes back as words too.
const SURE_WORDS: f32 = 0.5;

/// Reads one recording, once or at each pause.
#[derive(Clone)]
struct Hearing {
    cfg: Arc<Config>,
    stt: Arc<Transcriber>,
    around: Arc<Around>,
    kind: Kind,
    /// Whose voice it is, as far as that was known when it began.
    voice: Is,
    /// It is to hold a yes or no.
    answer: bool,
}

impl Hearing {
    /// Whose words some sound holds. Who pressed the key or said the name is the one who asks;
    /// anything else belongs to the request before it, when it is in the same voice.
    fn whose(&self, sound: &[f32]) -> Is {
        if self.kind.asks() {
            return Is::Them;
        }
        let look = self.around.look_at(sound, self.kind == Kind::Called);
        look.map(|l| l.is).filter(|is| *is != Is::Unsure).unwrap_or(self.voice)
    }

    /// What it says (16 kHz, only words that are to be read).
    fn words(&self, sound: &[f32], whose: Is) -> String {
        let sound = &*at_least_a_second(sound);
        let heard = || if self.answer { hear_answer(&self.cfg, &self.stt, sound) } else { hear(&self.cfg, &self.stt, sound, self.kind == Kind::Wake) };
        #[cfg(not(test))]
        let heard = heard();
        #[cfg(test)]
        let heard = tests::reads(&self.stt, sound).map_or_else(heard, Ok);
        let (text, sure) = heard.unwrap_or_else(|e| {
            log::error!("agent: could not transcribe: {e:#}");
            Default::default()
        });
        if whose != Is::Them && sure < SURE_WORDS && !text.is_empty() {
            log::info!("agent: unsure words ({sure:.2}) in a voice that may be anybody's: \"{text}\" taken as noise", text = crate::logfile::private(&text));
            return String::new();
        }
        text
    }

    /// What is asked in it, without the name it was called by. None when that isn't there after
    /// all: the listener heard it, so this only drops clear mistakes.
    fn request(&self, text: &str) -> Option<String> {
        if self.kind == Kind::Wake { wake::request(text, &self.cfg.agent.wake_words) } else { Some(text.to_owned()) }
    }

    /// `request`, once they have finished. The name may have been left out of clear words, which
    /// are then theirs unless somebody else was talking (`crowded`) and could have said them.
    fn whole_request(&self, text: &str, crowded: bool) -> Option<String> {
        self.request(text).or_else(|| {
            let asked = wake::nameless(text).filter(|_| !crowded)?;
            log::info!("agent: called by its name, which isn't in what was read: \"{asked}\" taken as asked", asked = crate::logfile::private(&asked));
            Some(asked)
        })
    }
}

/// "No" is over in a fifth of a second, and only what was said is read; but Whisper needs a second
/// of sound, and `Transcriber` takes less than half of one for a click. A click itself (0.3 s with
/// what is around it) stays one.
fn at_least_a_second(sound: &[f32]) -> std::borrow::Cow<'_, [f32]> {
    const WHOLE: usize = audio::WHISPER_RATE as usize;
    if sound.len() <= WHOLE * 3 / 10 || sound.len() >= WHOLE {
        return sound.into();
    }
    let mut out = vec![0.0; WHOLE];
    out[(WHOLE - sound.len()) / 2..][..sound.len()].copy_from_slice(sound);
    out.into()
}

/// The room as it was before the key (16 kHz), from after whisp's own last words on: out of the
/// speakers they are the loudest there is, and next to them the asker would pass for a colleague
/// further away. None when too little is left; what was known of the room before is better.
fn without_its_voice(mut room: Vec<f32>, silent_for: Option<Duration>) -> Option<Vec<f32>> {
    const FADES: Duration = Duration::from_millis(500);
    const ENOUGH: usize = 3 * audio::WHISPER_RATE as usize;
    let Some(silent_for) = silent_for else { return Some(room) };
    let since = (silent_for.saturating_sub(FADES).as_secs_f32() * audio::WHISPER_RATE as f32) as usize;
    if room.len() > since {
        if since < ENOUGH {
            return None;
        }
        room.drain(..room.len() - since);
    }
    Some(room)
}

/// What there is to know of a recording like this as it begins.
fn begin(hearing: &Hearing, mic: &SharedBuffer) -> Begin {
    let Hearing { cfg, around, kind, .. } = hearing;
    Begin {
        opened: kind.opened(),
        rate: mic.rate.max(1),
        from: 0,
        before: around.room.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        lead: Vec::new(),
        prints: prints(cfg),
        // Whoever presses the key or says the name makes it their own request.
        owner: if kind.asks() { None } else { around.owner(*kind == Kind::Called) },
        voice: around.voice,
        wait_s: cfg.agent.pause_seconds.clamp(0.5, 3.0),
        by_words: cfg.agent.flexible_pause,
        patience_s: None,
        names: cfg.agent.wake_words.clone(),
        early: cfg.agent.early_start && !hearing.answer,
    }
}

/// How a background status line is passed on.
const STATUS_NOTE: &str = "This came from a background task, not from the user. Tell them in one short sentence, with the address \
if a server is up, and the error in a few words if something failed. Do not act unless it is clearly needed.";

/// How an answer found in the background is told.
const ANSWER_NOTE: &str = "This is the answer to a question the user asked a moment ago, found by reading through the files in the \
background. Tell it to them now the way you would explain it to a colleague across the desk: the answer itself first, in plain \
sentences, as long as it needs (usually four to eight sentences), without file paths, line numbers, code or lists. Use the SHORT \
part as your base and add from DETAIL what makes it clear. If something could not be confirmed, say so. End by saying in a few words \
that the write-up with the file references is saved and you can open it. For follow-up questions, answer from the detail here when \
it covers them; ask again with `project` action ask when it does not.";

/// How many requests' recordings are kept for checking what was heard.
const HEARD_KEPT: usize = 10;

/// Where the last few requests are kept as they were recorded, before any filtering.
pub fn heard_dir() -> PathBuf {
    dir().join("heard")
}

/// Deletes the recordings kept while `[logs] words` was on, or by a whisp before 2.10.
fn forget_heard(folder: &Path) {
    for f in heard_files(folder) {
        let _ = std::fs::remove_file(f);
    }
}

fn heard_files(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "wav") && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("heard-")))
        .collect()
}

/// Keeps a request's recording on this Mac (`[logs] words`), so "it dropped a word" can be checked
/// afterwards: was the word in the audio, and did the voice filter cut it? Only the newest few stay.
fn keep_heard(folder: &Path, audio: &[f32], now: chrono::DateTime<chrono::Local>) -> Option<PathBuf> {
    if audio.is_empty() || std::fs::create_dir_all(folder).is_err() {
        return None;
    }
    let file = folder.join(format!("heard-{}.wav", now.format("%Y%m%d-%H%M%S")));
    // A recording is listened to twice when the filter left too little: one file all the same.
    if file.exists() {
        return Some(file);
    }
    crate::audio::save_wav(&file, crate::audio::WHISPER_RATE, audio).ok()?;
    let mut kept = heard_files(folder);
    kept.sort();
    let extra = kept.len().saturating_sub(HEARD_KEPT);
    for old in &kept[..extra] {
        let _ = std::fs::remove_file(old);
    }
    Some(file)
}

/// People whose names are hints ahead of the rest of the apps on this Mac.
const PEOPLE_FIRST: usize = 12;

/// What a recording says, and how sure Whisper is of it (0..1). `called`: the wake word started it,
/// and goes in as a hint, so Whisper spells it the way it is looked for.
fn hear(cfg: &Config, stt: &Transcriber, sound: &[f32], called: bool) -> Result<(String, f32)> {
    if sound.is_empty() {
        return Ok(Default::default());
    }
    let dict = &dictionary::dictation_replacements(cfg);
    // Requests name colleagues and apps ("message Asha on Teams", "what's going on in Claude"):
    // the people the user meets most, and what is on this Mac, are hints too.
    let mut people = known_people(&crate::profiles::Profiles::load(), &crate::voices::Voices::load(), 40);
    let others = people.split_off(people.len().min(PEOPLE_FIRST));
    let on_mac = crate::mac_words::get(cfg);
    let mut words = if called { vec![stt::WAKE_HINT.to_owned()] } else { Vec::new() };
    let mut own = dictionary::dictation_vocabulary(cfg);
    dictionary::add(&mut own, people, usize::MAX);
    dictionary::add(&mut words, dictionary::mac_words_first(own, &on_mac), usize::MAX);
    dictionary::add(&mut words, others, crate::profiles::MAX_HINTS);
    // Last, so that when the prompt is full these are left out and not the user's own words.
    dictionary::add(&mut words, screen_names::get(), usize::MAX);
    let opts = Options { language: &cfg.dictation.language, words: &words, i_use: true, vad: false };
    let pieces = stt.transcribe(&audio::leveled(sound), &opts)?;
    let text = dictionary::spell_names(stt::join_text(&pieces).trim(), &on_mac);
    let text = dictionary::apply(&text, dict);
    // Near-silence can come back as a run of the hints; five or more in a row is never a request.
    if text.split_whitespace().count() >= 5 && stt::is_prompt_echo(&text, &words) {
        log::info!("agent: only the hint words (\"{text}\"), taken as noise", text = crate::logfile::private(&text));
        return Ok(Default::default());
    }
    let kept = without_noise(&text);
    if kept.is_empty() && !text.is_empty() {
        log::info!("agent: not a request, only \"{text}\"", text = crate::logfile::private(&text));
    }
    Ok((kept, stt::mean_confidence(&pieces)))
}

/// The answers Whisper is told to expect. Without "Haan." it writes "Huh." for a lone "हाँ". Not
/// the action's own words ("Send it."): it can write a hint into near-silence, and those count in
/// any voice. Not "Go ahead." and "Cancel." either: both came out of a "हाँ" said while a
/// colleague talked.
const ANSWERS: &[&str] = &["Yes.", "No.", "Haan.", "Nahin."];

/// A spoken answer to a yes/no question, and how sure Whisper is of it. Short answers ("Send.") are
/// where Whisper slips most, so it is told the likely words, and kept to English when the language
/// is automatic (a lone word can otherwise come back in another script).
fn hear_answer(cfg: &Config, stt: &Transcriber, sound: &[f32]) -> Result<(String, f32)> {
    if sound.is_empty() {
        return Ok(Default::default());
    }
    let mut words: Vec<String> = ANSWERS.iter().map(|w| (*w).to_owned()).collect();
    words.extend(dictionary::dictation_vocabulary(cfg));
    let language = answer_language(&cfg.dictation.language);
    let opts = Options { language, words: &words, i_use: false, vad: false };
    let pieces = stt.transcribe(&audio::leveled(sound), &opts)?;
    Ok((
        without_noise(stt::join_text(&pieces).trim()),
        stt::mean_confidence(&pieces),
    ))
}

/// The language yes/no answers are heard in: English unless one was chosen.
fn answer_language(dictation: &str) -> &str {
    match dictation.trim() {
        "" | "auto" => "en",
        other => other,
    }
}

/// `whisp agent wake-test`: listens for the wake word for a while and shows each step, so a
/// word that never wakes whisp can be traced: the microphone's level, the name check,
/// the voice filter, what Whisper wrote and whether it starts with the word.
fn wake_test(cfg: &Config) -> Result<()> {
    const SECS: u64 = 25;
    if !wake::installed(&cfg.models.dir) {
        bail!("the wake word's model is missing: run `whisp models pull`");
    }
    crate::myvoice::init(&cfg.models);
    let stt = Arc::new(Transcriber::new(cfg.models.whisper_path(), cfg.models.vad_path(), 0));
    stt::register(&stt);
    println!("microphone  {}", crate::audio::input_name(Some(&cfg.agent.wake_mic)).unwrap_or_else(|| "none found".into()));
    println!("words       {}", cfg.agent.wake_words.join(", "));
    println!("voice only  {}", if cfg.dictation.only_my_voice { "on (dictation's \"only my voice\")" } else { "off" });
    println!("\nFor the next {SECS} s, say \"hey whisp, what time is it\" a few times, with a pause between.\n");
    let (heard_tx, heard_rx) = mpsc::channel();
    let busy = Arc::new(AtomicBool::new(false));
    wake::SHOW_CHECKS.store(true, Ordering::Relaxed);
    let checker = wake::checker(&cfg.models.dir, 0);
    let ears = wake::Ears { checker: checker.clone(), bigger: stt.clone() };
    let _listener = wake::start(ears, &cfg.agent.wake_words, &cfg.agent.wake_mic, busy, None, heard_tx)?;
    let (_meter_stream, meter) = crate::audio::open_input(Some(&cfg.agent.wake_mic))?;
    let end = Instant::now() + Duration::from_secs(SECS);
    let (mut peak, mut tick, mut second) = (0f32, Instant::now(), 0);
    let mut recorded: Vec<f32> = Vec::new();
    let mut heard_any = false;
    while Instant::now() < end {
        match heard_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(capture) => {
                heard_any = true;
                println!("  ✓ heard the name; go on…");
                let hearing = Hearing { cfg: Arc::new(cfg.clone()), stt: stt.clone(), around: Arc::default(), kind: Kind::Wake, voice: Is::Unsure, answer: false };
                let mic = capture.buffer();
                let me = hearing.clone();
                let begin = Begin { before: capture.before.clone(), lead: capture.name.clone(), ..begin(&hearing, &mic) };
                let mut listen = Listen::new(begin, Arc::new(move |sound| me.words(sound, Is::Them)), Box::new(|text| Some(text.to_owned())));
                let started = Instant::now();
                while !matches!(listen.step(&mic, true), Step::Done | Step::Nobody) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                let all = capture.finish();
                let (sound, read) = listen.end(&all, Ended::Itself);
                let rate = crate::audio::WHISPER_RATE as f32;
                println!("    finished {:.1} s later; of {:.1} s, {:.1} s are yours", started.elapsed().as_secs_f32(), all.len() as f32 / rate, sound.len().saturating_sub(listen.lead().len()) as f32 / rate);
                let words = dictionary::spoken_vocabulary(cfg);
                let opts = Options { language: &cfg.dictation.language, words: &words, i_use: true, vad: false };
                let raw = stt::join_text(&stt.transcribe(&[listen.lead(), &all].concat(), &opts)?);
                println!("    Whisper (all audio):    \"{}\"", raw.trim());
                let via = read.unwrap_or_else(|| hearing.words(&sound, Is::Them));
                println!("    Whisper (as the agent): \"{via}\"");
                match hearing.whole_request(&via, listen.crowded()) {
                    Some(rest) if rest.is_empty() => println!("    → just the name: whisp would chime and listen"),
                    Some(rest) => println!("    → whisp would act on: \"{rest}\""),
                    None => println!("    ✗ that doesn't start with the wake word, so whisp ignores it"),
                }
                recorded.extend(meter.drain());
                tick = Instant::now();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("the wake word listener stopped"),
        }
        let fresh = meter.drain();
        peak = peak.max(crate::audio::rms(&fresh));
        recorded.extend(fresh);
        if tick.elapsed() >= Duration::from_secs(1) {
            second += 1;
            let bar = "▮".repeat(((peak * 400.0) as usize).min(30));
            println!("  {second:>2}s  level {peak:.4} {bar}");
            peak = 0.0;
            tick = Instant::now();
        }
    }
    let file = dir().join("wake-test.wav");
    if crate::audio::save_wav(&file, meter.rate, &recorded).is_ok() {
        println!("\nThe recording is at {} (it stays on this Mac).", file.display());
    }
    if !heard_any {
        println!("\nThe name was never heard. If the level stayed under 0.004 while you spoke, the microphone above is not the one you talk into.");
    }
    Ok(())
}

/// What the user reads aloud to teach whisp their voice: ordinary sentences with every kind of
/// sound in them, about 25 seconds at a talking pace.
const VOICE_LINES: [&str; 6] = [
    "Hey Wisp, what's on my calendar tomorrow morning?",
    "Open my notes from the last meeting and read me the decisions.",
    "Send a message to the team that the build is green and we are shipping today.",
    "Play some quiet music, and remind me to call the bank at five thirty.",
    "Which project did I work on yesterday, and what is still left to do?",
    "Thanks, that's all for now. Stop listening.",
];
/// How long the reading is listened to.
const TEACH_S: u64 = 30;

/// `whisp agent voice`: the user reads a few lines and whisp learns their voice from them, as
/// each microphone hears it: the one they talk into, and the Mac's own, which listens for the
/// wake word. From then on the agent knows that voice from the first word of a request.
fn teach_voice(cfg: &Config) -> Result<()> {
    crate::myvoice::init(&cfg.models);
    let Some(me) = crate::myvoice::get() else {
        bail!("the voiceprint check did not start")
    };
    if !crate::diarize::Embedder::available(&cfg.models) {
        bail!("the voice model is missing: run `whisp models pull`");
    }
    let main_name = audio::input_name(None).unwrap_or_else(|| "none found".into());
    let wake_name = audio::input_name(Some(&cfg.agent.wake_mic));
    println!("Teach whisp your voice. Read these lines aloud the way you normally talk to it ({TEACH_S} seconds):\n");
    for line in VOICE_LINES {
        println!("    {line}");
    }
    println!("\nmicrophone  {main_name}");
    let main = MicRecorder::start_ready()?;
    // The wake word listens on the Mac's own microphone, which hears a voice differently from
    // a headset: learn it there too, from the same reading.
    let second = match wake_name.filter(|n| *n != main_name) {
        Some(name) => match MicRecorder::start_named(Some(&cfg.agent.wake_mic)) {
            Ok(r) => {
                println!("and         {name} (it listens for the wake word)");
                Some(r)
            }
            Err(e) => {
                log::warn!("could not open {name}: {e:#}");
                None
            }
        },
        None => None,
    };
    println!();
    let mut read = 0;
    for second_no in 1..=TEACH_S {
        std::thread::sleep(Duration::from_secs(1));
        let fresh = main.buffer.copy_from(read);
        read += fresh.len();
        let level = audio::rms(&fresh);
        println!(
            "  {second_no:>2}s  {}",
            "▮".repeat(((level * 400.0) as usize).min(30))
        );
    }
    let mut takes = vec![main.finish()];
    takes.extend(second.map(MicRecorder::finish));
    let taught = me.teach(&takes)?;
    println!(
        "\nLearnt your voice from {:.0} seconds of speech.",
        taught.speech_s[0]
    );
    match (taught.speech_s.get(1), taught.alike) {
        (Some(s), Some(alike)) => println!("The Mac's own microphone heard {s:.0} seconds of it (likeness between the two: {alike:.2})."),
        (Some(s), None) => println!("The Mac's own microphone heard only {s:.0} seconds of it: too little to learn from. Sit nearer the Mac and run this again if the wake word ignores you."),
        _ => {}
    }
    println!(
        "Only numbers describing your voice are kept ({}), never audio.",
        crate::voices::path().display()
    );
    println!("The agent now knows your voice from the first word, and ignores its name in a clearly different voice. Whoever presses the key is still heard.");
    Ok(())
}

/// The text without what Whisper writes for sounds and fillers. Empty when nothing is left
/// that could be a request.
fn without_noise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut close: Option<char> = None;
    for c in text.chars() {
        match close {
            Some(end) if c == end => close = None,
            Some(_) => {}
            None => match c {
                '[' => close = Some(']'),
                '(' => close = Some(')'),
                '*' => close = Some('*'),
                '♪' | '♫' => {}
                c => out.push(c),
            },
        }
    }
    let kept = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let words: Vec<String> = kept
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    const FILLER: &[&str] = &["uh", "um", "umm", "uhm", "hmm", "hm", "mm", "mhm", "ah", "oh", "er", "erm", "huh", "you", "thank", "thanks", "for", "watching", "bye"];
    if words.iter().all(|w| FILLER.contains(&w.as_str())) {
        return String::new();
    }
    kept
}

/// Whether `text` is only what whisp was `saying`, heard back from the speakers.
fn echoes(text: &str, saying: &str) -> bool {
    let words = |s: &str| -> Vec<String> { s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect() };
    let (text, saying) = (words(text), words(saying));
    text.len() >= 3 && text.iter().filter(|w| saying.contains(w)).count() * 5 >= text.len() * 4
}

/// Apps the agent drives with AppleScript most often. macOS asks once per app before whisp may
/// control it; asking for the ones that are open as soon as the agent is on puts those prompts
/// together up front instead of in the middle of a request.
const SCRIPTED_APPS: &[&str] = &[
    "com.apple.systemevents",
    "com.apple.finder",
    "com.google.Chrome",
    "com.apple.Safari",
    "company.thebrowser.Browser",
    "com.brave.Browser",
    "com.microsoft.edgemac",
    "com.apple.Notes",
    "com.apple.mail",
    "com.microsoft.Outlook",
    "com.apple.Music",
    "com.spotify.client",
    "com.apple.reminders",
    "com.apple.iCal",
];

/// Asks macOS once for each of `SCRIPTED_APPS` that is open (System Events is started for it:
/// it has no window). An app macOS has decided about is not asked again.
fn ask_automation_once() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let file = dir().join("automation-asked.txt");
    let done = std::fs::read_to_string(&file).unwrap_or_default();
    let mut asked: Vec<String> = done.lines().map(str::to_owned).collect();
    let _ = std::process::Command::new("/usr/bin/open").args(["-g", "-j", "-b", "com.apple.systemevents"]).status();
    std::thread::sleep(Duration::from_millis(800));
    for id in SCRIPTED_APPS {
        if asked.iter().any(|a| a == id) {
            continue;
        }
        if let Some(allowed) = platform::automation_allowed(id, true) {
            log::info!("agent: control of {id} {}", if allowed { "allowed" } else { "refused" });
            asked.push((*id).to_owned());
            let _ = std::fs::write(&file, asked.join("\n"));
        }
    }
}

/// Whether whisp's own sentence could set off the wake word.
fn sounds_like_wake_word(sentence: &str) -> bool {
    let s = sentence.to_lowercase();
    ["wisp", "whisp", "wasp", "wispr"].iter().any(|w| s.contains(w))
}

/// The voice session's way of telling the user things and asking them.
struct VoiceFront {
    cfg: Arc<Config>,
    stt: Arc<Transcriber>,
    speaker: Arc<Speaker>,
    /// In a call: nothing is said aloud.
    quiet: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    /// Set while the microphone is open for a yes or no: talking over it is the answer.
    asking: Arc<AtomicBool>,
    others: Arc<Others>,
    around: Arc<Around>,
}

/// When something was last said near the Mac that wasn't for whisp.
#[derive(Default)]
struct Others(Mutex<std::collections::VecDeque<Instant>>);

impl Others {
    fn heard(&self) {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        last.push_back(Instant::now());
        if last.len() > 2 {
            last.pop_front();
        }
    }

    /// People are talking: two such sentences within half a minute.
    fn talk(&self) -> bool {
        let last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        last.len() == 2 && last[0].elapsed() < Duration::from_secs(30)
    }
}

/// The question as it is asked. `how`: with others talking, or a voice whisp can't tell, it says
/// what counts. The "no" comes last, so the question's own end, heard back, is never a yes.
fn aloud(question: &str, how: bool) -> String {
    if !how {
        return question.to_owned();
    }
    format!("{}? {}", question.trim_end_matches(['?', '.', ' ']), say_which(question))
}

fn say_which(question: &str) -> String {
    format!("Say \"{}\", or no.", meant::yes_words(question))
}

/// Whether an answer counts in a voice whisp can't tell, or has to be said again: a colleague's
/// "no" must not end the question while others talk. And where it knows the asker's voice
/// (`knows`), a voice in between is no proof: about one short word in five from a colleague lands
/// there, one in twenty of the asker's. What can't be undone then takes "send it" twice. Without
/// the voice model everybody is a voice it can't tell, and once is enough.
fn settles(answer: Answer, before: Option<Answer>, others: bool, knows: bool) -> bool {
    match answer {
        Answer::No => !others || before.is_some(),
        Answer::Yes => !knows || before == Some(Answer::Yes),
        Answer::Unclear => false,
    }
}

/// How to reach whisp for sure, before the words `then`: `say "Hey Wisp, carry on"`.
fn call_it(by_name: bool, hotkey: &str, then: &str) -> String {
    match (by_name, then) {
        (true, "") => "say \"Hey Wisp\"".to_owned(),
        (true, _) => format!("say \"Hey Wisp, {then}\""),
        (false, "") => format!("hold {hotkey}"),
        (false, _) => format!("hold {hotkey} and say \"{then}\""),
    }
}

/// Clears a flag when dropped.
struct Clear<'a>(&'a AtomicBool);

impl Drop for Clear<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Front for VoiceFront {
    fn acting(&self, what: &str) {
        log::info!("agent: {what}", what = crate::logfile::private(&what));
        // Stopped: its last step is not shown as work going on.
        if !self.cancel.load(Ordering::Relaxed) {
            show_work(pill::acting(what, &pill::key()));
        }
    }

    /// Asks twice, then the question stands. Only a clear yes is one: silence, other people's talk
    /// and anything unclear answer nothing.
    fn confirm(&self, what: &str, question: &Question) -> Reply {
        log::info!("agent asks: {what}", what = crate::logfile::private(&what));
        let asking = |on: bool| self.asking.store(on, Ordering::Relaxed);
        asking(true);
        let _asking = Clear(&self.asking);
        let _standing = question.put(what);
        let mut loud = self.loud();
        // Without the voice model every voice is one it can't tell.
        let knows_you = self.around.knows();
        let which = say_which(what);
        let card = |say: Option<&str>| show_work(pill::asking(what, say, &pill::key()));
        let own_word = loud || !knows_you;
        card(Some(if own_word { &which } else { "Say yes or no" }));
        // Whatever it was saying first, then the question.
        self.hear_out(question);
        // The microphone opens before the question, so a headset (AirPods) has switched over
        // by the time the answer comes; opened after, it would cut off a quick "Send."
        let mut mic = self.answer_mic();
        self.ask_aloud(question, &aloud(what, own_word));
        let (mut tries, mut before) = (0, None);
        loop {
            if let Some(rec) = &mic {
                tries += 1;
                if let Some(reply) = self.hear_yes_or_no(rec, what, question, &mut loud, &mut before) {
                    return reply;
                }
            }
            // Stopped while answering: even a "yes" just before it no longer counts.
            if self.cancel.load(Ordering::Relaxed) {
                return Reply::unclear();
            }
            if let Some(yes) = question.answered() {
                log::info!("agent: the answer is {}", if yes { "yes" } else { "no" });
                return Reply::given(yes);
            }
            if mic.is_some() && tries == 1 && !question.dropped() {
                card(Some(&which));
                self.ask_aloud(question, &which);
                continue;
            }
            // Silence, or not clear. That is not a no: the question stands on the card, with the
            // microphone closed, until they press a button or the key, or say its name and yes.
            mic = None;
            card(None);
            asking(false);
            match question.wait(question::STANDS, &self.cancel) {
                Told::Answer(_) => {}
                Told::Nothing => return Reply::unclear(),
                Told::Speak => {
                    asking(true);
                    card(Some("Say yes or no"));
                    mic = self.answer_mic();
                    (tries, before) = (0, None);
                }
            }
        }
    }
}

impl VoiceFront {
    /// Others are talking, or it is a call, where a yes may be for the people in it.
    fn loud(&self) -> bool {
        self.quiet.load(Ordering::Relaxed) || self.others.talk()
    }

    /// Waits until whisp has finished talking. The key or a button cuts it short: they know what
    /// it is about.
    fn hear_out(&self, question: &Question) {
        while self.speaker.speaking() && !self.cancel.load(Ordering::Relaxed) {
            if question.wants_to_speak() || question.answered().is_some() {
                self.speaker.stop();
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// Says it, unless they are in a call or answering already.
    fn ask_aloud(&self, question: &Question, text: &str) {
        let answering = question.wants_to_speak() || question.answered().is_some() || self.cancel.load(Ordering::Relaxed);
        if !answering && !self.quiet.load(Ordering::Relaxed) {
            self.speaker.say(text);
            self.hear_out(question);
        }
    }

    /// In tests only what `tests::mic_for` gives: elsewhere the key, the name and the buttons answer.
    fn answer_mic(&self) -> Option<MicRecorder> {
        #[cfg(test)]
        return tests::mic_of(&self.stt);
        #[cfg(not(test))]
        MicRecorder::start_ready().map_err(|e| log::warn!("agent: could not hear the answer: {e:#}")).ok()
    }

    /// Listens for a yes or no on an open microphone, until they have said it or for `ANSWER_S`.
    /// Only what comes after this call counts (the microphone was opened before the question, so
    /// a headset has switched over by now; the question itself is left out). With the key held it
    /// goes on until they let go; a button ends it. Gives the words and whose they are, whether it
    /// came to an end (talk that never pauses is not an answer), and whether others were talking.
    fn record_answer(&self, rec: &MicRecorder, question: &Question) -> (String, Is, bool, bool) {
        // A moment for the end of the question to fade from the room.
        std::thread::sleep(Duration::from_millis(120));
        question.listen();
        let listen = |kind: Kind| {
            let hearing = Hearing { cfg: self.cfg.clone(), stt: self.stt.clone(), around: self.around.clone(), kind, voice: Is::Unsure, answer: true };
            let begin = Begin { from: rec.buffer.len(), patience_s: Some(ANSWER_S), ..begin(&hearing, &rec.buffer) };
            (hearing.clone(), Listen::new(begin, Arc::new(move |sound| hearing.words(sound, hearing.whose(sound))), Box::new(|text| Some(text.to_owned()))))
        };
        // The key at a question that stood silent already is what opened this microphone.
        let (mut hearing, mut heard) = listen(if question.by_key() { Kind::Key } else { Kind::FollowUp });
        let (mut levels, mut started, mut held, mut ended) = (Vec::new(), Instant::now(), false, None);
        while ended.is_none() {
            std::thread::sleep(Duration::from_millis(100));
            let down = question.held();
            if question.said() {
                ended = Some(if held { Ended::Held } else { Ended::Sent });
            }
            held = down;
            if self.cancel.load(Ordering::Relaxed) || question.answered().is_some() || question.dropped() || (!held && started.elapsed().as_secs_f32() > ANSWER_S) {
                break;
            }
            if question.listen() {
                // They pressed the key to answer: what the room said before that is not it.
                ((hearing, heard), started) = (listen(Kind::Key), Instant::now());
            }
            match heard.step(&rec.buffer, !held) {
                Step::Done => ended = ended.or(Some(Ended::Itself)),
                Step::Nobody => break,
                Step::Nothing | Step::Read(_) => {}
            }
            push_level(&mut levels, display_level(heard.level()));
            overlay::work_levels(&levels);
        }
        let (sound, read) = heard.end(&rec.take_from(heard.from()), ended.unwrap_or(Ended::Itself));
        let over = self.cancel.load(Ordering::Relaxed) || question.answered().is_some() || question.dropped();
        if over {
            return (String::new(), Is::Unsure, false, false);
        }
        let whose = hearing.whose(&sound);
        (read.unwrap_or_else(|| hearing.words(&sound, whose)), whose, ended.is_some(), heard.crowded() || heard.others())
    }

    /// Listens once. None when that was neither a yes nor a no, or has to be said again. `before`:
    /// what came of the first time.
    fn hear_yes_or_no(&self, rec: &MicRecorder, what: &str, question: &Question, loud: &mut bool, before: &mut Option<Answer>) -> Option<Reply> {
        // A "yes" from the call or the room must never confirm a send: what a voice that isn't
        // surely the owner's may say is up to `meant::answer`.
        let (text, whose, ended, crowded) = self.record_answer(rec, question);
        let pressed = question.pressed();
        if self.cancel.load(Ordering::Relaxed) || question.answered().is_some() || question.dropped() {
            return None;
        }
        // Talk that never paused, or somebody else's in the middle: others are talking. (Ten
        // seconds of silence are not talk.)
        *loud |= crowded || (!ended && !text.is_empty()) || whose == Is::Another || self.loud();
        let names = &self.cfg.agent.wake_words;
        let (said, how) = match wake::strip(&text, names).filter(|_| wake::is_called(&text, names)) {
            Some(rest) => (rest, How::Name),
            None if pressed => (text, How::Key),
            None => (text, How::Unasked(whose)),
        };
        let answer = meant::answer(&said, how, *loud, what);
        let settled = how != How::Unasked(Is::Unsure) || settles(answer, *before, *loud, self.around.knows());
        log::info!("agent: the answer was \"{said}\" ({how:?}, others talking: {loud}): {answer:?}{}", if settled { "" } else { ", if it is said again" }, said = crate::logfile::private(&said));
        *before = Some(answer);
        if answer == Answer::Unclear || !settled {
            return None;
        }
        question.answer(answer == Answer::Yes);
        Some(Reply { answer, said, whose: if how.called() { Is::Them } else { whose } })
    }
}

/// Answers on the terminal (`whisp ask`).
struct TerminalFront;

impl Front for TerminalFront {
    fn acting(&self, what: &str) {
        eprintln!("  · {what}");
    }

    fn confirm(&self, question: &str, _: &Question) -> Reply {
        use std::io::{BufRead, IsTerminal, Write};
        if !std::io::stdin().is_terminal() {
            eprintln!("  ? {question} (no terminal to answer in: no)");
            return Reply::given(false);
        }
        eprint!("  ? {question} [y/N] ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        let yes = line.trim().eq_ignore_ascii_case("y") || meant::answer(&line, How::Key, false, question) == Answer::Yes;
        Reply { said: line.trim().to_owned(), ..Reply::given(yes) }
    }
}

/// `whisp ask "…"`: one typed request, the answer printed as it comes (and spoken with `say`).
pub fn ask(cfg: Arc<Config>, text: &str, say: bool, rt: &'static Runtime) -> Result<()> {
    crate::managed::agent_allowed(&cfg)?;
    let setup = Instant::now();
    let (notes_tx, notes) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let core = Core::new(cfg.clone(), Arc::new(TerminalFront), notes_tx, cancel.clone(), rt)?;
    let speaker = say.then(|| Speaker::for_agent(&cfg.agent));
    let result = if text.trim().is_empty() {
        // A typed conversation: one request per line, until the input ends.
        core.brain.lock().unwrap_or_else(|e| e.into_inner()).prepare();
        eprintln!("Type what you want and press Return (Ctrl+D ends). Ready in {:.1} s.", setup.elapsed().as_secs_f32());
        for line in std::io::stdin().lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Err(e) = ask_once(&core, speaker.as_ref(), &line, &cancel) {
                eprintln!("whisp: {e:#}");
            }
        }
        Ok(())
    } else {
        ask_once(&core, speaker.as_ref(), text, &cancel)
    };
    core.brain.lock().unwrap_or_else(|e| e.into_inner()).shutdown();
    // A background task that is already up said so in the answer; later news is for the
    // voice session, which picks the task up from the registry.
    drop(notes);
    result
}

/// One typed request: prints the answer as it comes, and how long it took.
fn ask_once(core: &Core, speaker: Option<&Speaker>, text: &str, cancel: &AtomicBool) -> Result<()> {
    let mut splitter = Splitter::default();
    let started = Instant::now();
    let mut first: Option<Duration> = None;
    let mut out = |piece: &str| {
        use std::io::Write;
        if first.is_none() && !piece.trim().is_empty() {
            first = Some(started.elapsed());
        }
        print!("{piece}");
        let _ = std::io::stdout().flush();
        if let Some(s) = speaker {
            for sentence in splitter.push(piece) {
                s.say(&speech::speakable(&sentence));
            }
        }
    };
    core.tools.policy.seen.heard(text);
    activity::log().begin("typed", text);
    let mut ready = String::new();
    if core.cfg.agent.instant && instant::by_rule(text) {
        match instant::run(text, &core.tools) {
            Some(instant::Ran::Done(done)) => {
                activity::log().add(activity::Kind::Answer, &done.say, "", false);
                core.keep_done(&done);
                println!("{}", if done.say.is_empty() { &done.what } else { &done.say });
                eprintln!("  (by rule, without a model, in {} ms)", started.elapsed().as_millis());
                return Ok(());
            }
            Some(instant::Ran::Tried(note)) => {
                ready = format!("<tried>{note}</tried>\n");
                core.tools.meanwhile.new_reply();
            }
            None => {}
        }
    }
    ready.push_str(&everyday::head_start(text, &core.tools).unwrap_or_default());
    let input = format!("{}{ready}{text}", core.context());
    let result = core.turn(&input, &mut out, cancel);
    match &result {
        Ok(said) => activity::log().add(activity::Kind::Answer, said, "", false),
        Err(e) => activity::log().add(activity::Kind::Failed, &format!("{e:#}"), "", true),
    }
    println!();
    if let Some(s) = speaker {
        if let Some(rest) = splitter.finish() {
            s.say(&speech::speakable(&rest));
        }
        s.wait();
    }
    let brain = core.brain.lock().map(|b| b.label()).unwrap_or_default();
    eprintln!(
        "  ({brain}: first words after {:.1} s, done in {:.1} s)",
        first.unwrap_or_default().as_secs_f32(),
        started.elapsed().as_secs_f32()
    );
    result.map(|_| ())
}

/// What the session thread reacts to.
enum Event {
    /// The agent's key, and when it moved (this thread may be busy opening a microphone).
    Key(KeyEvent, Instant),
    Escape,
    /// Act on what was said so far (the pill's button).
    Send,
    /// Forget what is being said; what whisp was doing goes on.
    Discard,
    /// The answer to its yes/no question (the card's buttons).
    Answer(bool, Instant),
    /// Go on with what was stopped.
    CarryOn,
    Wake(wake::Capture),
    Note(Note),
    /// Whoever speaks in the recording with this id has finished.
    Finished(u64),
    /// The recording with this id heard nothing for whisp.
    Silent(u64),
    /// The request with this id is over; listen for a reply when true.
    Done(u64, bool),
    Tick,
    /// Listen for a request now, hands-free (from whisp's window).
    Listen,
    Heard(Words),
    /// What was said so far in the recording with this id, and whether they have said nothing since.
    SoFar(u64, String, bool),
    /// What the microphone of the recording with this id hears after the request.
    GoesOn(u64, goes_on::News),
    /// The user started talking while whisp spoke: what they said so far, and the microphone.
    CutIn(cutin::CutIn),
    /// Said while whisp works in silence, without calling it, and for it by the words.
    Overheard(String, Is),
    /// Switch the agent off.
    Stop,
    /// The wake word is ready (its model was just downloaded).
    WakeOn(wake::Listener),
}

/// What a recording said, once transcribed.
struct Words {
    kind: Kind,
    /// None when it only seemed to start with the wake word.
    text: Option<String>,
    /// Whether it was proven to be the user's voice.
    whose: Is,
    /// How often the user had stopped whisp when it was recorded.
    stops: u64,
}

/// Tells the session these words when it goes away.
struct Tell(Sender<Event>, Option<Words>);

impl Drop for Tell {
    fn drop(&mut self) {
        if let Some(words) = self.1.take() {
            let _ = self.0.send(Event::Heard(words));
        }
    }
}

/// The running voice agent, for the shortcut thread to talk to.
#[derive(Clone)]
pub struct Handle {
    tx: Sender<Event>,
}

impl Handle {
    pub fn key(&self, event: KeyEvent, at: Instant) {
        let _ = self.tx.send(Event::Key(event, at));
    }

    pub fn escape(&self) {
        let _ = self.tx.send(Event::Escape);
    }

    pub fn send(&self) {
        let _ = self.tx.send(Event::Send);
    }

    pub fn discard(&self) {
        let _ = self.tx.send(Event::Discard);
    }

    pub fn answer(&self, yes: bool) {
        let _ = self.tx.send(Event::Answer(yes, Instant::now()));
    }

    pub fn carry_on(&self) {
        let _ = self.tx.send(Event::CarryOn);
    }

    pub fn listen(&self) {
        let _ = self.tx.send(Event::Listen);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Event::Stop);
    }
}

/// The agent as the rest of whisp sees it: on or off, switched from whisp's window without a
/// restart. The shortcut thread passes keys through it.
pub struct Switch {
    stt: Arc<Transcriber>,
    rt: &'static Runtime,
    shortcuts: Arc<Shortcuts>,
    handle: Mutex<Option<Handle>>,
}

/// What the agent does it does with the Mac's own tools (AppleScript, `open`, `say`), so far.
pub const AVAILABLE: bool = cfg!(any(target_os = "macos", test));

pub const NOT_HERE: &str = "the agent works on the Mac only, for now";

impl Switch {
    pub fn new(stt: Arc<Transcriber>, rt: &'static Runtime, shortcuts: Arc<Shortcuts>) -> Arc<Self> {
        Arc::new(Self { stt, rt, shortcuts, handle: Mutex::new(None) })
    }

    fn handle(&self) -> std::sync::MutexGuard<'_, Option<Handle>> {
        self.handle.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn on(&self) -> bool {
        self.handle().is_some()
    }

    /// Starts the agent with these settings, and its shortcut. A shortcut that cannot be used
    /// comes back as a problem; the agent runs anyway (the wake word and whisp's window reach it).
    pub fn start(&self, cfg: Arc<Config>) -> Result<Option<String>> {
        if !AVAILABLE {
            bail!(NOT_HERE);
        }
        crate::managed::agent_allowed(&cfg)?;
        let mut handle = self.handle();
        if handle.is_some() {
            return Ok(None);
        }
        let problem = if self.shortcuts.get(keys::Action::Agent).is_some() {
            None
        } else {
            match cfg.agent.hotkey.trim() {
                "" | "off" | "none" => None,
                t => keys::Shortcut::parse(t)
                    .and_then(|s| self.shortcuts.set(keys::Action::Agent, Some(s)))
                    .err()
                    .map(|e| format!("agent shortcut off: {e:#}")),
            }
        };
        match start(cfg, self.stt.clone(), self.rt) {
            Ok(h) => {
                *handle = Some(h);
                Ok(problem)
            }
            Err(e) => {
                let _ = self.shortcuts.set(keys::Action::Agent, None);
                Err(e)
            }
        }
    }

    /// Stops whatever it is doing and switches it off: the microphone, the wake word and any
    /// Claude Code process close. Background tasks it started keep running.
    pub fn stop(&self) {
        if let Some(h) = self.handle().take() {
            h.stop();
        }
        let _ = self.shortcuts.set(keys::Action::Agent, None);
    }

    pub fn key(&self, event: KeyEvent) {
        let at = Instant::now();
        if let Some(h) = self.handle().as_ref() {
            h.key(event, at);
        }
    }

    pub fn escape(&self) {
        if let Some(h) = self.handle().as_ref() {
            h.escape();
        }
    }

    /// Acts on what was said so far, as a tap on the key does.
    pub fn send(&self) {
        if let Some(h) = self.handle().as_ref() {
            h.send();
        }
    }

    /// Forgets what is being said, and only that.
    pub fn discard(&self) {
        if let Some(h) = self.handle().as_ref() {
            h.discard();
        }
    }

    /// Answers its yes/no question.
    pub fn answer(&self, yes: bool) {
        if let Some(h) = self.handle().as_ref() {
            h.answer(yes);
        }
    }

    /// Goes on with what was stopped last.
    pub fn carry_on(&self) {
        if let Some(h) = self.handle().as_ref() {
            h.carry_on();
        }
    }

    /// Starts listening for a request, as if the key were tapped. False when the agent is off.
    pub fn listen(&self) -> bool {
        match self.handle().as_ref() {
            Some(h) => {
                h.listen();
                true
            }
            None => false,
        }
    }
}

enum Source {
    Mic(MicRecorder),
    Wake(wake::Capture),
    /// The user talking over whisp: their first words, then the microphone from there on.
    CutIn(cutin::CutIn),
}

impl Source {
    fn buffer(&self) -> SharedBuffer {
        match self {
            Source::Mic(r) => r.buffer.clone(),
            Source::CutIn(c) => c.rec.buffer.clone(),
            Source::Wake(c) => c.buffer(),
        }
    }

    /// Where in the buffer listening starts.
    fn start(&self) -> usize {
        match self {
            Source::CutIn(c) => c.from,
            _ => 0,
        }
    }

    /// Whose voice it is, as far as that is known already.
    fn voice(&self) -> Is {
        match self {
            Source::CutIn(c) => c.voice,
            _ => Is::Unsure,
        }
    }

    /// The same open microphone, but only what it heard from just before `at` on.
    fn since(self, at: Instant) -> Source {
        match self {
            Source::Mic(rec) => {
                let from = heard_from(rec.buffer.len(), rec.buffer.rate, at.elapsed());
                Source::CutIn(cutin::CutIn { rec, lead: Vec::new(), from, voice: Is::Unsure, words: None })
            }
            other => other,
        }
    }

    /// What was said before that (16 kHz): the name, or words over whisp's voice.
    fn lead(&self) -> &[f32] {
        match self {
            Source::CutIn(c) => &c.lead,
            Source::Wake(c) => &c.name,
            Source::Mic(_) => &[],
        }
    }

    /// Closes the microphone. What it heard since `start` (16 kHz).
    fn finish(self) -> Vec<f32> {
        match self {
            Source::Mic(r) => r.finish(),
            Source::Wake(c) => c.finish(),
            Source::CutIn(c) => c.rec.take_from(c.from),
        }
    }
}

/// People often start to speak a moment before the key is down.
const BEFORE_PRESS: Duration = Duration::from_millis(500);

/// Where in an open microphone's sound a request starts whose key went down `ago`.
fn heard_from(len: usize, rate: u32, ago: Duration) -> usize {
    len.saturating_sub(((ago + BEFORE_PRESS).as_secs_f32() * rate as f32) as usize)
}

/// How a recording started, which decides how it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The key: held (ends on release) or tapped (ends on a pause or the next press).
    Key,
    /// The wake word: ends on a pause.
    Wake,
    /// Listening for a reply after an answer: ends on a pause, or quietly when nothing is said.
    FollowUp,
    /// Started from whisp's window: ends on a pause.
    App,
    /// The user talked over whisp: ends on a pause.
    CutIn,
    /// Only its name was said: the request comes next. Ends like a follow-up.
    Called,
    /// "Wait", or a lone "no": what they mean comes next. Ends like a follow-up.
    More,
}

impl Kind {
    /// whisp opened the microphone by itself, for a few seconds.
    fn by_itself(self) -> bool {
        matches!(self, Kind::FollowUp | Kind::Called | Kind::More)
    }

    /// Somebody asked whisp to listen: from here on the request is theirs.
    fn asks(self) -> bool {
        matches!(self, Kind::Key | Kind::App | Kind::Wake)
    }

    fn opened(self) -> Opened {
        match self {
            Kind::Key | Kind::App => Opened::Key,
            Kind::Wake => Opened::Wake,
            Kind::CutIn => Opened::CutIn,
            Kind::FollowUp | Kind::Called | Kind::More => Opened::FollowUp,
        }
    }

    fn source(self) -> &'static str {
        match self {
            Kind::Key => "key",
            Kind::Wake | Kind::Called => "wake word",
            Kind::FollowUp | Kind::More => "follow-up",
            Kind::App => "whisp window",
            Kind::CutIn => "talked over whisp",
        }
    }
}

/// Where the user is, call-wise, as the session last saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Call {
    #[default]
    None,
    /// In a call with the microphone on in it (or whisp can't tell: only Teams says).
    Open,
    /// In a Teams call, muted.
    Muted,
}

impl Call {
    /// What the brain is told about the call, for a request that came this way. A request
    /// started by the wake word while the meeting can hear the user may not be for whisp.
    fn note(self, kind: Kind) -> Option<&'static str> {
        match (self, kind) {
            (Call::None, _) => None,
            (Call::Open, Kind::Wake | Kind::FollowUp | Kind::CutIn | Kind::Called | Kind::More) => Some(
                "They are in a meeting and the meeting can hear their microphone, so this may have been said to the \
                 people in the meeting, not to you. Act only if it is clearly a request for you, or a short reply that \
                 continues what you just did or asked (a name, a correction, an answer); otherwise reply with nothing \
                 and do nothing. Your reply is shown on screen, not spoken: keep it very short.",
            ),
            _ => Some("They are in a meeting. Your reply is shown on screen, not spoken: keep it very short."),
        }
    }
}

/// When the user spoke to the agent, so a meeting recorded at the same time can leave those
/// words out of its notes.
static TO_AGENT: Mutex<Vec<(Instant, Instant)>> = Mutex::new(Vec::new());

fn note_spoken_to_agent(from: Instant, to: Instant) {
    let mut spans = TO_AGENT.lock().unwrap_or_else(|e| e.into_inner());
    spans.retain(|(_, end)| end.elapsed() < Duration::from_secs(30 * 60));
    spans.push((from, to));
}

/// Whether most of the speech between `from` and `to` was said to the agent.
pub fn spoken_to_agent(from: Instant, to: Instant) -> bool {
    let spans = TO_AGENT.lock().unwrap_or_else(|e| e.into_inner());
    mostly_within(&spans, from, to)
}

fn mostly_within(spans: &[(Instant, Instant)], from: Instant, to: Instant) -> bool {
    let len = to.saturating_duration_since(from);
    let covered: Duration = spans.iter().map(|(a, b)| (*b).min(to).saturating_duration_since((*a).max(from))).sum();
    if len.is_zero() {
        return spans.iter().any(|(a, b)| *a <= from && from <= *b);
    }
    covered * 2 >= len
}

struct Recording {
    id: u64,
    kind: Kind,
    /// When the user started speaking (for the wake word, a moment before it was heard).
    began: Instant,
    source: Source,
    _meter: MeterStop,
    /// Hands-free (the meter may end it).
    free: Arc<AtomicBool>,
    /// They have said something in it (the meter tells).
    spoke: Arc<AtomicBool>,
    hearing: Hearing,
    listen: Arc<Mutex<Listen>>,
}

/// Stops a recording's meter when the recording goes away.
struct MeterStop(Arc<AtomicBool>);

impl Drop for MeterStop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The request at work.
struct Working {
    id: u64,
    cancel: Arc<AtomicBool>,
    /// What was asked, for "carry on". None for news from a background task.
    asked: Option<(Kind, String)>,
    /// How often it was handed words that may have been for somebody else.
    doubts: u32,
    /// The rest is only shown: they said "be quiet".
    hushed: Arc<AtomicBool>,
    /// It may have been said to somebody else.
    doubt: bool,
}

/// What was stopped or pushed aside, for "carry on".
struct Stopped {
    at: Instant,
    /// What was asked, while its model was still at work. None: only talking was left.
    asked: Option<(Kind, String)>,
    /// What had been done for it.
    steps: Vec<String>,
    /// What it had not said yet.
    unsaid: Vec<String>,
    queue: Queue,
    /// Whose it was.
    by: Known,
    /// The card that offers it.
    card: u64,
    /// The task that was stopped before it, and never finished.
    under: Option<Box<Stopped>>,
}

/// Requests that wait their turn, and who asked for each.
type Queue = std::collections::VecDeque<(Kind, String, Option<Known>)>;

/// Holding still, voice and next step: they said "wait", or what may have been "stop".
struct Pausing {
    until: Instant,
    /// It was said with the key or the name, so what comes next is for whisp too.
    called: bool,
}

/// "Carry on" brings back what was stopped for this long.
const STOPPED_KEPT: Duration = Duration::from_secs(600);
/// How long the card offers to carry on.
const OFFERED: Duration = Duration::from_secs(10);
/// How long whisp holds still for the rest: after "wait", after a lone "no", after what may
/// have been "stop".
const WAIT: Duration = Duration::from_secs(10);
const AFTER_NO: Duration = Duration::from_secs(3);
const PERHAPS: Duration = Duration::from_secs(3);
/// A task is handed words that may have been for somebody else this often. After that only the
/// name, the key and "stop" reach it: a conversation next to it would send every step back.
const MAX_DOUBTS: u32 = 3;
/// Requests that may wait their turn.
const MAX_QUEUE: usize = 3;

/// What a request is made of.
enum Input {
    Heard(Request),
    Note(Note),
    /// The rest of an answer that was cut off.
    Rest(Vec<String>),
}

struct Request {
    kind: Kind,
    text: String,
    call: Option<&'static str>,
    /// What whisp was saying when they talked over it.
    over: Option<String>,
    /// It may have been said to somebody else: whose voice it was.
    doubt: Option<Is>,
    /// It goes on with this.
    resumes: Option<Box<Stopped>>,
    /// Who called whisp for it. None: whoever asked before goes on.
    by: Option<Known>,
    /// It is the whole of what was asked last: they had only paused.
    goes_on: bool,
}

impl Request {
    fn new(kind: Kind, text: String, call: Option<&'static str>) -> Self {
        Self { kind, text, call, over: None, doubt: None, resumes: None, by: None, goes_on: false }
    }
}

struct Session {
    cfg: Arc<Config>,
    stt: Arc<Transcriber>,
    core: Arc<Core>,
    speaker: Arc<Speaker>,
    quiet: Arc<AtomicBool>,
    /// The cancel flag the tools see; replaced for each request.
    cancel: Arc<AtomicBool>,
    tx: Sender<Event>,
    ids: AtomicU64,
    /// The request that counts now; an older one still winding down gives up.
    current: Arc<AtomicU64>,
    key: gesture::Key,
    recording: Option<Recording>,
    working: Option<Working>,
    waiting_notes: Vec<Note>,
    last_active: Instant,
    /// The conversation was already forgotten for being idle.
    fresh: bool,
    ticks: u64,
    /// Whether whisp is listening already (or in a call), so the wake word is ignored.
    busy: Arc<AtomicBool>,
    _wake: Option<wake::Listener>,
    /// Requests heard while another ran, in the order they came.
    queue: Queue,
    /// Ends the thread that listens for the user talking over whisp.
    cut_in_stop: Arc<AtomicBool>,
    call: Call,
    /// Recordings being transcribed.
    hearing: u32,
    /// How often the user stopped whisp: what was recorded before a stop is not acted on after it.
    stops: u64,
    /// What whisp was saying when the user took the floor, until it is clear what they want.
    cut_off: Option<String>,
    /// The last answer ended in a question, so a short reply may come.
    asked: Arc<AtomicBool>,
    others: Arc<Others>,
    pausing: Option<Pausing>,
    stopped: Option<Stopped>,
    /// The request before this, while its microphone is still open.
    goes_on: Option<goes_on::GoingOn>,
    /// What is worked on while it is still being said.
    early: Option<early::Early>,
    /// Whose request it is, and whether a word may come unasked: what its listeners go by.
    around: Arc<Around>,
}

/// The user's voice as learnt over days, when they asked whisp to go by it.
fn prints(cfg: &Config) -> Vec<Print> {
    if cfg.dictation.only_my_voice { crate::myvoice::known().prints } else { Vec::new() }
}

/// What a request started this way may teach of the user's voice.
fn teaches(cfg: &Config, how: samples::How, mic: Option<&str>) -> Option<(samples::How, String)> {
    cfg.dictation.only_my_voice.then(|| (how, crate::audio::input_name(mic).unwrap_or_default()))
}

/// Starts the voice agent on its own threads.
pub fn start(cfg: Arc<Config>, stt: Arc<Transcriber>, rt: &'static Runtime) -> Result<Handle> {
    let (tx, rx) = mpsc::channel::<Event>();
    let (notes_tx, notes_rx) = mpsc::channel::<Note>();
    let speaker = Arc::new(Speaker::for_agent(&cfg.agent));
    let quiet = Arc::new(AtomicBool::new(false));
    // One flag for the life of the session: each request clears it as it starts.
    let cancel = Arc::new(AtomicBool::new(false));
    let asking = Arc::new(AtomicBool::new(false));
    let others = Arc::new(Others::default());
    let around = Arc::new(Around::default());
    let front = Arc::new(VoiceFront {
        cfg: cfg.clone(),
        stt: stt.clone(),
        speaker: speaker.clone(),
        quiet: quiet.clone(),
        cancel: cancel.clone(),
        asking: asking.clone(),
        others: others.clone(),
        around: around.clone(),
    });
    let core = Core::new(cfg.clone(), front, notes_tx, cancel.clone(), rt)?;
    shell::warm();
    crate::mac_words::get(&cfg); // found by the time of the first request
    {
        let tx = tx.clone();
        std::thread::Builder::new().name("whisp-agent-notes".into()).spawn(move || {
            for n in notes_rx {
                if tx.send(Event::Note(n)).is_err() {
                    break;
                }
            }
        })?;
    }
    {
        let tx = tx.clone();
        std::thread::Builder::new().name("whisp-agent-tick".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            if tx.send(Event::Tick).is_err() {
                break;
            }
        })?;
    }
    let read = unasked(&cfg, &stt, &around);
    let aside = Aside { around: around.clone(), speaker: speaker.clone(), asking: asking.clone(), read: read.clone() };
    let busy = Arc::new(AtomicBool::new(false));
    let wake = if !cfg.agent.wake_word {
        None
    } else if wake::installed(&cfg.models.dir) {
        start_wake(&cfg, &stt, busy.clone(), aside, tx.clone())
    } else {
        // The first time: fetch the small model in the background, then start listening.
        let (cfg, stt, busy, tx) = (cfg.clone(), stt.clone(), busy.clone(), tx.clone());
        std::thread::Builder::new().name("whisp-wake-fetch".into()).spawn(move || {
            log::info!("agent: downloading the wake word's model");
            match rt.block_on(crate::models::fetch_quietly(&cfg.models, &wake::model_file())) {
                Ok(()) => {
                    if let Some(listener) = start_wake(&cfg, &stt, busy, aside, tx.clone()) {
                        let _ = tx.send(Event::WakeOn(listener));
                    }
                }
                Err(e) => log::warn!("wake word off: could not download its model: {e:#}"),
            }
        })?;
        None
    };
    std::thread::Builder::new().name("whisp-automation".into()).spawn(ask_automation_once)?;
    let cut_in_stop = Arc::new(AtomicBool::new(false));
    if cfg.agent.speak {
        let (speaker, mic, stop, tx) = (speaker.clone(), cfg.agent.wake_mic.clone(), cut_in_stop.clone(), tx.clone());
        let (around, asking) = (around.clone(), asking.clone());
        std::thread::Builder::new().name("whisp-agent-cut-in".into()).spawn(move || cutin::watch(&speaker, &mic, &around, &read, &asking, &stop, &tx))?;
    }
    // Rescan the apps in the background once a day, so new installs are known.
    {
        // Weak: once the agent is switched off this lets go of it.
        let core: Weak<Core> = Arc::downgrade(&core);
        std::thread::Builder::new().name("whisp-agent-apps".into()).spawn(move || {
            let home = dirs::home_dir().unwrap_or_default();
            let file = dir().join("app-map.json");
            loop {
                std::thread::sleep(Duration::from_secs(6 * 3_600));
                let Some(core) = core.upgrade() else { break };
                let map = appmap::AppMap::load_or_scan(&file, &home);
                *core.tools.apps.write().unwrap_or_else(|e| e.into_inner()) = map;
            }
        })?;
    }
    let mut session = Session {
        cfg,
        stt,
        core,
        speaker,
        quiet,
        cancel,
        tx: tx.clone(),
        ids: AtomicU64::new(0),
        current: Arc::new(AtomicU64::new(0)),
        key: Default::default(),
        recording: None,
        working: None,
        waiting_notes: Vec::new(),
        last_active: Instant::now(),
        fresh: true,
        ticks: 0,
        busy,
        _wake: wake,
        queue: std::collections::VecDeque::new(),
        cut_in_stop,
        call: Call::None,
        hearing: 0,
        stops: 0,
        cut_off: None,
        asked: Default::default(),
        others,
        pausing: None,
        stopped: None,
        goes_on: None,
        early: None,
        around,
    };
    std::thread::Builder::new().name("whisp-agent".into()).spawn(move || session.run(rx))?;
    Ok(Handle { tx })
}

/// Reads words nobody called whisp for, and keeps those that are for it (`meant.rs`). No names
/// are hinted at: in half a second of office sound Whisper would hear them everywhere.
fn unasked(cfg: &Arc<Config>, stt: &Arc<Transcriber>, around: &Arc<Around>) -> overhear::Reader {
    let (cfg, stt, around) = (cfg.clone(), stt.clone(), around.clone());
    Arc::new(move |said| {
        let started = Instant::now();
        let read = |hints: &[String]| {
            let opts = Options { language: &cfg.dictation.language, words: hints, i_use: false, vad: false };
            let pieces = stt.transcribe(&said.sound, &opts).map_err(|e| log::warn!("agent: could not read what was said: {e:#}")).ok()?;
            Some((without_noise(stt::join_text(&pieces).trim()), stt::mean_confidence(&pieces)))
        };
        let text = read_unasked(said, &cfg.agent.wake_words, &read)?;
        let counts = around.for_whisp(&text, said.voice, &cfg.agent.wake_words);
        log::info!("agent: overheard \"{text}\" ({:?}, {} ms){}", said.voice, started.elapsed().as_millis(), if counts { "" } else { ", not for whisp" }, text = crate::logfile::private(&text));
        counts.then_some(text)
    })
}

/// A sound at most this long, with the quiet kept around it, may be a lone "ruk jao": those took
/// 0.5 to 0.9 s. Anything longer is read once.
const A_LONE_STOP_S: f32 = 2.0;

/// How sure Whisper must be of a stop it was given as a hint. 78 of 79 real ones came back at 0.56
/// or more; a colleague's "chhodo na" came back as "Ruko. Ruko." at 0.49 and 0.46.
const SURE_STOP: f32 = 0.55;

/// What was said. A short Hindi stop said over a colleague comes out as "My database." or "Just do
/// it." with English set. So a short sound that means nothing is read once more, with those stops
/// as hints, and only a stop is taken from that. Only in the voice of who asked: with such hints a
/// colleague's "haan, bhej do" can come out as "Ruko." too, and as sure as a real one.
fn read_unasked(said: &Said, names: &[String], read: &dyn Fn(&[String]) -> Option<(String, f32)>) -> Option<String> {
    let (text, _) = read(&[])?;
    let short = said.over && said.sound.len() as f32 <= A_LONE_STOP_S * crate::audio::WHISPER_RATE as f32;
    if !short || said.voice != Is::Them || !meant::is_other(&text) || wake::strip(&text, names).is_some() {
        return Some(text);
    }
    let hints: Vec<String> = meant::HINDI_STOPS.iter().map(|w| (*w).to_owned()).collect();
    let stop = read(&hints).filter(|(_, sure)| *sure >= SURE_STOP).and_then(|(again, _)| meant::hindi_stop(&again));
    if let Some(stop) = stop {
        log::info!("agent: \"{text}\" read again with stops as hints: \"{stop}\"", text = crate::logfile::private(&text), stop = crate::logfile::private(&stop));
    }
    Some(stop.map_or(text, str::to_owned))
}

/// What it takes to hear the user's "stop" while whisp works in silence.
#[derive(Clone)]
struct Aside {
    around: Arc<Around>,
    speaker: Arc<Speaker>,
    asking: Arc<AtomicBool>,
    read: overhear::Reader,
}

impl Aside {
    /// Listens on the wake word's microphone; words for whisp come as `Event::Overheard`.
    fn listener(self, tx: Sender<Event>) -> wake::Aside {
        let (said_tx, said_rx) = mpsc::channel::<Said>();
        let read = self.read;
        std::thread::spawn(move || {
            for said in said_rx {
                if let Some(text) = read(&said) {
                    if tx.send(Event::Overheard(text, said.voice)).is_err() {
                        break;
                    }
                }
            }
        });
        let (around, speaker, asking) = (self.around.clone(), self.speaker, self.asking);
        wake::Aside { on: Box::new(move || around.at_work.load(Ordering::Relaxed) && around.knows() && !speaker.speaking() && !asking.load(Ordering::Relaxed)), around: self.around, said: said_tx }
    }
}

fn start_wake(cfg: &Config, stt: &Arc<Transcriber>, busy: Arc<AtomicBool>, aside: Aside, tx: Sender<Event>) -> Option<wake::Listener> {
    let (heard_tx, heard_rx) = mpsc::channel();
    let ears = wake::Ears { checker: wake::checker(&cfg.models.dir, cfg.models.unload_after_minutes), bigger: stt.clone() };
    match wake::start(ears, &cfg.agent.wake_words, &cfg.agent.wake_mic, busy, Some(aside.listener(tx.clone())), heard_tx) {
        Ok(listener) => {
            std::thread::spawn(move || {
                for capture in heard_rx {
                    if tx.send(Event::Wake(capture)).is_err() {
                        break;
                    }
                }
            });
            log::info!("listening for \"{}\"", cfg.agent.wake_words.first().map(String::as_str).unwrap_or("wisp"));
            Some(listener)
        }
        Err(e) => {
            log::warn!("wake word off: {e:#}");
            None
        }
    }
}

impl Session {
    fn run(&mut self, rx: Receiver<Event>) {
        for event in rx {
            match event {
                Event::Key(k, at) => self.on_key(k, at),
                Event::Escape => self.on_escape(),
                Event::Send => self.send_now(None, self.key.down()),
                Event::Discard => self.discard(),
                Event::Answer(yes, at) => self.core.tools.question.click(yes, at),
                Event::CarryOn => {
                    if !self.carry_on(Kind::App, "") {
                        sorry("Nothing to carry on with");
                    }
                }
                Event::Wake(capture) => {
                    // whisp saying the word itself is not the user calling it.
                    let own_voice = self.speaker.speaking() && sounds_like_wake_word(&self.speaker.saying());
                    // After an answer it listens for the one who asked, and to no other voice. The name gets
                    // anybody in, and them too when whisp doesn't know them.
                    if !own_voice && self.recording.as_ref().is_some_and(|r| r.kind == Kind::FollowUp && !r.spoke.load(Ordering::Relaxed)) {
                        self.recording = None;
                    }
                    if self.recording.is_none() && !own_voice {
                        self.take_floor();
                        self.start_recording(Kind::Wake, Some(capture));
                    }
                }
                Event::CutIn(cut) => {
                    // (Held, it says nothing: that is them, going on with what they asked.)
                    if self.recording.is_none() && self.speaker.speaking() && !self.speaker.held(Hold::GoingOn) {
                        self.close_ear();
                        log::info!("agent: you started talking, so it stopped");
                        // Held, not stopped: words that aren't for it let it go on.
                        self.cut_off = Some(self.speaker.saying());
                        self.speaker.hold(Hold::Listening);
                        match cut.words {
                            // A lone "stop": all of it is known already.
                            Some(words) => self.on_heard(Words { kind: Kind::CutIn, text: Some(words), whose: cut.voice, stops: self.stops }),
                            None => self.start_from(Kind::CutIn, Source::CutIn(cut)),
                        }
                    }
                    self.speaker.release(Hold::Checking);
                }
                Event::Overheard(text, voice) => self.overheard(text, voice),
                Event::Heard(words) => {
                    self.hearing = self.hearing.saturating_sub(1);
                    // Stopped while it was being transcribed: they are done, whatever it said.
                    if words.stops == self.stops {
                        self.half_heard(words);
                    }
                }
                Event::SoFar(id, text, paused) => self.so_far(id, &text, paused),
                Event::GoesOn(id, news) => self.on_news(id, news),
                Event::Finished(id) | Event::Silent(id) if self.recording.as_ref().is_some_and(|r| r.id == id) => {
                    let Some(rec) = self.recording.take() else { continue };
                    // Theirs is all that is read, so what others said has to be asked for.
                    if rec.kind.by_itself() && rec.listen.lock().unwrap_or_else(|e| e.into_inner()).others() {
                        self.others.heard();
                    }
                    if let Event::Finished(_) = event {
                        self.finish(rec, Ended::Itself);
                    } else {
                        // Nothing more came after "wait".
                        if rec.kind == Kind::More {
                            self.end_pause();
                        }
                        self.go_on();
                        // They asked it to listen: say that it heard nothing. Its own few
                        // seconds after an answer end without a word.
                        if matches!(rec.kind, Kind::Key | Kind::App) {
                            sorry("No speech heard");
                        }
                    }
                }
                Event::Finished(_) | Event::Silent(_) => {}
                Event::Note(n) => {
                    self.waiting_notes.push(n);
                    self.pass_on_notes();
                }
                Event::Done(id, listen) => {
                    if self.working.as_ref().is_some_and(|w| w.id == id) {
                        self.working = None;
                        self.last_active = Instant::now();
                        if let Some((kind, text, by)) = self.queue.pop_front() {
                            self.begin(Input::Heard(Request { by, ..Request::new(kind, text, self.call.note(kind)) }));
                            self.half_waits();
                        } else if listen && self.hearing == 0 && self.cfg.agent.follow_up_seconds > 0.0 && self.recording.is_none() && !self.quiet.load(Ordering::Relaxed) && self.call == Call::None {
                            match self.goes_on.as_mut().filter(|on| on.sure) {
                                Some(on) => on.reply = true,
                                None => self.start_recording(Kind::FollowUp, None),
                            }
                        }
                        self.pass_on_notes();
                    }
                }
                Event::Tick => self.tick(),
                Event::Listen => match self.open() {
                    None => {
                        self.take_floor();
                        self.start_recording(Kind::App, None);
                    }
                    Some(gesture::Open { by_itself: true, spoke: false }) => self.take_over(Kind::App, Instant::now()),
                    Some(_) => {}
                },
                Event::Stop => {
                    self.shut_down();
                    return;
                }
                Event::WakeOn(listener) => self._wake = Some(listener),
            }
            self.settle_early();
            // The card shows the work for as long as there is any, and what comes after it.
            if self.working.is_none() && self.recording.is_none() && self.hearing == 0 {
                overlay::work(None);
            }
            overlay::next(pill::next(self.queue.iter().map(|(_, text, _)| text.as_str())));
            // Nobody is being listened to any more: the voice is free again, whatever happened.
            if self.recording.is_none() && self.hearing == 0 && self.speaker.held(Hold::Listening) {
                self.give_floor_back();
            }
            // The wake word stays on while whisp works and talks, and in calls. Only a recording turns it off,
            // and one that whisp opened after an answer not before the asker says something in it (`meter`).
            let busy = self.recording.as_ref().is_some_and(|r| r.kind != Kind::FollowUp || r.spoke.load(Ordering::Relaxed));
            self.busy.store(busy, Ordering::Relaxed);
            // In a call everything said is for the others there: only the name and the key count.
            let goes_on = self.goes_on.as_ref().is_some_and(|on| on.sure);
            self.around.at_work.store(self.working.is_some() && self.hearing == 0 && self.call == Call::None && !goes_on, Ordering::Relaxed);
        }
    }

    /// Words for whisp that nobody called it for, while it works in silence.
    fn overheard(&mut self, text: String, voice: Is) {
        // The work may have ended while they were read, or the user pressed the key.
        if self.working.is_none() || self.recording.is_some() || self.hearing > 0 || self.goes_on.as_ref().is_some_and(|on| on.sure) {
            return;
        }
        // A voice it can't tell may stop the work, no more: a change must be theirs.
        let now = Now { doing: Doing::Working, how: How::Unasked(voice), again: false, more: false };
        if voice == Is::Unsure && matches!(meant::meant(&text, now), Meant::Change { .. }) {
            log::info!("agent: \"{text}\" may be a change, but not surely yours", text = crate::logfile::private(&text));
            return;
        }
        log::info!("agent: \"{text}\" while it worked ({voice:?})", text = crate::logfile::private(&text));
        self.close_ear();
        self.on_heard(Words { kind: Kind::CutIn, text: Some(text), whose: voice, stops: self.stops });
    }

    /// The user is about to speak (the key, the wake word): whisp falls silent in the middle of
    /// what it was saying, and goes on with it when nothing comes of this.
    fn take_floor(&mut self) {
        if self.speaker.speaking() {
            self.cut_off = Some(self.speaker.saying());
        }
        self.speaker.hold(Hold::Listening);
    }

    /// Nobody has the floor any more: whisp goes on with what it was saying, if it was.
    fn give_floor_back(&mut self) {
        self.cut_off = None;
        self.speaker.release(Hold::Listening);
    }

    /// Nothing for whisp in what was said: it goes on as if nobody had spoken.
    fn go_on(&mut self) {
        if self.recording.is_none() {
            self.give_floor_back();
            self.pill_down(None);
        }
    }

    /// The microphone is closed: the work's card shows again, or `then` when there is none.
    fn pill_down(&self, then: Option<overlay::State>) {
        let other = then.is_none() && self.hearing > 0; // something else that was said is being read
        if self.working.is_some() || other || !overlay_on() {
            overlay::hide();
        } else {
            overlay::hand_over(then);
        }
    }

    /// Says something on the card in passing. The work and the voice go on.
    fn aside(&self, text: &str) {
        log::info!("agent: on the card: {text}", text = crate::logfile::private(&text));
        if self.working.is_none() {
            sorry(text);
        } else if overlay_on() {
            overlay::note(text);
        }
    }

    fn call_it(&self, then: &str) -> String {
        call_it(self._wake.is_some(), &self.cfg.agent.hotkey, then)
    }

    /// Switched off: stop listening, talking and working, and close Claude Code.
    fn shut_down(&mut self) {
        self.recording = None;
        self.close_ear();
        self.queue.clear();
        self.cut_in_stop.store(true, Ordering::Relaxed);
        self.speaker.stop();
        if let Some(w) = self.working.take() {
            w.cancel.store(true, Ordering::Relaxed);
        }
        self.drop_early();
        self.current.store(0, Ordering::SeqCst);
        self._wake = None;
        self.busy.store(false, Ordering::Relaxed);
        self.end_pause();
        self.core.tools.meanwhile.end();
        overlay::hand_over(None);
        overlay::next(String::new());
        let core = self.core.clone();
        std::thread::spawn(move || core.brain.lock().unwrap_or_else(|e| e.into_inner()).shutdown());
        log::info!("agent off");
    }

    fn next_id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// What is being recorded, as far as the key needs to know.
    fn open(&self) -> Option<gesture::Open> {
        self.recording.as_ref().map(|r| gesture::Open { by_itself: r.kind.by_itself(), spoke: r.spoke.load(Ordering::Relaxed) })
    }

    fn on_key(&mut self, k: KeyEvent, at: Instant) {
        // whisp asked something: the key is for the answer.
        if self.recording.is_none() && self.core.tools.question.key(k, at) {
            return;
        }
        match self.key.on(k, at, self.open()) {
            Do::Listen => {
                // Fall silent at once. The work goes on, and so does the voice when nothing is said.
                self.take_floor();
                self.start_recording(Kind::Key, None);
            }
            Do::TakeOver => self.take_over(Kind::Key, at),
            Do::Send => self.send_now(None, false),
            Do::SendHeld => self.send_now(None, true),
            Do::SendSince(at) => self.send_now(Some(at), true),
            Do::Drop => self.discard(),
            Do::Nothing => {}
        }
        if let Some(rec) = &self.recording {
            rec.free.store(!self.key.down(), Ordering::Relaxed);
        }
    }

    /// The microphone was open for a reply and the user asked whisp to listen: it is theirs
    /// from here on, without the few seconds' limit.
    fn take_over(&mut self, kind: Kind, at: Instant) {
        if let Some(rec) = self.recording.take() {
            let Recording { source, _meter, .. } = rec;
            drop(_meter);
            self.start_from(kind, source.since(at));
        }
    }

    /// Acts on the open recording now, or on what it heard `since` a moment. `held`: they let go of
    /// the key they had held.
    fn send_now(&mut self, since: Option<Instant>, held: bool) {
        let Some(mut rec) = self.recording.take() else { return };
        if rec.kind.by_itself() {
            // Sent by hand, so it was meant for whisp, whoever it sounds like.
            (rec.kind, rec.hearing.kind) = (Kind::Key, Kind::Key);
        }
        if let Some(at) = since {
            rec.source = rec.source.since(at);
            rec.began = at;
            rec.listen = self.listen(&rec.hearing, &rec.source, &rec._meter.0);
        }
        self.finish(rec, if held { Ended::Held } else { Ended::Sent });
    }

    /// Forgets what is being said, and nothing else: an answer or a task goes on. On the card of
    /// something stopped it is the way to say "leave it".
    fn discard(&mut self) {
        self.close_ear();
        if let Some(rec) = self.recording.take() {
            log::info!("agent: not sent");
            self.drop_early();
            if rec.kind == Kind::More {
                self.end_pause();
            }
            self.go_on();
        } else if let Some(stopped) = &self.stopped {
            overlay::take_down(stopped.card);
        }
    }

    fn on_escape(&mut self) {
        let anything = self.recording.is_some() || self.working.is_some() || self.hearing > 0 || self.speaker.speaking();
        if !anything {
            self.discard();
            return;
        }
        log::info!("agent stopped");
        self.recording = None;
        self.stop_work("");
    }

    /// Stops talking and working, and forgets what was waiting; "carry on" brings it all back.
    /// `said`: with which words.
    fn stop_work(&mut self, said: &str) {
        if self.working.is_some() {
            activity::log().add(activity::Kind::Failed, "Stopped by you", said, false);
        }
        let queue = std::mem::take(&mut self.queue);
        let kept = self.remember();
        if let Some(s) = self.stopped.as_mut().filter(|_| kept) {
            s.queue = queue;
        }
        self.stops += 1;
        self.close_ear();
        self.drop_early();
        // Nobody's turn any more: a request still waiting for the brain sees it and never starts.
        self.current.store(0, Ordering::SeqCst);
        if let Some(w) = &self.working {
            w.cancel.store(true, Ordering::Relaxed);
        }
        self.core.tools.meanwhile.end();
        self.speaker.stop();
        self.end_pause();
        self.give_floor_back();
        overlay::hand_over(None);
        let how = self.call_it("carry on");
        if let Some(s) = self.stopped.as_mut().filter(|_| kept && overlay_on()) {
            let what = s.asked.as_ref().map_or_else(|| s.unsaid.join(" "), |(_, asked)| asked.clone());
            s.card = overlay::flash(pill::stopped(&what, &format!("To pick it up again, {how}")), OFFERED);
        }
    }

    /// Keeps what is going on now, for "carry on". False when nothing is.
    fn remember(&mut self) -> bool {
        let at_work = self.core.tools.meanwhile.is_open();
        let asked = self.working.as_ref().filter(|_| at_work).and_then(|w| w.asked.clone());
        let unsaid = self.speaker.left();
        if asked.is_none() && unsaid.is_empty() {
            return false;
        }
        // A task that was stopped before this one waits under it: a colleague's "stop and open
        // Chess", and then their "stop", must not lose what the asker had begun.
        let before = self.stopped.take().and_then(|s| if s.asked.is_some() { Some(Box::new(s)) } else { s.under });
        let under = before.filter(|s| s.at.elapsed() < STOPPED_KEPT);
        self.stopped = Some(Stopped { at: Instant::now(), asked, steps: self.core.tools.meanwhile.steps(), unsaid, queue: Default::default(), by: self.around.whose(), card: 0, under });
        true
    }

    /// Goes on with what was stopped last; said again, with the task stopped before it. False when
    /// there is nothing to go on with.
    fn carry_on(&mut self, kind: Kind, text: &str) -> bool {
        let Some(mut stopped) = self.stopped.take().filter(|s| s.at.elapsed() < STOPPED_KEPT) else { return false };
        overlay::take_down(stopped.card);
        self.stopped = stopped.under.take().map(|under| *under);
        self.queue.append(&mut stopped.queue);
        // Whoever says it, or presses the button: it is the asker's as before.
        let whose = std::mem::take(&mut stopped.by);
        if stopped.asked.is_some() {
            let mut request = Request::new(kind, text.to_owned(), self.call.note(kind));
            request.resumes = Some(Box::new(stopped));
            self.begin(Input::Heard(request));
        } else {
            self.begin(Input::Rest(stopped.unsaid));
        }
        self.around.belongs_to(whose);
        true
    }

    /// Holds still for a moment, voice and next step.
    fn pause(&mut self, how_long: Duration, called: bool) {
        self.pausing = Some(Pausing { until: Instant::now() + how_long, called });
        self.speaker.hold(Hold::Waiting);
        self.core.tools.meanwhile.wait();
    }

    fn end_pause(&mut self) {
        self.pausing = None;
        self.core.tools.meanwhile.let_go();
        self.speaker.release(Hold::Waiting);
    }

    /// Listens for the rest of what they were saying. Not in a call, where nothing listens unasked.
    fn listen_for_more(&mut self) {
        if self.recording.is_none() && self.call == Call::None {
            if self.speaker.speaking() {
                self.speaker.hold(Hold::Listening);
            }
            self.start_recording(Kind::More, None);
        }
    }

    /// What whisp is doing as words of this kind come in.
    fn doing(&self, kind: Kind) -> Doing {
        if self.working.is_some() && self.core.tools.meanwhile.is_open() {
            Doing::Working
        } else if self.working.is_some() || self.speaker.speaking() {
            Doing::Answering
        } else {
            match kind {
                Kind::FollowUp => Doing::After { asked: self.asked.load(Ordering::Relaxed) },
                // It was done before they had finished: they were still asked to go on.
                Kind::More => Doing::After { asked: true },
                _ => Doing::Idle,
            }
        }
    }

    /// What a recording said, once transcribed. What the words may do is decided in `meant.rs`;
    /// here it is done.
    fn on_heard(&mut self, words: Words) {
        let Words { kind, text, whose, .. } = words;
        // Taken here, whatever comes of the words: it goes with the request they are, or is forgotten.
        let by = self.around.who_asked().filter(|_| kind.asks() || kind == Kind::Called);
        let Some(text) = text else {
            self.go_on();
            return;
        };
        let mut text = text.trim().to_owned();
        let pause_called = self.pausing.as_ref().is_some_and(|p| p.called);
        // The rest of what they called it to wait for, as far as whisp can tell: the next desk goes on
        // talking too.
        let mut guessed = kind == Kind::More && pause_called && whose == Is::Unsure;
        let mut how = match kind {
            Kind::Key | Kind::App => How::Key,
            Kind::Wake | Kind::Called => How::Name,
            Kind::More if pause_called && whose != Is::Another => How::Name,
            Kind::More | Kind::FollowUp | Kind::CutIn => How::Unasked(whose),
        };
        if kind == Kind::CutIn && self.cut_off.as_ref().is_some_and(|saying| echoes(&text, saying)) {
            log::info!("agent: that was whisp itself (\"{text}\"), so it goes on talking", text = crate::logfile::private(&text));
            self.go_on();
            return;
        }
        if !how.called() {
            // The name is as good here as anywhere: "wisp, stop". Over whisp's voice words that
            // only come close to it ("whisper") are left out too, and prove nothing.
            let names = &self.cfg.agent.wake_words;
            let called = wake::is_called(&text, names);
            if let Some(rest) = wake::strip(&text, names).filter(|_| called || kind == Kind::CutIn) {
                text = rest.trim().to_owned();
            }
            if called {
                (how, guessed) = (How::Name, false);
            }
        }
        if text.is_empty() {
            if whose == Is::Another {
                self.others.heard();
            }
            if how == How::Name && !matches!(kind, Kind::Called | Kind::More) && self.recording.is_none() {
                // Just the name: listen for the request.
                if self.cfg.dictation.sounds {
                    platform::play_sound("Tink");
                }
                self.take_floor();
                self.around.still_asks(by);
                self.start_recording(Kind::Called, None);
            } else {
                self.go_on();
                if self.recording.is_none() && how == How::Key {
                    sorry("No speech heard");
                }
            }
            return;
        }
        let doing = self.doing(kind);
        let again = self.around.again(&text);
        let mut meant = meant::meant(&text, Now { doing, how, again, more: kind == Kind::More });
        if guessed && matches!(meant, Meant::Change { .. } | Meant::Instead) {
            // The task hears of it, with the doubt. Only the asker throws it away for something else.
            meant = Meant::Change { sure: false };
        }
        log::info!("agent: \"{text}\" ({how:?}) while {doing:?}: {meant:?}", text = crate::logfile::private(&text));
        let ends_it = matches!(meant, Meant::Stop | Meant::Instead | Meant::Quiet { .. });
        let answers_as = if guessed { How::Unasked(whose) } else { how };
        if how.called() && !ends_it && self.answers(&text, answers_as) {
            self.go_on();
            return;
        }
        match meant {
            Meant::Nothing => {
                self.around.doubt(&text);
                self.nothing_meant(kind);
            }
            Meant::NeedsName => {
                self.nothing_meant(kind);
                let how = self.call_it("");
                self.aside(&format!("For me? Then {how} first"));
            }
            Meant::Perhaps => {
                self.around.doubt(&text);
                self.pause(PERHAPS, false);
                self.go_on();
                self.aside(&format!("Heard \"{text}\". Say it again to stop, or press Esc"));
            }
            Meant::Quiet { all } => {
                if let Some(w) = self.working.as_ref().filter(|_| all) {
                    w.hushed.store(true, Ordering::Relaxed);
                }
                self.speaker.stop();
                self.end_pause();
                self.go_on();
            }
            Meant::Stop => self.stop_work(&text),
            Meant::Instead => self.ask(kind, text, None, by),
            Meant::Wait | Meant::No => {
                let how_long = if meant == Meant::Wait { WAIT } else { AFTER_NO };
                self.pause(how_long, how.called());
                self.go_on();
                self.aside("Waiting for the rest");
                self.listen_for_more();
            }
            Meant::Change { sure } => {
                if sure {
                    crate::stats::note(crate::stats::Noted::AgentCorrected);
                }
                self.change(kind, text, sure, whose, by);
            }
            Meant::GoOn if self.pausing.is_some() => {
                self.end_pause();
                self.go_on();
            }
            Meant::GoOn if doing != Doing::Working && self.carry_on(kind, &text) => {}
            Meant::GoOn if how.called() && doing != Doing::Working => self.ask(kind, text, None, by),
            Meant::GoOn => self.go_on(),
            // New work never pushes the work under way aside: it waits its turn.
            Meant::Request { .. } if doing == Doing::Working => {
                self.go_on();
                if self.queue.len() >= MAX_QUEUE {
                    self.aside(&format!("{MAX_QUEUE} things are waiting already. Not taken: {text}"));
                } else {
                    self.queue.push_back((kind, text, by)); // its card says so
                }
            }
            Meant::Request { sure } => self.ask(kind, text, (!sure).then_some(whose), by),
        }
    }

    /// Whether these words, said with the key or the name or after it, were the yes or no whisp waits for.
    fn answers(&mut self, text: &str, how: How) -> bool {
        let question = &self.core.tools.question;
        if let Some((what, yes)) = question.just_answered() {
            // The recording for the answer heard the same words, and they did their work.
            if meant::answer(text, how, false, &what) == Reply::given(yes).answer {
                return true;
            }
        }
        let Some(what) = question.waits() else { return false };
        let answer = meant::answer(text, how, false, &what);
        if !how.called() && !settles(answer, None, self.others.talk(), self.around.knows()) {
            return false;
        }
        // "No, make it Thursday": the task hears the rest too.
        if answer == Answer::No && text.split_whitespace().count() > 2 {
            self.core.tools.policy.seen.heard(text);
            self.core.tools.meanwhile.add(text, true);
        }
        if answer != Answer::Unclear {
            question.answer(answer == Answer::Yes);
        }
        answer != Answer::Unclear
    }

    /// Words for somebody else.
    fn nothing_meant(&mut self, kind: Kind) {
        self.others.heard();
        self.go_on();
        // Somebody talked while whisp waits for the user to go on.
        if kind == Kind::More && self.pausing.as_ref().is_some_and(|p| p.until > Instant::now() + Duration::from_secs(1)) {
            self.listen_for_more();
        }
    }

    /// Starts on what was asked. `doubt`: it may have been said to somebody else, in this voice.
    /// `by`: who called whisp for it.
    fn ask(&mut self, kind: Kind, text: String, doubt: Option<Is>, by: Option<Known>) {
        let mut request = Request::new(kind, text, self.call.note(kind));
        request.by = by;
        request.over = self.cut_off.take();
        request.doubt = doubt;
        self.begin(Input::Heard(request));
    }

    /// "No, the other file": the running task hears it with its next step. It is never lost: a
    /// task that has just finished makes it a request of its own.
    fn change(&mut self, kind: Kind, text: String, sure: bool, whose: Is, by: Option<Known>) {
        let Some(w) = self.working.as_mut() else { return };
        // (What follows a "Hey Wisp, wait" is most likely theirs, and is never too much.)
        if !sure && kind != Kind::More {
            if w.doubts >= MAX_DOUBTS {
                log::info!("agent: this task was handed enough that may not be for it");
                // Said on the card once a task: it may be the asker, who isn't heard any more.
                let first = w.doubts == MAX_DOUBTS;
                w.doubts = MAX_DOUBTS + 1;
                self.nothing_meant(kind);
                if first {
                    let how = self.call_it("");
                    self.aside(&format!("For me? Then {how} first"));
                }
                return;
            }
            w.doubts += 1;
        }
        let meanwhile = &self.core.tools.meanwhile;
        let told = if sure || kind != Kind::More { meanwhile.add(&text, sure) } else { meanwhile.add_rest(&text) };
        if !told {
            self.ask(kind, text, (!sure).then_some(whose), by);
            return;
        }
        activity::log().add(activity::Kind::Step, &format!("Heard \"{text}\""), "handed to the task with its next step", false);
        if sure {
            self.core.tools.policy.seen.heard(&text);
            // What it was saying is about the way it was going.
            self.speaker.stop();
        }
        self.end_pause();
        self.go_on();
        self.aside(&format!("Heard \"{text}\""));
    }

    fn start_recording(&mut self, kind: Kind, capture: Option<wake::Capture>) {
        self.close_ear();
        if cfg!(test) {
            return; // no microphone there
        }
        let source = match capture {
            Some(c) => Source::Wake(c),
            // Listening starts (and Tink plays) once the microphone really hears.
            None => match MicRecorder::start_ready() {
                Ok(r) => Source::Mic(r),
                Err(e) => {
                    log::error!("microphone: {e:#}");
                    if kind != Kind::FollowUp {
                        sorry("Could not open the microphone");
                    }
                    return;
                }
            },
        };
        self.start_from(kind, source);
    }

    /// The room as it was before a request that starts now. The wake word's microphone knows, if
    /// they talk into the same one and whisp's own voice isn't in it.
    fn look_around(&self, kind: Kind, source: &Source) {
        let same = || audio::input_name(None) == audio::input_name(Some(&self.cfg.agent.wake_mic));
        let room = match source {
            Source::Wake(c) => c.before.clone(),
            _ if !kind.asks() || self.speaker.speaking() => return,
            _ => {
                let room = self._wake.as_ref().filter(|_| same()).map(wake::Listener::room).unwrap_or_default();
                let Some(room) = without_its_voice(room, self.speaker.silent_for()) else { return };
                room
            }
        };
        *self.around.room.lock().unwrap_or_else(|e| e.into_inner()) = room;
    }

    /// Follows a recording: what is read at each pause, and when it is over.
    fn listen(&self, hearing: &Hearing, source: &Source, over: &Arc<AtomicBool>) -> Arc<Mutex<Listen>> {
        let kind = hearing.kind;
        let begin = Begin {
            from: source.start(),
            lead: source.lead().to_vec(),
            patience_s: match kind {
                Kind::FollowUp => Some(self.cfg.agent.follow_up_seconds),
                // Whoever wants no follow-ups may still stop to think after its name.
                Kind::Called => Some(self.cfg.agent.follow_up_seconds).filter(|secs| *secs > 0.0),
                Kind::More => self.pausing.as_ref().map(|p| p.until.saturating_duration_since(Instant::now()).as_secs_f32()),
                _ => None,
            },
            ..begin(hearing, &source.buffer())
        };
        // "Open Chrome and…": Chrome is opened while the rest is still being said. Not in a call,
        // not while a task runs (it has the screen), not for words said over an answer, which may
        // be a correction, and not in a voice that nobody called whisp with and it doesn't know.
        // Nor once the recording is `over`: they may have thrown it away while it was read.
        let early = self.cfg.agent.instant && self.call == Call::None && self.working.is_none() && !matches!(kind, Kind::CutIn | Kind::More);
        let (core, me, over, opened) = (self.core.clone(), hearing.clone(), over.clone(), Mutex::new(None::<String>));
        let read = move |sound: &[f32]| {
            let whose = me.whose(sound);
            let text = me.words(sound, whose);
            log::info!("agent: read at a pause: \"{text}\"", text = crate::logfile::private(&text));
            let first = me.request(&text).and_then(|request| instant::opens_first(&request)).filter(|_| early && whose == Is::Them && !over.load(Ordering::Relaxed));
            let mut opened = opened.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(app) = first.filter(|app| opened.as_deref() != Some(app)) {
                if let Some(done) = instant::open_app(&app, &core.tools) {
                    log::info!("agent: {} while you were still speaking", crate::logfile::private(&done.what));
                    core.did.lock().unwrap_or_else(|e| e.into_inner()).push(format!("{} while they were still speaking", done.what));
                    *opened = Some(app);
                }
            }
            text
        };
        let me = hearing.clone();
        Arc::new(Mutex::new(Listen::new(begin, Arc::new(read), Box::new(move |text| me.request(text)))))
    }

    fn start_from(&mut self, kind: Kind, source: Source) {
        self.last_active = Instant::now();
        screen_names::look(self.cfg.agent.screen_names, &self.core.tools.policy);
        // The key may turn out to be another shortcut's: the meter chimes once it isn't.
        if kind == Kind::App && self.cfg.dictation.sounds {
            platform::play_sound("Tink");
        }
        self.look_around(kind, &source);
        let id = self.next_id();
        let meter_stop = Arc::new(AtomicBool::new(false));
        let free = Arc::new(AtomicBool::new(kind != Kind::Key));
        let spoke = Arc::new(AtomicBool::new(false));
        let hearing = Hearing { cfg: self.cfg.clone(), stt: self.stt.clone(), around: self.around.clone(), kind, voice: source.voice(), answer: false };
        let listen = self.listen(&hearing, &source, &meter_stop);
        {
            let (mic, listen, stop, free, tx) = (source.buffer(), listen.clone(), meter_stop.clone(), free.clone(), self.tx.clone());
            let (spoke, busy) = (spoke.clone(), self.busy.clone());
            let pressed = self.key.pressed().filter(|_| kind == Kind::Key);
            let chime = self.cfg.dictation.sounds && (kind == Kind::Wake || pressed.is_some());
            std::thread::Builder::new().name("whisp-agent-meter".into()).spawn(move || meter(id, &listen, &mic, &stop, &free, (&spoke, &busy), pressed, chime, &tx)).ok();
        }
        // Get the brain and the speech model ready while the user speaks.
        {
            let (core, stt) = (self.core.clone(), self.stt.clone());
            std::thread::spawn(move || {
                if let Ok(mut b) = core.brain.try_lock() {
                    b.prepare();
                }
                let _ = stt.warm();
            });
        }
        let began = if kind == Kind::Wake { Instant::now().checked_sub(Duration::from_millis(1_200)).unwrap_or_else(Instant::now) } else { Instant::now() };
        self.recording = Some(Recording { id, kind, began, source, _meter: MeterStop(meter_stop), free, spoke, hearing, listen });
    }

    /// Ends a recording and has it read, unless that was done at the last pause.
    fn finish(&mut self, rec: Recording, ended: Ended) {
        let Recording { id, kind, source, _meter, began, hearing, listen, .. } = rec;
        drop(_meter);
        note_spoken_to_agent(began, Instant::now());
        log::info!("agent: listened for {:.1} s", began.elapsed().as_secs_f32());
        if matches!(kind, Kind::Key | Kind::App) && self.cfg.dictation.sounds {
            platform::play_sound("Pop");
        }
        let (all, ear) = if ended == Ended::Itself && self.may_go_on(kind, &source) {
            let (all, mic) = source.go_on();
            (all, Some(self.listen_on((id, kind), mic, &hearing, &listen)))
        } else {
            (source.finish(), None)
        };
        // Read on its own thread, so whisp keeps listening (and working) meanwhile.
        self.pill_down(Some(pill::reading()));
        let (tx, stops) = (self.tx.clone(), self.stops);
        let thread = std::thread::Builder::new()
            .name("whisp-agent-hear".into())
            .spawn(move || {
                let started = Instant::now();
                // Whatever goes wrong in here, the session hears that this is over.
                let mut tell = Tell(tx, Some(Words { kind, text: Some(String::new()), whose: Is::Unsure, stops }));
                let mut listen = listen.lock().unwrap_or_else(|e| e.into_inner());
                if !hearing.cfg.logs.words {
                    forget_heard(&heard_dir());
                } else if let Some(file) = keep_heard(&heard_dir(), &[listen.lead(), &all].concat(), chrono::Local::now()) {
                    log::info!("agent recording kept: {}", file.display());
                }
                let (sound, read) = listen.end(&all, ended);
                let whose = hearing.whose(&sound);
                let text = read.unwrap_or_else(|| hearing.words(&sound, whose));
                log::info!("agent heard ({:.1} s of it, {whose:?}, {} ms): {text}", sound.len() as f32 / audio::WHISPER_RATE as f32, started.elapsed().as_millis(), text = crate::logfile::private(&text));
                let (around, cfg) = (&hearing.around, &hearing.cfg);
                if kind.asks() {
                    let (how, mic) = match (kind, ended) {
                        (Kind::Wake, _) => (samples::How::Called, Some(cfg.agent.wake_mic.as_str())),
                        (_, Ended::Held) => (samples::How::Held, None),
                        _ => (samples::How::Tapped, None),
                    };
                    // (A request without the name in it may be a colleague's: nothing is learnt from that.)
                    let theirs = listen.has_sample() && hearing.request(&text).is_some();
                    around.asks(listen.owner(), &sound, teaches(cfg, how, mic).filter(|_| theirs));
                } else if kind == Kind::Called {
                    around.goes_on(listen.owner());
                }
                let text = hearing.whole_request(&text, listen.crowded());
                if ear.is_some() {
                    listen.go_on(text.as_deref().unwrap_or_default());
                }
                drop(listen);
                #[cfg(test)]
                let ear = ear.and_then(goes_on::tests::keep);
                tell.1 = Some(Words { kind, text, whose, stops });
                drop(tell);
                if let Some(ear) = ear {
                    ear.run();
                }
            });
        if thread.is_ok() {
            self.hearing += 1;
        }
    }

    /// Starts a request on a worker thread. What was going on is put aside for "carry on"; only
    /// "stop and …" does that to a task whose model is still at work.
    fn begin(&mut self, input: Input) {
        self.end_pause();
        // It may be at it already, since before they had finished.
        let Some(mut input) = self.take_up_early(input) else { return };
        let goes_on = matches!(&input, Input::Heard(request) if request.goes_on);
        let (doubt, asked, steps) = match &input {
            Input::Heard(Request { kind, text, doubt, resumes, .. }) => match resumes {
                Some(stopped) => (*doubt, stopped.asked.clone(), stopped.steps.clone()),
                None => (*doubt, Some((*kind, text.clone())), Vec::new()),
            },
            Input::Note(_) | Input::Rest(_) => (None, None, Vec::new()),
        };
        // It may have been for somebody else: the answer it was said over isn't dropped before
        // something comes of it. It waits meanwhile when it was the user's voice.
        let mut doubts = 0;
        if doubt.is_some() && self.speaker.speaking() {
            doubts = self.working.as_ref().map_or(0, |w| w.doubts) + 1;
            if doubts > MAX_DOUBTS {
                self.go_on();
                return;
            }
            if doubt == Some(Is::Them) {
                self.speaker.hold(Hold::Waiting);
            }
        } else {
            // (Half a request is nothing to carry on with.)
            if !goes_on {
                self.remember();
            }
            self.speaker.stop();
        }
        self.around.taken_up(if let Input::Heard(request) = &mut input { request.by.take() } else { None });
        self.last_active = Instant::now();
        self.fresh = false;
        let id = self.next_id();
        // Before the old one's cancel: it must find itself replaced, not stopped.
        self.current.store(id, Ordering::SeqCst);
        if let Some(w) = self.working.take() {
            w.cancel.store(true, Ordering::Relaxed);
        }
        self.core.tools.meanwhile.open(id, steps);
        self.cut_off = None;
        self.speaker.release(Hold::Listening);
        // The tools share one cancel flag; the new request clears it once the old one has let
        // go of the brain (it stops within moments).
        let work = self.worker(id);
        self.working = Some(Working { id, cancel: work.cancel.clone(), asked, doubts, hushed: work.hushed.clone(), doubt: doubt.is_some() });
        std::thread::Builder::new().name("whisp-agent-turn".into()).spawn(move || work.run(|w| w.handle(input))).ok();
    }

    fn worker(&self, id: u64) -> Worker {
        Worker {
            cfg: self.cfg.clone(),
            core: self.core.clone(),
            speaker: self.speaker.clone(),
            quiet: self.quiet.clone(),
            hushed: Arc::new(AtomicBool::new(false)),
            cancel: self.cancel.clone(),
            tx: self.tx.clone(),
            current: self.current.clone(),
            asked: self.asked.clone(),
            id,
        }
    }

    /// Tells the user about background tasks once nothing else is going on.
    fn pass_on_notes(&mut self) {
        if self.waiting_notes.is_empty() || self.recording.is_some() || self.working.is_some() || self.early.is_some() {
            return;
        }
        let notes = std::mem::take(&mut self.waiting_notes);
        let joined = Note {
            answer: notes.iter().any(|n| n.answer),
            task: notes.iter().map(|n| n.task.as_str()).collect::<Vec<_>>().join(", "),
            text: notes.into_iter().map(|n| format!("{}: {}", n.task, n.text)).collect::<Vec<_>>().join("\n"),
        };
        self.begin(Input::Note(joined));
    }

    fn tick(&mut self) {
        self.ticks += 1;
        // They are done waiting for the rest of a sentence that never came.
        let listening = self.recording.is_some() || self.hearing > 0;
        if !listening && self.pausing.as_ref().is_some_and(|p| p.until <= Instant::now()) {
            self.end_pause();
            self.go_on();
        }
        // "Wait", and somebody talks on and on: the task and the voice have waited long enough for the rest.
        if self.recording.as_ref().is_some_and(|r| r.kind == Kind::More && r.began.elapsed() > meanwhile::LONGEST_WAIT) {
            if let Some(rec) = self.recording.take() {
                self.finish(rec, Ended::Sent);
            }
        }
        let idle = self.recording.is_none() && self.working.is_none() && !self.speaker.speaking();
        if self.ticks % 3 == 0 {
            let state = platform::call_state(&self.cfg.meeting.apps).unwrap_or_default();
            let call = state.on_call();
            let now = match call {
                None => Call::None,
                // Teams says whether you are muted; other apps are taken as listening.
                Some(app) if app.is_teams() => {
                    let me = platform::teams_tiles().and_then(|tiles| tiles.iter().filter_map(|t| crate::roster::parse_tile(t)).find(|p| p.me));
                    if me.is_some_and(|p| p.muted) {
                        Call::Muted
                    } else {
                        Call::Open
                    }
                }
                Some(_) => Call::Open,
            };
            if now != self.call {
                log::info!(
                    "agent: {}",
                    match now {
                        Call::None => "call over",
                        Call::Open => "in a call, the meeting can hear you",
                        Call::Muted => "in a call, muted",
                    }
                );
                self.call = now;
                self.close_ear();
            }
            let quiet = self.cfg.agent.quiet_in_calls && now != Call::None;
            if self.quiet.swap(quiet, Ordering::Relaxed) != quiet {
                log::info!("agent: {}", if quiet { "answering in the overlay only" } else { "answering aloud again" });
            }
        }
        let limit = Duration::from_secs(u64::from(self.cfg.agent.idle_minutes.max(1)) * 60);
        if idle && !self.fresh && self.last_active.elapsed() > limit {
            self.fresh = true;
            let core = self.core.clone();
            std::thread::spawn(move || {
                let system = core.fresh_system();
                if let Ok(mut b) = core.brain.lock() {
                    b.reset(system);
                    core.tools.policy.seen.forget();
                }
                log::info!("agent: idle, conversation forgotten");
            });
        }
    }
}

/// Follows a recording until it is over: shows it, and says when a hands-free one has ended.
#[allow(clippy::too_many_arguments)]
fn meter(
    id: u64,
    listen: &Mutex<Listen>,
    mic: &SharedBuffer,
    stop: &AtomicBool,
    free: &AtomicBool,
    // Set once something was said: for the key, and so that the name in it is not taken for one more call.
    (spoke, busy): (&AtomicBool, &AtomicBool),
    // The key that may turn out to be another shortcut's: nothing shows before it is whisp's.
    mut pressed: Option<Instant>,
    // Sound a chime once it is, or when only the name was said.
    mut chime: bool,
    tx: &Sender<Event>,
) {
    let started = Instant::now();
    // For the pill: what was understood so far, and the key that sends it.
    let (mut levels, mut words, mut crowded, key) = (Vec::new(), String::new(), false, pill::key());
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
        let mut listen = listen.lock().unwrap_or_else(|e| e.into_inner());
        let hands_free = free.load(Ordering::Relaxed);
        match listen.step(mic, hands_free) {
            // Asked again: the key may have gone down in this very moment, and then it decides.
            Step::Done if free.load(Ordering::Relaxed) => {
                let _ = tx.send(Event::Finished(id));
                return;
            }
            Step::Nobody if free.load(Ordering::Relaxed) => {
                let _ = tx.send(Event::Silent(id));
                return;
            }
            // The name read by itself comes out as something else (None) for one true call in ten,
            // and rarely with the request behind it. So that ends nothing, it only rings no chime:
            // all they say decides, and without another word it closes as any recording does.
            Step::Read(asked) => {
                let only_named = asked.as_deref() == Some("") && !listen.spoke();
                words = asked.unwrap_or_default();
                let sure = if listen.cuts_a_word() { early::whole_words(&words) } else { &words };
                if !sure.is_empty() {
                    let _ = tx.send(Event::SoFar(id, sure.to_owned(), listen.all_read()));
                }
                if only_named && std::mem::take(&mut chime) {
                    platform::play_sound("Tink");
                }
            }
            _ => {}
        }
        if pressed.is_some_and(|at| crate::dictation::alone(at, hands_free, Instant::now())) && !stop.load(Ordering::Relaxed) {
            pressed = None;
            if std::mem::take(&mut chime) {
                platform::play_sound("Tink");
            }
        }
        spoke.store(listen.spoke(), Ordering::Relaxed);
        if listen.spoke() && !stop.load(Ordering::Relaxed) {
            busy.store(true, Ordering::Relaxed);
        }
        crowded |= listen.crowded();
        push_level(&mut levels, display_level(listen.level()));
        drop(listen);
        if overlay_on() && pressed.is_none() {
            let seconds = started.elapsed().as_secs_f32();
            overlay::show_unless(stop, &pill::listening(pill::Listening { levels: levels.clone(), seconds, hands_free, words: &words, crowded, key: &key }));
        }
    }
}

struct Worker {
    cfg: Arc<Config>,
    core: Arc<Core>,
    speaker: Arc<Speaker>,
    quiet: Arc<AtomicBool>,
    hushed: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    tx: Sender<Event>,
    current: Arc<AtomicU64>,
    /// Set to whether the answer ended in a question.
    asked: Arc<AtomicBool>,
    id: u64,
}

impl Worker {
    fn still_wanted(&self) -> bool {
        self.current.load(Ordering::SeqCst) == self.id
    }

    /// The user stopped whisp, and nothing new has been asked since.
    fn stopped(&self) -> bool {
        self.current.load(Ordering::SeqCst) == 0
    }

    fn run(self, work: impl FnOnce(&Self) -> Result<bool>) {
        let listen = work(&self).unwrap_or_else(|e| {
            log::error!("agent: {e:#}");
            if self.stopped() {
                return false;
            }
            activity::log().add(activity::Kind::Failed, &format!("{e:#}"), "", true);
            let short = format!("{e}").lines().next().unwrap_or("").chars().take(140).collect::<String>();
            self.speaker.release(Hold::Waiting);
            self.say_now(&format!("Sorry, that didn't work. {short}"));
            false
        });
        self.core.tools.meanwhile.close(self.id);
        let _ = self.tx.send(Event::Done(self.id, listen));
    }

    fn show_answer(&self, text: &str) {
        show_work(pill::speaking(text, self.speaks(), &pill::key()));
    }

    fn say_now(&self, text: &str) {
        self.show_answer(text);
        if self.speaks() {
            self.speaker.say(&speech::speakable(text));
            self.wait_speaking();
        } else {
            std::thread::sleep(Duration::from_millis(2_500));
        }
    }

    /// Aloud, or only on the card.
    fn speaks(&self) -> bool {
        self.cfg.agent.speak && !self.quiet.load(Ordering::Relaxed) && !self.hushed.load(Ordering::Relaxed)
    }

    fn wait_speaking(&self) {
        while self.speaker.speaking() {
            // Stopped: a sentence handed over in that very moment goes too.
            if self.stopped() {
                self.speaker.stop();
                return;
            }
            // A newer request has the voice now.
            if !self.still_wanted() {
                return;
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.speaker.stop();
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// Keeps and shows what a rule did. True when something was told, and a reply may come.
    fn done_by_rule(&self, done: instant::Done, took: Duration) -> bool {
        let took = took.as_millis();
        if !done.kept {
            activity::log().add(activity::Kind::Step, &done.what, "", false);
        }
        activity::log().add(activity::Kind::Answer, &done.say, &format!("by rule, without the model, in {took} ms"), false);
        self.core.keep_done(&done);
        if !done.say.is_empty() {
            self.say_now(&done.say);
            return self.still_wanted();
        }
        if overlay_on() {
            let text = if done.declined { "Not sent" } else { "Done" };
            overlay::flash(overlay::State { phase: overlay::Phase::Done, text: text.into(), title: "whisp".into(), ..Default::default() }, Duration::from_millis(900));
        }
        false
    }

    /// Waits until the brain is free (an earlier request was cut off and is winding down), then this
    /// request owns the cancel flag. False when nobody wants it any more.
    fn my_turn(&self) -> bool {
        drop(self.core.brain.lock());
        if !self.still_wanted() {
            return false;
        }
        self.cancel.store(false, Ordering::Relaxed);
        // Stopped in between: that stop's cancel was just cleared, so put it back.
        if self.stopped() {
            self.cancel.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    /// Runs one request. True when whisp should listen for a reply afterwards.
    fn handle(&self, input: Input) -> Result<bool> {
        if !self.my_turn() {
            return Ok(false);
        }
        if let Input::Rest(left) = &input {
            self.core.tools.meanwhile.close(self.id);
            self.show_answer(&left.join(" "));
            for sentence in left.iter().filter(|_| self.speaks()) {
                self.speaker.say(sentence);
            }
            self.wait_speaking();
            return Ok(self.still_wanted());
        }
        let asked = matches!(&input, Input::Heard(r) if r.doubt.is_none() && r.resumes.is_none() && asks_for_answer(&r.text));
        // As it was heard, for the card. "Carry on" is about what was asked before.
        let heard = match &input {
            Input::Heard(r) => r.resumes.as_ref().and_then(|s| s.asked.as_ref()).map_or_else(|| r.text.clone(), |(_, asked)| asked.clone()),
            Input::Note(_) | Input::Rest(_) => String::new(),
        };
        // A plain command ("open Chrome", "next tab", "play Tum Hi Ho") is done by rule, with no
        // wait for the model. Not in a meeting, not when it was said over an answer or may not be
        // for whisp, and not when it goes on with something: those need thought.
        // Before the rules below: what they run is judged by it too.
        if let Input::Heard(Request { text, doubt: None, .. }) = &input {
            self.core.tools.policy.seen.heard(text);
        }
        let mut begun = false;
        let mut ready = String::new();
        if let Input::Heard(Request { kind, text, call: None, over: None, doubt: None, resumes: None, goes_on, .. }) = &input {
            let by_rule = instant::by_rule(text);
            if self.cfg.agent.instant && !goes_on && (by_rule || !asked) {
                if by_rule {
                    // Its steps belong to it, and some of them take a moment.
                    activity::log().begin(kind.source(), text);
                    begun = true;
                    show_work(pill::thinking(&heard, &pill::key()));
                }
                let started = Instant::now();
                let ran = instant::run(text, &self.core.tools);
                if self.cancel.load(Ordering::Relaxed) || !self.still_wanted() {
                    if let Some(instant::Ran::Done(done)) = &ran {
                        self.core.keep_done(done);
                    }
                    return Ok(false);
                }
                match ran {
                    Some(instant::Ran::Done(done)) => {
                        if !begun {
                            activity::log().begin(kind.source(), text);
                        }
                        return Ok(self.done_by_rule(done, started.elapsed()));
                    }
                    Some(instant::Ran::Tried(note)) => {
                        ready = format!("<tried>{note}</tried>\n");
                        // What was said meanwhile goes along here; the model's own steps may run.
                        self.core.tools.meanwhile.new_reply();
                    }
                    None => {}
                }
            }
            if let Some(more) = everyday::head_start(text, &self.core.tools) {
                ready.push_str(&more);
            }
        }
        let doubt = matches!(&input, Input::Heard(r) if r.doubt.is_some());
        let request = match input {
            Input::Heard(Request { kind, text, call, over, resumes, goes_on, .. }) => {
                if goes_on {
                    activity::log().add(activity::Kind::Request, &text, "", false);
                } else if !begun {
                    activity::log().begin(kind.source(), &text);
                }
                let goes_on = if goes_on { goes_on::NOTE } else { "" };
                let call = call.map(|c| format!("<meeting>{c}</meeting>\n")).unwrap_or_default();
                let over = over.map(|o| if doubt { maybe_note(&o) } else { cut_in_note(&o) }).unwrap_or_else(|| if doubt { maybe_note("") } else { String::new() });
                let resumes = resumes.map(|s| carry_on_note(&s)).unwrap_or_default();
                format!("{}{call}{over}{resumes}{goes_on}{ready}<heard>{text}</heard>", self.core.context())
            }
            Input::Note(note) => {
                // What a task printed, or an answer from a project's files.
                self.core.tools.policy.seen.read(&note.text);
                activity::log().begin("background", &note.text);
                let how = if note.answer { ANSWER_NOTE } else { STATUS_NOTE };
                format!("{}<background>{}</background>\n{how}", self.core.context(), note.text)
            }
            Input::Rest(_) => return Ok(false),
        };
        if !self.still_wanted() {
            return Ok(false);
        }
        // The answer these words were said over, while nothing has come of them.
        let old_answer = doubt && self.speaker.speaking();
        if !old_answer {
            show_work(pill::thinking(&heard, &pill::key()));
        }
        self.answer(doubt, old_answer, |out, _| Ok(Some((self.core.turn(&request, out, &self.cancel)?, asked))))
    }

    /// Says and shows what the model answers, until it is done. `begin` gives it the request, and gives back
    /// what it said and whether they asked for an answer; it may set the moment they had finished asking. None:
    /// there was no request after all.
    fn answer(&self, doubt: bool, old_answer: bool, begin: impl FnOnce(&mut dyn FnMut(&str), &Cell<Instant>) -> Result<Option<(String, bool)>>) -> Result<bool> {
        let old_answer = Cell::new(old_answer);
        let mut splitter = Splitter::default();
        let mut shown = String::new();
        let started = Cell::new(Instant::now());
        let mut first = None;
        // Once they have moved on, nothing more of this answer is said or shown.
        let over = || self.cancel.load(Ordering::Relaxed) || !self.still_wanted();
        let mut out = |piece: &str| {
            if over() {
                return;
            }
            if first.is_none() && !piece.trim().is_empty() {
                first = Some(started.get().elapsed());
                if old_answer.replace(false) {
                    self.speaker.stop();
                    self.speaker.release(Hold::Waiting);
                }
            }
            if old_answer.get() {
                return;
            }
            shown.push_str(piece);
            for sentence in splitter.push(piece) {
                if self.speaks() {
                    self.speaker.say(&speech::speakable(&sentence));
                }
            }
            self.show_answer(&shown);
        };
        let Some((mut said, asked)) = begin(&mut out, &started)? else { return Ok(false) };
        if asked && said.trim().is_empty() && !self.cancel.load(Ordering::Relaxed) && self.still_wanted() {
            // A question answered with silence ("check if I have unread mail" → Outlook opens,
            // nothing said): opening the app was a step, not the answer. Asked once more.
            log::info!("agent: a question got no answer; asking the brain for one");
            said = self.core.turn(UNANSWERED_NOTE, &mut out, &self.cancel)?;
        }
        // Said while it worked, and no step came any more to carry it: it gets a turn.
        while let Some(words) = self.core.tools.meanwhile.close(self.id) {
            if over() {
                break;
            }
            log::info!("agent: handing over what was said while it finished");
            let more = self.core.turn(&words, &mut out, &self.cancel)?;
            if !more.trim().is_empty() {
                said = format!("{} {}", said.trim(), more.trim()).trim().to_owned();
            }
        }
        let stopped = over();
        if !stopped {
            activity::log().add(activity::Kind::Answer, &said, &format!("first words after {:.1} s, done in {:.1} s", first.unwrap_or_default().as_secs_f32(), started.get().elapsed().as_secs_f32()), false);
        }
        if let Some(rest) = splitter.finish() {
            if self.speaks() && !stopped {
                self.speaker.say(&speech::speakable(&rest));
            }
        }
        log::info!(
            "agent answered (first words {:.1} s, all {:.1} s): {said}",
            first.unwrap_or_default().as_secs_f32(),
            started.get().elapsed().as_secs_f32(),
            said = crate::logfile::private(&said)
        );
        if doubt && said.trim().is_empty() {
            // Not for whisp after all: no tick, and the answer it was said over goes on.
            self.speaker.release(Hold::Waiting);
            let went_on = old_answer.get() && self.speaker.speaking();
            self.wait_speaking();
            return Ok(went_on && !over());
        }
        self.asked.store(ends_in_question(&said), Ordering::Relaxed);
        if said.trim().is_empty() {
            // Done, and nothing to tell: a moment's tick in the overlay, no voice.
            if !stopped && overlay_on() {
                overlay::flash(overlay::State { phase: overlay::Phase::Done, text: "Done".into(), title: "whisp".into(), ..Default::default() }, Duration::from_millis(900));
            }
        } else if self.speaks() {
            self.wait_speaking();
        } else {
            self.show_answer(&said);
            std::thread::sleep(Duration::from_millis(1_500 + 40 * said.len().min(200) as u64));
        }
        // A reply is likely after a question; after a plain report it is still welcome.
        Ok(!over() && !said.trim().is_empty())
    }
}

/// Told to the brain with a request that cut its answer short.
fn cut_in_note(saying: &str) -> String {
    let at = if saying.trim().is_empty() { String::new() } else { format!(" at \"{}\"", shell::clip(saying.trim(), 200)) };
    format!(
        "<cut_in>They talked over your last answer, which broke off{at}. They did not hear the rest. This is a \
         correction of it, a question about it or the next thing they want. Do not go back to the rest unless they ask.</cut_in>\n"
    )
}

/// Told to the brain with words that nobody called it with, and that may not be for it.
fn maybe_note(saying: &str) -> String {
    let at = if saying.trim().is_empty() { String::new() } else { format!(", while you were saying \"{}\"", shell::clip(saying.trim(), 200)) };
    format!(
        "<maybe>This was said near the Mac during or right after your answer{at}. Nobody called you, so it may be meant for someone \
         else in the room. Act on it only if it plainly answers, corrects or continues what you just said or did. Otherwise do \
         nothing and reply with nothing at all: your answer goes on by itself.</maybe>\n"
    )
}

/// Told to the brain when they want it to go on with what was stopped.
fn carry_on_note(s: &Stopped) -> String {
    let minutes = s.at.elapsed().as_secs() / 60;
    let ago = match minutes {
        0 => "a moment ago".to_owned(),
        1 => "a minute ago".to_owned(),
        n => format!("{n} minutes ago"),
    };
    let asked = s.asked.as_ref().map(|(_, text)| text.as_str()).unwrap_or_default();
    let done = if s.steps.is_empty() { "nothing yet".to_owned() } else { shell::clip(&s.steps.join("; "), 1_500) };
    format!(
        "<carry_on>You were stopped {ago} while doing: \"{asked}\". Done so far: {done}. The user wants you to go on with it. Look \
         before repeating a step. Anything that needs a yes needs it again.</carry_on>\n"
    )
}

/// Whether an answer leaves the user with a question: in its last sentence, or the one before
/// ("Which one? There are three.").
fn ends_in_question(said: &str) -> bool {
    let said = said.trim_end();
    said.rfind('?').is_some_and(|at| said[at + 1..].trim_end_matches(['.', '!', '"', ')', '।']).matches(['.', '!', '।']).count() == 0)
}

/// Sent to the brain when the user asked something and the reply said nothing.
const UNANSWERED_NOTE: &str = "<note>They asked a question and heard nothing back. Answer it now in one short sentence with what \
you found. If you have not found it yet, find it (when AppleScript fails or comes back empty, read the window with \
`look`), or say plainly that you could not and why. This note is from whisp, not the user.</note>";

/// Whether a request wants something told back ("check if I have unread mail", "how many
/// tabs are open?", "is the build done"), not only done. Such a request never ends in silence.
fn asks_for_answer(text: &str) -> bool {
    let t = text.to_lowercase();
    if t.contains('?') {
        return true;
    }
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let has = |w: &str| words.contains(&w);
    let pair = |a: &str, b: &str| words.windows(2).any(|p| p[0] == a && p[1] == b);
    ["how", "what", "what's", "whats", "which", "who", "who's", "when", "where", "whether", "why", "any", "anything", "anyone"].iter().any(|w| has(w))
        || pair("check", "if")
        || pair("is", "there")
        || pair("are", "there")
        || pair("tell", "me")
        || pair("find", "out")
        || pair("do", "i")
        || pair("did", "i")
        || pair("have", "i")
        || pair("am", "i")
        || pair("is", "it")
        || words.first().is_some_and(|w| ["is", "are", "did", "does", "do", "has", "have", "was", "were", "can", "could"].contains(w))
}

/// Which brain the agent uses with these settings, in a few words.
pub fn brain_label(cfg: &Config) -> String {
    let a = &cfg.agent;
    match a.brain.trim().to_lowercase().as_str() {
        "bedrock" => format!("Bedrock {}", a.model),
        other => match claude_code::find_exe() {
            Some(_) if other == "auto" && crate::llm::bedrock_configured(&cfg.llm) => {
                format!("Bedrock {} (this Mac has the AWS profile \"{}\")", a.model, cfg.llm.aws_profile)
            }
            Some(exe) => format!("Claude Code at {} ({})", exe.display(), a.claude_code_model),
            None if other == "auto" => format!("Bedrock {} (Claude Code not found)", a.model),
            None => "Claude Code (not installed!)".into(),
        },
    }
}

/// `whisp agent on|off|status`.
pub fn command(cfg: &Config, config_file: Option<&Path>, what: &str) -> Result<()> {
    match what {
        "on" | "off" => {
            let path = config::save_setting(config_file, "agent", "enabled", if what == "on" { "true" } else { "false" })?;
            println!("agent {what} (saved in {}). Restart whisp for it to take effect, or switch it on its Agent screen.", path.display());
            if what == "on" {
                println!("Hold {} and speak, or tap it and speak hands-free; Escape stops it.", cfg.agent.hotkey);
                if cfg.agent.wake_word && !wake::installed(&cfg.models.dir) {
                    println!("The wake word needs its model: run `whisp models pull`.");
                }
            }
            Ok(())
        }
        "status" | "" => {
            let a = &cfg.agent;
            println!("agent      {}", if a.enabled { "on" } else { "off (whisp agent on)" });
            println!("key        {} (hold to talk, tap for hands-free, Escape stops)", a.hotkey);
            println!("brain      {}", brain_label(cfg));
            println!(
                "wake word  {}",
                match (a.wake_word, wake::installed(&cfg.models.dir)) {
                    (false, _) => "off".to_owned(),
                    (true, true) => a.wake_words.join(", "),
                    (true, false) => "on (its model downloads when the agent starts)".to_owned(),
                }
            );
            println!("asks       {}", match Mode::parse(&a.confirm) {
                Mode::All => "before anything that changes something",
                Mode::Never => "never (the never-list still holds)",
                Mode::Risky => "before sending, deleting, installing, pushing and the like",
            });
            let front = match crate::platform::screen().frontmost() {
                Ok(app) => format!("{app} is in front"),
                Err(e) => format!("cannot tell which app is in front ({e})"),
            };
            println!(
                "apps       {}; {}",
                front,
                if crate::platform::accessibility_trusted(false) {
                    "it may read and press apps"
                } else {
                    "it may NOT read or press apps yet: allow your terminal under System Settings → Privacy & Security → Accessibility"
                }
            );
            let scripted: Vec<String> = SCRIPTED_APPS
                .iter()
                .filter_map(|id| platform::automation_allowed(id, false).map(|ok| format!("{}{}", id.rsplit('.').next().unwrap_or(id), if ok { "" } else { " (refused)" })))
                .collect();
            println!("scripts    {}", if scripted.is_empty() { "no open app decided yet (macOS asks once per app)".to_owned() } else { scripted.join(", ") });
            println!("remembers  {}", dir().join("agent-memory.json").display());
            println!(
                "your voice {}",
                match (cfg.dictation.only_my_voice, crate::myvoice::known().state) {
                    (false, _) => "not used: \"Only my voice\" is off, so it goes by the voice of whoever asks".to_owned(),
                    (true, samples::State::Sure) => "known: it tells you from other people from the first word, and ignores its name in someone else's voice (`whisp agent voice` teaches it afresh)".to_owned(),
                    (true, samples::State::Likely) => "nearly known: it helps to recognise you, but isn't sure enough yet to ignore its name in another voice. Teach it in 30 seconds: `whisp agent voice`".to_owned(),
                    (true, _) => "not known yet: it goes by the voice of whoever asks. Teach it in 30 seconds: `whisp agent voice`".to_owned(),
                }
            );
            Ok(())
        }
        "wake-test" | "test-wake" => wake_test(cfg),
        "voice" | "my-voice" | "teach-voice" => teach_voice(cfg),
        other => bail!("unknown: whisp agent {other} (on, off, status, voice or wake-test)"),
    }
}

/// The wake word's model, when the wake word is on.
pub fn wanted_models(cfg: &Config) -> Vec<crate::models::ModelFile> {
    if cfg.agent.wake_word {
        vec![wake::model_file()]
    } else {
        Vec::new()
    }
}

#[cfg(all(test, unix))]
mod early_eval;
#[cfg(test)]
mod early_tests;
#[cfg(test)]
mod office_tests;
#[cfg(test)]
mod wiring_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// What stands in for Whisper in a test, by its session's transcriber.
    static READERS: Mutex<Vec<(usize, Reader)>> = Mutex::new(Vec::new());

    /// Gives the words, and how sure they are.
    pub(super) type Reader = Arc<dyn Fn(&[f32]) -> (String, f32) + Send + Sync>;

    pub(super) fn reads_with(stt: &Arc<Transcriber>, read: Reader) {
        READERS.lock().unwrap().push((Arc::as_ptr(stt) as usize, read));
    }

    pub(super) fn reads(stt: &Arc<Transcriber>, sound: &[f32]) -> Option<(String, f32)> {
        let reader = READERS.lock().unwrap().iter().rfind(|(of, _)| *of == Arc::as_ptr(stt) as usize).map(|(_, read)| read.clone());
        reader.map(|read| read(sound))
    }

    /// The microphones that yes or no is answered on in a test, by its session's transcriber.
    static MICS: Mutex<Vec<(usize, SharedBuffer, Sender<()>)>> = Mutex::new(Vec::new());

    /// The next one is `mic`, which tells when it is closed.
    pub(super) fn mic_for(stt: &Arc<Transcriber>, mic: SharedBuffer) -> Receiver<()> {
        let (tx, closed) = mpsc::channel();
        MICS.lock().unwrap().push((Arc::as_ptr(stt) as usize, mic, tx));
        closed
    }

    pub(super) fn mic_of(stt: &Arc<Transcriber>) -> Option<MicRecorder> {
        let mut mics = MICS.lock().unwrap();
        let at = mics.iter().position(|(of, ..)| *of == Arc::as_ptr(stt) as usize)?;
        let (_, mic, closed) = mics.remove(at);
        Some(MicRecorder::of(mic, closed))
    }

    /// A brain that works on a request until it is stopped.
    struct Busy(Sender<String>);

    impl Brain for Busy {
        fn label(&self) -> String {
            "busy".into()
        }
        fn turn(&mut self, user: &str, out: &mut dyn FnMut(&str), cancel: &AtomicBool) -> Result<String> {
            out("Let me see. ");
            let _ = self.0.send(user.to_owned());
            let started = Instant::now();
            while !cancel.load(Ordering::Relaxed) {
                assert!(started.elapsed() < 2 * SOON, "never stopped");
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok("Let me see.".into())
        }
        fn reset(&mut self, _system: String) {}
    }

    /// A session without a microphone or a voice, its events, and what its brain was asked.
    pub(super) fn silent_session(name: &str) -> (Session, Receiver<Event>, Receiver<String>) {
        let (asked_tx, asked) = mpsc::channel();
        let (session, rx) = session_of(name, false, |_| Box::new(Busy(asked_tx)));
        (session, rx, asked)
    }

    fn session_of(name: &str, speak: bool, brain: impl FnOnce(Arc<Toolbox>) -> Box<dyn Brain>) -> (Session, Receiver<Event>) {
        session_in(name, speak, Around::default(), brain)
    }

    pub(super) fn session_in(name: &str, speak: bool, around: Around, brain: impl FnOnce(Arc<Toolbox>) -> Box<dyn Brain>) -> (Session, Receiver<Event>) {
        let mut cfg = Config::default();
        cfg.agent.speak = speak;
        cfg.dictation.sounds = false;
        let cfg = Arc::new(cfg);
        let mut tools = tools::testing::bench(name, true, Arc::new(tools::NoScreen)).tools;
        let (stt, speaker) = (Arc::new(Transcriber::new(PathBuf::new(), PathBuf::new(), 0)), Arc::new(Speaker::new("", 200)));
        let (quiet, asking, others) = <(Arc<AtomicBool>, Arc<AtomicBool>, Arc<Others>)>::default();
        let cancel = tools.cancel.clone();
        let around = Arc::new(around);
        if name.ends_with("never-asks") {
            Arc::get_mut(&mut tools).unwrap().policy.mode = policy::Mode::Never;
        }
        // It asks as it does for real, only without a microphone.
        Arc::get_mut(&mut tools).unwrap().front = Arc::new(VoiceFront {
            cfg: cfg.clone(),
            stt: stt.clone(),
            speaker: speaker.clone(),
            quiet: quiet.clone(),
            cancel: cancel.clone(),
            asking: asking.clone(),
            others: others.clone(),
            around: around.clone(),
        });
        let rt: &'static Runtime = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
        let core = Arc::new(Core {
            cfg: cfg.clone(),
            brain: Mutex::new(brain(tools.clone())),
            tools,
            may_fall_back: AtomicBool::new(false),
            did: Mutex::new(Vec::new()),
            rt,
        });
        let (tx, rx) = mpsc::channel();
        let session = Session {
            cfg,
            stt,
            core,
            speaker,
            quiet,
            cancel,
            tx,
            ids: AtomicU64::new(0),
            current: Default::default(),
            key: Default::default(),
            recording: None,
            working: None,
            waiting_notes: Vec::new(),
            last_active: Instant::now(),
            fresh: true,
            ticks: 0,
            busy: Default::default(),
            _wake: None,
            queue: Default::default(),
            cut_in_stop: Default::default(),
            call: Call::None,
            hearing: 0,
            stops: 0,
            cut_off: None,
            asked: Default::default(),
            others,
            pausing: None,
            stopped: None,
            goes_on: None,
            early: None,
            around,
        };
        (session, rx)
    }

    /// What the test tells its brain to do next.
    pub(super) enum Order {
        /// Take a step: this shell command.
        Step(&'static str),
        Say(&'static str),
        /// End the turn.
        Finish,
        /// The model can't be reached.
        Fail,
    }

    /// A brain that takes its orders from the test, and tells it what it was asked and what its
    /// steps came back with.
    struct Puppet {
        tools: Arc<Toolbox>,
        orders: Receiver<Order>,
        told: Sender<String>,
    }

    impl Brain for Puppet {
        fn label(&self) -> String {
            "puppet".into()
        }
        fn turn(&mut self, user: &str, out: &mut dyn FnMut(&str), cancel: &AtomicBool) -> Result<String> {
            self.tools.meanwhile.new_reply();
            let _ = self.told.send(format!("asked: {user}"));
            let mut said = String::new();
            let started = Instant::now();
            while !cancel.load(Ordering::Relaxed) {
                assert!(started.elapsed() < 2 * SOON, "no more orders");
                match self.orders.recv_timeout(Duration::from_millis(5)) {
                    Ok(Order::Step(command)) => {
                        self.tools.meanwhile.new_reply();
                        let step = self.tools.call("run", &serde_json::json!({ "command": command }));
                        let _ = self.told.send(format!("step: {}", step.text));
                    }
                    Ok(Order::Say(text)) => {
                        out(text);
                        said.push_str(text);
                    }
                    Ok(Order::Fail) => return Err(anyhow::anyhow!("no connection")),
                    // The test is over: without this it asked again, without a pause, for half a minute.
                    Ok(Order::Finish) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            Ok(said)
        }
        fn reset(&mut self, _system: String) {}
    }

    /// A session with that brain, at work on a request. Its voice is held mid-sentence as long
    /// as the test runs, so nothing it says is ever over.
    pub(super) struct Desk {
        pub s: Session,
        pub rx: Receiver<Event>,
        orders: Sender<Order>,
        told: Receiver<String>,
    }

    impl Desk {
        fn new(name: &str, asks: &str) -> Self {
            let mut desk = Self::idle(name, Around::default());
            desk.s.begin(request(asks));
            assert!(desk.told().contains(asks));
            desk
        }
        /// Nothing was asked yet.
        pub fn idle(name: &str, around: Around) -> Self {
            let (orders, orders_rx) = mpsc::channel();
            let (told_tx, told) = mpsc::channel();
            let (s, rx) = session_in(name, true, around, |tools| Box::new(Puppet { tools, orders: orders_rx, told: told_tx }));
            s.speaker.hold(Hold::Checking);
            Self { s, rx, orders, told }
        }
        pub fn order(&self, order: Order) {
            self.orders.send(order).unwrap();
        }
        pub fn told(&self) -> String {
            self.told.recv_timeout(SOON).unwrap()
        }
        /// Nothing more was asked, and no step came back.
        pub fn told_nothing(&self) {
            assert!(self.told.recv_timeout(Duration::from_millis(150)).is_err());
        }
        pub fn hears(&mut self, kind: Kind, text: &str, whose: Is) {
            let stops = self.s.stops;
            self.s.on_heard(Words { kind, text: Some(text.into()), whose, stops });
        }
        /// The moment whisp holds still is over.
        pub fn time_passes(&mut self) {
            if let Some(p) = self.s.pausing.as_mut() {
                p.until = Instant::now();
            }
            self.s.tick();
            assert!(self.s.pausing.is_none());
        }
        /// The model says this and finishes; the voice is still at it.
        pub fn answers(&mut self, text: &'static str) {
            self.order(Order::Say(text));
            self.order(Order::Finish);
            // The last sentence is handed over after the model has finished. A test that silenced the
            // voice before that waited for a sentence that is held and never ends.
            let last = text.rsplit(' ').next().unwrap();
            let started = Instant::now();
            while self.s.core.tools.meanwhile.is_open() || !self.s.speaker.speaking() || !self.left().ends_with(last) {
                assert!(started.elapsed() < SOON);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        pub fn id(&self) -> Option<u64> {
            self.s.working.as_ref().map(|w| w.id)
        }
        pub fn left(&self) -> String {
            self.s.speaker.left().join(" ")
        }
        /// The session goes on after the request's end.
        pub fn ends(&mut self) -> bool {
            let id = self.id().unwrap();
            loop {
                if let Event::Done(done, listen) = self.rx.recv_timeout(SOON).unwrap() {
                    if done == id {
                        return listen;
                    }
                }
            }
        }
    }

    fn request(text: &str) -> Input {
        Input::Heard(Request::new(Kind::Key, text.into(), None))
    }

    /// Longer than anything here takes, also on GitHub's Macs, which are five times as slow as a
    /// laptop and stopped a release at ten seconds. Only a test that hangs waits this long.
    pub(super) const SOON: Duration = Duration::from_secs(60);

    #[test]
    fn talk_beside_a_task_never_replaces_or_stops_it() {
        let mut d = Desk::new("office", "mail the March budget to Asha");
        let id = d.id();
        for whose in [Is::Another, Is::Unsure] {
            for said in meant::testing::lines(meant::testing::OFFICE_TALK) {
                // The same again is the one thing that would count.
                d.s.around.doubt("");
                d.hears(Kind::CutIn, said, whose);
                if d.s.pausing.is_some() {
                    d.time_passes();
                }
                assert_eq!(d.id(), id, "{said:?} replaced the task");
                assert!(!d.s.cancel.load(Ordering::Relaxed) && d.s.stopped.is_none(), "{said:?} stopped the task");
                assert!(d.s.queue.is_empty(), "{said:?} was taken for a request");
            }
        }
        // Three of them were handed to the model, which goes on, and then no more.
        d.order(Order::Step("echo one"));
        let told = d.told();
        assert_eq!(told.matches("may be meant for someone else").count(), 3, "{told}");
        assert!(told.contains("This step was not run"));
        d.order(Order::Step("echo two"));
        assert_eq!(d.told(), "step: two");
        d.order(Order::Finish);
        d.ends();
        d.told_nothing();
    }

    #[test]
    fn a_correction_reaches_the_task_with_its_next_step() {
        let mut d = Desk::new("correction", "open the budget");
        let id = d.id();
        d.order(Order::Step("echo opened April"));
        assert_eq!(d.told(), "step: opened April");
        d.hears(Kind::Wake, "No, the March file.", Is::Them);
        d.order(Order::Step("echo mailing April"));
        let told = d.told();
        assert!(told.contains("The user just said: \"No, the March file.\"") && told.contains("not run"), "{told}");
        d.order(Order::Step("echo opened March"));
        assert_eq!(d.told(), "step: opened March");
        assert_eq!((d.id(), d.s.cancel.load(Ordering::Relaxed)), (id, false));
        d.order(Order::Finish);
        d.ends();
        d.told_nothing();
    }

    #[test]
    fn a_correction_that_comes_too_late_for_a_step_gets_a_turn() {
        let mut d = Desk::new("late-correction", "open the budget");
        d.hears(Kind::Key, "No, the March file.", Is::Unsure);
        d.order(Order::Finish);
        let told = d.told();
        assert!(told.starts_with("asked: <meanwhile>") && told.contains("the March file"), "{told}");
        d.order(Order::Finish);
        d.ends();
    }

    #[test]
    fn no_and_wait_hold_the_next_step_until_the_rest_is_said() {
        for (first, rest) in [("No.", "The March one."), ("Wait.", "On Thursday.")] {
            let mut d = Desk::new("wait", "open the budget");
            d.hears(Kind::Wake, first, Is::Them);
            assert!(d.s.speaker.held(Hold::Waiting));
            d.order(Order::Step("echo mailing"));
            d.told_nothing();
            d.hears(Kind::More, rest, Is::Unsure);
            let told = d.told();
            assert!(told.contains(rest) && told.contains("Most likely it is the rest"), "the name was said before it: {told}");
            assert!(!d.s.speaker.held(Hold::Waiting));
            // And when nothing comes, it goes on.
            d.hears(Kind::Wake, first, Is::Them);
            d.order(Order::Step("echo mailing"));
            d.told_nothing();
            d.time_passes();
            assert_eq!(d.told(), "step: mailing");
            d.s.on_escape();
        }
    }

    #[test]
    fn stop_is_remembered_and_carry_on_picks_the_task_up() {
        let mut d = Desk::new("carry-on", "mail the March budget to Asha");
        d.order(Order::Step("echo opened Mail"));
        d.told();
        d.s.queue.push_back((Kind::Key, "open Slack".into(), None));
        d.hears(Kind::CutIn, "Stop, stop, stop!", Is::Unsure);
        assert!(!d.ends(), "it doesn't listen for more");
        d.s.working = None;
        assert!(d.s.queue.is_empty());
        d.hears(Kind::Wake, "Carry on.", Is::Them);
        let told = d.told();
        assert!(told.contains("You were stopped a moment ago while doing: \"mail the March budget to Asha\". Done so far: run: echo opened Mail."), "{told}");
        assert_eq!(d.s.queue.len(), 1, "what was waiting waits again");
        // Stopped again, it still knows what it is about and what was done before.
        d.order(Order::Step("echo wrote it"));
        d.told();
        d.s.on_escape();
        let kept = d.s.stopped.as_ref().unwrap();
        assert_eq!(kept.asked.as_ref().unwrap().1, "mail the March budget to Asha");
        assert_eq!(kept.steps.len(), 2);
        // Too long ago: nothing to go on with, and the words are a request like any other.
        d.s.working = None;
        d.s.stopped.as_mut().unwrap().at = Instant::now().checked_sub(STOPPED_KEPT).unwrap();
        d.hears(Kind::Key, "Carry on.", Is::Them);
        assert!(!d.told().contains("You were stopped"));
        d.s.on_escape();
    }

    #[test]
    fn carry_on_after_an_answer_was_stopped_says_the_rest() {
        let mut d = Desk::new("rest", "what is new?");
        d.answers("You have two mails. One is from Asha.");
        d.hears(Kind::CutIn, "Stop.", Is::Them);
        assert_eq!(d.left(), "");
        d.s.working = None;
        d.hears(Kind::Key, "Go on.", Is::Them);
        let started = Instant::now();
        while d.left() != "You have two mails. One is from Asha." {
            assert!(started.elapsed() < SOON, "{:?}", d.left());
            std::thread::sleep(Duration::from_millis(5));
        }
        d.told_nothing();
        d.s.on_escape();
    }

    #[test]
    fn what_colleagues_also_say_counts_the_second_time() {
        let mut d = Desk::new("perhaps", "mail the budget");
        let id = d.id();
        d.hears(Kind::CutIn, "Leave it.", Is::Unsure);
        assert_eq!((d.id(), d.s.speaker.held(Hold::Waiting)), (id, true), "it only holds still");
        d.time_passes();
        assert!(!d.s.speaker.held(Hold::Waiting) && !d.s.cancel.load(Ordering::Relaxed));
        d.hears(Kind::CutIn, "Leave it!", Is::Unsure);
        assert!(d.s.cancel.load(Ordering::Relaxed));
        assert!(!d.ends());
    }

    #[test]
    fn new_work_waits_its_turn_and_a_fourth_is_not_taken() {
        let mut d = Desk::new("queue", "mail the budget");
        let id = d.id();
        d.s.speaker.say("Looking for the file.");
        for said in ["Open Slack.", "Play some music.", "What's the time?", "Open Chrome."] {
            d.s.take_floor();
            d.hears(Kind::Wake, said, Is::Them);
        }
        assert_eq!(d.id(), id);
        assert_eq!(d.s.queue.iter().map(|(_, t, _)| t.as_str()).collect::<Vec<_>>(), ["Open Slack.", "Play some music.", "What's the time?"]);
        assert_eq!(d.left(), "Looking for the file.", "and its voice goes on");
        assert!(!d.s.speaker.held(Hold::Listening));
        // Without the name or the key it was for somebody else.
        d.hears(Kind::CutIn, "Send me the deck.", Is::Them);
        assert_eq!((d.s.queue.len(), d.id()), (3, id));
        // "Stop and …" is the one way to push it aside, and it can be brought back.
        d.hears(Kind::Key, "Stop and open Teams.", Is::Them);
        assert_ne!(d.id(), id);
        assert_eq!(d.s.stopped.as_ref().unwrap().asked.as_ref().unwrap().1, "mail the budget");
        d.s.on_escape();
    }

    #[test]
    fn a_false_call_loses_nothing_of_the_answer() {
        let mut d = Desk::new("false-wake", "what is new?");
        d.answers("You have two mails. One is from Asha.");
        let id = d.id();
        d.s.take_floor();
        assert!(d.s.speaker.held(Hold::Listening));
        let stops = d.s.stops;
        d.s.on_heard(Words { kind: Kind::Wake, text: None, whose: Is::Another, stops });
        assert_eq!((d.left().as_str(), d.id()), ("You have two mails. One is from Asha.", id));
        assert!(!d.s.speaker.held(Hold::Listening));
        d.hears(Kind::CutIn, "Hmm, okay.", Is::Them);
        d.hears(Kind::CutIn, "Did he send the invoice?", Is::Unsure);
        assert_eq!((d.left().as_str(), d.id()), ("You have two mails. One is from Asha.", id));
        d.told_nothing();
        d.s.on_escape();
    }

    #[test]
    fn words_over_the_answer_that_come_to_nothing_leave_it_whole() {
        let mut d = Desk::new("maybe", "what is new?");
        d.answers("You have two mails. One is from Asha.");
        d.s.cut_off = Some("You have two mails.".into());
        d.hears(Kind::CutIn, "What did he say about Friday?", Is::Them);
        let told = d.told();
        assert!(told.contains("<maybe>") && told.contains("You have two mails.") && !told.contains("<cut_in>"), "{told}");
        assert!(d.s.speaker.held(Hold::Waiting), "their voice: the answer waits for what comes of it");
        d.order(Order::Finish);
        let started = Instant::now();
        while d.s.speaker.held(Hold::Waiting) {
            assert!(started.elapsed() < SOON);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(d.left(), "You have two mails. One is from Asha.");
        d.told_nothing();
        // And when something comes of it, that is said instead.
        d.hears(Kind::CutIn, "And from Rohan?", Is::Them);
        d.told();
        d.answers("Nothing from Rohan.");
        assert_eq!(d.left(), "Nothing from Rohan.");
        d.s.on_escape();
    }

    #[test]
    fn be_quiet_ends_the_voice_and_not_the_work() {
        let mut d = Desk::new("quiet", "mail the budget");
        let id = d.id();
        d.order(Order::Say("Looking for the file. "));
        d.order(Order::Step("echo found"));
        d.told();
        assert_eq!(d.left(), "Looking for the file.");
        d.hears(Kind::CutIn, "Shut up.", Is::Unsure);
        assert_eq!((d.left().as_str(), d.id()), ("", id));
        d.order(Order::Say("Sent. "));
        d.order(Order::Step("echo sent"));
        assert_eq!(d.told(), "step: sent");
        assert_eq!(d.left(), "", "only shown from here on");
        d.s.on_escape();
    }

    impl Desk {
        /// It answered, and the ear is open for a moment. `asked`: with a question.
        fn after(name: &str, asked: bool) -> Self {
            let mut d = Self::new(name, "what is on today?");
            d.answers(if asked { "Two match. March or April?" } else { "One meeting, at five." });
            // The voice is held in these tests: it was said, as far as they go.
            d.s.speaker.stop();
            assert!(d.ends(), "it listens for a reply");
            d.s.working = None;
            d
        }
        /// What was started by these words, if anything was. Nothing comes of it.
        fn starts(&mut self, said: &str, whose: Is) -> Option<String> {
            self.hears(Kind::FollowUp, said, whose);
            self.s.working.as_ref()?;
            let told = self.told();
            if told.contains("<maybe>") {
                self.order(Order::Finish);
            } else {
                self.s.on_escape();
            }
            assert!(!self.ends(), "nothing came of {said:?}: no reply is waited for");
            self.s.working = None;
            Some(told)
        }
    }

    #[test]
    fn talk_between_colleagues_closes_the_ear_quietly() {
        let mut d = Desk::after("after-talk", false);
        let mut in_doubt = Vec::new();
        for said in meant::testing::lines(meant::testing::OFFICE_TALK) {
            assert_eq!(d.starts(said, Is::Another), None, "{said}");
            if let Some(told) = d.starts(said, Is::Unsure) {
                assert!(told.contains("<maybe>"), "{told}");
                in_doubt.push(said);
            }
            assert!(d.s.queue.is_empty() && d.s.recording.is_none() && d.s.pausing.is_none());
        }
        // These sound like a correction ("Actually, the other vendor quoted less."): the model is
        // told that it may not be one, and says nothing when it isn't.
        assert_eq!(in_doubt.len(), 22, "{in_doubt:#?}");
    }

    #[test]
    fn a_follow_up_gets_in_as_a_reply_a_correction_or_in_the_users_voice() {
        let mut d = Desk::after("follow-up", false);
        // Their own voice: as before.
        let told = d.starts("And what about tomorrow?", Is::Them).unwrap();
        assert!(told.contains("And what about tomorrow?") && !told.contains("<maybe>"), "{told}");
        // Nobody knows whose: only a correction, and the name.
        assert_eq!(d.starts("And what about tomorrow?", Is::Unsure), None);
        assert_eq!(d.starts("The March one.", Is::Unsure), None, "nothing was asked");
        assert!(d.starts("No, I meant tomorrow.", Is::Unsure).unwrap().contains("<maybe>"));
        assert!(!d.starts("Hey Wisp, and what about tomorrow?", Is::Unsure).unwrap().contains("<maybe>"));
        // It asked: a short reply gets in too.
        let mut d = Desk::after("reply", true);
        let told = d.starts("The March one.", Is::Unsure).unwrap();
        assert!(told.contains("The March one.") && told.contains("<maybe>"), "{told}");
        let mut d = Desk::after("long-reply", true);
        assert_eq!(d.starts("Did you see the match last night, it was unbelievable", Is::Unsure), None);
    }

    #[test]
    fn a_question_leaves_the_ear_open_for_a_short_reply() {
        assert!(ends_in_question("Which one?") && ends_in_question("Two match. March or April? ") && ends_in_question("Send it to \"Asha\"?"));
        assert!(!ends_in_question("Done.") && !ends_in_question("You asked who? Asha did. She sent it at five."));
        assert!(!ends_in_question(""));
    }

    #[test]
    fn stop_ends_the_work_and_does_not_listen_for_more() {
        let (mut s, rx, asked) = silent_session("stop-work");
        s.begin(request("how many mails do I have?"));
        asked.recv_timeout(SOON).unwrap();
        s.queue.push_back((Kind::Key, "and then this".into(), None));
        s.on_escape();
        assert!(s.queue.is_empty());
        assert!(matches!(rx.recv_timeout(SOON), Ok(Event::Done(_, false))));
    }

    /// A recording this session has open, in which somebody has spoken.
    fn listening(s: &mut Session, kind: Kind) {
        let hearing = Hearing { cfg: s.cfg.clone(), stt: s.stt.clone(), around: s.around.clone(), kind, voice: Is::Unsure, answer: false };
        let source = Source::Wake(wake::Capture::of(SharedBuffer::new(audio::WHISPER_RATE)));
        let listen = s.listen(&hearing, &source, &Arc::default());
        let (free, spoke) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(true)));
        s.recording = Some(Recording { id: 1, kind, began: Instant::now(), source, _meter: MeterStop(Default::default()), free, spoke, hearing, listen });
    }

    #[test]
    fn gesture_a_tap_or_a_hold_sends_what_is_being_said_whoever_opened_the_microphone() {
        for kind in [Kind::Key, Kind::App, Kind::Wake, Kind::FollowUp, Kind::CutIn, Kind::Called, Kind::More] {
            for held_ms in [90, 2_000] {
                let (mut s, _rx, _asked) = silent_session("key-sends");
                listening(&mut s, kind);
                let pressed = Instant::now();
                s.on_key(KeyEvent::Down, pressed);
                let free = s.recording.as_ref().map(|r| r.free.load(Ordering::Relaxed));
                assert_eq!(free, Some(false), "{kind:?}: goes on for as long as the key is down");
                s.on_key(KeyEvent::Up, pressed + Duration::from_millis(held_ms));
                assert!(s.recording.is_none(), "{kind:?} after {held_ms} ms");
                assert_eq!(s.hearing, 1, "{kind:?}: its words are read");
            }
        }
    }

    #[test]
    fn gesture_the_pill_sends_or_forgets_and_leaves_the_work_alone() {
        let (mut s, _rx, asked) = silent_session("pill-buttons");
        s.begin(request("how many mails do I have?"));
        asked.recv_timeout(SOON).unwrap();
        s.queue.push_back((Kind::Key, "and then this".into(), None));
        listening(&mut s, Kind::Wake);
        s.discard();
        assert!(s.recording.is_none());
        assert_eq!((s.hearing, s.queue.len()), (0, 1), "nothing is read, and what waits still waits");
        assert!(!s.working.as_ref().unwrap().cancel.load(Ordering::Relaxed), "the task goes on");
        listening(&mut s, Kind::Wake);
        s.send_now(None, false);
        assert_eq!(s.hearing, 1);
        // Escape is still the way to stop all of it.
        s.on_escape();
        assert!(s.working.as_ref().unwrap().cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn what_was_stopped_can_be_carried_on() {
        let (mut s, rx, asked) = silent_session("carry-on");
        s.begin(request("send Anna the report"));
        asked.recv_timeout(SOON).unwrap();
        s.queue.push_back((Kind::Key, "and then this".into(), None));
        s.on_escape();
        s.on_escape(); // pressed twice, as people do
        assert!(s.queue.is_empty());
        assert!(matches!(rx.recv_timeout(SOON), Ok(Event::Done(_, false))));
        s.working = None;
        // Something else in between doesn't lose it.
        s.begin(request("what time is it?"));
        assert!(asked.recv_timeout(SOON).unwrap().contains("what time"));
        assert!(s.carry_on(Kind::App, ""));
        let told = asked.recv_timeout(SOON).unwrap();
        assert!(told.contains("send Anna the report"), "{told}");
        assert_eq!(s.queue.len(), 1, "what waited behind it waits again");
        let put_aside = s.stopped.as_ref().and_then(|s| s.asked.clone()).unwrap();
        assert!(put_aside.1.contains("what time"), "carried on once: now the other one waits");
    }

    #[test]
    fn a_stop_that_only_cuts_the_voice_short_leaves_nothing_to_carry_on() {
        let (mut s, _rx, asked) = silent_session("stop-voice");
        s.begin(request("what time is it?"));
        asked.recv_timeout(SOON).unwrap();
        s.core.tools.meanwhile.end(); // its model is done, and its last sentence too
        s.on_escape();
        assert!(!s.carry_on(Kind::App, ""));
    }

    #[test]
    fn gesture_a_question_is_answered_by_key_button_or_name_and_starts_nothing_new() {
        let (mut s, _rx, asked) = silent_session("question");
        s.begin(request("send it to Anna"));
        asked.recv_timeout(SOON).unwrap();
        let core = s.core.clone();
        let question = &core.tools.question;
        let standing = question.put("press \"Send\" in Mail (send)");
        let at = Instant::now();
        s.on_key(KeyEvent::Down, at);
        s.on_key(KeyEvent::Up, at + Duration::from_secs(1));
        assert!(s.recording.is_none() && question.wants_to_speak(), "the key is for the answer");
        let said = |s: &mut Session, text: &str| s.on_heard(Words { kind: Kind::Wake, text: Some(text.into()), whose: Is::Unsure, stops: s.stops });
        said(&mut s, "Please open Slack.");
        assert_eq!((question.answered(), s.queue.len()), (None, 1), "that is the next request");
        drop(standing);
        let _standing = question.put("press \"Send\" in Mail (send)");
        said(&mut s, "Yes, please.");
        assert_eq!((question.answered(), s.queue.len()), (Some(true), 1));
        assert!(!s.working.as_ref().unwrap().cancel.load(Ordering::Relaxed), "the task goes on");
    }

    #[test]
    fn a_request_after_an_answer_starts_where_the_key_went_down() {
        // 10 s of the room, then a press handled 0.3 s after it happened.
        let from = heard_from(16_000 * 10, 16_000, Duration::from_millis(300));
        assert_eq!(from, 16_000 * 10 - 16_000 * 8 / 10, "half a second before the press");
        assert_eq!(heard_from(4_000, 16_000, Duration::ZERO), 0);
    }

    #[test]
    fn the_key_or_a_name_nobody_said_loses_nothing_of_the_answer() {
        let (mut s, _rx, _asked) = silent_session("floor");
        // Held, so that nothing is said aloud here.
        s.speaker.hold(Hold::Checking);
        s.speaker.say("You have two mails.");
        s.take_floor();
        assert!(s.speaker.held(Hold::Listening) && s.speaker.speaking(), "silent, but not done");
        s.give_floor_back();
        assert!(!s.speaker.held(Hold::Listening) && s.speaker.speaking(), "it goes on");
        // New words really take its place.
        s.take_floor();
        s.begin(request("open Ghostty"));
        assert!(!s.speaker.held(Hold::Listening) && !s.speaker.speaking());
        s.on_escape();
    }

    #[test]
    fn stop_reaches_a_request_still_waiting_for_the_brain() {
        let (mut s, rx, asked) = silent_session("stop-waiting");
        let core = s.core.clone();
        let brain = core.brain.lock().unwrap();
        s.begin(request("open Ghostty"));
        s.on_escape();
        drop(brain);
        assert!(matches!(rx.recv_timeout(SOON), Ok(Event::Done(_, false))));
        assert!(asked.try_recv().is_err(), "the stopped request ran anyway");
    }

    #[test]
    fn stop_while_it_transcribes_drops_what_was_said() {
        let (mut s, rx, asked) = silent_session("stop-hearing");
        s.hearing = 1;
        let before = s.stops;
        let tx = s.tx.clone();
        tx.send(Event::Escape).unwrap();
        tx.send(Event::Heard(Words { kind: Kind::FollowUp, text: Some("open Ghostty".into()), whose: Is::Them, stops: before })).unwrap();
        tx.send(Event::Stop).unwrap();
        s.run(rx);
        assert_eq!((s.hearing, s.stops), (0, before + 1));
        assert!(asked.recv_timeout(Duration::from_millis(200)).is_err(), "it acted on it after the stop");
    }

    #[test]
    fn a_recording_is_the_askers_or_compared_with_them() {
        use listen::tests::{begin, hears, model, room, talk, ANA, OWNER};
        let said = |who: f32| {
            let mut sound = room(6.0);
            talk(&mut sound, who, -20.0, 0.5, 2.5);
            sound
        };
        let mut around = Around::default();
        around.voice = model;
        let around = Arc::new(around);
        let of = |kind: Kind, opened: Opened, who: f32| {
            let hearing = Hearing { cfg: Arc::default(), stt: Arc::new(Transcriber::new(PathBuf::new(), PathBuf::new(), 0)), around: around.clone(), kind, voice: Is::Unsure, answer: false };
            let owner = if kind.asks() { None } else { around.owner(false) };
            let sound = said(who);
            let (mut listen, over, ..) = hears(Begin { owner, ..begin(opened) }, "Open Chrome.", &sound, 0.0, true);
            // A reply in another voice is none, so it goes on waiting for one.
            assert_eq!(over, if kind == Kind::FollowUp && who == ANA { Step::Nothing } else { Step::Done });
            let (words, _) = listen.end(&sound, if over == Step::Done { Ended::Itself } else { Ended::Sent });
            (hearing.whose(&words), listen.owner(), words)
        };
        let (whose, owner, words) = of(Kind::Key, Opened::Key, OWNER);
        assert_eq!(whose, Is::Them, "nobody is known yet, and whoever pressed the key asks");
        around.asks(owner, &words, None);
        assert!(around.owner(false).is_none() && around.owner(true).is_some(), "not taken up yet");
        around.taken_up(around.who_asked());
        assert_eq!(of(Kind::FollowUp, Opened::FollowUp, OWNER).0, Is::Them);
        // As loud and as close, right after whisp's answer.
        assert_eq!(of(Kind::FollowUp, Opened::FollowUp, ANA).0, Is::Another);
        // Somebody else calls it by a mistake: the running request stays the owner's.
        let (whose, owner, words) = of(Kind::Key, Opened::Key, ANA);
        assert_eq!(whose, Is::Them);
        around.asks(owner, &words, None);
        assert_eq!(around.look(&said(OWNER)[8_000..40_000]).map(|l| l.is), Some(Is::Them));
    }

    #[test]
    fn only_the_newest_recordings_are_kept() {
        let folder = std::env::temp_dir().join(format!("whisp-heard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let start = chrono::Local::now();
        let audio = vec![0.1f32; 1600];
        for i in 0..(HEARD_KEPT as i64 + 3) {
            assert!(keep_heard(&folder, &audio, start + chrono::Duration::seconds(i)).is_some());
        }
        // The same moment again (the unfiltered second listen) adds nothing.
        keep_heard(&folder, &audio, start + chrono::Duration::seconds(HEARD_KEPT as i64 + 2));
        let mut names: Vec<String> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names.len(), HEARD_KEPT);
        assert_eq!(names[0], format!("heard-{}.wav", (start + chrono::Duration::seconds(3)).format("%Y%m%d-%H%M%S")));
        assert!(keep_heard(&folder, &[], start).is_none());
        std::fs::write(folder.join("other.wav"), "").unwrap();
        forget_heard(&folder);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "only recordings of requests go");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn open_apps_are_read_from_the_visible_list() {
        let list = "ASN:0x0-0x1c01c-\"Finder\": ASN:0x0-0x2b02b-\"Microsoft_Outlook\": ASN:0x0-0x3c03c-\"Google_Chrome\": ASN:0x0-0x2b02b-\"Microsoft_Outlook\": ";
        assert_eq!(visible_names(list), ["Finder", "Microsoft Outlook", "Google Chrome"]);
        assert!(visible_names("").is_empty());
    }

    #[test]
    fn sounds_whisper_writes_are_not_requests() {
        assert_eq!(without_noise("*sad*"), "");
        assert_eq!(without_noise("[Music]"), "");
        assert_eq!(without_noise("(upbeat music) ♪"), "");
        assert_eq!(without_noise("Uh..."), "");
        assert_eq!(without_noise("Hmm, um."), "");
        assert_eq!(without_noise("Thank you."), "");
        assert_eq!(without_noise("[Music] Play Zara Zara"), "Play Zara Zara");
        assert_eq!(without_noise("Uh, open Outlook."), "Uh, open Outlook.");
    }

    #[test]
    fn its_own_words_are_not_an_interruption() {
        let saying = "You have 1600 messages on Teams, and two of them mention you.";
        assert!(echoes("messages on teams and two of them", saying));
        assert!(!echoes("Which two mention me?", saying));
        assert!(!echoes("Two", saying));
        assert!(!echoes("Open the first one of them", saying));
    }

    #[test]
    fn the_brain_is_told_where_it_was_cut_off() {
        assert!(cut_in_note("You have 1600 messages.").contains("broke off at \"You have 1600 messages.\""));
        assert!(cut_in_note(" ").contains("broke off."));
    }

    #[test]
    fn words_said_to_the_agent_are_left_out_of_the_meeting() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let spans = vec![(at(10_000), at(14_000))];
        assert!(mostly_within(&spans, at(10_500), at(13_800)), "the request itself");
        assert!(mostly_within(&spans, at(9_500), at(14_000)), "with a moment of the meeting before it");
        assert!(!mostly_within(&spans, at(2_000), at(10_400)), "meeting talk that runs into it stays");
        assert!(!mostly_within(&spans, at(20_000), at(25_000)));
    }

    #[test]
    fn a_meeting_that_can_hear_you_makes_the_wake_word_doubtful() {
        assert!(Call::Open.note(Kind::Wake).unwrap().contains("may have been said to the"));
        assert!(!Call::Open.note(Kind::Key).unwrap().contains("may have been"), "the key is always for whisp");
        assert!(!Call::Muted.note(Kind::Wake).unwrap().contains("may have been"));
        assert_eq!(Call::None.note(Kind::Wake), None);
    }

    #[test]
    fn its_own_voice_is_not_the_wake_word() {
        assert!(sounds_like_wake_word("whisp's settings are open."));
        assert!(sounds_like_wake_word("Whisper is playing."));
        assert!(!sounds_like_wake_word("The server is up on port 3000."));
    }

    /// At work, and about to delete that file.
    fn asked_to_delete(name: &str) -> (Desk, PathBuf) {
        let d = Desk::new(name, "clean up");
        d.s.quiet.store(true, Ordering::Relaxed);
        // Not `temp_dir()`: a Mac's is a folder whisp may not delete in, so it wouldn't even ask.
        let file = PathBuf::from(format!("/tmp/whisp-yes-{name}-{}", std::process::id()));
        std::fs::write(&file, "").unwrap();
        d.order(Order::Step(Box::leak(format!("rm {}", file.display()).into_boxed_str())));
        let started = Instant::now();
        while d.s.core.tools.question.waits().is_none() {
            assert!(started.elapsed() < SOON);
            std::thread::sleep(Duration::from_millis(1));
        }
        (d, file)
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn the_key_the_name_and_the_button_answer_a_question() {
        for (kind, said, yes) in [(Kind::Key, "Yes.", true), (Kind::Wake, "Delete it.", true), (Kind::Key, "No.", false), (Kind::Wake, "No, the other folder.", false), (Kind::App, "", true)] {
            let (mut d, file) = asked_to_delete("answers");
            if said.is_empty() {
                // Later than the click that was on its way to the card before.
                d.s.core.tools.question.click(yes, Instant::now() + Duration::from_secs(1));
            } else {
                d.hears(kind, said, Is::Unsure);
                // The recording for the answer may have heard it too, and been first.
                assert!(d.s.queue.is_empty());
            }
            let told = d.told();
            assert_eq!((file.exists(), told.contains("did not say yes")), (!yes, !yes), "{said}: {told}");
            assert_eq!(told.contains("The user just said: \"No, the other folder.\""), said.contains("folder"), "{told}");
            assert!(d.s.core.tools.question.waits().is_none());
            d.s.on_escape();
            let _ = std::fs::remove_file(file);
        }
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn no_clear_answer_is_never_a_yes() {
        let (mut d, file) = asked_to_delete("unclear");
        assert!(!d.s.others.talk());
        for _ in 0..2 {
            d.hears(Kind::CutIn, "", Is::Another);
        }
        assert!(d.s.others.talk(), "their words are left out, but they do talk");
        // The office goes on while it asks, and after.
        for said in meant::testing::lines(meant::testing::OFFICE_TALK).into_iter().chain(["Yes.", "Delete it."]) {
            for whose in [Is::Another, Is::Unsure] {
                d.s.around.doubt("");
                d.hears(Kind::CutIn, said, whose);
                d.s.end_pause();
            }
        }
        d.hears(Kind::FollowUp, "Delete it.", Is::Unsure);
        let waits = |d: &Desk| d.s.core.tools.question.waits().is_some();
        assert!(waits(&d) && file.exists());
        // Stopped: nothing waits for a yes any more.
        d.s.on_escape();
        assert!(!d.told().contains("Yes") && file.exists());
        assert!(!waits(&d));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn a_question_says_what_counts_when_others_talk() {
        let q = "press \"Send\" in Mail (send)";
        assert_eq!(aloud(q, false), q);
        assert_eq!(aloud(q, true), "press \"Send\" in Mail (send)? Say \"send it\", or no.");
        let others = Others::default();
        others.heard();
        assert!(!others.talk(), "one sentence is not talk");
        others.heard();
        assert!(others.talk());
        assert_eq!(call_it(true, "fn", "send it"), "say \"Hey Wisp, send it\"");
        assert_eq!(call_it(false, "fn", ""), "hold fn");
    }

    #[test]
    fn a_short_sound_that_means_nothing_is_read_again_for_a_hindi_stop() {
        let names = ["wisp".to_owned()];
        // What the model wrote without hints and with them: gives what whisp takes, and how often it read.
        let sure_reads = |plain: &str, hinted: &str, sure: f32, secs: f32, voice: Is, over: bool| {
            let times = std::cell::Cell::new(0);
            let read = |hints: &[String]| {
                times.set(times.get() + 1);
                Some(if hints.is_empty() { (plain.to_owned(), 0.4) } else { (hinted.to_owned(), sure) })
            };
            let said = Said { sound: vec![0.1; (secs * 16_000.0) as usize], voice, over };
            (read_unasked(&said, &names, &read).unwrap(), times.get())
        };
        let reads = |plain: &str, hinted: &str, secs: f32, voice: Is, over: bool| sure_reads(plain, hinted, 0.75, secs, voice, over);
        // "रुक जाओ" and "बस करो" over a colleague at 2 m, by whisp's own model.
        for (plain, hinted, stop) in [
            ("My database.", "Ruko.", "Ruko."),
            ("For a second.", "Ruk jao.", "Ruko."),
            ("Good job.", "Ruko. Ruko.", "Ruko."),
            ("Busker.", "Bas karo..", "Bas karo."),
        ] {
            assert_eq!(reads(plain, hinted, 1.4, Is::Them, true), (stop.to_owned(), 2));
            assert_eq!(reads(plain, hinted, 3.0, Is::Them, true), (plain.to_owned(), 1), "a sentence is no lone stop");
            assert_eq!(reads(plain, hinted, 1.4, Is::Them, false), (plain.to_owned(), 1), "they are still talking");
        }
        // A colleague's "हाँ, भेज दो", "मत करो यार" and "मुझे भी नहीं बताया": what the hints made of them.
        for (plain, hinted) in [("Huh, vegeto.", "Ruko."), ("What career?", "Ruko."), ("I don't know.", "Bas karo..")] {
            for voice in [Is::Unsure, Is::Another] {
                assert_eq!(reads(plain, hinted, 1.4, voice, true), (plain.to_owned(), 1), "{plain}");
            }
        }
        // A colleague's "छोड़ो ना": the hint, but Whisper was not sure of it.
        assert_eq!(sure_reads("Chulu na.", "Ruko. Ruko.", 0.49, 1.4, Is::Them, true), ("Chulu na.".to_owned(), 2));
        assert_eq!(sure_reads("My database.", "Ruko.", 0.58, 1.4, Is::Them, true).0, "Ruko.");
        // Nothing but a stop is taken from the second reading.
        for hinted in ["My database.", "Ruko wala.", "Stop.", "Haan.", "Okay.", "", "I said ruko to him."] {
            assert_eq!(reads("My database.", hinted, 1.4, Is::Them, true), ("My database.".to_owned(), 2), "{hinted}");
        }
        // Words that mean something already are read once.
        for plain in ["Stop.", "Ruko.", "No, the other file.", "Okay.", "Haan.", "", "Wisp, open Slack."] {
            assert_eq!(reads(plain, "Ruko.", 1.4, Is::Them, true), (plain.to_owned(), 1), "{plain}");
        }
    }

    #[test]
    fn a_lone_yes_is_heard_in_english_unless_a_language_was_chosen() {
        for hint in ANSWERS {
            // Written into near-silence it is no yes to a send in a voice nobody vouched for.
            assert_ne!(meant::answer(hint, How::Unasked(Is::Unsure), false, "press \"Send\" in Mail (send)"), Answer::Yes, "{hint}");
        }
        assert_eq!(answer_language("auto"), "en");
        assert_eq!(answer_language("hi"), "hi");
    }

    #[test]
    fn questions_want_an_answer() {
        assert!(asks_for_answer("open outlook and check if there are any unread in my inbox"));
        assert!(asks_for_answer("How many tabs are open"));
        assert!(asks_for_answer("is the build done"));
        assert!(asks_for_answer("Asha sent me a message on Teams, check what it is about."));
        assert!(asks_for_answer("did Rohan reply?"));
        assert!(!asks_for_answer("open outlook"));
        assert!(!asks_for_answer("play some music"));
        assert!(!asks_for_answer("on Teams send Asha hi"));
        assert!(!asks_for_answer("start Wakanda"));
        assert!(!asks_for_answer("open WhatsApp"));
    }

    #[test]
    fn known_people_are_names_only_most_met_first() {
        let mut profiles = crate::profiles::Profiles::default();
        for (name, meetings) in [("Rohan Das (Payments, Acme)", 2), ("Asha Verma", 9), ("Speaker 2", 30)] {
            profiles.people.insert(name.into(), crate::profiles::Profile { meetings, ..Default::default() });
        }
        let mut voices = crate::voices::Voices::default();
        voices.voices.insert("asha verma".into(), Default::default());
        voices.voices.insert("Meera Iyer".into(), Default::default());
        assert_eq!(known_people(&profiles, &voices, 10), ["Asha Verma", "Rohan Das", "Meera Iyer"]);
        assert_eq!(known_people(&profiles, &voices, 1), ["Asha Verma"]);
    }
}
