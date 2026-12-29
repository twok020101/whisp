//! Settings, read from `~/.config/whisp/config.toml`. Every field has a default, so the file is
//! optional. Credentials never live here: AWS access comes from the machine's own profiles.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct Config {
    pub dictation: Dictation,
    pub meeting: Meeting,
    pub models: Models,
    pub llm: Llm,
    pub update: Update,
    pub agent: Agent,
    pub sync: Sync,
    pub usage: Usage,
    pub logs: Logs,
    pub keep: Keep,
    /// USD per million tokens, keyed by (part of) a model ID, for the cost estimates. Models
    /// without an entry here are priced from LiteLLM's list, the way `ccusage` does.
    pub prices: BTreeMap<String, Price>,
}

/// Keeping whisp up to date (also `whisp update`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Update {
    /// "install" (default): install a new version by itself, used from the next start.
    /// "notify": only say one is available. "off": never check.
    pub auto: String,
    /// Hours between checks.
    pub check_hours: u32,
}

impl Default for Update {
    fn default() -> Self {
        Self { auto: "install".into(), check_hours: 24 }
    }
}

/// Sharing how whisp is doing with its developer: numbers only, once a day (also `whisp usage`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// "yes": send the day's counts (docs/privacy.md lists every one of them). "no": never.
    /// Empty (default): not asked yet, and nothing is sent.
    pub share: String,
}

/// The same setup on your other Macs, through a folder you choose (also `whisp sync <folder>`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Sync {
    /// Folder every Mac can see (iCloud Drive, OneDrive, a git checkout). Empty: off.
    pub folder: String,
    /// Carry voiceprints and the words colleagues use too. Off by default: the folder then holds
    /// numbers that can recognise people by voice.
    pub people: bool,
}

/// What whisp writes into its own log (`whisp logs`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Logs {
    /// Writes down what was said, asked and answered, word for word, and keeps the last ten
    /// requests to the agent as sound, to find out why a word was misheard. Off, the log says how
    /// many words there were, not which, and no sound is kept.
    pub words: bool,
}

/// How long whisp keeps what it wrote down. 0, the default, keeps it until you delete it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Keep {
    /// Days until a meeting is deleted for good: its note with the transcript, and its voices.
    pub meetings_days: u32,
    /// Days until what you asked the agent, and what it did, is deleted.
    pub agent_days: u32,
}

/// The voice agent: talk to whisp and it answers aloud and does things on the Mac.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Agent {
    /// Off until you turn it on (`whisp agent on`): it can run commands and drive apps.
    pub enabled: bool,
    /// Shortcut to talk to it: hold to talk, or tap for hands-free. Same spellings as dictation.
    pub hotkey: String,
    /// Who does the thinking. "bedrock": your organization's model. "claude-code": the Claude
    /// Code installed and signed in on this Mac. "auto": Claude Code when it is installed,
    /// otherwise Bedrock.
    pub brain: String,
    /// Bedrock model for the agent.
    pub model: String,
    /// Model name passed to Claude Code ("haiku", "sonnet", "opus", or a full name).
    pub claude_code_model: String,
    /// Start Claude Code with your own Claude Code settings (hooks, instructions, plugins).
    /// Off by default: whisp's agent then starts in about a second and nothing from your coding
    /// setup changes how it behaves. Turn it on only if Claude Code needs those settings to
    /// reach its model (for example a Bedrock setup that lives in `~/.claude/settings.json`).
    pub claude_code_user_settings: bool,
    /// Let the model think before answering. Off is faster; turn on if it makes mistakes.
    pub think: bool,
    /// Answer aloud. Off shows the answer in the overlay and log only.
    pub speak: bool,
    /// "natural" (default): a lifelike local voice (Chatterbox Turbo) on Apple silicon. It is
    /// downloaded the first time (about 1 GB), uses about 1 GB of memory while talking and is
    /// unloaded when idle; until it is ready, and on Intel Macs, the macOS voice speaks.
    /// "system": always the macOS voice (`voice` and `rate` below).
    pub voice_engine: String,
    /// macOS voice to speak with (see `say -v ?`). Empty uses the system voice.
    pub voice: String,
    /// Speaking rate in words per minute.
    pub rate: u32,
    /// Listen for the wake word, so no key is needed. Uses the Mac's own microphone and a
    /// small local model; nothing is sent anywhere until the word is heard.
    pub wake_word: bool,
    /// What the wake word sounds like, as plain words.
    pub wake_words: Vec<String>,
    /// Microphone for the wake word: part of its name. The built-in one keeps AirPods in
    /// music quality (an open AirPods microphone drops them to call quality).
    pub wake_mic: String,
    /// After it answers, keep listening this many seconds for a reply without the key or the
    /// wake word. 0 turns it off.
    pub follow_up_seconds: f32,
    /// "risky" (default): ask before sending, deleting, installing, pushing and the like.
    /// "all": ask before anything that changes something. "never": don't ask (the never-list
    /// still applies).
    pub confirm: String,
    /// Let it look at the screen (a screenshot goes to the model: Bedrock or Claude Code) when
    /// reading an app as text is not enough. On by default since 2.0.2.
    pub screenshots: bool,
    /// Folders your projects live in, for "start <project>". Empty looks in the usual places.
    pub project_roots: Vec<PathBuf>,
    /// The only folders it may delete or overwrite files in.
    pub write_roots: Vec<PathBuf>,
    /// Forget the conversation (and stop Claude Code) after this many idle minutes.
    pub idle_minutes: u32,
    /// During a call: answer in the overlay only, never aloud. (The wake word still works, and
    /// what you say to the agent is left out of the meeting notes.)
    pub quiet_in_calls: bool,
    /// Do plain commands ("open Chrome", "play Tum Hi Ho", "next tab", a menu command by its exact
    /// name) at once by rule, without asking the model. A message is written this way too, and
    /// sent only after a yes. `false` sends every request to the model.
    pub instant: bool,
    /// Hands-free: how long a silence means you have finished speaking. Shorter answers sooner
    /// but may cut in when you stop to think. Between 0.5 and 3.
    pub pause_seconds: f32,
    /// Read what you said as soon as you pause, and let the words set the wait: about half a
    /// second after a whole command, longer when you stop on "and" or "um". `pause_seconds`
    /// stays the longest wait after a finished request. `false`: always wait `pause_seconds`.
    pub flexible_pause: bool,
    /// Begin on a request while it is still being said: the model gets what whisp has read so far and
    /// looks things up. Whatever changes, opens or sends something, and every word it says, waits
    /// until you have finished, and is thought over again when you said something else by then.
    pub early_start: bool,
    /// Also expect the people and channels named in the window in front, read on this Mac as you
    /// start speaking. Off until it is measured: a name the speech model expects is sometimes
    /// written when nobody said it.
    pub screen_names: bool,
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            enabled: false,
            hotkey: "right_command".into(),
            brain: "auto".into(),
            model: "global.anthropic.claude-haiku-5-5".into(),
            claude_code_model: "haiku".into(),
            claude_code_user_settings: false,
            think: false,
            speak: true,
            voice_engine: "natural".into(),
            voice: String::new(),
            rate: 230,
            wake_word: true,
            wake_words: vec!["wisp".into(), "whisp".into(), "hey wisp".into()],
            wake_mic: "built-in".into(),
            follow_up_seconds: 6.0,
            confirm: "risky".into(),
            screenshots: true,
            project_roots: Vec::new(),
            write_roots: Vec::new(),
            idle_minutes: 10,
            quiet_in_calls: true,
            instant: true,
            pause_seconds: 1.4,
            flexible_pause: true,
            early_start: true,
            screen_names: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub input: f64,
    pub output: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Dictation {
    /// Shortcut to dictate: a right-hand modifier held on its own (right_option, right_command,
    /// right_control, right_shift, fn) or a key combination such as "ctrl+option+d". Hold it to
    /// talk, or tap it for hands-free. "" turns it off. Also set in the UI's Shortcuts tab.
    pub hotkey: String,
    /// Language spoken while dictating ("en"), or "auto".
    pub language: String,
    /// Send the transcript through the organization's model before pasting.
    pub cleanup: bool,
    /// Your dictionary: names and terms Whisper should expect, and the cleanup should spell as
    /// given. Also edited in the UI's Dictionary tab.
    pub words: Vec<String>,
    /// Things Whisper keeps getting wrong, heard → written ("cube control" = "kubectl"). Applied
    /// to dictation and meeting transcripts, whole words, case ignored.
    pub replacements: BTreeMap<String, String>,
    /// A dictionary shared by your team: a TOML file with `words` and `[replacements]`, in a
    /// folder or repository you all have. whisp only reads it, and your own entries win.
    pub team_file: String,
    #[serde(skip)]
    pub team: crate::dictionary::Team,
    /// Also expect the names of your apps, command-line tools and projects, found on this Mac.
    pub mac_words: bool,
    /// Play a short sound when recording starts and stops.
    pub sounds: bool,
    /// Hands-free dictation (a tap of the key) finishes by itself after this many seconds of
    /// silence once you have said something. 0 turns it off (then the next press finishes it).
    pub auto_stop_seconds: f32,
    /// Show the words as you speak (re-transcribes the recent audio every few seconds).
    pub live_preview: bool,
    /// A small floating panel at the bottom of the screen while you dictate: the level, the
    /// words so far, the pause countdown, then what was pasted.
    pub overlay: bool,
    /// Keep only the voice of the person at the microphone. Voices well below yours (people
    /// talking behind you) and background noise are silenced before Whisper hears them, and,
    /// once whisp has learnt your voice, loud speech that isn't you too. Also applies to your
    /// side of a call (the microphone track).
    pub only_my_voice: bool,
    /// How much quieter than you a voice must be to count as background, in dB. Lower drops
    /// more: 12 suits most offices, 8 a crowded floor, 18 keeps a soft-spoken colleague nearby.
    pub background_db: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Meeting {
    /// Shortcut that starts and stops a meeting recording from any app, such as "ctrl+option+m".
    /// "" turns it off. Also set in the UI's Shortcuts tab.
    pub hotkey: String,
    /// Start recording on its own when a call starts in one of `apps`.
    pub auto_record: bool,
    /// The calling apps to watch, by the start of their bundle ID, and sites for calls in a
    /// browser (meet.google.com, web.whatsapp.com, teams.microsoft.com).
    pub apps: Vec<String>,
    /// Your name in transcripts (the microphone track).
    pub my_name: String,
    /// Language of meetings: "auto" detects it per turn (English and Hindi calls).
    pub language: String,
    /// Seconds of audio transcribed at a time while the call runs.
    pub chunk_seconds: u32,
    /// Seconds the calling app must stay off the microphone before the recording ends.
    pub end_after_seconds: u32,
    /// Folder the notes are written to.
    pub notes_dir: PathBuf,
    /// Tell the remote voices apart after the call (Speaker 1, Speaker 2, or the names you gave
    /// them) instead of labelling them all "Others". Runs on the Mac.
    pub speakers: bool,
    /// Remember a colleague's voice (as numbers, on this Mac) once whisp knows their name, to name
    /// them in the next call. Off also forgets the voices learnt so far; your own is kept.
    pub remember_voices: bool,
    /// Other ways your name is heard or spelled (nicknames, how Whisper writes it).
    pub name_heard_as: Vec<String>,
    /// When someone says your name during a call, show a catch-up of the last minutes.
    pub alert_on_name: bool,
    /// Minutes of the call the catch-up covers.
    pub catch_up_minutes: u32,
    /// Live captions in a small floating panel while a call is recorded: the last line said and
    /// the words being said now.
    pub captions: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Models {
    /// Folder holding the downloaded models.
    pub dir: PathBuf,
    /// Whisper model file name (ggml format).
    pub whisper: String,
    /// A second Whisper model, for the Hindi in a meeting (docs/speech-model.md). Downloaded the
    /// first time a meeting has Hindi in it, and only used beside whisp's own model. Empty: one
    /// model for everything.
    pub hindi: String,
    /// Voice activity model file name (ggml Silero), used to skip silence in meetings.
    pub vad: String,
    /// Speaker segmentation model folder (sherpa-onnx pyannote), for telling voices apart.
    pub segmentation: String,
    /// Speaker embedding model (sherpa-onnx), for recognising voices across meetings.
    pub speaker_embedding: String,
    /// Free the model after this many idle minutes (0 keeps it loaded).
    pub unload_after_minutes: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Llm {
    /// Where cleanup, meeting notes and catch-ups go. "auto" (default): Bedrock when this Mac has
    /// the AWS profile below, otherwise the Claude Code signed in on this Mac. "bedrock",
    /// "claude-code", "openai" or "none" pick one. Bedrock model IDs work for Claude Code too.
    /// "openai" is any server that speaks OpenAI's chat completions, at `base_url`; "auto" never
    /// picks it.
    pub provider: String,
    /// Address of that server: `http://localhost:11434/v1` for Ollama on this Mac, or your
    /// company's gateway, Azure, Vertex or OpenAI. Used only by `provider = "openai"`.
    pub base_url: String,
    /// Name of the environment variable that holds the server's key. Never the key itself.
    pub api_key_env: String,
    /// Or a command that prints the key (a Keychain item, `gcloud auth print-access-token`).
    pub api_key_command: String,
    /// AWS profile from ~/.aws/config.
    pub aws_profile: String,
    /// AWS Region for bedrock-runtime. Empty uses the profile's own Region.
    pub aws_region: String,
    /// Model for dictation cleanup.
    pub cleanup_model: String,
    /// Model for meeting notes.
    pub notes_model: String,
    /// Seconds to wait for cleanup before pasting the raw text instead.
    pub cleanup_timeout_seconds: u64,
    /// Turn model thinking off for cleanup where the model allows it (Claude Haiku 5.x
    /// thinks by default, which makes a short cleanup much slower).
    pub fast_cleanup: bool,
}


impl Default for Dictation {
    fn default() -> Self {
        Self {
            // Alt on its own opens the menus of many apps outside the Mac.
            hotkey: if cfg!(target_os = "macos") { "right_option" } else { "right_control" }.into(),
            language: "en".into(),
            cleanup: true,
            words: Vec::new(),
            replacements: BTreeMap::new(),
            team_file: String::new(),
            team: Default::default(),
            mac_words: true,
            sounds: true,
            auto_stop_seconds: 2.0,
            live_preview: true,
            overlay: true,
            only_my_voice: true,
            background_db: 12.0,
        }
    }
}

impl Default for Meeting {
    fn default() -> Self {
        Self {
            hotkey: "ctrl+option+m".into(),
            auto_record: true,
            apps: crate::calls::DEFAULT_APPS.iter().map(|a| (*a).to_owned()).collect(),
            my_name: "Me".into(),
            language: "auto".into(),
            chunk_seconds: 15,
            end_after_seconds: 20,
            notes_dir: default_notes_dir(),
            speakers: true,
            remember_voices: true,
            name_heard_as: Vec::new(),
            alert_on_name: true,
            catch_up_minutes: 5,
            captions: true,
        }
    }
}

/// whisp's own speech model (docs/speech-model.md).
pub const SPEECH_MODEL: &str = "ggml-large-v3-turbo-whisp-q5_0.bin";
/// The model that hears Hindi best, for the Hindi in a meeting (docs/speech-model.md).
pub const HINDI_MODEL: &str = "ggml-large-v3-turbo-thewhisper-q5_0.bin";
/// The one whisp used up to 2.6: OpenAI's Whisper as it is.
pub const OLD_SPEECH_MODEL: &str = "ggml-large-v3-turbo-q5_0.bin";

impl Default for Models {
    fn default() -> Self {
        Self {
            dir: data_dir().join("models"),
            whisper: SPEECH_MODEL.into(),
            hindi: HINDI_MODEL.into(),
            vad: "ggml-silero-v5.1.2.bin".into(),
            segmentation: "sherpa-onnx-pyannote-segmentation-3-0".into(),
            speaker_embedding: "3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx".into(),
            unload_after_minutes: 10,
        }
    }
}

impl Default for Llm {
    fn default() -> Self {
        Self {
            provider: "auto".into(),
            base_url: String::new(),
            api_key_env: String::new(),
            api_key_command: String::new(),
            aws_profile: "claude-code".into(),
            aws_region: String::new(),
            cleanup_model: "global.anthropic.claude-haiku-5-5".into(),
            notes_model: "global.anthropic.claude-sonnet-5-5".into(),
            cleanup_timeout_seconds: 4,
            fast_cleanup: true,
        }
    }
}

impl Models {
    pub fn whisper_path(&self) -> PathBuf {
        self.dir.join(&self.whisper)
    }
    /// Where the model for Hindi is or will be. None when it is off, or the main model is not
    /// whisp's own: a Mac given a smaller model should not load a large one beside it.
    pub fn hindi_path(&self) -> Option<PathBuf> {
        (!self.hindi.trim().is_empty() && self.whisper == SPEECH_MODEL).then(|| self.dir.join(self.hindi.trim()))
    }
    pub fn segmentation_path(&self) -> PathBuf {
        self.dir.join(&self.segmentation).join("model.onnx")
    }
    pub fn speaker_embedding_path(&self) -> PathBuf {
        self.dir.join(&self.speaker_embedding)
    }
    pub fn vad_path(&self) -> PathBuf {
        self.dir.join(&self.vad)
    }
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// `~/Library/Application Support/whisp` on macOS.
static LIVE: std::sync::RwLock<Option<std::sync::Arc<Config>>> = std::sync::RwLock::new(None);

/// The settings in force now. The terminal UI changes some of them while whisp runs (your name,
/// shortcuts); work that starts later (a new call) reads them from here.
pub fn live_or(fallback: &std::sync::Arc<Config>) -> std::sync::Arc<Config> {
    LIVE.read().ok().and_then(|g| g.clone()).unwrap_or_else(|| fallback.clone())
}

/// Changes the live settings with `f`, starting from `base` when none are set yet.
pub fn update_live(base: &std::sync::Arc<Config>, f: impl FnOnce(&mut Config)) -> std::sync::Arc<Config> {
    let before = live_or(base);
    let mut c = (*before).clone();
    f(&mut c);
    let c = crate::managed::now().apply(c).map_or(before, std::sync::Arc::new);
    set_live(c.clone());
    c
}

/// The live settings, if whisp has set them.
pub fn live() -> Option<std::sync::Arc<Config>> {
    LIVE.read().ok().and_then(|g| g.clone())
}

pub fn set_live(cfg: std::sync::Arc<Config>) {
    crate::logfile::keep_words(cfg.logs.words);
    if let Ok(mut g) = LIVE.write() {
        *g = Some(cfg);
    }
}

/// Where meetings are saved unless `[meeting] notes_dir` says otherwise.
pub fn default_notes_dir() -> PathBuf {
    home().join("Notes").join("whisp")
}

pub fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(home).join("whisp")
}

/// Where whisp keeps what it knows of its user: their voice, their last requests, its memory. Tests
/// get a folder of their own, or running them would teach whisp made-up voices and push out what
/// the user said last.
pub fn user_dir() -> PathBuf {
    if cfg!(test) { std::env::temp_dir().join(format!("whisp-tests-{}", std::process::id())) } else { data_dir() }
}

pub fn config_path() -> PathBuf {
    home().join(".config").join("whisp").join("config.toml")
}

impl Config {
    /// Your settings, with your company's in place of yours where it has any (`managed.rs`).
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let managed = crate::managed::refresh()?;
        let mut cfg = managed.apply(Self::load_own(path)?)?;
        cfg.dictation.team = crate::dictionary::Team::load(&cfg.dictation.team_file);
        Ok(cfg)
    }

    fn load_own(path: Option<&Path>) -> Result<Self> {
        let own = path.is_none_or(|p| p == config_path());
        let path = path.map(Path::to_path_buf).unwrap_or_else(config_path);
        if !path.exists() {
            let mut cfg = Self::default();
            if own {
                speech_model_once(&path, &mut cfg.models, &speech_model_marker());
            }
            return Ok(cfg);
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let mut cfg: Self = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if own {
            screenshots_on_once(&path, &mut cfg);
            more_call_apps_once(&path, &mut cfg, &data_dir().join("call-apps-default"));
            speech_model_once(&path, &mut cfg.models, &speech_model_marker());
        }
        Ok(cfg)
    }

    /// Writes the defaults to the config path unless a file is already there.
    pub fn write_default() -> Result<PathBuf> {
        let path = config_path();
        if path.exists() {
            return Ok(path);
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, toml::to_string_pretty(&Self::default())?)?;
        Ok(path)
    }
}

/// Saves one `[llm]` setting in the config file, keeping everything else as written.
pub fn save_llm_setting(path: Option<&Path>, key: &str, value: &str) -> Result<PathBuf> {
    save_setting(path, "llm", key, value)
}

/// Screenshots became the default in 2.0.2. Config files written earlier spell out the old
/// `screenshots = false` default, so it is switched on once; turning it off afterwards sticks.
fn screenshots_on_once(path: &Path, cfg: &mut Config) {
    let marker = data_dir().join("screenshots-default-on");
    if marker.exists() {
        return;
    }
    if !cfg.agent.screenshots {
        match write_setting(path, "agent", "screenshots", toml_edit::value(true)) {
            Ok(_) => cfg.agent.screenshots = true,
            Err(e) => {
                log::warn!("could not switch screenshots on: {e:#}");
                return;
            }
        }
    }
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(marker, "1\n");
}

/// whisp watched only Teams at first, and config files written then spell that out. Such a list
/// gets the other calling apps once; a list the user changed, then or later, is left alone.
fn more_call_apps_once(path: &Path, cfg: &mut Config, marker: &Path) {
    if marker.exists() {
        return;
    }
    if cfg.meeting.apps == ["com.microsoft.teams"] {
        let apps: toml_edit::Array = crate::calls::DEFAULT_APPS.iter().copied().collect();
        if let Err(e) = write_setting(path, "meeting", "apps", toml_edit::value(apps)) {
            log::warn!("could not add the other calling apps: {e:#}");
            return;
        }
        cfg.meeting.apps = Meeting::default().apps;
        log::info!("calls in Zoom, Google Meet, Slack and Webex are recorded too (Settings → Meetings)");
    }
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(marker, "1\n");
}

/// There once whisp's own speech model is in use, or another was chosen.
fn speech_model_marker() -> PathBuf {
    data_dir().join("own-speech-model")
}

/// whisp got a speech model of its own after 2.6, and config files written before name the old
/// one. A Mac that has the old one goes on with it until the new one is down
/// (`models::change_over`), and then changes over, once: choosing the old one after that sticks.
fn speech_model_once(path: &Path, models: &mut Models, marker: &Path) {
    if marker.exists() {
        return;
    }
    if [SPEECH_MODEL, OLD_SPEECH_MODEL].contains(&models.whisper.as_str()) {
        let has = |name: &str| models.dir.join(name).exists();
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let named = toml::from_str::<toml::Table>(&text).ok().and_then(|t| Some(t.get("models")?.get("whisper")?.as_str()?.to_owned()));
        if has(OLD_SPEECH_MODEL) && !has(SPEECH_MODEL) && named.as_deref() != Some(SPEECH_MODEL) {
            models.whisper = OLD_SPEECH_MODEL.into();
            return;
        }
        if named.as_deref() == Some(OLD_SPEECH_MODEL) {
            if let Err(e) = write_setting(path, "models", "whisper", toml_edit::value(SPEECH_MODEL)) {
                log::warn!("could not change the speech model: {e:#}");
                return;
            }
        }
        models.whisper = SPEECH_MODEL.into();
    }
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(marker, "1\n");
}

/// Whether this Mac still uses the old speech model only because the new one isn't here yet.
pub fn waits_for_speech_model(models: &Models) -> bool {
    models.whisper == OLD_SPEECH_MODEL && !speech_model_marker().exists()
}

/// Saves one setting of a section (`[dictation]`, `[meeting]`, …), keeping everything else as written.
pub fn save_setting(path: Option<&Path>, section: &str, key: &str, value: &str) -> Result<PathBuf> {
    save_setting_item(path, section, key, toml_edit::value(value))
}

/// Saves any TOML value (a list, a flag) as one setting of a section.
pub fn save_setting_item(path: Option<&Path>, section: &str, key: &str, value: toml_edit::Item) -> Result<PathBuf> {
    crate::managed::may_change(section, key)?;
    let path = path.map(Path::to_path_buf).unwrap_or_else(config_path);
    write_setting(&path, section, key, value)?;
    Ok(path)
}

fn write_setting(path: &Path, section: &str, key: &str, value: toml_edit::Item) -> Result<()> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("parsing {}", path.display()))?;
    if !doc.contains_key(section) {
        doc[section] = toml_edit::table();
    }
    doc[section][key] = value;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, doc.to_string())?;
    Ok(())
}

/// Removes one setting of a section from the config file, keeping everything else as written.
pub fn remove_setting(path: Option<&Path>, section: &str, key: &str) -> Result<PathBuf> {
    crate::managed::may_change(section, key)?;
    let path = path.map(Path::to_path_buf).unwrap_or_else(config_path);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("parsing {}", path.display()))?;
    if let Some(t) = doc.get_mut(section).and_then(|s| s.as_table_like_mut()) {
        t.remove(key);
    }
    std::fs::write(&path, doc.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        let c: Config = toml::from_str("").unwrap();
        assert!(c.agent.screenshots);
        assert_eq!(c.dictation.hotkey, if cfg!(target_os = "macos") { "right_option" } else { "right_control" });
        assert_eq!(c.llm.aws_profile, "claude-code");
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let c: Config = toml::from_str("[meeting]\nmy_name = \"Kshitij\"\n").unwrap();
        assert_eq!(c.meeting.my_name, "Kshitij");
        assert_eq!(c.meeting.chunk_seconds, 15);
        assert!(c.dictation.cleanup);
    }

    #[test]
    fn a_teams_only_list_gets_the_other_apps_once() {
        let dir = std::env::temp_dir().join(format!("whisp-cfg-apps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (p, marker) = (dir.join("config.toml"), dir.join("marker"));
        let load = |text: &str| {
            std::fs::write(&p, text).unwrap();
            let mut c = Config::load(Some(&p)).unwrap();
            more_call_apps_once(&p, &mut c, &marker);
            assert_eq!(Config::load(Some(&p)).unwrap().meeting.apps, c.meeting.apps, "saved as used");
            c.meeting.apps
        };
        let teams = "[meeting]\napps = [\"com.microsoft.teams\"]\n";
        assert_eq!(load(teams), Meeting::default().apps);
        assert_eq!(load(teams), ["com.microsoft.teams"], "put back to Teams only: stays");
        std::fs::remove_file(&marker).unwrap();
        assert_eq!(load("[meeting]\napps = [\"us.zoom.xos\"]\n"), ["us.zoom.xos"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_mac_changes_over_to_the_own_speech_model_once() {
        let dir = std::env::temp_dir().join(format!("whisp-cfg-model-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (p, marker) = (dir.join("config.toml"), dir.join("marker"));
        let named = |name: &str| format!("[models]\ndir = '{}'\nwhisper = \"{name}\"\n", dir.display());
        let load = |text: &str| {
            std::fs::write(&p, text).unwrap();
            let mut m = Config::load(Some(&p)).unwrap().models;
            speech_model_once(&p, &mut m, &marker);
            m.whisper
        };
        let unnamed = format!("[models]\ndir = '{}'\n", dir.display());

        // It has the old one: that stays in use until the new one is there.
        std::fs::write(dir.join(OLD_SPEECH_MODEL), "old").unwrap();
        assert_eq!(load(&named(OLD_SPEECH_MODEL)), OLD_SPEECH_MODEL);
        assert_eq!(load(&unnamed), OLD_SPEECH_MODEL);
        assert!(!marker.exists());
        std::fs::write(dir.join(SPEECH_MODEL), "new").unwrap();
        assert_eq!(load(&named(OLD_SPEECH_MODEL)), SPEECH_MODEL);
        assert!(marker.exists());
        assert_eq!(Config::load(Some(&p)).unwrap().models.whisper, SPEECH_MODEL, "saved as used");
        assert_eq!(load(&named(OLD_SPEECH_MODEL)), OLD_SPEECH_MODEL, "chosen again: stays");

        // Chosen by hand before it is there, on a new Mac, and with another model in use.
        std::fs::remove_file(dir.join(SPEECH_MODEL)).unwrap();
        std::fs::remove_file(&marker).unwrap();
        assert_eq!(load(&named(SPEECH_MODEL)), SPEECH_MODEL);
        std::fs::remove_file(&marker).unwrap();
        assert_eq!(load(&named("ggml-small.bin")), "ggml-small.bin");
        assert!(marker.exists());
        std::fs::remove_file(&marker).unwrap();
        std::fs::remove_file(dir.join(OLD_SPEECH_MODEL)).unwrap();
        assert_eq!(load(&unnamed), SPEECH_MODEL);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saving_a_model_keeps_the_rest_of_the_file() {
        let dir = std::env::temp_dir().join(format!("whisp-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        std::fs::write(&p, "# mine\n[meeting]\nmy_name = \"K\"\n").unwrap();
        save_llm_setting(Some(&p), "cleanup_model", "x.model").unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("# mine"));
        let c = Config::load(Some(&p)).unwrap();
        assert_eq!(c.llm.cleanup_model, "x.model");
        assert_eq!(c.meeting.my_name, "K");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saving_a_shortcut_keeps_the_rest_of_the_file() {
        let dir = std::env::temp_dir().join(format!("whisp-cfg-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        std::fs::write(&p, "[meeting]\nmy_name = \"K\"\n").unwrap();
        save_setting(Some(&p), "meeting", "hotkey", "ctrl+cmd+r").unwrap();
        save_setting(Some(&p), "dictation", "hotkey", "fn").unwrap();
        let c = Config::load(Some(&p)).unwrap();
        assert_eq!(c.meeting.hotkey, "ctrl+cmd+r");
        assert_eq!(c.meeting.my_name, "K");
        assert_eq!(c.dictation.hotkey, "fn");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_price_can_be_added_and_removed() {
        let dir = std::env::temp_dir().join(format!("whisp-cfg-prices-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        std::fs::write(&p, "[meeting]\nmy_name = \"K\"\n").unwrap();
        let mut t = toml_edit::InlineTable::new();
        t.insert("input", 1.5.into());
        t.insert("output", 7.into());
        save_setting_item(Some(&p), "prices", "terra", toml_edit::Item::Value(t.into())).unwrap();
        let c = Config::load(Some(&p)).unwrap();
        assert_eq!(c.prices["terra"].output, 7.0);
        remove_setting(Some(&p), "prices", "terra").unwrap();
        let c = Config::load(Some(&p)).unwrap();
        assert!(c.prices.is_empty());
        assert_eq!(c.meeting.my_name, "K");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Every setting in the file can be changed in Whisp.app's Settings (or Dictionary).
    #[test]
    fn every_setting_is_in_the_app() {
        let app = [
            include_str!("../app/Sources/Settings.swift"),
            include_str!("../app/Sources/Screens.swift"),
            include_str!("../app/Sources/SettingsControls.swift"),
        ]
        .concat();
        let v = serde_json::to_value(Config::default()).unwrap();
        // Set through their own requests: the Agent switch (`agent`) and the model choosers (`agent_model`),
        // and the sharing switch (Model.swift).
        let own = ["agent.enabled", "agent.model", "usage.share"];
        let mut missing = Vec::new();
        for (section, keys) in v.as_object().unwrap() {
            let Some(keys) = keys.as_object() else { continue };
            if keys.is_empty() {
                assert!(app.contains(&format!("\"{section}\"")), "[{section}] is not in the app");
            }
            for key in keys.keys() {
                if !app.contains(&format!("\"{key}\"")) && !own.contains(&format!("{section}.{key}").as_str()) {
                    missing.push(format!("{section}.{key}"));
                }
            }
        }
        assert!(missing.is_empty(), "not in Whisp.app's Settings: {missing:?}");
    }

    #[test]
    fn prices_parse() {
        let c: Config = toml::from_str("[prices.\"haiku\"]\ninput = 0.1\noutput = 0.5\n").unwrap();
        assert_eq!(c.prices["haiku"].output, 0.5);
    }

    #[test]
    fn defaults_round_trip() {
        let text = toml::to_string_pretty(&Config::default()).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.models.whisper, SPEECH_MODEL);
    }
}
