//! The terminal UI. Six places in a sidebar: Now (live dictation and meetings), History (this
//! session's dictations), Notes (meeting notes, where speakers get their names), Agent (switch
//! the voice agent on, and everything it did), Insights (usage) and Settings. A command palette (ctrl+k) reaches everything, `?` lists the keys, and the mouse
//! works too. Dictation and call recording keep running underneath.

mod agent;
mod draw;
mod palette;
mod settings;
mod widgets;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::widgets::{ListState, TableState};
use ratatui::DefaultTerminal;

use crate::config::Config;
use crate::diarize::Diarizer;
use crate::llm::{ModelInfo, Provider, Role};
use crate::meeting::{Manual, Toggled};
use crate::shortcut::{Action, Shortcut, Shortcuts};
use crate::stats::{self, Summary};
use crate::stt::Transcriber;
use crate::voices::{self, Voices};
use crate::{mention, status, transcript};

pub use settings::Section;

const SAMPLE: &str = "um so I was thinking that we should uh move the launch to friday no wait thursday \
and also you know tell the team about the new pricing before the call";

pub(crate) const RANGES: [(&str, Option<i64>); 4] = [("Today", Some(1)), ("7 days", Some(7)), ("30 days", Some(30)), ("All time", None)];
/// Seconds of speech recorded when testing how your name is heard.
const NAME_TEST_SECONDS: u64 = 3;
/// Typing speed the "time saved" figure compares speaking with.
pub(crate) const TYPING_WPM: f64 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Now,
    History,
    Notes,
    Agent,
    Insights,
    Settings,
}

impl Screen {
    pub const ALL: [Screen; 6] = [Screen::Now, Screen::History, Screen::Notes, Screen::Agent, Screen::Insights, Screen::Settings];

    pub fn name(self) -> &'static str {
        match self {
            Screen::Now => "Now",
            Screen::History => "History",
            Screen::Notes => "Notes",
            Screen::Agent => "Agent",
            Screen::Insights => "Insights",
            Screen::Settings => "Settings",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Screen::Now => "◉",
            Screen::History => "↺",
            Screen::Notes => "❖",
            Screen::Agent => "✦",
            Screen::Insights => "▦",
            Screen::Settings => "⚙",
        }
    }
}

enum Msg {
    Models(Result<Vec<ModelInfo>, String>),
    Tested(String, Result<(String, u32), String>),
    Regenerated(Result<PathBuf, String>),
    /// A recording ended (no note: a call nobody answered).
    MeetingSaved(Result<Option<PathBuf>, String>),
    /// The shortcut pressed while recording one (None: cancelled with Escape).
    Captured(Action, Option<Shortcut>),
    /// What Whisper heard when you said your name.
    NameHeard(Result<String, String>),
    /// The agent was switched on (a problem with its shortcut, if any), or could not start.
    AgentStarted(Result<Option<String>, String>),
    /// Which brain the agent uses, in a few words.
    AgentBrain(String),
}

/// Text being typed, and what it is for.
#[derive(Debug, Clone, PartialEq)]
enum Input {
    None,
    ModelFilter,
    CustomModel,
    NoteFilter,
    /// Searching the agent's activity.
    ActivityFilter,
    /// Typing a shortcut by name, for when recording one by pressing it does not work.
    Shortcut(Action),
    MyName,
    HeardAs,
    SpeakerName,
    /// Another title for this note.
    NoteTitle(PathBuf),
    /// Adding words to the dictionary (None), or changing the word at this index.
    DictWord(Option<usize>),
    /// Adding a replacement (None), or changing the one for this heard phrase.
    DictReplacement(Option<String>),
}

/// Naming the speakers of a note.
struct Naming {
    note: PathBuf,
    speakers: Vec<String>,
    /// Speakers whose voice is saved with the note (naming them teaches whisp the voice).
    with_voice: Vec<String>,
    sel: usize,
}

enum NameTest {
    Idle,
    Listening(Instant),
    /// Whisper heard this, which alerts would not catch: ask whether to add it.
    Ask(String),
}

/// Dialogs drawn over the screen.
enum Overlay {
    Palette { query: String, sel: usize },
    Help,
    ConfirmQuit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tone {
    Info,
    Good,
    Warn,
    Bad,
}

struct Toast {
    text: String,
    tone: Tone,
    at: Instant,
}

/// Something on screen the mouse can click.
#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Screen(Screen),
    Section(Section),
    SettingRow(usize),
    Note(usize),
    History(usize),
    Range(usize),
    PaletteItem(usize),
    Setup(usize),
    Speaker(usize),
    /// A request in the agent's activity.
    Activity(usize),
    /// The agent's on/off line.
    AgentToggle,
}

/// A step of first-run setup, shown on Now until all are done.
pub(crate) struct SetupStep {
    pub title: &'static str,
    pub detail: String,
    pub done: bool,
    pub go: palette::Cmd,
}

pub(crate) struct App {
    cfg: Arc<Config>,
    cfg_path: Option<PathBuf>,
    llm: Arc<dyn Provider>,
    stt: Arc<Transcriber>,
    shortcuts: Arc<Shortcuts>,
    manual: Arc<Manual>,
    tx: Sender<Msg>,
    screen: Screen,
    overlay: Option<Overlay>,
    input: Input,
    buffer: String,
    toasts: Vec<Toast>,
    tick: u64,
    hits: Vec<(Rect, Hit)>,
    /// Area of the note preview, so the wheel scrolls it.
    preview_area: Rect,
    // models
    models: Vec<ModelInfo>,
    models_state: TableState,
    models_loading: bool,
    models_error: Option<String>,
    model_filter: String,
    tests: HashMap<String, Result<(String, u32), String>>,
    // notes
    notes: Vec<PathBuf>,
    notes_state: ListState,
    note_filter: String,
    preview: String,
    preview_for: Option<PathBuf>,
    scroll: u16,
    regenerating: Option<PathBuf>,
    naming: Option<Naming>,
    // history
    history_sel: usize,
    // insights
    range: usize,
    summary: Summary,
    today: Summary,
    all_time: Summary,
    daily: Vec<(chrono::NaiveDate, u64, u64)>,
    summary_at: Instant,
    setup: Vec<SetupStep>,
    // settings
    section: Section,
    rows_sel: [usize; Section::ALL.len()],
    /// The shortcut being recorded, waiting for the user to press it.
    capturing: Option<Action>,
    /// A meeting was being recorded at the last frame (to refresh the notes when it ends).
    was_recording: bool,
    name_test: NameTest,
    voices: Voices,
    my_voice: crate::samples::Known,
    /// The newest catch-up already dismissed.
    alert_seen: Option<Instant>,
    /// Quit was chosen from the palette.
    quit: bool,
    // agent
    agent: Option<Arc<crate::agent::Switch>>,
    remote: Option<Arc<crate::attach::Remote>>,
    agent_starting: bool,
    agent_brain: Option<String>,
    activity: Vec<crate::agent::activity::Request>,
    activity_seen: Option<std::time::SystemTime>,
    activity_checked: Instant,
    activity_filter: String,
    activity_state: ListState,
    activity_scroll: u16,
}

/// What the UI shares with the parts of whisp running underneath it.
pub struct Parts {
    pub stt: Arc<Transcriber>,
    pub llm: Arc<dyn Provider>,
    pub shortcuts: Arc<Shortcuts>,
    pub manual: Arc<Manual>,
    /// The voice agent's switch (none in tests, and when Whisp.app runs it).
    pub agent: Option<Arc<crate::agent::Switch>>,
    /// Whisp.app's engine, when it does the listening (see attach.rs).
    pub remote: Option<Arc<crate::attach::Remote>>,
}

pub fn run(cfg: Arc<Config>, cfg_path: Option<PathBuf>, parts: Parts, quit: Arc<AtomicBool>) -> Result<()> {
    crate::theme::detect();
    let (tx, rx) = channel();
    let mut app = App::new(cfg, cfg_path, parts, tx);
    app.load_models();
    app.reload_notes();
    app.refresh_summary();
    app.find_brain();
    if app.cfg.meeting.my_name == "Me" {
        app.notify_tone("Welcome to whisp. The checklist on Now walks you through setup.", Tone::Info);
    }
    let mut terminal = ratatui::init();
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture);
    let result = app.event_loop(&mut terminal, &rx, &quit);
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture);
    ratatui::restore();
    app.cancel_capture();
    result
}

impl App {
    fn new(cfg: Arc<Config>, cfg_path: Option<PathBuf>, parts: Parts, tx: Sender<Msg>) -> Self {
        Self {
            cfg,
            cfg_path,
            llm: parts.llm,
            stt: parts.stt,
            shortcuts: parts.shortcuts,
            manual: parts.manual,
            tx,
            screen: Screen::Now,
            overlay: None,
            input: Input::None,
            buffer: String::new(),
            toasts: Vec::new(),
            tick: 0,
            hits: Vec::new(),
            preview_area: Rect::default(),
            models: Vec::new(),
            models_state: TableState::default(),
            models_loading: false,
            models_error: None,
            model_filter: String::new(),
            tests: HashMap::new(),
            notes: Vec::new(),
            notes_state: ListState::default(),
            note_filter: String::new(),
            preview: String::new(),
            preview_for: None,
            scroll: 0,
            regenerating: None,
            naming: None,
            history_sel: 0,
            range: 0,
            summary: Summary::default(),
            today: Summary::default(),
            all_time: Summary::default(),
            daily: Vec::new(),
            summary_at: Instant::now() - Duration::from_secs(60),
            setup: Vec::new(),
            section: Section::General,
            rows_sel: [0; Section::ALL.len()],
            capturing: None,
            was_recording: false,
            name_test: NameTest::Idle,
            voices: Voices::load(),
            my_voice: crate::myvoice::known(),
            alert_seen: None,
            quit: false,
            agent: parts.agent,
            remote: parts.remote,
            agent_starting: false,
            agent_brain: None,
            activity: Vec::new(),
            activity_seen: None,
            activity_checked: Instant::now() - Duration::from_secs(60),
            activity_filter: String::new(),
            activity_state: ListState::default(),
            activity_scroll: 0,
        }
    }

    /// Something moves on screen: draw often. Otherwise a few times a second is plenty.
    fn animating(&self) -> bool {
        let st = status::snapshot();
        st.live.phase != status::Phase::Idle
            || st.meeting.is_some()
            || self.regenerating.is_some()
            || self.models_loading
            || matches!(self.name_test, NameTest::Listening(_))
            || self.screen == Screen::Now
            || self.agent_starting
    }

    /// Works out which brain the agent uses (it looks for Claude Code), off the screen's thread.
    fn find_brain(&mut self) {
        let (cfg, tx) = (self.cfg.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::AgentBrain(crate::agent::brain_label(&cfg)));
        });
    }

    fn event_loop(&mut self, terminal: &mut DefaultTerminal, rx: &Receiver<Msg>, quit: &AtomicBool) -> Result<()> {
        while !quit.load(Ordering::Relaxed) {
            while let Ok(msg) = rx.try_recv() {
                self.on_msg(msg);
            }
            if self.summary_at.elapsed() > Duration::from_secs(5) {
                self.refresh_summary();
            }
            let recording = status::snapshot().meeting.is_some();
            if self.was_recording && !recording {
                self.reload_notes();
                self.voices = Voices::load();
                self.my_voice = crate::myvoice::known();
            }
            self.was_recording = recording;
            self.load_preview();
            self.toasts.retain(|t| t.at.elapsed() < toast_life(t.tone));
            self.tick = self.tick.wrapping_add(1);
            terminal.draw(|f| self.draw(f))?;
            let wait = if self.animating() { 90 } else { 250 };
            if event::poll(Duration::from_millis(wait))? {
                match event::read()? {
                    TermEvent::Key(key) if key.kind == KeyEventKind::Press => {
                        if !self.on_key(key, terminal)? {
                            quit.store(true, Ordering::Relaxed);
                        }
                    }
                    TermEvent::Mouse(m) => self.on_mouse(m),
                    _ => {}
                }
            }
            if self.quit {
                quit.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    // ---------- feedback ----------

    /// A short message in the corner. Its colour follows what it says.
    fn notify(&mut self, text: impl Into<String>) {
        let text = text.into();
        let l = text.to_lowercase();
        let tone = if l.starts_with("could not") || l.contains("failed") || l.contains("not saved") || l.contains("error") {
            Tone::Bad
        } else if l.contains("(saved") || l.starts_with('✓') || l.starts_with("saved") {
            Tone::Good
        } else if l.starts_with("set ") || l.contains("first") || l.contains("needs") {
            Tone::Warn
        } else {
            Tone::Info
        };
        self.notify_tone(text, tone);
    }

    fn notify_tone(&mut self, text: impl Into<String>, tone: Tone) {
        let text = text.into();
        self.toasts.retain(|t| t.text != text);
        self.toasts.push(Toast { text, tone, at: Instant::now() });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Models(Ok(list)) => {
                self.models_loading = false;
                self.models_error = None;
                let custom: Vec<ModelInfo> = self.models.drain(..).filter(|m| m.kind == "custom").collect();
                self.models = custom.into_iter().chain(list).collect();
                self.models_state.select(Some(0));
            }
            Msg::Models(Err(e)) => {
                self.models_loading = false;
                self.models_error = Some(e);
            }
            Msg::Tested(id, r) => {
                if let Ok((_, ms)) = &r {
                    let name = short_model(&id);
                    self.notify_tone(format!("{name} cleaned the sample in {ms} ms"), Tone::Good);
                }
                self.tests.insert(id, r);
            }
            Msg::Regenerated(r) => {
                // Looking at the note that was rewritten: stay on it, whatever it is called now.
                let was = self.regenerating.take();
                let on_it = was.is_some() && self.selected_note() == was;
                self.preview_for = None;
                self.reload_notes();
                match r {
                    Ok(path) => {
                        self.notify_tone(format!("Notes rewritten: {}", note_title(&path)), Tone::Good);
                        if on_it {
                            self.select_note(&path);
                        }
                    }
                    Err(e) => self.notify_tone(format!("Could not rewrite notes: {e}"), Tone::Bad),
                }
            }
            Msg::MeetingSaved(r) => {
                match r {
                    Ok(Some(p)) => self.notify_tone(format!("Saved: {}", note_title(&p)), Tone::Good),
                    Ok(None) => self.notify_tone("Nobody answered, so nothing was saved", Tone::Info),
                    Err(e) => self.notify_tone(format!("Meeting not saved: {e}"), Tone::Bad),
                }
                self.reload_notes();
                self.voices = Voices::load();
                self.my_voice = crate::myvoice::known();
            }
            Msg::Captured(action, pressed) => {
                if self.capturing != Some(action) {
                    return; // cancelled meanwhile
                }
                self.capturing = None;
                match pressed {
                    Some(s) => self.set_shortcut(action, Some(s)),
                    None => self.notify("Kept the old shortcut"),
                }
            }
            Msg::AgentStarted(r) => self.agent_started(r),
            Msg::AgentBrain(b) => self.agent_brain = Some(short_brain(&b)),
            Msg::NameHeard(r) => match r {
                Ok(heard) => {
                    let names = mention::names(&self.cfg.meeting.my_name, &self.cfg.meeting.name_heard_as);
                    if heard.is_empty() {
                        self.name_test = NameTest::Idle;
                        self.notify_tone("Nothing heard. Check the microphone and try again", Tone::Warn);
                    } else if mention::find(&heard, &names).is_some() {
                        self.name_test = NameTest::Idle;
                        self.notify_tone(format!("✓ Heard \"{heard}\": alerts will catch that"), Tone::Good);
                    } else {
                        self.name_test = NameTest::Ask(heard);
                    }
                }
                Err(e) => {
                    self.name_test = NameTest::Idle;
                    self.notify_tone(format!("Could not test: {e}"), Tone::Bad);
                }
            },
        }
    }

    // ---------- keys ----------

    /// Returns false to quit.
    fn on_key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) -> Result<bool> {
        if let Some(action) = self.capturing {
            // The key listener is waiting for the new shortcut; the terminal sees the keys too.
            match key.code {
                KeyCode::Esc => {
                    self.cancel_capture();
                    self.capturing = None;
                    self.notify("Kept the old shortcut");
                }
                KeyCode::Char('e') if key.modifiers.is_empty() => {
                    self.cancel_capture();
                    self.capturing = None;
                    self.input = Input::Shortcut(action);
                }
                _ => {}
            }
            return Ok(true);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Ok(false);
        }
        if self.input != Input::None {
            self.on_input_key(key);
            return Ok(true);
        }
        if self.unseen_alert().is_some() {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char(' ')) {
                self.alert_seen = status::snapshot().alerts.first().map(|a| a.at);
            }
            return Ok(true);
        }
        if matches!(self.name_test, NameTest::Ask(_)) {
            self.ask_key(key);
            return Ok(true);
        }
        match &mut self.overlay {
            Some(Overlay::Palette { .. }) => {
                self.palette_key(key, terminal)?;
                return Ok(true);
            }
            Some(Overlay::Help) => {
                self.overlay = None;
                return Ok(true);
            }
            Some(Overlay::ConfirmQuit) => {
                return Ok(match key.code {
                    KeyCode::Char('y') | KeyCode::Char('q') | KeyCode::Enter => false,
                    _ => {
                        self.overlay = None;
                        true
                    }
                });
            }
            None => {}
        }
        if self.naming.is_some() {
            self.naming_key(key);
            return Ok(true);
        }
        if (ctrl && matches!(key.code, KeyCode::Char('k') | KeyCode::Char('p'))) || key.code == KeyCode::Char(':') {
            self.overlay = Some(Overlay::Palette { query: String::new(), sel: 0 });
            return Ok(true);
        }
        match key.code {
            KeyCode::Char('q') => {
                if status::snapshot().meeting.is_some() {
                    self.overlay = Some(Overlay::ConfirmQuit);
                    return Ok(true);
                }
                return Ok(false);
            }
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char(c @ '1'..='6') => self.go(Screen::ALL[c as usize - '1' as usize]),
            KeyCode::Char('m') if self.screen != Screen::Settings || self.section != Section::Models => self.toggle_meeting(),
            KeyCode::Char('M') if self.screen != Screen::Settings || self.section != Section::Models => self.room_meeting(),
            _ => match self.screen {
                Screen::Now => self.now_key(key),
                Screen::History => self.history_key(key),
                Screen::Notes => self.notes_key(key, terminal)?,
                Screen::Agent => self.agent_key(key),
                Screen::Insights => self.insights_key(key),
                Screen::Settings => self.settings_key(key),
            },
        }
        Ok(true)
    }

    fn go(&mut self, screen: Screen) {
        self.screen = screen;
        if screen == Screen::Insights {
            self.refresh_summary();
        }
        if screen == Screen::Agent {
            self.refresh_activity(true);
        }
    }

    fn go_section(&mut self, section: Section) {
        self.screen = Screen::Settings;
        self.section = section;
    }

    /// y adds the spelling whisper heard to "Also heard as"; n leaves it.
    fn ask_key(&mut self, key: KeyEvent) {
        let NameTest::Ask(heard) = &self.name_test else { return };
        let heard = heard.clone();
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                self.name_test = NameTest::Idle;
                let mut list = self.cfg.meeting.name_heard_as.clone();
                if !list.iter().any(|h| h.eq_ignore_ascii_case(&heard)) {
                    list.push(heard);
                }
                self.save_heard_as(list);
            }
            KeyCode::Char('n') | KeyCode::Esc => {
                self.name_test = NameTest::Idle;
                self.notify("Not added. Try again, or type spellings under \"Also heard as\"");
            }
            _ => {}
        }
    }

    fn on_input_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                if self.input == Input::ModelFilter {
                    self.model_filter.clear();
                } else if self.input == Input::NoteFilter {
                    self.note_filter.clear();
                } else if self.input == Input::ActivityFilter {
                    self.activity_filter.clear();
                }
                self.input = Input::None;
                self.buffer.clear();
            }
            KeyCode::Enter => {
                let text = std::mem::take(&mut self.buffer);
                let input = std::mem::replace(&mut self.input, Input::None);
                match input {
                    Input::Shortcut(action) => match text.trim() {
                        "" => {}
                        "off" => self.set_shortcut(action, None),
                        t => match Shortcut::parse(t) {
                            Ok(s) => self.set_shortcut(action, Some(s)),
                            Err(e) => self.notify_tone(format!("{e:#}"), Tone::Bad),
                        },
                    },
                    Input::CustomModel if !text.trim().is_empty() => {
                        let id = text.trim().to_owned();
                        self.models.retain(|m| m.id != id);
                        self.models.insert(0, ModelInfo { name: "typed in".into(), provider: String::new(), kind: "custom", id });
                        self.model_filter.clear();
                        self.models_state.select(Some(0));
                        self.notify("Added. Press c for cleanup, n for notes, t to time it");
                    }
                    Input::MyName => self.save_my_name(text.trim()),
                    Input::HeardAs => {
                        let list = text.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
                        self.save_heard_as(list);
                    }
                    Input::SpeakerName => self.apply_speaker_name(text.trim()),
                    Input::NoteTitle(note) => self.rename_note(&note, text.trim()),
                    Input::DictWord(row) => self.save_dict_word(row, &text),
                    Input::DictReplacement(old) => self.save_dict_replacement(old, &text),
                    _ => {}
                }
            }
            KeyCode::Backspace => {
                if key.modifiers.contains(KeyModifiers::ALT) || key.modifiers.contains(KeyModifiers::CONTROL) {
                    // Delete the last word.
                    let t = self.active_text();
                    let trimmed = t.trim_end().len();
                    t.truncate(trimmed);
                    let cut = t.rfind([' ', ',']).map(|i| i + 1).unwrap_or(0);
                    t.truncate(cut);
                } else {
                    self.active_text().pop();
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => self.active_text().clear(),
            KeyCode::Char(c) => self.active_text().push(c),
            KeyCode::Down | KeyCode::Up if matches!(self.input, Input::ModelFilter | Input::NoteFilter | Input::ActivityFilter) => {
                // Arrows leave the filter and move in the list.
                let d = if key.code == KeyCode::Down { 1 } else { -1 };
                if self.input == Input::ActivityFilter {
                    self.input = Input::None;
                    let len = self.visible_requests().len();
                    move_sel(&mut self.activity_state, len, d);
                    self.activity_scroll = 0;
                    return;
                }
                self.input = Input::None;
                if self.screen == Screen::Notes {
                    let len = self.visible_notes().len();
                    move_sel(&mut self.notes_state, len, if key.code == KeyCode::Down { 1 } else { -1 });
                } else {
                    let len = self.visible_models().len();
                    move_sel(&mut self.models_state, len, if key.code == KeyCode::Down { 1 } else { -1 });
                }
                return;
            }
            _ => {}
        }
        match self.input {
            Input::ModelFilter => self.models_state.select(Some(0)),
            Input::NoteFilter => {
                self.notes_state.select(Some(0));
                self.scroll = 0;
            }
            Input::ActivityFilter => {
                self.activity_state.select(Some(0));
                self.activity_scroll = 0;
            }
            _ => {}
        }
    }

    fn active_text(&mut self) -> &mut String {
        match self.input {
            Input::ModelFilter => &mut self.model_filter,
            Input::NoteFilter => &mut self.note_filter,
            Input::ActivityFilter => &mut self.activity_filter,
            _ => &mut self.buffer,
        }
    }

    fn now_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('g') | KeyCode::Enter => {
                if let Some(step) = self.setup.iter().position(|s| !s.done) {
                    self.run_setup_step(step);
                }
            }
            KeyCode::Char('c') => self.copy_history(0, false),
            _ => {}
        }
    }

    fn run_setup_step(&mut self, i: usize) {
        if let Some(step) = self.setup.get(i) {
            let cmd = step.go.clone();
            self.run_cmd(cmd);
        }
    }

    /// Starts a room meeting, or takes the room into the recording in progress.
    fn room_meeting(&mut self) {
        let widened = match self.remote.clone() {
            Some(r) => r.request("meeting", serde_json::json!({"room": true})).map(|v| v.get("widened").is_some()),
            None => self.manual.room().map(|t| t == Toggled::Widened),
        };
        match widened {
            Ok(true) => self.notify_tone("The people in the room are recorded too from now on", Tone::Info),
            Ok(false) => self.notify_tone("Recording the room. Press m (or your meeting shortcut) to stop", Tone::Info),
            Err(e) => self.notify_tone(format!("Could not record the room: {e:#}"), Tone::Bad),
        }
    }

    fn toggle_meeting(&mut self) {
        if let Some(r) = self.remote.clone() {
            match r.request("meeting", serde_json::json!({})) {
                Ok(v) if v.get("stopping").is_some() => self.notify_tone("Finishing: telling voices apart and writing notes…", Tone::Info),
                Ok(_) => self.notify_tone("Recording. Press m (or your meeting shortcut) to stop", Tone::Info),
                Err(e) => self.notify_tone(format!("Could not start: {e:#}"), Tone::Bad),
            }
            return;
        }
        let tx = self.tx.clone();
        match self.manual.toggle(move |r| {
            let _ = tx.send(Msg::MeetingSaved(r.map_err(|e| format!("{e:#}"))));
        }) {
            Ok(Toggled::Started(_)) => self.notify_tone("Recording. Press m (or your meeting shortcut) to stop", Tone::Info),
            Ok(Toggled::Stopping) => self.notify_tone("Finishing: telling voices apart and writing notes…", Tone::Info),
            Ok(Toggled::Widened) => {} // `toggle` never widens
            Err(e) => self.notify_tone(format!("Could not start: {e:#}"), Tone::Bad),
        }
    }

    // ---------- history ----------

    fn history_key(&mut self, key: KeyEvent) {
        let len = status::snapshot().history.len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.history_sel = (self.history_sel + 1).min(len.saturating_sub(1)),
            KeyCode::Up | KeyCode::Char('k') => self.history_sel = self.history_sel.saturating_sub(1),
            KeyCode::Home => self.history_sel = 0,
            KeyCode::Enter | KeyCode::Char('c') => self.copy_history(self.history_sel, false),
            KeyCode::Char('C') => self.copy_history(self.history_sel, true),
            KeyCode::Char('a') => {
                self.go_section(Section::Dictionary);
                self.buffer.clear();
                self.input = Input::DictWord(None);
            }
            _ => {}
        }
    }

    /// Copies a dictation of this session (`heard`: what Whisper heard, before cleanup).
    fn copy_history(&mut self, i: usize, heard: bool) {
        let Some(d) = status::snapshot().history.get(i).cloned() else {
            self.notify("Nothing dictated yet");
            return;
        };
        let text = if heard { d.raw } else { d.text };
        match crate::platform::copy_text(&text) {
            Ok(()) => self.notify_tone(format!("✓ Copied {} words", text.split_whitespace().count()), Tone::Good),
            Err(e) => self.notify_tone(format!("Could not copy: {e:#}"), Tone::Bad),
        }
    }

    // ---------- notes ----------

    fn visible_notes(&self) -> Vec<&PathBuf> {
        let f = self.note_filter.to_lowercase();
        self.notes.iter().filter(|p| f.is_empty() || file_name(p).to_lowercase().contains(&f)).collect()
    }

    fn selected_note(&self) -> Option<PathBuf> {
        let list = self.visible_notes();
        self.notes_state.selected().and_then(|i| list.get(i)).map(|p| (*p).clone())
    }

    fn notes_key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) -> Result<()> {
        let len = self.visible_notes().len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                move_sel(&mut self.notes_state, len, 1);
                self.scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                move_sel(&mut self.notes_state, len, -1);
                self.scroll = 0;
            }
            KeyCode::PageDown | KeyCode::Char(' ') | KeyCode::Char('J') => self.scroll = self.scroll.saturating_add(12),
            KeyCode::PageUp | KeyCode::Char('K') => self.scroll = self.scroll.saturating_sub(12),
            KeyCode::Home => self.scroll = 0,
            KeyCode::Char('/') => self.input = Input::NoteFilter,
            KeyCode::Char('R') | KeyCode::F(5) => {
                self.reload_notes();
                self.notify("Notes reloaded");
            }
            KeyCode::Char('s') => self.start_naming(),
            KeyCode::Char('t') => self.start_renaming(),
            KeyCode::Char('o') | KeyCode::Enter => {
                if let Some(p) = self.selected_note() {
                    crate::os::open(&p);
                }
            }
            KeyCode::Char('f') => {
                if let Some(p) = self.selected_note() {
                    crate::os::reveal(&p);
                }
            }
            KeyCode::Char('c') => {
                if !self.preview.is_empty() {
                    match crate::platform::copy_text(&self.preview) {
                        Ok(()) => self.notify_tone("✓ Note copied as Markdown", Tone::Good),
                        Err(e) => self.notify_tone(format!("Could not copy: {e:#}"), Tone::Bad),
                    }
                }
            }
            KeyCode::Char('e') => self.edit_note(terminal),
            KeyCode::Char('r') => self.regenerate(),
            _ => {}
        }
        Ok(())
    }

    fn edit_note(&mut self, terminal: &mut DefaultTerminal) {
        if let Some(p) = self.selected_note() {
            let editor = std::env::var("EDITOR").unwrap_or_else(|_| "vi".into());
            let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture);
            ratatui::restore();
            let _ = std::process::Command::new(editor).arg(&p).status();
            *terminal = ratatui::init();
            let _ = crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture);
            self.preview_for = None;
        }
    }

    /// Asks for the selected note's new title, starting from the one it has.
    fn start_renaming(&mut self) {
        let Some(note) = self.selected_note() else {
            self.notify("Pick a note first");
            return;
        };
        if note.extension().is_none_or(|e| e != "md") {
            self.notify("A meeting can be renamed once its note is saved");
            return;
        }
        let heading = std::fs::read_to_string(&note).ok().and_then(|md| md.lines().next()?.strip_prefix("# ").map(|t| t.trim().to_owned()));
        self.buffer = heading.unwrap_or_else(|| note_title(&note));
        self.input = Input::NoteTitle(note);
    }

    fn rename_note(&mut self, note: &Path, title: &str) {
        if title.is_empty() {
            return;
        }
        match crate::title::set(note, title) {
            Ok(now) => {
                self.preview_for = None;
                self.reload_notes();
                self.select_note(&now);
                crate::serve::meetings_changed();
                self.notify_tone(format!("✓ Renamed: {title}"), Tone::Good);
            }
            Err(e) => self.notify_tone(format!("Could not rename: {e:#}"), Tone::Bad),
        }
    }

    fn select_note(&mut self, note: &Path) {
        if let Some(i) = self.visible_notes().iter().position(|p| p.as_path() == note) {
            self.notes_state.select(Some(i));
        }
    }

    fn start_naming(&mut self) {
        let Some(note) = self.selected_note() else {
            self.notify("Pick a note first");
            return;
        };
        let speakers: Vec<String> = transcript::speakers_in(&self.preview)
            .into_iter()
            .filter(|s| *s != self.cfg.meeting.my_name)
            .collect();
        if speakers.is_empty() {
            self.notify("No other speakers in this note");
            return;
        }
        let with_voice = voices::load_sidecar(&note).into_keys().collect();
        // Unnamed voices first, and names whisp isn't sure of: those are the ones to name.
        let first = speakers.iter().position(|s| voices::wants_a_name(s)).unwrap_or(0);
        self.naming = Some(Naming { note, speakers, with_voice, sel: first });
    }

    fn naming_key(&mut self, key: KeyEvent) {
        let Some(n) = self.naming.as_mut() else { return };
        match key.code {
            KeyCode::Esc => self.naming = None,
            KeyCode::Down | KeyCode::Char('j') => n.sel = (n.sel + 1).min(n.speakers.len() - 1),
            KeyCode::Up | KeyCode::Char('k') => n.sel = n.sel.saturating_sub(1),
            KeyCode::Enter => {
                // A name whisp isn't sure of only needs Enter again.
                let from = &n.speakers[n.sel];
                self.buffer = if voices::is_unsure(from) { voices::plain(from).to_owned() } else { String::new() };
                self.input = Input::SpeakerName;
            }
            _ => {}
        }
    }

    fn apply_speaker_name(&mut self, name: &str) {
        let Some(n) = self.naming.take() else { return };
        let from = n.speakers[n.sel].clone();
        if name.is_empty() || name == from {
            self.naming = Some(n);
            return;
        }
        match voices::name_speaker(&n.note, &from, name, self.cfg.meeting.remember_voices) {
            Ok(true) => self.notify_tone(format!("✓ {} is {name}. whisp will know this voice next time", voices::plain(&from)), Tone::Good),
            Ok(false) => self.notify_tone(format!("✓ {from} is {name} in this note (no voice saved for them)"), Tone::Good),
            Err(e) => self.notify_tone(format!("Could not rename: {e:#}"), Tone::Bad),
        }
        self.voices = Voices::load();
        self.my_voice = crate::myvoice::known();
        self.preview_for = None;
        self.load_preview();
        let mut again = n;
        again.speakers = transcript::speakers_in(&self.preview).into_iter().filter(|s| *s != self.cfg.meeting.my_name).collect();
        again.with_voice = voices::load_sidecar(&again.note).into_keys().collect();
        again.sel = again
            .speakers
            .iter()
            .position(|s| voices::wants_a_name(s))
            .unwrap_or(again.sel.min(again.speakers.len().saturating_sub(1)));
        // Keep the window open while unnamed voices are left.
        if again.speakers.iter().any(|s| voices::wants_a_name(s)) {
            self.naming = Some(again);
        }
    }

    fn regenerate(&mut self) {
        let Some(path) = self.selected_note() else { return };
        if self.regenerating.is_some() {
            self.notify("Already rewriting a note");
            return;
        }
        let (llm, tx, me) = (self.llm.clone(), self.tx.clone(), self.cfg.meeting.my_name.clone());
        self.notify_tone(format!("Rewriting notes with {}…", short_model(&self.llm.model(Role::Notes))), Tone::Info);
        self.regenerating = Some(path.clone());
        std::thread::spawn(move || {
            let r = (|| -> Result<PathBuf, String> {
                let md = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let (title, text) = transcript::parse_note(&md).ok_or("not a whisp note (no transcript)")?;
                let date = crate::notes::byline(&md).map(|(date, _)| date).unwrap_or_default();
                let notes = llm.notes(&text, &title, &date, &me).map_err(|e| short_error(&format!("{e:#}")))?;
                let updated = transcript::replace_notes(&md, &notes.text).ok_or("could not find the notes section")?;
                std::fs::write(&path, updated).map_err(|e| e.to_string())?;
                // A note from before meetings got titles ("Teams call 15:00") gets one now.
                match crate::title::better(&title, notes.title.as_deref()) {
                    Some(t) => crate::title::set(&path, &t).map_err(|e| format!("{e:#}")),
                    None => Ok(path),
                }
            })();
            let _ = tx.send(Msg::Regenerated(r));
        });
    }

    fn insights_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => self.range = (self.range + RANGES.len() - 1) % RANGES.len(),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => self.range = (self.range + 1) % RANGES.len(),
            _ => return,
        }
        self.refresh_summary();
    }

    // ---------- mouse ----------

    fn on_mouse(&mut self, m: MouseEvent) {
        if self.input != Input::None && !matches!(self.input, Input::ModelFilter | Input::NoteFilter | Input::ActivityFilter) {
            return;
        }
        let at = (m.column, m.row);
        let hit = self.hits.iter().rev().find(|(r, _)| r.contains(at.into())).map(|(_, h)| h.clone());
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if self.unseen_alert().is_some() {
                    self.alert_seen = status::snapshot().alerts.first().map(|a| a.at);
                    return;
                }
                if matches!(self.overlay, Some(Overlay::Help)) {
                    self.overlay = None;
                    return;
                }
                let Some(hit) = hit else {
                    if matches!(self.overlay, Some(Overlay::Palette { .. })) {
                        self.overlay = None;
                    }
                    return;
                };
                self.click(hit);
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let d: i64 = if m.kind == MouseEventKind::ScrollDown { 1 } else { -1 };
                self.wheel(d, self.preview_area.contains(at.into()));
            }
            _ => {}
        }
    }

    fn click(&mut self, hit: Hit) {
        match hit {
            Hit::Screen(s) => {
                self.overlay = None;
                self.go(s);
            }
            Hit::Section(s) => self.section = s,
            Hit::SettingRow(i) => {
                let sel = &mut self.rows_sel[self.section.index()];
                if *sel == i && self.section != Section::Models {
                    self.settings_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                } else if self.section == Section::Models {
                    self.models_state.select(Some(i));
                } else {
                    *sel = i;
                }
            }
            Hit::Note(i) => {
                self.notes_state.select(Some(i));
                self.scroll = 0;
            }
            Hit::History(i) => self.history_sel = i,
            Hit::Activity(i) => {
                self.activity_state.select(Some(i));
                self.activity_scroll = 0;
            }
            Hit::AgentToggle => self.toggle_agent(),
            Hit::Range(i) => {
                self.range = i;
                self.refresh_summary();
            }
            Hit::PaletteItem(i) => {
                if let Some(Overlay::Palette { sel, .. }) = &mut self.overlay {
                    *sel = i;
                }
                let items = self.palette_items();
                if let Some(cmd) = items.get(i).map(|it| it.cmd.clone()) {
                    self.overlay = None;
                    self.run_cmd(cmd);
                }
            }
            Hit::Setup(i) => self.run_setup_step(i),
            Hit::Speaker(i) => {
                if let Some(n) = self.naming.as_mut() {
                    n.sel = i;
                    self.buffer.clear();
                    self.input = Input::SpeakerName;
                }
            }
        }
    }

    fn wheel(&mut self, d: i64, over_preview: bool) {
        if let Some(Overlay::Palette { sel, .. }) = &mut self.overlay {
            *sel = (*sel as i64 + d).max(0) as usize;
            return;
        }
        if let Some(n) = self.naming.as_mut() {
            // Not while a name is typed: it would go to another voice.
            if self.input != Input::SpeakerName {
                n.sel = (n.sel as i64 + d).clamp(0, n.speakers.len().saturating_sub(1) as i64) as usize;
            }
            return;
        }
        match self.screen {
            Screen::Notes if over_preview => {
                self.scroll = if d > 0 { self.scroll.saturating_add(3) } else { self.scroll.saturating_sub(3) };
            }
            Screen::Notes => {
                let len = self.visible_notes().len();
                move_sel(&mut self.notes_state, len, d);
                self.scroll = 0;
            }
            Screen::Agent if over_preview => {
                self.activity_scroll = if d > 0 { self.activity_scroll.saturating_add(3) } else { self.activity_scroll.saturating_sub(3) };
            }
            Screen::Agent => {
                let len = self.visible_requests().len();
                move_sel(&mut self.activity_state, len, d);
                self.activity_scroll = 0;
            }
            Screen::History => {
                let len = status::snapshot().history.len();
                self.history_sel = (self.history_sel as i64 + d).clamp(0, len.saturating_sub(1) as i64) as usize;
            }
            Screen::Settings if self.section == Section::Models => {
                let len = self.visible_models().len();
                move_sel(&mut self.models_state, len, d);
            }
            Screen::Settings => {
                let rows = self.setting_rows().len();
                let sel = &mut self.rows_sel[self.section.index()];
                *sel = (*sel as i64 + d).clamp(0, rows.saturating_sub(1) as i64) as usize;
            }
            _ => {}
        }
    }

    // ---------- data ----------

    fn load_models(&mut self) {
        self.models_loading = true;
        let (llm, tx) = (self.llm.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Models(llm.list_models().map_err(|e| short_error(&format!("{e:#}")))));
        });
    }

    fn visible_models(&self) -> Vec<&ModelInfo> {
        let f = self.model_filter.to_lowercase();
        self.models
            .iter()
            .filter(|m| f.is_empty() || format!("{} {} {}", m.id, m.name, m.provider).to_lowercase().contains(&f))
            .collect()
    }

    fn selected_model_info(&self) -> Option<ModelInfo> {
        let list = self.visible_models();
        self.models_state.selected().and_then(|i| list.get(i)).map(|m| (*m).clone())
    }

    fn selected_model(&self) -> Option<String> {
        let list = self.visible_models();
        self.models_state.selected().and_then(|i| list.get(i)).map(|m| m.id.clone())
    }

    fn reload_notes(&mut self) {
        let selected = self.selected_note();
        let mut notes: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&self.cfg.meeting.notes_dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "md" || e == "txt"))
                    .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
                    .collect()
            })
            .unwrap_or_default();
        notes.sort_by_key(|n| std::cmp::Reverse(n.0));
        self.notes = notes.into_iter().map(|(_, p)| p).collect();
        let idx = selected.and_then(|s| self.visible_notes().iter().position(|p| **p == s)).unwrap_or(0);
        self.notes_state.select((!self.notes.is_empty()).then_some(idx));
    }

    fn load_preview(&mut self) {
        let sel = self.selected_note();
        if sel != self.preview_for {
            self.preview = sel.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
            self.preview_for = sel;
        }
    }

    fn refresh_summary(&mut self) {
        let events = stats::load();
        let since = RANGES[self.range].1.map(|d| if d == 1 { today_start() } else { stats::since_days(d) });
        self.summary = stats::summarize(&events, since, &self.cfg.prices);
        self.today = stats::summarize(&events, Some(today_start()), &self.cfg.prices);
        self.all_time = stats::summarize(&events, None, &self.cfg.prices);
        self.daily = stats::daily(&events, 14, chrono::Local::now().date_naive());
        self.summary_at = Instant::now();
        self.setup = self.setup_steps();
    }

    /// First-run setup, in the order it makes sense to do it.
    fn setup_steps(&self) -> Vec<SetupStep> {
        use palette::Cmd;
        let m = &self.cfg.models;
        let speech = m.whisper_path().exists();
        let cleanup_model = self.llm.model(Role::Cleanup);
        let llm_ready = self.cfg.llm.provider != "none" && !cleanup_model.is_empty() && cleanup_model != "none";
        let missing = crate::permissions::missing();
        vec![
            SetupStep {
                title: if cfg!(target_os = "macos") { "Allow whisp in macOS" } else { "Allow whisp to listen" },
                detail: if missing.is_empty() {
                    "microphone, keys, pasting".into()
                } else {
                    format!("{}: {}", crate::permissions::host_app(), missing.iter().map(|p| p.name).collect::<Vec<_>>().join(", "))
                },
                done: missing.is_empty(),
                go: Cmd::Privacy,
            },
            SetupStep {
                title: "Download the speech model",
                detail: if speech { crate::os::here("runs on this Mac").into_owned() } else { "whisp models pull".into() },
                done: speech,
                go: Cmd::Hint("Run `whisp models pull` in another terminal tab, then come back."),
            },
            SetupStep {
                title: "Pick a shortcut",
                detail: match self.shortcuts.get(Action::Dictation) {
                    Some(s) => format!("hold {} to talk", settings::key_label(&s)),
                    None => "none set".into(),
                },
                done: self.shortcuts.get(Action::Dictation).is_some(),
                go: Cmd::Section(Section::General),
            },
            SetupStep {
                title: "Choose a cleanup model",
                detail: if llm_ready { short_model(&cleanup_model) } else { "tidies what you say".into() },
                done: llm_ready,
                go: Cmd::Section(Section::Models),
            },
            SetupStep {
                title: "Tell whisp your name",
                detail: if self.cfg.meeting.my_name == "Me" { "for name alerts".into() } else { self.cfg.meeting.my_name.clone() },
                done: self.cfg.meeting.my_name != "Me",
                go: Cmd::Section(Section::You),
            },
            SetupStep {
                title: "Get the voice models",
                detail: if Diarizer::available(m) { "tells speakers apart".into() } else { "whisp models pull".into() },
                done: Diarizer::available(m) || !self.cfg.meeting.speakers,
                go: Cmd::Hint("Run `whisp models pull` again: it also fetches the two small voice models."),
            },
            SetupStep {
                title: "Dictate something",
                detail: "hold the key and speak".into(),
                done: self.all_time.dictations > 0 || !status::snapshot().history.is_empty(),
                go: Cmd::Hint("Click into any text field, hold your shortcut, speak, and let go."),
            },
        ]
    }

    /// The newest catch-up, if it has not been dismissed and is less than 30 minutes old.
    fn unseen_alert(&self) -> Option<status::Alert> {
        let a = status::snapshot().alerts.into_iter().next()?;
        (Some(a.at) != self.alert_seen && a.at.elapsed() < Duration::from_secs(1800)).then_some(a)
    }

    /// Records a few seconds of you saying your name and shows what Whisper makes of it.
    fn test_name(&mut self) {
        if !matches!(self.name_test, NameTest::Idle) {
            return;
        }
        if self.cfg.meeting.my_name == "Me" {
            self.notify_tone("Set your name first", Tone::Warn);
            return;
        }
        self.name_test = NameTest::Listening(Instant::now());
        let (stt, tx, cfg) = (self.stt.clone(), self.tx.clone(), self.cfg.clone());
        std::thread::spawn(move || {
            let r = (|| -> Result<String, String> {
                let mic = crate::audio::MicRecorder::start().map_err(|e| short_error(&format!("{e:#}")))?;
                std::thread::sleep(Duration::from_secs(NAME_TEST_SECONDS));
                let audio = mic.finish();
                let mut words = cfg.dictation.words.clone();
                words.push(cfg.meeting.my_name.clone());
                let opts = crate::stt::Options { language: &cfg.meeting.language, words: &words, i_use: false, vad: false };
                let pieces = stt.transcribe(&audio, &opts).map_err(|e| short_error(&format!("{e:#}")))?;
                Ok(heard_name(&crate::stt::join_text(&pieces)))
            })();
            let _ = tx.send(Msg::NameHeard(r));
        });
    }

    fn speed_test(&mut self, id: String) {
        let sample = status::snapshot().last.map(|l| l.raw).filter(|r| !r.is_empty()).unwrap_or_else(|| SAMPLE.to_owned());
        self.tests.insert(id.clone(), Err("testing…".into()));
        let (llm, tx, words) = (self.llm.clone(), self.tx.clone(), self.cfg.dictation.words.clone());
        std::thread::spawn(move || {
            let started = Instant::now();
            let r = llm.clean_with(&id, &sample, &words);
            let ms = started.elapsed().as_millis() as u32;
            let _ = tx.send(Msg::Tested(id, r.map(|t| (t, ms)).map_err(|e| short_error(&format!("{e:#}")))));
        });
    }
}

fn toast_life(t: Tone) -> Duration {
    Duration::from_secs(if t == Tone::Bad { 9 } else { 5 })
}

/// What was heard when you said your name, without punctuation or filler around it.
fn heard_name(text: &str) -> String {
    let fillers = ["um", "uh", "hi", "hello", "i", "am", "i'm", "my", "name", "is", "this", "it's"];
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| {
                !(c.is_alphanumeric() || ('\u{0900}'..='\u{0963}').contains(&c) || ('\u{0966}'..='\u{097F}').contains(&c))
            })
        })
        .filter(|w| !w.is_empty() && !fillers.contains(&w.to_lowercase().as_str()))
        .collect();
    words.iter().take(3).copied().collect::<Vec<_>>().join(" ")
}

/// `global.anthropic.claude-haiku-5-5` → `claude-haiku-5-5`.
/// "Claude Code at /Users/x/.local/bin/claude (haiku)" → "Claude Code (haiku)".
fn short_brain(label: &str) -> String {
    match label.strip_prefix("Claude Code at ").and_then(|rest| rest.rfind(" (").map(|i| &rest[i..])) {
        Some(model) => format!("Claude Code{model}"),
        None => label.to_owned(),
    }
}

/// `global.anthropic.claude-haiku-5-5` → `claude-haiku-5-5`, `global.openai.gpt-5.6-terra` →
/// `gpt-5.6-terra`: without the region and the provider, keeping dots inside the name.
fn short_model(id: &str) -> String {
    const REGIONS: [&str; 9] = ["global", "us", "eu", "apac", "in", "us-gov", "jp", "au", "ca"];
    let mut rest = id;
    if let Some((head, tail)) = rest.split_once('.') {
        if REGIONS.contains(&head) {
            rest = tail;
        }
    }
    if let Some((head, tail)) = rest.split_once('.') {
        if !head.is_empty() && head.chars().all(|c| c.is_ascii_lowercase()) && !tail.is_empty() {
            rest = tail;
        }
    }
    rest.to_owned()
}

fn move_sel(state: &mut impl Selectable, len: usize, delta: i64) {
    if len == 0 {
        state.set(None);
        return;
    }
    let cur = state.get().unwrap_or(0) as i64;
    state.set(Some((cur + delta).clamp(0, len as i64 - 1) as usize));
}

trait Selectable {
    fn get(&self) -> Option<usize>;
    fn set(&mut self, i: Option<usize>);
}
impl Selectable for ListState {
    fn get(&self) -> Option<usize> {
        self.selected()
    }
    fn set(&mut self, i: Option<usize>) {
        self.select(i);
    }
}
impl Selectable for TableState {
    fn get(&self) -> Option<usize> {
        self.selected()
    }
    fn set(&mut self, i: Option<usize>) {
        self.select(i);
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// "2026-12-15 1030 Standup.md" → ("2026-12-15", "10:30", "Standup", live).
fn note_parts(p: &Path) -> (String, String, String, bool) {
    let name = file_name(p);
    let live = name.contains(".live.");
    let stem = name.trim_end_matches(".md").trim_end_matches(".txt").trim_end_matches(".live");
    let mut parts = stem.splitn(3, ' ');
    let (date, time, title) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(stem));
    let time = if time.len() == 4 && time.chars().all(|c| c.is_ascii_digit()) { format!("{}:{}", &time[..2], &time[2..]) } else { time.to_owned() };
    (date.to_owned(), time, title.to_owned(), live)
}

fn note_title(p: &Path) -> String {
    note_parts(p).2
}

fn today_start() -> chrono::DateTime<chrono::Local> {
    let now = chrono::Local::now();
    now - chrono::Duration::seconds(i64::from(chrono::Timelike::num_seconds_from_midnight(&now)))
}

/// First line of an error, short enough for one row.
fn short_error(e: &str) -> String {
    let first = e.lines().next().unwrap_or(e);
    first.chars().take(160).collect()
}

#[cfg(test)]
mod tests;
