//! The voice agent: talk to whisp and it answers aloud and does things on the Mac.
//!
//! Hold the agent's key and speak (or tap it, or say "wisp"). What you said is transcribed on
//! the Mac, a brain (Bedrock, or the Claude Code you have signed in) works out what to do with
//! whisp's tools, and the answer is spoken sentence by sentence while it works. Press the key
//! again to cut in, or Escape to stop it. After it answers it keeps listening for a few
//! seconds, so a reply needs no key.
//!
//! Long jobs (dev servers, builds) run in the background and whisp speaks up when they are
//! ready or stop. Nothing here runs until the agent is switched on (`whisp agent on`), and
//! when it waits it holds no model and no Claude Code process: only the key listener (and the
//! small wake word model, if that is on).

pub mod activity;
pub mod appmap;
pub mod brain;
pub mod claude_code;
pub mod mcp;
pub mod memory;
pub mod policy;
pub mod projects;
pub mod shell;
pub mod speech;
pub mod tasks;
pub mod tools;
pub mod uiplan;
pub mod wake;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use tokio::runtime::Runtime;

use crate::audio::{self, MicRecorder, SharedBuffer};
use crate::config::{self, Config};
use crate::dictation::{Action, Gesture};
use crate::live::{display_level, Heard, Pause};
use crate::platform::{self, KeyEvent};
use crate::shortcut::{self as keys, Shortcuts};
use crate::stt::{self, Options, Transcriber};
use crate::{dictionary, overlay};

use brain::{Brain, BedrockModel, Conversation};
use claude_code::{ClaudeCode, NotSignedIn};
use memory::Memory;
use policy::{Mode, Policy};
use speech::{Speaker, Splitter};
use tasks::{Note, Tasks};
use tools::{Front, Toolbox};

/// A pause this long ends what you are saying to the agent.
const PAUSE_S: f32 = 1.2;
/// A yes/no answer is short: stop listening for it after this long.
const ANSWER_S: f32 = 7.0;

/// The agent's own folder: memory, background tasks, the app map, Claude Code's settings.
pub fn dir() -> PathBuf {
    config::data_dir().join("agent")
}

/// Everything a request needs, shared by the voice session and `whisp ask`.
struct Core {
    cfg: Arc<Config>,
    tools: Arc<Toolbox>,
    brain: Mutex<Box<dyn Brain>>,
    /// Set when the brain in use is Claude Code chosen by "auto", so it may fall back.
    may_fall_back: AtomicBool,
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
        });
        // The app map is read from its file at once and rescanned when a day old.
        *tools.apps.write().unwrap_or_else(|e| e.into_inner()) = appmap::AppMap::load_or_scan(&app_file, &home);
        let brain = choose_brain(&cfg, tools.clone(), &system(&cfg, &tools), rt)?;
        log::info!("agent brain: {}", brain.label());
        let auto = a.brain.trim().eq_ignore_ascii_case("auto") && brain.label().starts_with("Claude Code");
        Ok(Arc::new(Self { cfg, tools, brain: Mutex::new(brain), may_fall_back: AtomicBool::new(auto), rt }))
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
        format!("<context>Now: {now}. App in front: {front}. Background tasks: {tasks}</context>\n")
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
    brain::system_prompt(&cfg.meeting.my_name, &apps, &tools.memory.render(), &names.join(", "), tools.screenshots)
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

/// Reads a spoken yes or no. `None` when it is neither.
pub fn yes_or_no(text: &str) -> Option<bool> {
    let t = text.to_lowercase();
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let has = |list: &[&str]| words.iter().any(|w| list.contains(w));
    let phrase = |list: &[&str]| list.iter().any(|p| t.contains(p));
    let no = has(&["no", "nope", "nah", "don't", "dont", "stop", "cancel", "wait", "nahi", "mat", "never"]) || phrase(&["not now", "hold on"]);
    let yes = has(&["yes", "yeah", "yep", "yup", "sure", "ok", "okay", "haan", "ha", "correct", "confirm", "absolutely", "please"])
        || phrase(&["go ahead", "do it", "send it", "sounds good", "that's right", "of course", "kar do"]);
    match (yes, no) {
        (true, false) => Some(true),
        (_, true) => Some(false),
        _ => None,
    }
}

/// Records until a pause after speech, or until `limit` seconds, from the default microphone.
fn record_answer(limit: f32, cancel: &AtomicBool) -> Result<Vec<f32>> {
    let rec = MicRecorder::start()?;
    let mut pause = Pause::new(None);
    let mut read = 0;
    let mut levels = Vec::new();
    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        if cancel.load(Ordering::Relaxed) || started.elapsed().as_secs_f32() > limit {
            break;
        }
        let fresh = rec.buffer.copy_from(read);
        read += fresh.len();
        let secs = fresh.len() as f32 / rec.buffer.rate.max(1) as f32;
        if secs <= 0.0 {
            continue;
        }
        let rms = audio::rms(&fresh);
        push_level(&mut levels, display_level(rms));
        if overlay_on() {
            overlay::show(&overlay::State { phase: overlay::Phase::Asking, levels: levels.clone(), hands_free: true, ..Default::default() });
        }
        if pause.frame(rms, secs, Some(1.0)) == Heard::Done && pause.heard_speech() {
            break;
        }
    }
    Ok(rec.finish())
}

fn push_level(levels: &mut Vec<f32>, level: f32) {
    levels.push(level);
    if levels.len() > overlay::LEVELS {
        levels.remove(0);
    }
}

fn overlay_on() -> bool {
    config::live().is_none_or(|c| c.dictation.overlay)
}

/// Turns audio into text with the dictation settings (language, words, replacements).
fn hear(cfg: &Config, stt: &Transcriber, audio: &[f32]) -> Result<String> {
    let dict = &dictionary::dictation_replacements(cfg);
    let words = dictionary::dictation_vocabulary(cfg);
    let opts = Options { language: &cfg.dictation.language, words: &words, vad: false };
    let pieces = stt.transcribe(audio, &opts)?;
    Ok(dictionary::apply(stt::join_text(&pieces).trim(), dict))
}

/// The voice session's way of telling the user things and asking them.
struct VoiceFront {
    cfg: Arc<Config>,
    stt: Arc<Transcriber>,
    speaker: Arc<Speaker>,
    /// In a call: nothing is said aloud.
    quiet: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

impl Front for VoiceFront {
    fn acting(&self, what: &str) {
        log::info!("agent: {what}");
        if overlay_on() {
            overlay::show(&overlay::State { phase: overlay::Phase::Acting, text: what.to_owned(), ..Default::default() });
        }
    }

    fn confirm(&self, question: &str) -> bool {
        log::info!("agent asks: {question}");
        if overlay_on() {
            overlay::show(&overlay::State { phase: overlay::Phase::Asking, text: question.to_owned(), hands_free: true, ..Default::default() });
        }
        // Whatever it was saying first, then the question.
        while self.speaker.speaking() && !self.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(40));
        }
        if !self.quiet.load(Ordering::Relaxed) {
            self.speaker.say(question);
            while self.speaker.speaking() && !self.cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        for attempt in 0..2 {
            if self.cancel.load(Ordering::Relaxed) {
                return false;
            }
            let heard = record_answer(ANSWER_S, &self.cancel).and_then(|a| hear(&self.cfg, &self.stt, &a));
            match heard.as_deref().map(yes_or_no) {
                Ok(Some(answer)) => {
                    log::info!("agent heard {}", if answer { "yes" } else { "no" });
                    return answer;
                }
                Ok(None) if attempt == 0 => {
                    if !self.quiet.load(Ordering::Relaxed) {
                        self.speaker.say("Sorry, yes or no?");
                        self.speaker.wait();
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    log::warn!("agent: could not hear the answer: {e:#}");
                    break;
                }
            }
        }
        // Silence, or not clear: the safe answer.
        false
    }
}

/// Answers on the terminal (`whisp ask`).
struct TerminalFront;

impl Front for TerminalFront {
    fn acting(&self, what: &str) {
        eprintln!("  · {what}");
    }

    fn confirm(&self, question: &str) -> bool {
        use std::io::{BufRead, IsTerminal, Write};
        if !std::io::stdin().is_terminal() {
            eprintln!("  ? {question} (no terminal to answer in: no)");
            return false;
        }
        eprint!("  ? {question} [y/N] ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        yes_or_no(&line).unwrap_or(false) || line.trim().eq_ignore_ascii_case("y")
    }
}

/// `whisp ask "…"`: one typed request, the answer printed as it comes (and spoken with `say`).
pub fn ask(cfg: Arc<Config>, text: &str, say: bool, rt: &'static Runtime) -> Result<()> {
    let setup = Instant::now();
    let (notes_tx, notes) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let core = Core::new(cfg.clone(), Arc::new(TerminalFront), notes_tx, cancel.clone(), rt)?;
    let speaker = say.then(|| Speaker::new(&cfg.agent.voice, cfg.agent.rate));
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
    let input = format!("{}{text}", core.context());
    activity::log().begin("typed", text);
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
    Key(KeyEvent),
    Escape,
    Wake(wake::Capture),
    Note(Note),
    /// The recording with this id heard a pause after speech.
    Paused(u64),
    /// The follow-up recording with this id heard nothing.
    Silent(u64),
    /// The request with this id is over; listen for a reply when true.
    Done(u64, bool),
    Tick,
    /// Listen for a request now, hands-free (from whisp's window).
    Listen,
    /// Switch the agent off.
    Stop,
}

/// The running voice agent, for the shortcut thread to talk to.
#[derive(Clone)]
pub struct Handle {
    tx: Sender<Event>,
}

impl Handle {
    pub fn key(&self, event: KeyEvent) {
        let _ = self.tx.send(Event::Key(event));
    }

    pub fn escape(&self) {
        let _ = self.tx.send(Event::Escape);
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
        if let Some(h) = self.handle().as_ref() {
            h.key(event);
        }
    }

    pub fn escape(&self) {
        if let Some(h) = self.handle().as_ref() {
            h.escape();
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
}

impl Source {
    fn buffer(&self) -> SharedBuffer {
        match self {
            Source::Mic(r) => r.buffer.clone(),
            Source::Wake(c) => c.buffer(),
        }
    }

    fn finish(self) -> Vec<f32> {
        match self {
            Source::Mic(r) => r.finish(),
            Source::Wake(c) => c.finish(),
        }
    }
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
}

impl Kind {
    fn source(self) -> &'static str {
        match self {
            Kind::Key => "key",
            Kind::Wake => "wake word",
            Kind::FollowUp => "follow-up",
            Kind::App => "whisp window",
        }
    }
}

struct Recording {
    id: u64,
    kind: Kind,
    source: Source,
    _meter: MeterStop,
    /// Hands-free (the meter may end it).
    free: Arc<AtomicBool>,
}

/// Stops a recording's meter when the recording goes away.
struct MeterStop(Arc<AtomicBool>);

impl Drop for MeterStop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

struct Working {
    id: u64,
    cancel: Arc<AtomicBool>,
}

/// What a request is made of.
enum Input {
    Audio { audio: Vec<f32>, kind: Kind },
    Note(Note),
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
    gesture: Gesture,
    /// The key was pressed to end a keyless recording: its release means nothing.
    swallow_up: bool,
    recording: Option<Recording>,
    working: Option<Working>,
    waiting_notes: Vec<Note>,
    last_active: Instant,
    /// The conversation was already forgotten for being idle.
    fresh: bool,
    ticks: u64,
    /// Whether whisp is busy (or in a call), so the wake word is ignored.
    busy: Arc<AtomicBool>,
    _wake: Option<wake::Listener>,
}

/// Starts the voice agent on its own threads.
pub fn start(cfg: Arc<Config>, stt: Arc<Transcriber>, rt: &'static Runtime) -> Result<Handle> {
    let (tx, rx) = mpsc::channel::<Event>();
    let (notes_tx, notes_rx) = mpsc::channel::<Note>();
    let speaker = Arc::new(Speaker::new(&cfg.agent.voice, cfg.agent.rate));
    let quiet = Arc::new(AtomicBool::new(false));
    // One flag for the life of the session: each request clears it as it starts.
    let cancel = Arc::new(AtomicBool::new(false));
    let front = Arc::new(VoiceFront { cfg: cfg.clone(), stt: stt.clone(), speaker: speaker.clone(), quiet: quiet.clone(), cancel: cancel.clone() });
    let core = Core::new(cfg.clone(), front, notes_tx, cancel.clone(), rt)?;
    shell::warm();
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
    let busy = Arc::new(AtomicBool::new(false));
    let wake = if cfg.agent.wake_word { start_wake(&cfg, busy.clone(), tx.clone()) } else { None };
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
        gesture: Gesture::default(),
        swallow_up: false,
        recording: None,
        working: None,
        waiting_notes: Vec::new(),
        last_active: Instant::now(),
        fresh: true,
        ticks: 0,
        busy,
        _wake: wake,
    };
    std::thread::Builder::new().name("whisp-agent".into()).spawn(move || session.run(rx))?;
    Ok(Handle { tx })
}

fn start_wake(cfg: &Config, busy: Arc<AtomicBool>, tx: Sender<Event>) -> Option<wake::Listener> {
    let (heard_tx, heard_rx) = mpsc::channel();
    match wake::start(&cfg.models.dir, &cfg.agent.wake_words, &cfg.agent.wake_mic, busy, heard_tx) {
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
                Event::Key(k) => self.on_key(k),
                Event::Escape => self.on_escape(),
                Event::Wake(capture) => {
                    if self.recording.is_none() && self.working.is_none() {
                        self.start_recording(Kind::Wake, Some(capture));
                    }
                }
                Event::Paused(id) | Event::Silent(id) if self.recording.as_ref().is_some_and(|r| r.id == id) => {
                    let silent = matches!(event, Event::Silent(_));
                    let rec = self.recording.take();
                    if silent {
                        drop(rec);
                        overlay::hide();
                    } else if let Some(rec) = rec {
                        self.finish(rec);
                    }
                }
                Event::Paused(_) | Event::Silent(_) => {}
                Event::Note(n) => {
                    self.waiting_notes.push(n);
                    self.pass_on_notes();
                }
                Event::Done(id, listen) => {
                    if self.working.as_ref().is_some_and(|w| w.id == id) {
                        self.working = None;
                        self.last_active = Instant::now();
                        if listen && self.cfg.agent.follow_up_seconds > 0.0 && self.recording.is_none() && !self.quiet.load(Ordering::Relaxed) {
                            self.start_recording(Kind::FollowUp, None);
                        } else if self.recording.is_none() {
                            overlay::hide();
                        }
                        self.pass_on_notes();
                    }
                }
                Event::Tick => self.tick(),
                Event::Listen => {
                    if self.recording.is_none() {
                        self.speaker.stop();
                        self.start_recording(Kind::App, None);
                    }
                }
                Event::Stop => {
                    self.shut_down();
                    return;
                }
            }
            let busy = self.recording.is_some() || self.working.is_some() || self.speaker.speaking() || self.quiet.load(Ordering::Relaxed);
            self.busy.store(busy, Ordering::Relaxed);
        }
    }

    /// Switched off: stop listening, talking and working, and close Claude Code.
    fn shut_down(&mut self) {
        self.recording = None;
        self.speaker.stop();
        if let Some(w) = self.working.take() {
            w.cancel.store(true, Ordering::Relaxed);
        }
        self.current.store(0, Ordering::SeqCst);
        self._wake = None;
        self.busy.store(false, Ordering::Relaxed);
        overlay::hide();
        let core = self.core.clone();
        std::thread::spawn(move || core.brain.lock().unwrap_or_else(|e| e.into_inner()).shutdown());
        log::info!("agent off");
    }

    fn next_id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn on_key(&mut self, k: KeyEvent) {
        // A recording the key did not start: a press ends it, like a hands-free one.
        if let Some(rec) = &self.recording {
            if rec.kind != Kind::Key {
                if k == KeyEvent::Down {
                    self.swallow_up = true;
                    if let Some(rec) = self.recording.take() {
                        self.finish(rec);
                    }
                }
                return;
            }
        }
        if k == KeyEvent::Up && std::mem::take(&mut self.swallow_up) {
            return;
        }
        match self.gesture.on(k, Instant::now()) {
            Some(Action::Start) => {
                // Cut in: stop talking at once. The work goes on until the new request is in.
                self.speaker.stop();
                self.start_recording(Kind::Key, None);
            }
            Some(Action::Finish) => {
                if let Some(rec) = self.recording.take() {
                    self.finish(rec);
                }
            }
            Some(Action::Cancel) => {
                self.recording = None;
                overlay::hide();
            }
            None => {}
        }
        if let Some(rec) = &self.recording {
            rec.free.store(self.gesture.hands_free(), Ordering::Relaxed);
        }
    }

    fn on_escape(&mut self) {
        let anything = self.recording.is_some() || self.working.is_some() || self.speaker.speaking();
        if !anything {
            return;
        }
        log::info!("agent stopped");
        if self.working.is_some() {
            activity::log().add(activity::Kind::Failed, "Stopped by you", "", false);
        }
        self.recording = None;
        self.gesture = Gesture::default();
        self.speaker.stop();
        if let Some(w) = &self.working {
            w.cancel.store(true, Ordering::Relaxed);
        }
        overlay::hide();
    }

    fn start_recording(&mut self, kind: Kind, capture: Option<wake::Capture>) {
        self.last_active = Instant::now();
        let source = match capture {
            Some(c) => Source::Wake(c),
            None => match MicRecorder::start() {
                Ok(r) => Source::Mic(r),
                Err(e) => {
                    log::error!("microphone: {e:#}");
                    return;
                }
            },
        };
        if matches!(kind, Kind::Key | Kind::App) && self.cfg.dictation.sounds {
            platform::play_sound("Tink");
        }
        let id = self.next_id();
        let meter_stop = Arc::new(AtomicBool::new(false));
        let free = Arc::new(AtomicBool::new(kind != Kind::Key));
        let follow_up = (kind == Kind::FollowUp).then_some(self.cfg.agent.follow_up_seconds);
        {
            let (buffer, stop, free, tx) = (source.buffer(), meter_stop.clone(), free.clone(), self.tx.clone());
            let quieter = self.cfg.dictation.only_my_voice.then_some(self.cfg.dictation.background_db);
            std::thread::Builder::new()
                .name("whisp-agent-meter".into())
                .spawn(move || meter(id, buffer, stop, free, follow_up, quieter, tx))
                .ok();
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
        self.recording = Some(Recording { id, kind, source, _meter: MeterStop(meter_stop), free });
    }

    fn finish(&mut self, rec: Recording) {
        let kind = rec.kind;
        let Recording { source, _meter, .. } = rec;
        drop(_meter);
        if matches!(kind, Kind::Key | Kind::App) && self.cfg.dictation.sounds {
            platform::play_sound("Pop");
        }
        let audio = source.finish();
        self.begin(Input::Audio { audio, kind });
    }

    /// Starts a request on a worker thread. A request already running is stopped first: the
    /// conversation keeps what it had said.
    fn begin(&mut self, input: Input) {
        if let Some(w) = self.working.take() {
            w.cancel.store(true, Ordering::Relaxed);
        }
        self.last_active = Instant::now();
        self.fresh = false;
        let id = self.next_id();
        self.current.store(id, Ordering::SeqCst);
        // The tools share one cancel flag; the new request clears it once the old one has let
        // go of the brain (it stops within moments).
        let cancel = self.cancel.clone();
        let work = Worker {
            cfg: self.cfg.clone(),
            stt: self.stt.clone(),
            core: self.core.clone(),
            speaker: self.speaker.clone(),
            quiet: self.quiet.clone(),
            cancel: cancel.clone(),
            tx: self.tx.clone(),
            current: self.current.clone(),
            id,
        };
        self.working = Some(Working { id, cancel });
        std::thread::Builder::new().name("whisp-agent-turn".into()).spawn(move || work.run(input)).ok();
    }

    /// Tells the user about background tasks once nothing else is going on.
    fn pass_on_notes(&mut self) {
        if self.waiting_notes.is_empty() || self.recording.is_some() || self.working.is_some() {
            return;
        }
        let notes = std::mem::take(&mut self.waiting_notes);
        let joined = Note {
            task: notes.iter().map(|n| n.task.as_str()).collect::<Vec<_>>().join(", "),
            text: notes.into_iter().map(|n| format!("{}: {}", n.task, n.text)).collect::<Vec<_>>().join("\n"),
        };
        self.begin(Input::Note(joined));
    }

    fn tick(&mut self) {
        self.ticks += 1;
        let idle = self.recording.is_none() && self.working.is_none() && !self.speaker.speaking();
        if self.cfg.agent.quiet_in_calls && self.ticks % 5 == 0 {
            let in_call = platform::call_state(&self.cfg.meeting.apps).map(|s| s.in_call).unwrap_or(false);
            if self.quiet.swap(in_call, Ordering::Relaxed) != in_call {
                log::info!("agent: {}", if in_call { "in a call, answering in the overlay only" } else { "call over, answering aloud again" });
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
                }
                log::info!("agent: idle, conversation forgotten");
            });
        }
    }
}

/// Watches a recording's level: shows it, and says when a hands-free one has ended.
fn meter(id: u64, buffer: SharedBuffer, stop: Arc<AtomicBool>, free: Arc<AtomicBool>, follow_up: Option<f32>, quieter: Option<f32>, tx: Sender<Event>) {
    let mut pause = Pause::new(quieter);
    let mut read = 0;
    let mut levels = Vec::new();
    let started = Instant::now();
    let show = overlay_on();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
        let fresh = buffer.copy_from(read);
        read += fresh.len();
        let secs = fresh.len() as f32 / buffer.rate.max(1) as f32;
        if secs <= 0.0 {
            continue;
        }
        let rms = audio::rms(&fresh);
        push_level(&mut levels, display_level(rms));
        let hands_free = free.load(Ordering::Relaxed);
        let heard = pause.frame(rms, secs, hands_free.then_some(PAUSE_S));
        if show {
            overlay::show(&overlay::State {
                phase: overlay::Phase::Listening,
                levels: levels.clone(),
                hands_free,
                seconds: started.elapsed().as_secs_f32(),
                title: "whisp".into(),
                ..Default::default()
            });
        }
        if let Some(wait) = follow_up {
            if !pause.heard_speech() && started.elapsed().as_secs_f32() > wait {
                let _ = tx.send(Event::Silent(id));
                return;
            }
        }
        if hands_free && heard == Heard::Done {
            let _ = tx.send(if pause.heard_speech() { Event::Paused(id) } else { Event::Silent(id) });
            return;
        }
    }
}

struct Worker {
    cfg: Arc<Config>,
    stt: Arc<Transcriber>,
    core: Arc<Core>,
    speaker: Arc<Speaker>,
    quiet: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    tx: Sender<Event>,
    current: Arc<AtomicU64>,
    id: u64,
}

impl Worker {
    fn still_wanted(&self) -> bool {
        self.current.load(Ordering::SeqCst) == self.id
    }

    fn run(self, input: Input) {
        let listen = self.handle(input).unwrap_or_else(|e| {
            log::error!("agent: {e:#}");
            activity::log().add(activity::Kind::Failed, &format!("{e:#}"), "", true);
            let short = format!("{e}").lines().next().unwrap_or("").chars().take(140).collect::<String>();
            self.say_now(&format!("Sorry, that didn't work. {short}"));
            false
        });
        let _ = self.tx.send(Event::Done(self.id, listen));
    }

    fn show(&self, phase: overlay::Phase, text: &str) {
        if overlay_on() {
            overlay::show(&overlay::State { phase, text: text.to_owned(), title: "whisp".into(), ..Default::default() });
        }
    }

    fn say_now(&self, text: &str) {
        self.show(overlay::Phase::Speaking, text);
        if !self.quiet.load(Ordering::Relaxed) && self.cfg.agent.speak {
            self.speaker.say(&speech::speakable(text));
            self.wait_speaking();
        } else {
            std::thread::sleep(Duration::from_millis(2_500));
        }
    }

    fn wait_speaking(&self) {
        while self.speaker.speaking() {
            if self.cancel.load(Ordering::Relaxed) {
                self.speaker.stop();
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// Runs one request. True when whisp should listen for a reply afterwards.
    fn handle(&self, input: Input) -> Result<bool> {
        // Wait until the brain is free (an earlier request was cut off and is winding down),
        // then this request owns the cancel flag.
        drop(self.core.brain.lock());
        if !self.still_wanted() {
            return Ok(false);
        }
        self.cancel.store(false, Ordering::Relaxed);
        let request = match input {
            Input::Audio { audio, kind } => {
                self.show(overlay::Phase::Transcribing, "");
                let started = Instant::now();
                let heard = hear(&self.cfg, &self.stt, &audio)?;
                log::info!("agent heard ({} ms): {heard}", started.elapsed().as_millis());
                let heard = if kind == Kind::Wake {
                    match wake::strip(&heard, &self.cfg.agent.wake_words) {
                        Some(rest) => rest,
                        None => {
                            log::info!("not the wake word after all");
                            overlay::hide();
                            return Ok(false);
                        }
                    }
                } else {
                    heard
                };
                if !heard.trim().is_empty() {
                    activity::log().begin(kind.source(), &heard);
                }
                if heard.trim().is_empty() {
                    if kind == Kind::Wake {
                        // Just the name: answer, and listen.
                        self.say_now("Yes?");
                        return Ok(true);
                    }
                    if matches!(kind, Kind::Key | Kind::App) {
                        self.show(overlay::Phase::Failed, "No speech heard");
                        std::thread::sleep(Duration::from_millis(1_200));
                    }
                    overlay::hide();
                    return Ok(false);
                }
                format!("{}<heard>{heard}</heard>", self.core.context())
            }
            Input::Note(note) => {
                activity::log().begin("background", &note.text);
                format!(
                "{}<background>{}</background>\nThis came from a background task, not from the user. Tell them in one short sentence, \
                 with the address if a server is up, and the error in a few words if something failed. Do not act unless it is \
                 clearly needed.",
                self.core.context(),
                note.text
            )
            }
        };
        if !self.still_wanted() {
            return Ok(false);
        }
        self.show(overlay::Phase::Thinking, "");
        let speak = self.cfg.agent.speak && !self.quiet.load(Ordering::Relaxed);
        let mut splitter = Splitter::default();
        let mut shown = String::new();
        let started = Instant::now();
        let mut first = None;
        let mut out = |piece: &str| {
            if first.is_none() && !piece.trim().is_empty() {
                first = Some(started.elapsed());
            }
            shown.push_str(piece);
            for sentence in splitter.push(piece) {
                if speak {
                    self.speaker.say(&speech::speakable(&sentence));
                }
            }
            self.show(overlay::Phase::Speaking, &shown.replace('\n', " "));
        };
        let said = self.core.turn(&request, &mut out, &self.cancel)?;
        activity::log().add(activity::Kind::Answer, &said, &format!("first words after {:.1} s, done in {:.1} s", first.unwrap_or_default().as_secs_f32(), started.elapsed().as_secs_f32()), false);
        if let Some(rest) = splitter.finish() {
            if speak {
                self.speaker.say(&speech::speakable(&rest));
            }
        }
        log::info!(
            "agent answered (first words {:.1} s, all {:.1} s): {said}",
            first.unwrap_or_default().as_secs_f32(),
            started.elapsed().as_secs_f32()
        );
        if speak {
            self.wait_speaking();
        } else if !said.is_empty() {
            self.show(overlay::Phase::Speaking, &said);
            std::thread::sleep(Duration::from_millis(1_500 + 40 * said.len().min(200) as u64));
        }
        // A reply is likely after a question; after a plain report it is still welcome.
        Ok(!self.cancel.load(Ordering::Relaxed) && !said.trim().is_empty())
    }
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
                    (true, false) => "on, but its model is missing (whisp models pull)".to_owned(),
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
            println!("remembers  {}", dir().join("agent-memory.json").display());
            Ok(())
        }
        other => bail!("unknown: whisp agent {other} (on, off or status)"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_and_no_are_heard() {
        assert_eq!(yes_or_no("Yes."), Some(true));
        assert_eq!(yes_or_no("Yeah, go ahead"), Some(true));
        assert_eq!(yes_or_no("Sure, send it."), Some(true));
        assert_eq!(yes_or_no("haan kar do"), Some(true));
        assert_eq!(yes_or_no("No."), Some(false));
        assert_eq!(yes_or_no("No, don't."), Some(false));
        assert_eq!(yes_or_no("Yes, no, wait"), Some(false), "doubt means no");
        assert_eq!(yes_or_no("Not now"), Some(false));
        assert_eq!(yes_or_no("what was the question"), None);
        assert_eq!(yes_or_no(""), None);
    }
}
