//! Terminal UI: live status, a Bedrock model picker with speed tests, a notes browser where
//! speakers get their names, usage charts, the global shortcuts, and your name for alerts.
//! Dictation and call recording keep running underneath.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Bar, BarChart, BarGroup, Cell, Clear, Gauge, List, ListItem, ListState, Paragraph, Row, Sparkline, Table,
    TableState, Wrap,
};
use ratatui::{DefaultTerminal, Frame};

use crate::config::Config;
use crate::diarize::Diarizer;
use crate::llm::{ModelInfo, Provider, Role};
use crate::meeting::{Manual, Toggled};
use crate::shortcut::{Action, Shortcut, Shortcuts};
use crate::stats::{self, Summary};
use crate::stt::Transcriber;
use crate::theme::{self, badge, card, card_hot, hint, keycap, label, on_off, ACCENT, ACCENT2, BAD, DIM, INK, MUTED, OK, SELECT, WARN};
use crate::voices::{self, Voices};
use crate::{mention, status, transcript};

const SAMPLE: &str = "um so I was thinking that we should uh move the launch to friday no wait thursday \
and also you know tell the team about the new pricing before the call";

const TABS: [(&str, &str); 7] = [("⌂", "Home"), ("◇", "Models"), ("☰", "Notes"), ("▥", "Stats"), ("⌨", "Keys"), ("☺", "You"), ("¶", "Dictionary")];
const RANGES: [(&str, Option<i64>); 4] = [("today", Some(1)), ("7 days", Some(7)), ("30 days", Some(30)), ("all time", None)];
/// Seconds of speech recorded when testing how your name is heard.
const NAME_TEST_SECONDS: u64 = 3;

enum Msg {
    Models(Result<Vec<ModelInfo>, String>),
    Tested(String, Result<(String, u32), String>),
    Regenerated(PathBuf, Result<(), String>),
    MeetingSaved(Result<PathBuf, String>),
    /// The shortcut pressed while recording one (None: cancelled with Escape).
    Captured(Action, Option<Shortcut>),
    /// What Whisper heard when you said your name.
    NameHeard(Result<String, String>),
}

#[derive(PartialEq)]
enum Input {
    None,
    ModelFilter,
    CustomModel,
    NoteFilter,
    /// Typing a shortcut by name, for when recording one by pressing it does not work.
    Shortcut(Action),
    MyName,
    HeardAs,
    SpeakerName,
    /// Adding words to the dictionary (None), or changing the word at this row.
    DictWord(Option<usize>),
    /// Adding a replacement (None), or changing the one for this heard phrase.
    DictReplacement(Option<String>),
}

/// A row of the Dictionary tab: the words first, then the replacements.
#[derive(Debug, Clone, PartialEq)]
enum DictRow {
    Word(usize, String),
    Replacement(String, String),
}

/// Rows of the You tab.
const YOU_ROWS: usize = 5;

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

struct App {
    cfg: Arc<Config>,
    cfg_path: Option<PathBuf>,
    llm: Arc<dyn Provider>,
    stt: Arc<Transcriber>,
    shortcuts: Arc<Shortcuts>,
    manual: Arc<Manual>,
    tx: Sender<Msg>,
    tab: usize,
    input: Input,
    buffer: String,
    notice: Option<(String, Instant)>,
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
    // stats
    range: usize,
    summary: Summary,
    daily: Vec<(chrono::NaiveDate, u64, u64)>,
    summary_at: Instant,
    // shortcuts
    keys_sel: usize,
    /// The shortcut being recorded, waiting for the user to press it.
    capturing: Option<Action>,
    /// A meeting was being recorded at the last frame (to refresh the notes when it ends).
    was_recording: bool,
    // you
    you_sel: usize,
    dict_sel: usize,
    name_test: NameTest,
    voices: Voices,
    /// The newest catch-up already dismissed.
    alert_seen: Option<Instant>,
}

/// What the UI shares with the parts of whisp running underneath it.
pub struct Parts {
    pub stt: Arc<Transcriber>,
    pub llm: Arc<dyn Provider>,
    pub shortcuts: Arc<Shortcuts>,
    pub manual: Arc<Manual>,
}

pub fn run(cfg: Arc<Config>, cfg_path: Option<PathBuf>, parts: Parts, quit: Arc<AtomicBool>) -> Result<()> {
    let (tx, rx) = channel();
    let mut app = App::new(cfg, cfg_path, parts, tx);
    app.load_models();
    app.reload_notes();
    if app.cfg.meeting.my_name == "Me" {
        app.tab = 5;
        app.notify("welcome: set your name here so whisp can tell you when it is said in a call");
    }
    let mut terminal = ratatui::init();
    let result = app.event_loop(&mut terminal, &rx, &quit);
    ratatui::restore();
    app.shortcuts.cancel_capture();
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
            tab: 0,
            input: Input::None,
            buffer: String::new(),
            notice: None,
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
            range: 0,
            summary: Summary::default(),
            daily: Vec::new(),
            summary_at: Instant::now() - Duration::from_secs(60),
            keys_sel: 0,
            capturing: None,
            was_recording: false,
            you_sel: 0,
            dict_sel: 0,
            name_test: NameTest::Idle,
            voices: Voices::load(),
            alert_seen: None,
        }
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
            }
            self.was_recording = recording;
            self.load_preview();
            terminal.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(200))? {
                if let TermEvent::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press && !self.on_key(key, terminal)? {
                        quit.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
        Ok(())
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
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
                self.tests.insert(id, r);
            }
            Msg::Regenerated(path, r) => {
                self.regenerating = None;
                match r {
                    Ok(()) => self.notify(format!("notes rewritten: {}", file_name(&path))),
                    Err(e) => self.notify(format!("could not rewrite notes: {e}")),
                }
                self.preview_for = None;
                self.reload_notes();
            }
            Msg::MeetingSaved(r) => {
                match r {
                    Ok(p) => self.notify(format!("saved {}", file_name(&p))),
                    Err(e) => self.notify(format!("meeting not saved: {e}")),
                }
                self.reload_notes();
                self.voices = Voices::load();
            }
            Msg::Captured(action, pressed) => {
                if self.capturing != Some(action) {
                    return; // cancelled meanwhile
                }
                self.capturing = None;
                match pressed {
                    Some(s) => self.set_shortcut(action, Some(s)),
                    None => self.notify("kept the old shortcut"),
                }
            }
            Msg::NameHeard(r) => match r {
                Ok(heard) => {
                    let names = mention::names(&self.cfg.meeting.my_name, &self.cfg.meeting.name_heard_as);
                    if heard.is_empty() {
                        self.name_test = NameTest::Idle;
                        self.notify("nothing heard: check the microphone and try again (Enter)");
                    } else if mention::find(&heard, &names).is_some() {
                        self.name_test = NameTest::Idle;
                        self.notify(format!("✓ heard \"{heard}\": alerts will catch that"));
                    } else {
                        self.name_test = NameTest::Ask(heard);
                    }
                }
                Err(e) => {
                    self.name_test = NameTest::Idle;
                    self.notify(format!("could not test: {e}"));
                }
            },
        }
    }

    // ---------- keys ----------

    /// Returns false to quit.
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
                self.notify("not added. Try again, or type spellings with e on \"Also heard as\"");
            }
            _ => {}
        }
    }

    fn on_key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) -> Result<bool> {
        if let Some(action) = self.capturing {
            // The key listener is waiting for the new shortcut; the terminal sees the keys too.
            match key.code {
                KeyCode::Esc => {
                    self.shortcuts.cancel_capture();
                    self.capturing = None;
                    self.notify("kept the old shortcut");
                }
                KeyCode::Char('e') if key.modifiers.is_empty() => {
                    self.shortcuts.cancel_capture();
                    self.capturing = None;
                    self.input = Input::Shortcut(action);
                }
                _ => {}
            }
            return Ok(true);
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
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
        if self.naming.is_some() {
            self.naming_key(key);
            return Ok(true);
        }
        match key.code {
            KeyCode::Char('q') => return Ok(false),
            KeyCode::Char(c @ '1'..='7') => self.tab = c as usize - '1' as usize,
            KeyCode::Tab | KeyCode::Right if self.tab != 3 => self.tab = (self.tab + 1) % TABS.len(),
            KeyCode::BackTab | KeyCode::Left if self.tab != 3 => self.tab = (self.tab + TABS.len() - 1) % TABS.len(),
            KeyCode::Tab => self.tab = (self.tab + 1) % TABS.len(),
            KeyCode::BackTab => self.tab = (self.tab + TABS.len() - 1) % TABS.len(),
            _ => match self.tab {
                0 => self.home_key(key),
                1 => self.models_key(key),
                2 => self.notes_key(key, terminal)?,
                3 => self.stats_key(key),
                4 => self.shortcuts_key(key),
                5 => self.you_key(key),
                _ => self.dictionary_key(key),
            },
        }
        Ok(true)
    }

    fn on_input_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                if self.input == Input::ModelFilter {
                    self.model_filter.clear();
                } else if self.input == Input::NoteFilter {
                    self.note_filter.clear();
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
                            Err(e) => self.notify(format!("{e:#}")),
                        },
                    },
                    Input::CustomModel if !text.trim().is_empty() => {
                        let id = text.trim().to_owned();
                        self.models.retain(|m| m.id != id);
                        self.models.insert(0, ModelInfo { name: "typed in".into(), provider: String::new(), kind: "custom", id });
                        self.model_filter.clear();
                        self.models_state.select(Some(0));
                        self.notify("added: press c (cleanup), n (notes) or t (speed test)");
                    }
                    Input::MyName => self.save_my_name(text.trim()),
                    Input::HeardAs => {
                        let list = text.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
                        self.save_heard_as(list);
                    }
                    Input::SpeakerName => self.apply_speaker_name(text.trim()),
                    Input::DictWord(row) => self.save_dict_word(row, &text),
                    Input::DictReplacement(old) => self.save_dict_replacement(old, &text),
                    _ => {}
                }
            }
            KeyCode::Backspace => {
                self.active_text().pop();
            }
            KeyCode::Char(c) => self.active_text().push(c),
            _ => {}
        }
        match self.input {
            Input::ModelFilter => self.models_state.select(Some(0)),
            Input::NoteFilter => {
                self.notes_state.select(Some(0));
                self.scroll = 0;
            }
            _ => {}
        }
    }

    fn active_text(&mut self) -> &mut String {
        match self.input {
            Input::ModelFilter => &mut self.model_filter,
            Input::NoteFilter => &mut self.note_filter,
            _ => &mut self.buffer,
        }
    }

    fn home_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Char('m') {
            self.toggle_meeting();
        }
    }

    fn toggle_meeting(&mut self) {
        let tx = self.tx.clone();
        match self.manual.toggle(move |r| {
            let _ = tx.send(Msg::MeetingSaved(r.map_err(|e| format!("{e:#}"))));
        }) {
            Ok(Toggled::Started(_)) => self.notify("recording: press m again (or the meeting shortcut) to stop"),
            Ok(Toggled::Stopping) => self.notify("finishing the meeting: telling voices apart and writing notes…"),
            Err(e) => self.notify(format!("could not start: {e:#}")),
        }
    }

    fn shortcuts_key(&mut self, key: KeyEvent) {
        let action = Action::ALL[self.keys_sel.min(Action::ALL.len() - 1)];
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.keys_sel = (self.keys_sel + 1).min(Action::ALL.len() - 1),
            KeyCode::Up | KeyCode::Char('k') => self.keys_sel = self.keys_sel.saturating_sub(1),
            KeyCode::Enter => {
                self.capturing = Some(action);
                let tx = self.tx.clone();
                self.shortcuts.start_capture(move |pressed| {
                    let _ = tx.send(Msg::Captured(action, pressed));
                });
            }
            KeyCode::Char('e') => self.input = Input::Shortcut(action),
            KeyCode::Char('x') | KeyCode::Delete | KeyCode::Backspace => self.set_shortcut(action, None),
            KeyCode::Char('d') => {
                let default = Config::default();
                let text = match action {
                    Action::Dictation => default.dictation.hotkey,
                    Action::Meeting => default.meeting.hotkey,
                };
                self.set_shortcut(action, Shortcut::parse(&text).ok());
            }
            _ => {}
        }
    }

    /// Uses a new shortcut at once and saves it in the config file.
    fn set_shortcut(&mut self, action: Action, shortcut: Option<Shortcut>) {
        if action == Action::Meeting && shortcut.is_some_and(|s| s.is_hold()) {
            self.notify("a modifier on its own only works for dictation: add a key, like ctrl+option+m");
            return;
        }
        if let Err(e) = self.shortcuts.set(action, shortcut) {
            self.notify(format!("{e:#}"));
            return;
        }
        let text = shortcut.map(|s| s.to_string()).unwrap_or_default();
        let shown = shortcut.map(|s| s.describe()).unwrap_or_else(|| "off".into());
        let what = action.label().to_lowercase();
        match crate::config::save_setting(self.cfg_path.as_deref(), action.section(), "hotkey", &text) {
            Ok(_) => self.notify(format!("{what} shortcut: {shown} (saved)")),
            Err(e) => self.notify(format!("{what} shortcut is {shown} now, but not saved: {e:#}")),
        }
    }

    // ---------- you ----------

    fn you_key(&mut self, key: KeyEvent) {
        let voice_rows = self.voices.voices.len();
        let rows = YOU_ROWS + voice_rows;
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.you_sel = (self.you_sel + 1).min(rows.saturating_sub(1)),
            KeyCode::Up | KeyCode::Char('k') => self.you_sel = self.you_sel.saturating_sub(1),
            KeyCode::Enter | KeyCode::Char('e') | KeyCode::Char(' ') => match self.you_sel {
                0 => {
                    self.buffer = if self.cfg.meeting.my_name == "Me" { String::new() } else { self.cfg.meeting.my_name.clone() };
                    self.input = Input::MyName;
                }
                1 => {
                    self.buffer = self.cfg.meeting.name_heard_as.join(", ");
                    self.input = Input::HeardAs;
                }
                2 => self.test_name(),
                3 => {
                    let on = !self.cfg.meeting.alert_on_name;
                    self.save_meeting_flag("alert_on_name", on, |c| c.meeting.alert_on_name = on);
                }
                4 => {
                    let on = !self.cfg.meeting.speakers;
                    self.save_meeting_flag("speakers", on, |c| c.meeting.speakers = on);
                }
                _ => {}
            },
            KeyCode::Char('t') => self.test_name(),
            KeyCode::Char('x') | KeyCode::Delete if self.you_sel >= YOU_ROWS => {
                if let Some(name) = self.voices.voices.keys().nth(self.you_sel - YOU_ROWS).cloned() {
                    self.voices.forget(&name);
                    match self.voices.save() {
                        Ok(()) => self.notify(format!("forgot {name}'s voice")),
                        Err(e) => self.notify(format!("could not save: {e:#}")),
                    }
                    self.you_sel = self.you_sel.min(YOU_ROWS + self.voices.voices.len()).saturating_sub(usize::from(self.voices.voices.is_empty()));
                }
            }
            _ => {}
        }
    }

    // ---------- dictionary ----------

    fn dict_rows(&self) -> Vec<DictRow> {
        let d = &self.cfg.dictation;
        let words = d.words.iter().enumerate().map(|(i, w)| DictRow::Word(i, w.clone()));
        let replacements = d.replacements.iter().map(|(h, w)| DictRow::Replacement(h.clone(), w.clone()));
        words.chain(replacements).collect()
    }

    fn dictionary_key(&mut self, key: KeyEvent) {
        let rows = self.dict_rows();
        let selected = rows.get(self.dict_sel).cloned();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.dict_sel = (self.dict_sel + 1).min(rows.len().saturating_sub(1)),
            KeyCode::Up | KeyCode::Char('k') => self.dict_sel = self.dict_sel.saturating_sub(1),
            KeyCode::Char('a') => self.input = Input::DictWord(None),
            KeyCode::Char('r') => self.input = Input::DictReplacement(None),
            KeyCode::Enter | KeyCode::Char('e') => match selected {
                Some(DictRow::Word(i, w)) => {
                    self.buffer = w;
                    self.input = Input::DictWord(Some(i));
                }
                Some(DictRow::Replacement(h, w)) => {
                    self.buffer = format!("{h} = {w}");
                    self.input = Input::DictReplacement(Some(h));
                }
                None => self.input = Input::DictWord(None),
            },
            KeyCode::Char('x') | KeyCode::Delete | KeyCode::Backspace => match selected {
                Some(DictRow::Word(i, w)) => {
                    let mut words = self.cfg.dictation.words.clone();
                    words.remove(i);
                    self.store_words(words, format!("removed {w}"));
                }
                Some(DictRow::Replacement(h, _)) => {
                    let mut map = self.cfg.dictation.replacements.clone();
                    map.remove(&h);
                    self.store_replacements(map, format!("removed {h}"));
                }
                None => {}
            },
            _ => {}
        }
    }

    /// Adds the typed words (comma-separated), or changes the word at `row` (empty removes it).
    fn save_dict_word(&mut self, row: Option<usize>, text: &str) {
        let mut words = self.cfg.dictation.words.clone();
        let typed: Vec<String> = text.split(',').map(|w| w.trim().to_owned()).filter(|w| !w.is_empty()).collect();
        if let Some(i) = row.filter(|i| *i < words.len()) {
            words.remove(i);
        }
        let mut added = Vec::new();
        for w in typed {
            if !words.iter().any(|o| o.eq_ignore_ascii_case(&w)) {
                added.push(w.clone());
                words.push(w);
            }
        }
        let what = match (row, added.is_empty()) {
            (Some(_), true) => "word removed".to_owned(),
            (_, true) => {
                self.notify("already in your dictionary");
                return;
            }
            (_, false) => format!("added {}", added.join(", ")),
        };
        self.store_words(words, what);
    }

    /// Adds or changes a replacement typed as "heard = written".
    fn save_dict_replacement(&mut self, old: Option<String>, text: &str) {
        let mut map = self.cfg.dictation.replacements.clone();
        if text.trim().is_empty() {
            if let Some(h) = old {
                map.remove(&h);
                self.store_replacements(map, format!("removed {h}"));
            }
            return;
        }
        let Some((heard, written)) = crate::dictionary::parse_replacement(text) else {
            self.notify("type it as  heard = written,  e.g.  cube control = kubectl");
            return;
        };
        if let Some(h) = old {
            map.remove(&h);
        }
        let note = format!("\"{heard}\" will be written \"{written}\"");
        map.insert(heard, written);
        self.store_replacements(map, note);
    }

    fn store_words(&mut self, words: Vec<String>, what: String) {
        let mut arr = toml_edit::Array::new();
        for w in &words {
            arr.push(w.as_str());
        }
        let saved = crate::config::save_setting_item(self.cfg_path.as_deref(), "dictation", "words", toml_edit::value(arr));
        self.set_dictation(|d| d.words = words);
        self.after_dict_change(saved, what);
    }

    fn store_replacements(&mut self, map: std::collections::BTreeMap<String, String>, what: String) {
        let mut table = toml_edit::InlineTable::new();
        for (h, w) in &map {
            table.insert(h, w.as_str().into());
        }
        let saved = crate::config::save_setting_item(self.cfg_path.as_deref(), "dictation", "replacements", toml_edit::value(table));
        self.set_dictation(|d| d.replacements = map);
        self.after_dict_change(saved, what);
    }

    /// Changes this screen's dictionary and puts it in force for the rest of whisp.
    fn set_dictation(&mut self, f: impl FnOnce(&mut crate::config::Dictation)) {
        let mut d = self.cfg.dictation.clone();
        f(&mut d);
        self.cfg = crate::config::update_live(&self.cfg, |c| c.dictation = d);
    }

    fn after_dict_change(&mut self, saved: Result<PathBuf>, what: String) {
        self.dict_sel = self.dict_sel.min(self.dict_rows().len().saturating_sub(1));
        match saved {
            Ok(_) => self.notify(format!("{what} (saved, used from the next dictation)")),
            Err(e) => self.notify(format!("{what} for now, but not saved: {e:#}")),
        }
    }

    fn save_my_name(&mut self, name: &str) {
        if name.is_empty() {
            self.notify("name unchanged");
            return;
        }
        let saved = crate::config::save_setting(self.cfg_path.as_deref(), "meeting", "my_name", name);
        self.cfg = crate::config::update_live(&self.cfg, |c| c.meeting.my_name = name.to_owned());
        match saved {
            Ok(_) => self.notify(format!("hello, {name}. Press t to check how Whisper hears your name")),
            Err(e) => self.notify(format!("using {name} now, but not saved: {e:#}")),
        }
        self.you_sel = 2;
    }

    fn save_heard_as(&mut self, list: Vec<String>) {
        let mut arr = toml_edit::Array::new();
        for h in &list {
            arr.push(h.as_str());
        }
        let saved = crate::config::save_setting_item(self.cfg_path.as_deref(), "meeting", "name_heard_as", toml_edit::value(arr));
        let shown = if list.is_empty() { "none".to_owned() } else { list.join(", ") };
        self.cfg = crate::config::update_live(&self.cfg, |c| c.meeting.name_heard_as = list);
        match saved {
            Ok(_) => self.notify(format!("also listening for: {shown} (saved)")),
            Err(e) => self.notify(format!("listening for {shown} now, but not saved: {e:#}")),
        }
    }

    fn save_meeting_flag(&mut self, key: &str, on: bool, set: impl FnOnce(&mut Config)) {
        let saved = crate::config::save_setting_item(self.cfg_path.as_deref(), "meeting", key, toml_edit::value(on));
        self.cfg = crate::config::update_live(&self.cfg, set);
        let state = if on { "on" } else { "off" };
        match saved {
            Ok(_) => self.notify(format!("{} {state} (from the next call)", key.replace('_', " "))),
            Err(e) => self.notify(format!("{state} now, but not saved: {e:#}")),
        }
    }

    /// Records a few seconds of you saying your name and shows what Whisper makes of it.
    fn test_name(&mut self) {
        if !matches!(self.name_test, NameTest::Idle) {
            return;
        }
        if self.cfg.meeting.my_name == "Me" {
            self.notify("set your name first (Enter on Name)");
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
                let opts = crate::stt::Options { language: &cfg.meeting.language, words: &words, vad: false };
                let pieces = stt.transcribe(&audio, &opts).map_err(|e| short_error(&format!("{e:#}")))?;
                Ok(heard_name(&crate::stt::join_text(&pieces)))
            })();
            let _ = tx.send(Msg::NameHeard(r));
        });
    }

    // ---------- models ----------

    fn visible_models(&self) -> Vec<&ModelInfo> {
        let f = self.model_filter.to_lowercase();
        self.models
            .iter()
            .filter(|m| f.is_empty() || format!("{} {} {}", m.id, m.name, m.provider).to_lowercase().contains(&f))
            .collect()
    }

    fn selected_model(&self) -> Option<String> {
        let list = self.visible_models();
        self.models_state.selected().and_then(|i| list.get(i)).map(|m| m.id.clone())
    }

    fn models_key(&mut self, key: KeyEvent) {
        let len = self.visible_models().len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => move_sel(&mut self.models_state, len, 1),
            KeyCode::Up | KeyCode::Char('k') => move_sel(&mut self.models_state, len, -1),
            KeyCode::PageDown => move_sel(&mut self.models_state, len, 15),
            KeyCode::PageUp => move_sel(&mut self.models_state, len, -15),
            KeyCode::Char('/') => self.input = Input::ModelFilter,
            KeyCode::Char('i') => self.input = Input::CustomModel,
            KeyCode::Char('r') => self.load_models(),
            KeyCode::Char('c') => self.pick(Role::Cleanup),
            KeyCode::Char('n') => self.pick(Role::Notes),
            KeyCode::Char('t') => {
                if let Some(id) = self.selected_model() {
                    self.speed_test(id);
                }
            }
            _ => {}
        }
    }

    fn pick(&mut self, role: Role) {
        let Some(id) = self.selected_model() else { return };
        self.llm.set_model(role, &id);
        let key = if role == Role::Cleanup { "cleanup_model" } else { "notes_model" };
        match crate::config::save_llm_setting(self.cfg_path.as_deref(), key, &id) {
            Ok(_) => self.notify(format!("{} model: {id} (saved)", if role == Role::Cleanup { "cleanup" } else { "notes" })),
            Err(e) => self.notify(format!("using {id} now, but not saved: {e:#}")),
        }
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
            KeyCode::PageDown | KeyCode::Char(' ') | KeyCode::Char('J') => self.scroll = self.scroll.saturating_add(15),
            KeyCode::PageUp | KeyCode::Char('K') => self.scroll = self.scroll.saturating_sub(15),
            KeyCode::Char('/') => self.input = Input::NoteFilter,
            KeyCode::Char('R') | KeyCode::F(5) => self.reload_notes(),
            KeyCode::Char('s') => self.start_naming(),
            KeyCode::Char('o') => {
                if let Some(p) = self.selected_note() {
                    let _ = std::process::Command::new("open").arg(&p).spawn();
                }
            }
            KeyCode::Char('f') => {
                if let Some(p) = self.selected_note() {
                    let _ = std::process::Command::new("open").arg("-R").arg(&p).spawn();
                }
            }
            KeyCode::Char('e') => {
                if let Some(p) = self.selected_note() {
                    let editor = std::env::var("EDITOR").unwrap_or_else(|_| "vi".into());
                    ratatui::restore();
                    let _ = std::process::Command::new(editor).arg(&p).status();
                    *terminal = ratatui::init();
                    self.preview_for = None;
                }
            }
            KeyCode::Char('r') => self.regenerate(),
            _ => {}
        }
        Ok(())
    }

    fn start_naming(&mut self) {
        let Some(note) = self.selected_note() else { return };
        let speakers: Vec<String> = transcript::speakers_in(&self.preview)
            .into_iter()
            .filter(|s| *s != self.cfg.meeting.my_name)
            .collect();
        if speakers.is_empty() {
            self.notify("no other speakers in this note");
            return;
        }
        let with_voice = voices::load_sidecar(&note).into_keys().collect();
        // Unnamed voices first: those are the ones to name.
        let first = speakers.iter().position(|s| s.starts_with("Speaker ")).unwrap_or(0);
        self.naming = Some(Naming { note, speakers, with_voice, sel: first });
    }

    fn naming_key(&mut self, key: KeyEvent) {
        let Some(n) = self.naming.as_mut() else { return };
        match key.code {
            KeyCode::Esc => self.naming = None,
            KeyCode::Down | KeyCode::Char('j') => n.sel = (n.sel + 1).min(n.speakers.len() - 1),
            KeyCode::Up | KeyCode::Char('k') => n.sel = n.sel.saturating_sub(1),
            KeyCode::Enter => {
                self.buffer.clear();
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
        match voices::name_speaker(&n.note, &from, name) {
            Ok(true) => self.notify(format!("{from} is now {name}; whisp will recognise this voice in later meetings")),
            Ok(false) => self.notify(format!("{from} is now {name} in this note (no voice saved for them)")),
            Err(e) => self.notify(format!("could not rename: {e:#}")),
        }
        self.voices = Voices::load();
        self.preview_for = None;
        self.load_preview();
        if let Some(mut again) = Some(n) {
            again.speakers = transcript::speakers_in(&self.preview).into_iter().filter(|s| *s != self.cfg.meeting.my_name).collect();
            again.with_voice = voices::load_sidecar(&again.note).into_keys().collect();
            again.sel = again.speakers.iter().position(|s| s.starts_with("Speaker ")).unwrap_or(again.sel.min(again.speakers.len().saturating_sub(1)));
            // Keep the window open while unnamed voices are left.
            if again.speakers.iter().any(|s| s.starts_with("Speaker ")) {
                self.naming = Some(again);
            }
        }
    }

    fn regenerate(&mut self) {
        let Some(path) = self.selected_note() else { return };
        if self.regenerating.is_some() {
            self.notify("already rewriting a note");
            return;
        }
        let (llm, tx, me) = (self.llm.clone(), self.tx.clone(), self.cfg.meeting.my_name.clone());
        self.notify(format!("rewriting notes with {}…", self.llm.model(Role::Notes)));
        self.regenerating = Some(path.clone());
        std::thread::spawn(move || {
            let r = (|| -> Result<(), String> {
                let md = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let (title, text) = transcript::parse_note(&md).ok_or("not a whisp note (no transcript)")?;
                let notes = llm.notes(&text, &title, &me).map_err(|e| short_error(&format!("{e:#}")))?;
                let updated = transcript::replace_notes(&md, &notes).ok_or("could not find the notes section")?;
                std::fs::write(&path, updated).map_err(|e| e.to_string())
            })();
            let _ = tx.send(Msg::Regenerated(path, r));
        });
    }

    fn stats_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Left | KeyCode::Char('h') => self.range = (self.range + RANGES.len() - 1) % RANGES.len(),
            KeyCode::Right | KeyCode::Char('l') => self.range = (self.range + 1) % RANGES.len(),
            _ => return,
        }
        self.refresh_summary();
    }

    // ---------- data ----------

    fn load_models(&mut self) {
        self.models_loading = true;
        let (llm, tx) = (self.llm.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Models(llm.list_models().map_err(|e| short_error(&format!("{e:#}")))));
        });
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
        self.daily = stats::daily(&events, 14, chrono::Local::now().date_naive());
        self.summary_at = Instant::now();
    }

    /// The newest catch-up, if it has not been dismissed and is less than 30 minutes old.
    fn unseen_alert(&self) -> Option<status::Alert> {
        let a = status::snapshot().alerts.into_iter().next()?;
        (Some(a.at) != self.alert_seen && a.at.elapsed() < Duration::from_secs(1800)).then_some(a)
    }

    // ---------- drawing ----------

    fn draw(&mut self, f: &mut Frame) {
        let [top, gap, body, bottom] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(5), Constraint::Length(1)]).areas(f.area());
        let _ = gap;
        let st = status::snapshot();
        self.draw_header(f, top, &st);
        match self.tab {
            0 => self.draw_home(f, body, &st),
            1 => self.draw_models(f, body),
            2 => self.draw_notes(f, body),
            3 => self.draw_stats(f, body),
            4 => self.draw_shortcuts(f, body),
            5 => self.draw_you(f, body),
            _ => self.draw_dictionary(f, body),
        }
        self.draw_footer(f, bottom);
        if self.naming.is_some() {
            self.draw_naming(f);
        }
        if let NameTest::Ask(heard) = &self.name_test {
            let heard = heard.clone();
            self.draw_ask(f, &heard);
        }
        if let Some(a) = self.unseen_alert() {
            draw_alert_popup(f, &a);
        }
    }

    fn draw_header(&self, f: &mut Frame, area: Rect, st: &status::Status) {
        let mut spans = vec![
            Span::styled(" ◉ whisp ", Style::new().fg(INK).bg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::raw("  "),
        ];
        for (i, (icon, name)) in TABS.iter().enumerate() {
            let text = format!(" {} {icon} {name} ", i + 1);
            if i == self.tab {
                spans.push(Span::styled(text, Style::new().fg(INK).bg(ACCENT2).add_modifier(Modifier::BOLD)));
            } else {
                spans.push(Span::styled(text, Style::new().fg(MUTED)));
            }
        }
        let pill = if st.dictating {
            badge("● DICTATING", BAD)
        } else if let Some((t, at)) = &st.meeting {
            badge(&format!("● REC {t} · since {at}"), BAD)
        } else {
            Span::styled(" ○ ready ", Style::new().fg(OK))
        };
        let width = pill.width() as u16;
        let [left, right] = Layout::horizontal([Constraint::Min(10), Constraint::Length(width + 1)]).areas(area);
        f.render_widget(Paragraph::new(Line::from(spans)), left);
        f.render_widget(Paragraph::new(Line::from(pill).right_aligned()), right);
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        if let Some((n, at)) = &self.notice {
            if at.elapsed() < Duration::from_secs(7) {
                let line = Line::from(vec![Span::styled(" ● ", Style::new().fg(WARN)), Span::styled(n.clone(), Style::new().fg(WARN))]);
                f.render_widget(Paragraph::new(line), area);
                return;
            }
        }
        let typing = |what: &str, text: &str| -> Line<'static> {
            let mut s = vec![Span::styled(format!(" {what} "), Style::new().fg(INK).bg(ACCENT).add_modifier(Modifier::BOLD))];
            s.push(Span::raw(format!(" {text}")));
            s.push(Span::styled("▏", Style::new().fg(ACCENT)));
            s.push(Span::raw("   "));
            s.extend(hint("Enter", "save"));
            s.extend(hint("Esc", "cancel"));
            Line::from(s)
        };
        let line = match &self.input {
            Input::ModelFilter | Input::NoteFilter => typing("filter", self.active_text_ref()),
            Input::CustomModel => typing("model ID", &self.buffer),
            Input::Shortcut(a) => typing(&format!("{} shortcut", a.label().to_lowercase()), &self.buffer),
            Input::MyName => typing("your name", &self.buffer),
            Input::HeardAs => typing("also heard as (comma-separated)", &self.buffer),
            Input::SpeakerName => typing("name", &self.buffer),
            Input::DictWord(_) => typing("words or names (comma-separated)", &self.buffer),
            Input::DictReplacement(_) => typing("heard = written", &self.buffer),
            Input::None => {
                let keys: &[(&str, &str)] = if self.capturing.is_some() {
                    &[("press", "the new shortcut now"), ("Esc", "keep the old one"), ("e", "type it")]
                } else if self.naming.is_some() {
                    &[("↑↓", "speaker"), ("Enter", "give a name"), ("Esc", "done")]
                } else {
                    match self.tab {
                        0 => &[("m", "start/stop meeting"), ("1-7", "tabs"), ("q", "quit")],
                        1 => &[("↑↓", "move"), ("/", "filter"), ("c", "cleanup"), ("n", "notes"), ("t", "speed test"), ("i", "type ID"), ("r", "reload")],
                        2 => &[("↑↓", "note"), ("s", "name speakers"), ("space", "scroll"), ("r", "rewrite"), ("o", "open"), ("e", "edit"), ("/", "filter")],
                        3 => &[("←→", "period"), ("1-7", "tabs")],
                        4 => &[("↑↓", "choose"), ("Enter", "record new"), ("e", "type"), ("x", "off"), ("d", "default")],
                        5 => &[("↑↓", "choose"), ("Enter", "edit / toggle"), ("t", "test my name"), ("x", "forget voice")],
                        _ => &[("↑↓", "choose"), ("a", "add words"), ("r", "add replacement"), ("Enter", "edit"), ("x", "remove")],
                    }
                };
                Line::from(keys.iter().flat_map(|(k, l)| hint(k, l)).collect::<Vec<_>>())
            }
        };
        f.render_widget(Paragraph::new(line), area);
    }

    fn active_text_ref(&self) -> &str {
        match self.input {
            Input::ModelFilter => &self.model_filter,
            Input::NoteFilter => &self.note_filter,
            _ => &self.buffer,
        }
    }

    fn draw_home(&self, f: &mut Frame, area: Rect, st: &status::Status) {
        let [left, right] = Layout::horizontal([Constraint::Percentage(52), Constraint::Percentage(48)]).spacing(1).areas(area);
        let [dict_area, meet_area, stats_area] =
            Layout::vertical([Constraint::Length(7), Constraint::Length(7), Constraint::Min(7)]).areas(left);

        // Dictation
        let dict_key = match self.shortcuts.get(Action::Dictation) {
            Some(s) => vec![label("Hold "), keycap(&s.describe()), label(" to talk · tap for hands-free")],
            None => vec![Span::styled("No shortcut: set one in 5 Keys", Style::new().fg(WARN))],
        };
        let mut lines = vec![
            Line::from(dict_key),
            {
                let model = self.llm.model(Role::Cleanup);
                if model.is_empty() || model == "none" {
                    Line::from(vec![label("Cleanup "), on_off(false), label(" no Bedrock model set (2 Models)")])
                } else {
                    Line::from(vec![
                        label("Cleanup "),
                        on_off(self.cfg.dictation.cleanup),
                        label(" with "),
                        Span::styled(short_model(&model), Style::new().fg(ACCENT)),
                    ])
                }
            },
        ];
        match &st.last {
            Some(l) => {
                lines.push(Line::from(vec![
                    label("Last  "),
                    Span::styled(l.text.clone(), Style::new().add_modifier(Modifier::BOLD)),
                ]));
                lines.push(Line::from(vec![
                    label("      "),
                    Span::styled(format!("{} · speech {} ms · total {} ms", l.at, l.speech_ms, l.total_ms), Style::new().fg(DIM)),
                ]));
            }
            None => lines.push(Line::from(Span::styled("Nothing dictated yet this session.", Style::new().fg(DIM)))),
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(card("✎ Dictation", ACCENT)), dict_area);

        // Meetings
        let meet_key = match self.shortcuts.get(Action::Meeting) {
            Some(s) => vec![label("Start/stop "), keycap(&s.to_string()), label(" or "), keycap("m")],
            None => vec![label("Start/stop "), keycap("m")],
        };
        let voices_line = if !self.cfg.meeting.speakers {
            vec![label("Voices "), on_off(false), label(" remote people stay \"Others\"")]
        } else if Diarizer::available(&self.cfg.models) {
            vec![label("Voices "), on_off(true), label(format!(" told apart · {} known by name", self.voices.voices.len()).as_str())]
        } else {
            vec![label("Voices "), badge("SETUP", WARN), label(" run "), keycap("whisp models pull")]
        };
        let name_line = if self.cfg.meeting.my_name == "Me" {
            vec![label("Name alerts "), badge("SETUP", WARN), label(" set your name in "), keycap("6 You")]
        } else {
            vec![
                label("Name alerts "),
                on_off(self.cfg.meeting.alert_on_name),
                label(" when someone says "),
                Span::styled(self.cfg.meeting.my_name.clone(), Style::new().fg(OK).add_modifier(Modifier::BOLD)),
            ]
        };
        let meet = vec![
            Line::from(vec![
                label("Teams calls "),
                if self.cfg.meeting.auto_record { badge("AUTO", OK) } else { badge("MANUAL", DIM) },
                label(if self.cfg.meeting.auto_record { " recorded when a call starts" } else { " start them yourself" }),
            ]),
            Line::from(meet_key),
            Line::from(voices_line),
            Line::from(name_line),
        ];
        let meet_block = if st.meeting.is_some() { card_hot("● Recording", BAD) } else { card("◎ Meetings", ACCENT2) };
        f.render_widget(Paragraph::new(meet).block(meet_block), meet_area);

        // Numbers for the period, and the last two weeks.
        let s = &self.summary;
        let block = card(&format!("▥ {}", RANGES[self.range].0), OK);
        let inner = block.inner(stats_area);
        f.render_widget(block, stats_area);
        let [nums, spark_label, spark] =
            Layout::vertical([Constraint::Length(2), Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        let cells = [
            (s.dictations.to_string(), "dictations", ACCENT),
            (compact(s.dictated_words), "words", ACCENT2),
            (s.meetings.to_string(), "meetings", WARN),
            (format!("${:.2}", s.cost_usd), "Bedrock", OK),
        ];
        let cols = Layout::horizontal([Constraint::Ratio(1, 4); 4]).split(nums);
        for (i, (v, l, c)) in cells.iter().enumerate() {
            let t = Text::from(vec![
                Line::from(Span::styled(v.clone(), Style::new().fg(*c).add_modifier(Modifier::BOLD))),
                Line::from(label(l)),
            ]);
            f.render_widget(Paragraph::new(t), cols[i]);
        }
        f.render_widget(Paragraph::new(Line::from(label("words dictated, last 14 days"))), spark_label);
        let data: Vec<u64> = self.daily.iter().map(|d| d.1).collect();
        if data.iter().all(|&n| n == 0) {
            f.render_widget(Paragraph::new(Line::from(label("no dictations yet: hold your shortcut and talk"))), spark);
        } else {
            f.render_widget(Sparkline::default().data(&data).style(Style::new().fg(ACCENT)), spark);
        }

        // Right: a catch-up if one came in, then the activity log.
        let alert = st.alerts.first().filter(|a| a.at.elapsed() < Duration::from_secs(3600));
        let log_area = if let Some(a) = alert {
            let [alert_area, log_area] = Layout::vertical([Constraint::Length(10), Constraint::Min(4)]).areas(right);
            let mut t = vec![Line::from(Span::styled(a.title.clone(), Style::new().fg(WARN).add_modifier(Modifier::BOLD)))];
            t.extend(a.body.lines().map(catch_up_line));
            let age = a.at.elapsed().as_secs() / 60;
            f.render_widget(
                Paragraph::new(t).wrap(Wrap { trim: true }).block(card_hot(&format!("◆ Catch-up · {age} min ago"), WARN)),
                alert_area,
            );
            log_area
        } else {
            right
        };
        let height = log_area.height.saturating_sub(2) as usize;
        let me = &self.cfg.meeting.my_name;
        let items: Vec<Line> = st.log.iter().rev().take(height).rev().map(|l| log_line(l, me)).collect();
        f.render_widget(Paragraph::new(items).block(card("≡ Activity", MUTED)), log_area);
    }

    fn draw_models(&mut self, f: &mut Frame, area: Rect) {
        let cleanup = self.llm.model(Role::Cleanup);
        let notes = self.llm.model(Role::Notes);
        let [table_area, detail] = Layout::vertical([Constraint::Min(5), Constraint::Length(7)]).areas(area);
        let rows: Vec<Row> = self
            .visible_models()
            .into_iter()
            .map(|m| {
                let mut role = Vec::new();
                if m.id == cleanup {
                    role.push(badge("CLEANUP", OK));
                    role.push(Span::raw(" "));
                }
                if m.id == notes {
                    role.push(badge("NOTES", ACCENT));
                }
                let test = match self.tests.get(&m.id) {
                    Some(Ok((_, ms))) => Span::styled(format!("{ms} ms"), Style::new().fg(theme::speed(*ms)).add_modifier(Modifier::BOLD)),
                    Some(Err(e)) if e == "testing…" => Span::styled("testing…", Style::new().fg(WARN)),
                    Some(Err(_)) => Span::styled("failed", Style::new().fg(BAD)),
                    None => Span::raw(""),
                };
                let kind = match m.kind {
                    "profile" => Span::styled("profile", Style::new().fg(ACCENT2)),
                    "custom" => Span::styled("typed", Style::new().fg(WARN)),
                    k => Span::styled(k, Style::new().fg(MUTED)),
                };
                Row::new(vec![
                    Cell::from(Line::from(role)),
                    Cell::from(m.id.clone()),
                    Cell::from(Span::styled(m.name.clone(), Style::new().fg(MUTED))),
                    Cell::from(kind),
                    Cell::from(test),
                ])
            })
            .collect();
        let title = if self.models_loading {
            "◇ Models · loading from Bedrock…".to_string()
        } else if let Some(e) = &self.models_error {
            format!("◇ Models · listing failed ({e}); press i to type an ID")
        } else {
            format!(
                "◇ {} models{}",
                self.visible_models().len(),
                if self.model_filter.is_empty() { String::new() } else { format!(" matching \"{}\"", self.model_filter) }
            )
        };
        let table = Table::new(
            rows,
            [Constraint::Length(19), Constraint::Percentage(42), Constraint::Percentage(28), Constraint::Length(9), Constraint::Length(10)],
        )
        .header(Row::new(vec!["in use", "model ID", "name", "type", "speed"]).style(Style::new().fg(MUTED).add_modifier(Modifier::BOLD)))
        .row_highlight_style(Style::new().bg(SELECT).add_modifier(Modifier::BOLD))
        .highlight_symbol("▸ ")
        .block(card(&title, ACCENT));
        f.render_stateful_widget(table, table_area, &mut self.models_state);

        let text: Text = match self.selected_model().and_then(|id| self.tests.get(&id).cloned()) {
            Some(Ok((out, ms))) => Text::from(vec![
                Line::from(vec![label("cleaned in "), Span::styled(format!("{ms} ms"), Style::new().fg(theme::speed(ms)).add_modifier(Modifier::BOLD))]),
                Line::from(out),
            ]),
            Some(Err(e)) => { let c = if e == "testing…" { WARN } else { BAD }; Text::from(Span::styled(e, Style::new().fg(c))) }
            None => Text::from(label("t runs a cleanup on your last dictation (or a sample) and shows the time and the result.")),
        };
        f.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }).block(card("⏱ Speed test", ACCENT2)), detail);
    }

    fn draw_notes(&mut self, f: &mut Frame, area: Rect) {
        let [list_area, preview_area] = Layout::horizontal([Constraint::Percentage(34), Constraint::Percentage(66)]).spacing(1).areas(area);
        let regenerating = self.regenerating.clone();
        let items: Vec<ListItem> = self
            .visible_notes()
            .iter()
            .map(|p| {
                let name = file_name(p);
                let stem = name.trim_end_matches(".md").trim_end_matches(".txt").trim_end_matches(".live");
                // "2026-12-15 1030 Title" → date, time, title
                let mut parts = stem.splitn(3, ' ');
                let (date, time, title) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(stem));
                let live = name.contains(".live.");
                let icon = if live { Span::styled("● ", Style::new().fg(BAD)) } else { Span::styled("◆ ", Style::new().fg(ACCENT)) };
                let mut first = vec![icon, Span::styled(title.to_owned(), Style::new().add_modifier(Modifier::BOLD))];
                if regenerating.as_deref() == Some(p.as_path()) {
                    first.push(Span::styled("  rewriting…", Style::new().fg(WARN)));
                }
                let when = if time.len() == 4 { format!("  {date} {}:{}", &time[..2], &time[2..]) } else { format!("  {date} {time}") };
                ListItem::new(vec![Line::from(first), Line::from(Span::styled(when, Style::new().fg(DIM)))])
            })
            .collect();
        let count = items.len();
        f.render_stateful_widget(
            List::new(items)
                .highlight_style(Style::new().bg(SELECT))
                .highlight_symbol("▌")
                .block(card(&format!("☰ {count} notes"), ACCENT)),
            list_area,
            &mut self.notes_state,
        );
        let body: Text = if self.preview.is_empty() {
            Text::from(vec![
                Line::from(label("No notes yet.")),
                Line::default(),
                Line::from(vec![label("Join a Teams call, or press "), keycap("m"), label(" on Home to record one.")]),
            ])
        } else {
            render_markdown(&self.preview, &self.cfg.meeting.my_name)
        };
        let unnamed = transcript::speakers_in(&self.preview).iter().filter(|s| s.starts_with("Speaker ")).count();
        let title = if unnamed > 0 { format!("◆ Note · {unnamed} unnamed voice{}: press s to name {}", if unnamed == 1 { "" } else { "s" }, if unnamed == 1 { "it" } else { "them" }) } else { "◆ Note".to_string() };
        f.render_widget(
            Paragraph::new(body).wrap(Wrap { trim: false }).scroll((self.scroll, 0)).block(card(&title, if unnamed > 0 { WARN } else { ACCENT2 })),
            preview_area,
        );
    }

    fn draw_naming(&self, f: &mut Frame) {
        let Some(n) = &self.naming else { return };
        let me = &self.cfg.meeting.my_name;
        let h = (n.speakers.len() as u16 + 7).min(f.area().height.saturating_sub(4));
        let area = centered(f.area(), 64, h);
        f.render_widget(Clear, area);
        let mut lines = vec![
            Line::from(label("Who is who? Name a voice once and whisp names it in later meetings.")),
            Line::default(),
        ];
        for (i, s) in n.speakers.iter().enumerate() {
            let sel = i == n.sel;
            let voice = if n.with_voice.contains(s) { Span::styled("  voice saved", Style::new().fg(DIM)) } else { Span::raw("") };
            lines.push(Line::from(vec![
                Span::styled(if sel { "▸ " } else { "  " }, Style::new().fg(ACCENT)),
                Span::styled("● ", Style::new().fg(theme::speaker(s, me))),
                Span::styled(s.clone(), if sel { Style::new().add_modifier(Modifier::BOLD) } else { Style::new() }),
                voice,
            ]));
        }
        if self.input == Input::SpeakerName {
            lines.push(Line::default());
            lines.push(Line::from(vec![
                label(&format!("{} is ", n.speakers[n.sel])),
                Span::styled(self.buffer.clone(), Style::new().fg(OK).add_modifier(Modifier::BOLD)),
                Span::styled("▏", Style::new().fg(ACCENT)),
            ]));
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(card_hot("☺ Name the speakers", ACCENT)), area);
    }

    fn draw_ask(&self, f: &mut Frame, heard: &str) {
        let area = centered(f.area(), 64, 9);
        f.render_widget(Clear, area);
        let lines = vec![
            Line::from(vec![label("Whisper heard "), Span::styled(format!("“{heard}”"), Style::new().fg(WARN).add_modifier(Modifier::BOLD))]),
            Line::from(vec![label("instead of "), Span::styled(self.cfg.meeting.my_name.clone(), Style::new().fg(OK).add_modifier(Modifier::BOLD)), label(".")]),
            Line::default(),
            Line::from("Add it as a way your name is heard, so alerts catch it in calls?"),
            Line::default(),
            Line::from([hint("y", "add it"), hint("n", "no")].concat()),
        ];
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(card_hot("? How your name sounds", WARN)), area);
    }

    fn draw_stats(&self, f: &mut Frame, area: Rect) {
        let s = &self.summary;
        let [top, mid, models] = Layout::vertical([Constraint::Length(9), Constraint::Length(11), Constraint::Min(5)]).areas(area);
        let [quality, numbers] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).spacing(1).areas(top);

        let block = card(&format!("◎ Quality · {} · ←→", RANGES[self.range].0), ACCENT);
        let inner = block.inner(quality);
        f.render_widget(block, quality);
        let rows = Layout::vertical([Constraint::Length(2); 3]).split(inner);
        let gauges = [
            ("speech confidence (Whisper's own certainty)", s.mean_confidence, ACCENT),
            ("words kept by cleanup (100% = untouched)", s.mean_kept, ACCENT2),
            ("dictations cleaned by Bedrock", s.cleaned_share, OK),
        ];
        for (i, (name, v, c)) in gauges.into_iter().enumerate() {
            let [l, g] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(rows[i]);
            f.render_widget(Paragraph::new(label(name)), l);
            let (ratio, text) = match v {
                Some(v) => (f64::from(v.clamp(0.0, 1.0)), format!("{:.0}%", v * 100.0)),
                None => (0.0, "–".into()),
            };
            f.render_widget(Gauge::default().ratio(ratio).label(text).gauge_style(Style::new().fg(c).bg(theme::SURFACE)), g);
        }

        let langs = if s.langs.is_empty() {
            "–".into()
        } else {
            let total: u32 = s.langs.values().sum();
            s.langs.iter().map(|(l, n)| format!("{l} {:.0}%", *n as f32 * 100.0 / total.max(1) as f32)).collect::<Vec<_>>().join(" · ")
        };
        let kv = |k: &str, v: String, c: Color| Line::from(vec![label(&format!("{k:<18}")), Span::styled(v, Style::new().fg(c).add_modifier(Modifier::BOLD))]);
        let lines = vec![
            kv("Dictations", format!("{} · {} words · {:.1} min", s.dictations, compact(s.dictated_words), s.dictated_audio_s / 60.0), ACCENT),
            kv("Speech-to-text", s.mean_stt_ms.map(|m| format!("{m} ms on average")).unwrap_or_else(|| "–".into()), ACCENT2),
            kv("Meetings", format!("{} · {} min · {} with notes", s.meetings, s.meeting_minutes, s.meetings_with_notes), WARN),
            kv("Meeting languages", langs, MUTED),
            kv("Bedrock cost", format!("${:.4} estimated", s.cost_usd), OK),
            if s.unpriced_calls > 0 {
                Line::from(Span::styled(format!("{} calls to models without a price: add them under [prices]", s.unpriced_calls), Style::new().fg(WARN)))
            } else {
                Line::default()
            },
        ];
        f.render_widget(Paragraph::new(lines).block(card("▥ Totals", OK)), numbers);

        // Two weeks, day by day.
        let [words_area, mins_area] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).spacing(1).areas(mid);
        let bars = |pick: fn(&(chrono::NaiveDate, u64, u64)) -> u64, color: Color| -> BarGroup<'static> {
            let bars: Vec<Bar> = self
                .daily
                .iter()
                .map(|d| {
                    Bar::default()
                        .value(pick(d))
                        .label(Line::from(d.0.format("%d").to_string()))
                        .text_value(if pick(d) == 0 { String::new() } else { compact(pick(d)) })
                        .style(Style::new().fg(color))
                        .value_style(Style::new().fg(INK).bg(color))
                })
                .collect();
            BarGroup::default().bars(&bars)
        };
        let bar_width = ((words_area.width.saturating_sub(4)) / 14).saturating_sub(1).clamp(1, 6);
        f.render_widget(
            BarChart::default().data(bars(|d| d.1, ACCENT)).bar_width(bar_width).bar_gap(1).block(card("✎ Words dictated · 14 days", ACCENT)),
            words_area,
        );
        f.render_widget(
            BarChart::default().data(bars(|d| d.2, WARN)).bar_width(bar_width).bar_gap(1).block(card("◎ Meeting minutes · 14 days", WARN)),
            mins_area,
        );

        let rows: Vec<Row> = s
            .models
            .iter()
            .map(|(id, m)| {
                let avg = if m.calls > 0 { (m.total_ms / u64::from(m.calls)) as u32 } else { 0 };
                let cost = match m.cost_usd {
                    Some(c) => Span::styled(format!("${c:.4}{}", if m.price_from_config { "" } else { "*" }), Style::new().fg(OK)),
                    None => Span::styled("no price", Style::new().fg(WARN)),
                };
                Row::new(vec![
                    Cell::from(id.clone()),
                    Cell::from(m.calls.to_string()),
                    Cell::from(Span::styled(m.failures.to_string(), Style::new().fg(if m.failures > 0 { BAD } else { DIM }))),
                    Cell::from(Span::styled(format!("{avg} ms"), Style::new().fg(theme::speed(avg)))),
                    Cell::from(format!("{} / {}", compact(m.input_tokens), compact(m.output_tokens))),
                    Cell::from(cost),
                ])
            })
            .collect();
        let table = Table::new(
            rows,
            [Constraint::Percentage(40), Constraint::Length(6), Constraint::Length(7), Constraint::Length(9), Constraint::Length(16), Constraint::Length(12)],
        )
        .header(Row::new(vec!["model", "calls", "failed", "avg", "tokens in/out", "cost"]).style(Style::new().fg(MUTED).add_modifier(Modifier::BOLD)))
        .block(card("◇ Models used · * Anthropic list price; Bedrock may differ", ACCENT2));
        f.render_widget(table, models);
    }

    fn draw_shortcuts(&self, f: &mut Frame, area: Rect) {
        let [table_area, help_area] = Layout::vertical([Constraint::Length(7), Constraint::Min(6)]).areas(area);
        let rows: Vec<Row> = Action::ALL
            .into_iter()
            .map(|a| {
                let current = if self.capturing == Some(a) {
                    Cell::from(Span::styled("press it now…", Style::new().fg(WARN).add_modifier(Modifier::BOLD)))
                } else {
                    match self.shortcuts.get(a) {
                        Some(s) => Cell::from(keycap(&s.describe())),
                        None => Cell::from(Span::styled("off", Style::new().fg(DIM))),
                    }
                };
                let (icon, what) = match a {
                    Action::Dictation => ("✎", "hold to talk, release to paste · tap for hands-free"),
                    Action::Meeting => ("◎", "start a recording · press again to stop and write notes"),
                };
                Row::new(vec![
                    Cell::from(Span::styled(format!("{icon} {}", a.label()), Style::new().add_modifier(Modifier::BOLD))),
                    current,
                    Cell::from(label(what)),
                ])
                .height(2)
            })
            .collect();
        let mut state = TableState::default().with_selected(Some(self.keys_sel));
        let table = Table::new(rows, [Constraint::Length(13), Constraint::Length(26), Constraint::Min(20)])
            .header(Row::new(vec!["action", "shortcut", "what it does"]).style(Style::new().fg(MUTED).add_modifier(Modifier::BOLD)))
            .row_highlight_style(Style::new().bg(SELECT))
            .highlight_symbol("▸ ")
            .block(card("⌨ Shortcuts · work in any app", ACCENT));
        f.render_stateful_widget(table, table_area, &mut state);
        let lines = vec![
            Line::from(vec![keycap("Enter"), label(" then press the new shortcut: a right-hand modifier on its own (right option,")]),
            Line::from(label("right command, right control, right shift, fn) or a key with modifiers (ctrl+option+m, f5).")),
            Line::default(),
            Line::from(label("A modifier on its own only works for dictation. A letter needs ctrl, option or cmd, so typing")),
            Line::from(label("never triggers it. Changes apply at once and are saved in your config file.")),
            Line::default(),
            Line::from(vec![Span::styled("! ", Style::new().fg(WARN)), label("whisp only listens: the app in front still gets the key, so pick one it does not use.")]),
            Line::from(vec![Span::styled("! ", Style::new().fg(WARN)), label("Needs Input Monitoring for this terminal app (System Settings → Privacy & Security).")]),
            Line::from(vec![label("If a press is not picked up, use "), keycap("e"), label(" and type it.")]),
        ];
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(card("? How to set one", MUTED)), help_area);
    }

    fn draw_dictionary(&self, f: &mut Frame, area: Rect) {
        let [lists, help_area] = Layout::vertical([Constraint::Min(6), Constraint::Length(9)]).areas(area);
        let [words_area, repl_area] = Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(lists);
        let d = &self.cfg.dictation;
        let n_words = d.words.len();
        let mark = |i: usize| if i == self.dict_sel { Span::styled("▸ ", Style::new().fg(ACCENT)) } else { Span::raw("  ") };
        let row_style = |i: usize| if i == self.dict_sel { Style::new().bg(SELECT) } else { Style::new() };

        let mut words: Vec<Line> = d
            .words
            .iter()
            .enumerate()
            .map(|(i, w)| Line::from(vec![mark(i), Span::styled(w.clone(), Style::new().add_modifier(Modifier::BOLD))]).style(row_style(i)))
            .collect();
        if words.is_empty() {
            words.push(Line::from(vec![label("Nothing yet. Press "), keycap("a"), label(" to add names and terms")]));
            words.push(Line::from(label("Whisper should expect (Kubernetes, Kshitij).")));
        }
        let skip = self.dict_sel.saturating_sub(words_area.height.saturating_sub(3) as usize).min(n_words);
        f.render_widget(
            Paragraph::new(words.into_iter().skip(if self.dict_sel < n_words { skip } else { 0 }).collect::<Vec<_>>())
                .block(card(&format!("✎ Words & names · {n_words}"), ACCENT)),
            words_area,
        );

        let mut repl: Vec<Line> = d
            .replacements
            .iter()
            .enumerate()
            .map(|(j, (h, w))| {
                let i = n_words + j;
                Line::from(vec![
                    mark(i),
                    Span::styled(h.clone(), Style::new().fg(MUTED)),
                    Span::styled("  →  ", Style::new().fg(ACCENT2)),
                    Span::styled(w.clone(), Style::new().fg(OK).add_modifier(Modifier::BOLD)),
                ])
                .style(row_style(i))
            })
            .collect();
        if repl.is_empty() {
            repl.push(Line::from(vec![label("Nothing yet. Press "), keycap("r"), label(" and type  heard = written")]));
            repl.push(Line::from(label("for words Whisper keeps getting wrong (cube control = kubectl).")));
        }
        let rskip = (self.dict_sel.saturating_sub(n_words)).saturating_sub(repl_area.height.saturating_sub(3) as usize);
        f.render_widget(
            Paragraph::new(repl.into_iter().skip(if self.dict_sel >= n_words { rskip } else { 0 }).collect::<Vec<_>>())
                .block(card(&format!("⇄ Replacements · {}", d.replacements.len()), ACCENT2)),
            repl_area,
        );

        let mut help = vec![
            Line::from(label("Words & names help Whisper hear them, and tell the cleanup model how to spell them.")),
            Line::from(label("Replacements fix what it still gets wrong: whole words, any capitalisation.")),
            Line::from(label("Both apply to dictation, meeting transcripts and  whisp transcribe , from the next use.")),
        ];
        if let Some(last) = status::snapshot().last.filter(|l| !l.raw.is_empty()) {
            help.push(Line::default());
            let heard: String = last.raw.chars().take(90).collect();
            help.push(Line::from(vec![label("Last heard  "), Span::raw(heard)]));
        }
        f.render_widget(Paragraph::new(help).wrap(Wrap { trim: false }).block(card("? Your dictionary", MUTED)), help_area);
    }

    fn draw_you(&self, f: &mut Frame, area: Rect) {
        let [left, right] = Layout::horizontal([Constraint::Percentage(58), Constraint::Percentage(42)]).spacing(1).areas(area);
        let m = &self.cfg.meeting;
        let unset = m.my_name == "Me";
        let test = match &self.name_test {
            NameTest::Listening(t) => {
                let left = NAME_TEST_SECONDS.saturating_sub(t.elapsed().as_secs());
                Span::styled(format!("● listening… say your name ({left})"), Style::new().fg(BAD).add_modifier(Modifier::BOLD))
            }
            _ => label("Enter, then say your name"),
        };
        let speakers_state = if !m.speakers {
            label(" remote voices stay \"Others\"")
        } else if Diarizer::available(&self.cfg.models) {
            label(" models ready")
        } else {
            Span::styled(" needs `whisp models pull`", Style::new().fg(WARN))
        };
        let rows: Vec<(&str, Line)> = vec![
            (
                "Name",
                if unset {
                    Line::from(Span::styled("not set: press Enter", Style::new().fg(WARN).add_modifier(Modifier::BOLD)))
                } else {
                    Line::from(Span::styled(m.my_name.clone(), Style::new().fg(OK).add_modifier(Modifier::BOLD)))
                },
            ),
            (
                "Also heard as",
                if m.name_heard_as.is_empty() {
                    Line::from(label("nicknames, other spellings, Hindi script too"))
                } else {
                    Line::from(m.name_heard_as.iter().flat_map(|h| [keycap(h), Span::raw(" ")]).collect::<Vec<_>>())
                },
            ),
            ("Test it", Line::from(test)),
            ("Name alerts", Line::from(vec![on_off(m.alert_on_name), label(" catch-up on screen when your name is said")])),
            ("Tell voices apart", Line::from(vec![on_off(m.speakers), speakers_state])),
        ];
        let table_rows: Vec<Row> = rows
            .into_iter()
            .map(|(k, v)| Row::new(vec![Cell::from(Span::styled(k.to_owned(), Style::new().fg(MUTED))), Cell::from(v)]).height(2))
            .collect();
        let [form, explain] = Layout::vertical([Constraint::Length(13), Constraint::Min(4)]).areas(left);
        let mut state = TableState::default().with_selected((self.you_sel < YOU_ROWS).then_some(self.you_sel));
        f.render_stateful_widget(
            Table::new(table_rows, [Constraint::Length(19), Constraint::Min(10)])
                .row_highlight_style(Style::new().bg(SELECT))
                .highlight_symbol("▸ ")
                .block(if unset { card_hot("☺ You", WARN) } else { card("☺ You", ACCENT) }),
            form,
            &mut state,
        );
        let help = vec![
            Line::from(label("When someone in a call says your name, whisp shows a catch-up over")),
            Line::from(label("every app: what you were asked, and what was said just before.")),
            Line::default(),
            Line::from(vec![label("Whisper may spell a name its own way. "), keycap("t"), label(" records you saying it")]),
            Line::from(label("and, if it hears something else, asks whether to listen for that too.")),
        ];
        f.render_widget(Paragraph::new(help).wrap(Wrap { trim: true }).block(card("? How alerts work", MUTED)), explain);

        // Known voices.
        let me = &self.cfg.meeting.my_name;
        let items: Vec<ListItem> = if self.voices.voices.is_empty() {
            vec![
                ListItem::new(Line::from(label("No voices yet."))),
                ListItem::new(Line::default()),
                ListItem::new(Line::from(label("After a call, open the note (3 Notes)"))),
                ListItem::new(Line::from(vec![label("and press "), keycap("s"), label(" to name Speaker 1, 2…")])),
            ]
        } else {
            self.voices
                .voices
                .iter()
                .map(|(name, v)| {
                    ListItem::new(Line::from(vec![
                        Span::styled("● ", Style::new().fg(theme::speaker(name, me))),
                        Span::styled(name.clone(), Style::new().add_modifier(Modifier::BOLD)),
                        Span::styled(format!("  {} meeting{}", v.samples, if v.samples == 1 { "" } else { "s" }), Style::new().fg(DIM)),
                    ]))
                })
                .collect()
        };
        let mut ls = ListState::default().with_selected(self.you_sel.checked_sub(YOU_ROWS).filter(|_| !self.voices.voices.is_empty()));
        f.render_stateful_widget(
            List::new(items)
                .highlight_style(Style::new().bg(SELECT))
                .highlight_symbol("▸ ")
                .block(card(&format!("◉ Known voices · {}", self.voices.voices.len()), ACCENT2)),
            right,
            &mut ls,
        );
    }
}

fn draw_alert_popup(f: &mut Frame, a: &status::Alert) {
    let area = centered(f.area(), 76, 14);
    f.render_widget(Clear, area);
    let mut lines: Vec<Line> = a.body.lines().map(catch_up_line).collect();
    lines.push(Line::default());
    lines.push(Line::from([hint("Enter", "got it")].concat()));
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: true }).block(card_hot(&format!("◆ {}", a.title), WARN)),
        area,
    );
}

/// Highlights the "Asked:" / "Context:" / "You could say:" labels of a catch-up.
fn catch_up_line(l: &str) -> Line<'static> {
    for key in ["Asked:", "Context:", "You could say:"] {
        if let Some(rest) = l.strip_prefix(key) {
            let color = if key == "Asked:" { WARN } else if key == "Context:" { ACCENT2 } else { OK };
            return Line::from(vec![Span::styled(key.to_owned(), Style::new().fg(color).add_modifier(Modifier::BOLD)), Span::raw(rest.to_owned())]);
        }
    }
    Line::from(l.to_owned())
}

/// A log line, coloured: errors red, warnings amber, transcript speakers in their colour.
fn log_line(l: &str, me: &str) -> Line<'static> {
    let (time, rest) = l.split_at(l.find(' ').map(|i| i + 1).unwrap_or(0));
    let time = Span::styled(time.to_owned(), Style::new().fg(DIM));
    if let Some(r) = rest.strip_prefix("ERR ") {
        return Line::from(vec![time, Span::styled(r.to_owned(), Style::new().fg(BAD))]);
    }
    if let Some(r) = rest.strip_prefix("WARN ") {
        return Line::from(vec![time, Span::styled(r.to_owned(), Style::new().fg(WARN))]);
    }
    if let Some(line) = transcript_line(rest, me) {
        let mut spans = vec![time];
        spans.extend(line.spans);
        return Line::from(spans);
    }
    Line::from(vec![time, Span::raw(rest.to_owned())])
}

/// `[mm:ss] Speaker (lang): text` with the time dim and the speaker in colour.
fn transcript_line(l: &str, me: &str) -> Option<Line<'static>> {
    let rest = l.strip_prefix('[')?;
    let close = rest.find("] ")?;
    let stamp = &rest[..close];
    if !stamp.chars().all(|c| c.is_ascii_digit() || c == ':') {
        return None;
    }
    let rest = &rest[close + 2..];
    let colon = rest.find(": ")?;
    let head = &rest[..colon];
    let (who, lang) = match head.rfind(" (") {
        Some(i) if head.ends_with(')') => (&head[..i], &head[i..]),
        _ => (head, ""),
    };
    let color = theme::speaker(who, me);
    Some(Line::from(vec![
        Span::styled(format!("{stamp} "), Style::new().fg(DIM)),
        Span::styled(who.to_owned(), Style::new().fg(color).add_modifier(Modifier::BOLD)),
        Span::styled(lang.to_owned(), Style::new().fg(DIM)),
        Span::raw(format!(" {}", &rest[colon + 2..])),
    ]))
}

/// The note's Markdown with headings, checkboxes, bullets and speakers styled.
fn render_markdown(md: &str, me: &str) -> Text<'static> {
    let mut out = Vec::new();
    for l in md.lines() {
        let line = if l.starts_with("```") {
            continue;
        } else if let Some(h) = l.strip_prefix("# ") {
            Line::from(Span::styled(h.to_owned(), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD | Modifier::UNDERLINED)))
        } else if let Some(h) = l.strip_prefix("## ") {
            Line::from(Span::styled(format!("▍{h}"), Style::new().fg(ACCENT2).add_modifier(Modifier::BOLD)))
        } else if let Some(t) = l.strip_prefix("- [ ] ") {
            Line::from(vec![Span::styled("  ☐ ", Style::new().fg(WARN)), Span::raw(t.to_owned())])
        } else if let Some(t) = l.strip_prefix("- [x] ") {
            Line::from(vec![Span::styled("  ☑ ", Style::new().fg(OK)), Span::styled(t.to_owned(), Style::new().fg(DIM))])
        } else if let Some(t) = l.strip_prefix("- ") {
            Line::from(vec![Span::styled("  • ", Style::new().fg(ACCENT)), Span::raw(t.to_owned())])
        } else if l.starts_with('_') && l.ends_with('_') && l.len() > 2 {
            Line::from(Span::styled(l.trim_matches('_').to_owned(), Style::new().fg(DIM).add_modifier(Modifier::ITALIC)))
        } else if let Some(t) = transcript_line(l, me) {
            t
        } else if let Some(t) = l.strip_prefix("--- ") {
            Line::from(Span::styled(format!("◆ {}", t.trim_end_matches(" ---")), Style::new().fg(WARN).add_modifier(Modifier::BOLD)))
        } else {
            Line::from(l.to_owned())
        };
        out.push(line);
    }
    Text::from(out)
}

/// What was heard when you said your name, without punctuation or filler around it.
fn heard_name(text: &str) -> String {
    let fillers = ["um", "uh", "hi", "hello", "i", "am", "i'm", "my", "name", "is", "this", "it's"];
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !(c.is_alphanumeric() || ('\u{0900}'..='\u{0963}').contains(&c) || ('\u{0966}'..='\u{097F}').contains(&c))))
        .filter(|w| !w.is_empty() && !fillers.contains(&w.to_lowercase().as_str()))
        .collect();
    words.iter().take(3).copied().collect::<Vec<_>>().join(" ")
}

/// `global.anthropic.claude-haiku-5-5` → `claude-haiku-5-5`.
fn short_model(id: &str) -> String {
    id.rsplit('.').next().unwrap_or(id).to_owned()
}

/// 1234 → "1.2k".
fn compact(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [v] = Layout::vertical([Constraint::Length(height.min(area.height))]).flex(Flex::Center).areas(area);
    let [h] = Layout::horizontal([Constraint::Length(width.min(area.width))]).flex(Flex::Center).areas(v);
    h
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
mod tests {
    use super::*;

    fn app_with(cfg: Config, cfg_path: Option<PathBuf>) -> (App, Arc<Shortcuts>, Receiver<Msg>) {
        let rt: &'static tokio::runtime::Runtime = Box::leak(Box::new(tokio::runtime::Runtime::new().unwrap()));
        let llm: Arc<dyn Provider> = Arc::from(crate::llm::from_config(&cfg.llm, rt).unwrap());
        let stt = Arc::new(Transcriber::new("x".into(), "y".into(), 0));
        let cfg = Arc::new(cfg);
        let (shortcuts, _) = Shortcuts::from_config(&cfg.dictation.hotkey, &cfg.meeting.hotkey);
        let shortcuts = Arc::new(shortcuts);
        let manual = Arc::new(Manual::new(cfg.clone(), stt.clone(), llm.clone()));
        let (tx, rx) = channel();
        let app = App::new(cfg, cfg_path, Parts { stt, llm, shortcuts: shortcuts.clone(), manual }, tx);
        (app, shortcuts, rx)
    }

    fn screen(term: &ratatui::Terminal<ratatui::backend::TestBackend>) -> String {
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n")
            .collect()
    }

    #[test]
    fn selection_stays_in_range() {
        let mut s = ListState::default();
        move_sel(&mut s, 3, 1);
        assert_eq!(s.selected(), Some(1));
        move_sel(&mut s, 3, 10);
        assert_eq!(s.selected(), Some(2));
        move_sel(&mut s, 3, -10);
        assert_eq!(s.selected(), Some(0));
        move_sel(&mut s, 0, 1);
        assert_eq!(s.selected(), None);
    }

    #[test]
    fn every_tab_draws() {
        let mut cfg = Config::default();
        cfg.llm.provider = "none".into();
        cfg.meeting.my_name = "Kshitij".into();
        cfg.meeting.notes_dir = std::env::temp_dir().join(format!("whisp-ui-{}", std::process::id()));
        std::fs::create_dir_all(&cfg.meeting.notes_dir).unwrap();
        let note = transcript::note_markdown(
            "Standup",
            "2026-12-15 10:00",
            5,
            Some("## Summary\n- ok\n## Action items\n- [ ] ship it — Speaker 1"),
            "[00:00] Kshitij (en): hi\n[00:04] Speaker 1 (hi): namaste\n",
        );
        std::fs::write(cfg.meeting.notes_dir.join("2026-12-15 1000 Standup.md"), note).unwrap();
        let (mut app, _, _) = app_with(cfg.clone(), None);
        app.models = vec![ModelInfo { id: "global.anthropic.claude-haiku-5-5".into(), name: "Haiku".into(), provider: "Anthropic".into(), kind: "profile" }];
        app.models_state.select(Some(0));
        app.tests.insert(app.models[0].id.clone(), Ok(("Cleaned.".into(), 420)));
        app.reload_notes();
        app.refresh_summary();
        status::set_last_dictation("um hi", "Hi.", 300, 700);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(130, 40)).unwrap();
        let mut all = String::new();
        for tab in 0..TABS.len() {
            app.tab = tab;
            app.load_preview();
            term.draw(|f| app.draw(f)).unwrap();
            let text = screen(&term);
            if let Ok(dir) = std::env::var("WHISP_DUMP_UI") {
                std::fs::write(format!("{dir}/tab{tab}.txt"), &text).unwrap();
            }
            all.push_str(&text);
        }
        assert!(all.contains("ctrl+option+m"), "the meeting shortcut is shown");
        assert!(all.contains("Standup"));
        assert!(all.contains("1 unnamed voice: press s to name it"));
        assert!(all.contains("Kshitij"));
        // Small terminals still draw.
        let mut small = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 16)).unwrap();
        for tab in 0..TABS.len() {
            app.tab = tab;
            small.draw(|f| app.draw(f)).unwrap();
        }
        std::fs::remove_dir_all(&cfg.meeting.notes_dir).unwrap();
    }

    #[test]
    fn shortcuts_tab_sets_and_saves_a_shortcut() {
        let dir = std::env::temp_dir().join(format!("whisp-ui-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.toml");
        let mut cfg = Config::default();
        cfg.llm.provider = "none".into();
        let (mut app, shortcuts, rx) = app_with(cfg, Some(cfg_path.clone()));
        let press = |c: KeyCode| KeyEvent::new(c, KeyModifiers::NONE);

        // Meeting row, type a new shortcut.
        app.shortcuts_key(press(KeyCode::Down));
        app.shortcuts_key(press(KeyCode::Char('e')));
        for c in "ctrl+cmd+r".chars() {
            app.on_input_key(press(KeyCode::Char(c)));
        }
        app.on_input_key(press(KeyCode::Enter));
        let want = Shortcut::parse("ctrl+cmd+r").unwrap();
        assert_eq!(shortcuts.get(Action::Meeting), Some(want));
        assert_eq!(Config::load(Some(&cfg_path)).unwrap().meeting.hotkey, "ctrl+cmd+r");

        // A modifier on its own is refused for meetings.
        app.set_shortcut(Action::Meeting, Shortcut::parse("fn").ok());
        assert_eq!(shortcuts.get(Action::Meeting), Some(want));

        // Recording one by pressing it: the key listener delivers what was pressed.
        app.shortcuts_key(press(KeyCode::Enter));
        assert!(shortcuts.capturing());
        let f5 = Shortcut::parse("f5").unwrap();
        assert!(shortcuts.deliver_capture(Some(f5)));
        while let Ok(m) = rx.try_recv() {
            app.on_msg(m);
        }
        assert_eq!(shortcuts.get(Action::Meeting), Some(f5));
        assert!(app.capturing.is_none());

        // Off, and back to the default.
        app.shortcuts_key(press(KeyCode::Char('x')));
        assert_eq!(shortcuts.get(Action::Meeting), None);
        assert_eq!(Config::load(Some(&cfg_path)).unwrap().meeting.hotkey, "");
        app.shortcuts_key(press(KeyCode::Char('d')));
        assert_eq!(shortcuts.get(Action::Meeting), Shortcut::parse("ctrl+option+m").ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn you_tab_saves_name_spellings_and_a_heard_name() {
        let dir = std::env::temp_dir().join(format!("whisp-ui-you-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.toml");
        let mut cfg = Config::default();
        cfg.llm.provider = "none".into();
        let (mut app, _, _) = app_with(cfg, Some(cfg_path.clone()));
        let press = |c: KeyCode| KeyEvent::new(c, KeyModifiers::NONE);

        app.you_key(press(KeyCode::Enter)); // Name
        for c in "Kshitij".chars() {
            app.on_input_key(press(KeyCode::Char(c)));
        }
        app.on_input_key(press(KeyCode::Enter));
        assert_eq!(app.cfg.meeting.my_name, "Kshitij");
        assert_eq!(crate::config::live_or(&app.cfg).meeting.my_name, "Kshitij");

        app.you_sel = 1;
        app.you_key(press(KeyCode::Enter)); // Also heard as
        for c in "Shitij, क्षितिज".chars() {
            app.on_input_key(press(KeyCode::Char(c)));
        }
        app.on_input_key(press(KeyCode::Enter));

        // The name test heard something else: whisp asks, y adds it.
        app.on_msg(Msg::NameHeard(Ok("Kshitiz".into())));
        assert!(matches!(app.name_test, NameTest::Idle), "close spellings are already caught");
        app.on_msg(Msg::NameHeard(Ok("Chitty".into())));
        assert!(matches!(app.name_test, NameTest::Ask(_)));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        app.tab = 5;
        term.draw(|f| app.draw(f)).unwrap();
        assert!(screen(&term).contains("Chitty"));
        app.ask_key(press(KeyCode::Char('y')));
        let saved = Config::load(Some(&cfg_path)).unwrap();
        assert_eq!(saved.meeting.my_name, "Kshitij");
        assert_eq!(saved.meeting.name_heard_as, vec!["Shitij", "क्षितिज", "Chitty"]);

        // Toggles.
        app.you_sel = 3;
        app.you_key(press(KeyCode::Enter));
        assert!(!Config::load(Some(&cfg_path)).unwrap().meeting.alert_on_name);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn heard_names_lose_filler_and_punctuation() {
        assert_eq!(heard_name("Hi, I'm Kshitij."), "Kshitij");
        assert_eq!(heard_name(" क्षितिज। "), "क्षितिज");
        assert_eq!(heard_name("um"), "");
    }

    #[test]
    fn transcript_lines_are_recognised() {
        let l = transcript_line("[01:05] Speaker 2 (hi): ok", "Me").unwrap();
        assert_eq!(l.spans[1].content, "Speaker 2");
        assert!(transcript_line("[link] not: a line", "Me").is_none());
        assert_eq!(compact(1234), "1.2k");
        assert_eq!(short_model("global.anthropic.claude-haiku-5-5"), "claude-haiku-5-5");
    }

    #[test]
    fn dictionary_tab_adds_edits_and_removes() {
        let dir = std::env::temp_dir().join(format!("whisp-ui-dict-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.toml");
        std::fs::write(&cfg_path, "# mine\n[meeting]\nmy_name = \"K\"\n").unwrap();
        let mut cfg = Config::default();
        cfg.llm.provider = "none".into();
        let (mut app, _, _) = app_with(cfg, Some(cfg_path.clone()));
        app.tab = 6;
        let press = |c: KeyCode| KeyEvent::new(c, KeyModifiers::NONE);
        let type_in = |app: &mut App, text: &str| {
            for c in text.chars() {
                app.on_input_key(press(KeyCode::Char(c)));
            }
            app.on_input_key(press(KeyCode::Enter));
        };

        app.dictionary_key(press(KeyCode::Char('a')));
        type_in(&mut app, "Kubernetes, Bedrock, kubernetes");
        assert_eq!(app.cfg.dictation.words, vec!["Kubernetes", "Bedrock"], "duplicates are skipped");
        app.dictionary_key(press(KeyCode::Char('r')));
        type_in(&mut app, "cube control = kubectl");
        app.dictionary_key(press(KeyCode::Char('r')));
        type_in(&mut app, "not a replacement");
        assert_eq!(app.cfg.dictation.replacements.len(), 1, "a line without = is refused");

        let saved = Config::load(Some(&cfg_path)).unwrap();
        assert_eq!(saved.dictation.words, vec!["Kubernetes", "Bedrock"]);
        assert_eq!(saved.dictation.replacements["cube control"], "kubectl");
        assert_eq!(saved.meeting.my_name, "K", "the rest of the file is kept");
        assert!(std::fs::read_to_string(&cfg_path).unwrap().starts_with("# mine"));

        // Edit the replacement (third row), then remove the first word.
        app.dict_sel = 2;
        app.dictionary_key(press(KeyCode::Enter));
        assert_eq!(app.buffer, "cube control = kubectl");
        app.buffer.clear();
        type_in(&mut app, "cube cuddle -> kubectl");
        assert!(!app.cfg.dictation.replacements.contains_key("cube control"));
        assert_eq!(app.cfg.dictation.replacements["cube cuddle"], "kubectl");
        app.dict_sel = 0;
        app.dictionary_key(press(KeyCode::Char('x')));
        assert_eq!(app.cfg.dictation.words, vec!["Bedrock"]);
        assert_eq!(Config::load(Some(&cfg_path)).unwrap().dictation.words, vec!["Bedrock"]);

        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let text = screen(&term);
        if let Ok(dir) = std::env::var("WHISP_DUMP_UI") {
            std::fs::write(format!("{dir}/dictionary.txt"), &text).unwrap();
        }
        assert!(text.contains("Bedrock") && text.contains("cube cuddle") && text.contains("kubectl"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn errors_are_shortened() {
        assert_eq!(short_error("a\nb"), "a");
        assert_eq!(short_error(&"x".repeat(500)).len(), 160);
    }
}
