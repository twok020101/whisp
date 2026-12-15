//! Terminal UI: live status, a Bedrock model picker with speed tests, a notes browser and
//! usage statistics. Dictation and call recording keep running underneath.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, List, ListItem, ListState, Paragraph, Row, Table, TableState, Tabs, Wrap};
use ratatui::{DefaultTerminal, Frame};

use crate::config::Config;
use crate::llm::{ModelInfo, Provider, Role};
use crate::meeting::Session;
use crate::stats::{self, Summary};
use crate::status;
use crate::stt::Transcriber;
use crate::transcript;

const SAMPLE: &str = "um so I was thinking that we should uh move the launch to friday no wait thursday \
and also you know tell the team about the new pricing before the call";

const TABS: [&str; 4] = ["1 Home", "2 Models", "3 Notes", "4 Stats"];
const RANGES: [(&str, Option<i64>); 4] = [("today", Some(1)), ("7 days", Some(7)), ("30 days", Some(30)), ("all time", None)];

enum Msg {
    Models(Result<Vec<ModelInfo>, String>),
    Tested(String, Result<(String, u32), String>),
    Regenerated(PathBuf, Result<(), String>),
    MeetingSaved(Result<PathBuf, String>),
}

#[derive(PartialEq)]
enum Input {
    None,
    ModelFilter,
    CustomModel,
    NoteFilter,
}

struct App {
    cfg: Arc<Config>,
    cfg_path: Option<PathBuf>,
    llm: Arc<dyn Provider>,
    stt: Arc<Transcriber>,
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
    // stats
    range: usize,
    summary: Summary,
    summary_at: Instant,
    // manual meeting
    session: Option<Session>,
}

pub fn run(
    cfg: Arc<Config>,
    cfg_path: Option<PathBuf>,
    stt: Arc<Transcriber>,
    llm: Arc<dyn Provider>,
    quit: Arc<AtomicBool>,
) -> Result<()> {
    let (tx, rx) = channel();
    let mut app = App::new(cfg, cfg_path, stt, llm, tx);
    app.load_models();
    app.reload_notes();
    let mut terminal = ratatui::init();
    let result = app.event_loop(&mut terminal, &rx, &quit);
    ratatui::restore();
    if let Some(s) = app.session.take() {
        println!("saving the meeting you were recording…");
        let _ = s.stop();
    }
    result
}

impl App {
    fn new(cfg: Arc<Config>, cfg_path: Option<PathBuf>, stt: Arc<Transcriber>, llm: Arc<dyn Provider>, tx: Sender<Msg>) -> Self {
        Self {
            cfg,
            cfg_path,
            llm,
            stt,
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
            range: 1,
            summary: Summary::default(),
            summary_at: Instant::now() - Duration::from_secs(60),
            session: None,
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
            self.load_preview();
            terminal.draw(|f| self.draw(f))?;
            if event::poll(Duration::from_millis(250))? {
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
            }
        }
    }

    // ---------- keys ----------

    /// Returns false to quit.
    fn on_key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) -> Result<bool> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Ok(false);
        }
        if self.input != Input::None {
            self.on_input_key(key);
            return Ok(true);
        }
        match key.code {
            KeyCode::Char('q') => return Ok(false),
            KeyCode::Char(c @ '1'..='4') => self.tab = c as usize - '1' as usize,
            KeyCode::Tab => self.tab = (self.tab + 1) % TABS.len(),
            KeyCode::BackTab => self.tab = (self.tab + TABS.len() - 1) % TABS.len(),
            _ => match self.tab {
                0 => self.home_key(key),
                1 => self.models_key(key),
                2 => self.notes_key(key, terminal)?,
                _ => self.stats_key(key),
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
                if self.input == Input::CustomModel && !self.buffer.trim().is_empty() {
                    let id = self.buffer.trim().to_owned();
                    self.models.retain(|m| m.id != id);
                    self.models.insert(0, ModelInfo { name: "typed in".into(), provider: String::new(), kind: "custom", id });
                    self.model_filter.clear();
                    self.models_state.select(Some(0));
                    self.notify("added: press c (cleanup), n (notes) or t (speed test)");
                }
                self.input = Input::None;
                self.buffer.clear();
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
        if let Some(s) = self.session.take() {
            self.notify("finishing the meeting: writing notes…");
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Msg::MeetingSaved(s.stop().map_err(|e| format!("{e:#}"))));
            });
            return;
        }
        if status::snapshot().meeting.is_some() {
            self.notify("a call is already being recorded");
            return;
        }
        let objects = crate::platform::call_state(&self.cfg.meeting.apps).map(|s| s.process_objects).unwrap_or_default();
        let title = format!("Meeting {}", chrono::Local::now().format("%H:%M"));
        match Session::start(self.cfg.clone(), self.stt.clone(), self.llm.clone(), title, objects) {
            Ok(s) => {
                self.session = Some(s);
                self.notify("recording: press m again to stop");
            }
            Err(e) => self.notify(format!("could not start: {e:#}")),
        }
    }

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
        notes.sort_by(|a, b| b.0.cmp(&a.0));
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
        let since = RANGES[self.range].1.map(|d| if d == 1 { today_start() } else { stats::since_days(d) });
        self.summary = stats::summarize(&stats::load(), since, &self.cfg.prices);
        self.summary_at = Instant::now();
    }

    // ---------- drawing ----------

    fn draw(&mut self, f: &mut Frame) {
        let [top, body, bottom] = Layout::vertical([Constraint::Length(1), Constraint::Min(5), Constraint::Length(1)]).areas(f.area());
        let st = status::snapshot();
        let rec = if st.dictating {
            Span::styled(" ● dictating ", Style::new().fg(Color::Black).bg(Color::Red))
        } else if let Some((t, at)) = &st.meeting {
            Span::styled(format!(" ● {t} since {at} "), Style::new().fg(Color::Black).bg(Color::Red))
        } else {
            Span::styled(" idle ", Style::new().fg(Color::DarkGray))
        };
        let [tabs_area, rec_area] = Layout::horizontal([Constraint::Min(30), Constraint::Length(40)]).areas(top);
        f.render_widget(
            Tabs::new(TABS).select(self.tab).highlight_style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)).divider(" "),
            tabs_area,
        );
        f.render_widget(Paragraph::new(Line::from(rec).right_aligned()), rec_area);
        match self.tab {
            0 => self.draw_home(f, body, &st),
            1 => self.draw_models(f, body),
            2 => self.draw_notes(f, body),
            _ => self.draw_stats(f, body),
        }
        let help = match (&self.input, self.tab) {
            (Input::ModelFilter | Input::NoteFilter, _) => format!("filter: {}▏  Enter keep · Esc clear", self.active_text_ref()),
            (Input::CustomModel, _) => format!("model ID: {}▏  Enter add · Esc cancel", self.buffer),
            (_, 0) => "m start/stop a meeting · 1-4 tabs · q quit".into(),
            (_, 1) => "↑↓ move · / filter · c use for cleanup · n use for notes · t speed test · i type an ID · r reload".into(),
            (_, 2) => "↑↓ note · space/K scroll · r rewrite notes · o open · e edit · f Finder · / filter · R reload".into(),
            _ => "←→ period · costs are estimates from token counts".into(),
        };
        let line = match &self.notice {
            Some((n, at)) if at.elapsed() < Duration::from_secs(6) => Line::from(n.clone().yellow()),
            _ => Line::from(help.dark_gray()),
        };
        f.render_widget(Paragraph::new(line), bottom);
    }

    fn active_text_ref(&self) -> &str {
        match self.input {
            Input::ModelFilter => &self.model_filter,
            Input::NoteFilter => &self.note_filter,
            _ => &self.buffer,
        }
    }

    fn draw_home(&self, f: &mut Frame, area: Rect, st: &status::Status) {
        let [info, log] = Layout::vertical([Constraint::Length(11), Constraint::Min(3)]).areas(area);
        let s = &self.summary;
        let mut lines = vec![
            kv("Dictation", format!("hold {} · tap for hands-free · {}", self.cfg.dictation.hotkey.replace('_', " "), if self.cfg.dictation.cleanup { "cleanup on" } else { "cleanup off" })),
            kv("Cleanup model", self.llm.model(Role::Cleanup)),
            kv("Notes model", self.llm.model(Role::Notes)),
            kv("Meetings", if self.cfg.meeting.auto_record { "Teams calls recorded automatically" } else { "manual only (m)" }),
            kv(&format!("This {}", RANGES[self.range].0), format!("{} dictations · {} words · {} meetings · ${:.4}", s.dictations, s.dictated_words, s.meetings, s.cost_usd)),
        ];
        if let Some(l) = &st.last {
            lines.push(Line::default());
            lines.push(kv("Last dictation", format!("{} · speech {} ms · total {} ms", l.at, l.speech_ms, l.total_ms)));
            lines.push(Line::from(vec!["  heard  ".dark_gray(), Span::raw(l.raw.clone())]));
            lines.push(Line::from(vec!["  pasted ".dark_gray(), Span::raw(l.text.clone())]));
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::bordered().title(" whisp ")), info);
        let height = log.height.saturating_sub(2) as usize;
        let items: Vec<Line> = st.log.iter().rev().take(height).rev().map(|l| Line::raw(l.clone())).collect();
        f.render_widget(Paragraph::new(items).block(Block::bordered().title(" activity ")), log);
    }

    fn draw_models(&mut self, f: &mut Frame, area: Rect) {
        let cleanup = self.llm.model(Role::Cleanup);
        let notes = self.llm.model(Role::Notes);
        let [table_area, detail] = Layout::vertical([Constraint::Min(5), Constraint::Length(6)]).areas(area);
        let rows: Vec<Row> = self
            .visible_models()
            .into_iter()
            .map(|m| {
                let mut role = String::new();
                if m.id == cleanup {
                    role.push_str("cleanup ");
                }
                if m.id == notes {
                    role.push_str("notes");
                }
                let test = match self.tests.get(&m.id) {
                    Some(Ok((_, ms))) => format!("{ms} ms"),
                    Some(Err(e)) if e == "testing…" => e.clone(),
                    Some(Err(_)) => "failed".into(),
                    None => String::new(),
                };
                Row::new(vec![
                    Cell::from(role).style(Style::new().fg(Color::Green)),
                    Cell::from(m.id.clone()),
                    Cell::from(m.name.clone()),
                    Cell::from(m.kind),
                    Cell::from(test),
                ])
            })
            .collect();
        let title = if self.models_loading {
            " models (loading from Bedrock…) ".to_string()
        } else if let Some(e) = &self.models_error {
            format!(" models: listing failed ({e}); press i to type an ID ")
        } else {
            format!(" {} models{} ", self.visible_models().len(), if self.model_filter.is_empty() { String::new() } else { format!(" matching \"{}\"", self.model_filter) })
        };
        let table = Table::new(
            rows,
            [Constraint::Length(14), Constraint::Percentage(45), Constraint::Percentage(30), Constraint::Length(10), Constraint::Length(10)],
        )
        .header(Row::new(vec!["in use", "model ID", "name", "type", "speed test"]).style(Style::new().add_modifier(Modifier::BOLD)))
        .row_highlight_style(Style::new().bg(Color::DarkGray))
        .block(Block::bordered().title(title));
        f.render_stateful_widget(table, table_area, &mut self.models_state);

        let text = match self.selected_model().and_then(|id| self.tests.get(&id).cloned().map(|r| (id, r))) {
            Some((_, Ok((out, ms)))) => format!("cleanup in {ms} ms:\n{out}"),
            Some((_, Err(e))) => e,
            None => "t runs a cleanup on your last dictation (or a sample) and shows the time and the result.".into(),
        };
        f.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }).block(Block::bordered().title(" speed test ")), detail);
    }

    fn draw_notes(&mut self, f: &mut Frame, area: Rect) {
        let [list_area, preview_area] = Layout::horizontal([Constraint::Percentage(35), Constraint::Percentage(65)]).areas(area);
        let regenerating = self.regenerating.clone();
        let items: Vec<ListItem> = self
            .visible_notes()
            .iter()
            .map(|p| {
                let mut name = file_name(p);
                if regenerating.as_deref() == Some(p.as_path()) {
                    name.push_str("  (rewriting…)");
                }
                if name.contains(".live.") {
                    name = format!("● {name}");
                }
                ListItem::new(name)
            })
            .collect();
        let title = format!(" {} notes in {} ", items.len(), self.cfg.meeting.notes_dir.display());
        f.render_stateful_widget(
            List::new(items).highlight_style(Style::new().bg(Color::DarkGray)).block(Block::bordered().title(title)),
            list_area,
            &mut self.notes_state,
        );
        let body = if self.preview.is_empty() { "No notes yet. Record a call, or press m on Home.".to_string() } else { self.preview.clone() };
        f.render_widget(
            Paragraph::new(body).wrap(Wrap { trim: false }).scroll((self.scroll, 0)).block(Block::new().borders(Borders::ALL)),
            preview_area,
        );
    }

    fn draw_stats(&self, f: &mut Frame, area: Rect) {
        let s = &self.summary;
        let [top, models] = Layout::vertical([Constraint::Length(12), Constraint::Min(4)]).areas(area);
        let pct = |v: Option<f32>| v.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "–".into());
        let langs = if s.langs.is_empty() {
            "–".into()
        } else {
            let total: u32 = s.langs.values().sum();
            s.langs.iter().map(|(l, n)| format!("{l} {:.0}%", *n as f32 * 100.0 / total.max(1) as f32)).collect::<Vec<_>>().join(", ")
        };
        let lines = vec![
            kv("Dictations", format!("{} · {} words · {:.1} min spoken", s.dictations, s.dictated_words, s.dictated_audio_s / 60.0)),
            kv("Speech confidence", format!("{} (Whisper's own certainty; not checked against what you meant)", pct(s.mean_confidence))),
            kv("Words kept by cleanup", format!("{} (how much the model changed your words; 100% = untouched)", pct(s.mean_kept))),
            kv("Cleaned by Bedrock", format!("{} of dictations · speech-to-text {} ms on average", pct(s.cleaned_share), s.mean_stt_ms.map(|m| m.to_string()).unwrap_or_else(|| "–".into()))),
            Line::default(),
            kv("Meetings recorded", format!("{} · {} min · {} words · {} with AI notes", s.meetings, s.meeting_minutes, s.meeting_words, s.meetings_with_notes)),
            kv("Meeting languages", langs),
            Line::default(),
            kv("Bedrock cost", format!("${:.4} estimated{}", s.cost_usd, if s.unpriced_calls > 0 { format!(" ({} calls to models without a price: add them under [prices])", s.unpriced_calls) } else { String::new() })),
        ];
        let title = format!(" {} · ←→ to change ", RANGES[self.range].0);
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::bordered().title(title)), top);

        let rows: Vec<Row> = s
            .models
            .iter()
            .map(|(id, m)| {
                let avg = if m.calls > 0 { m.total_ms / u64::from(m.calls) } else { 0 };
                let cost = match m.cost_usd {
                    Some(c) => format!("${c:.4}{}", if m.price_from_config { "" } else { "*" }),
                    None => "no price".into(),
                };
                Row::new(vec![
                    id.clone(),
                    m.calls.to_string(),
                    m.failures.to_string(),
                    format!("{avg} ms"),
                    format!("{} / {}", m.input_tokens, m.output_tokens),
                    cost,
                ])
            })
            .collect();
        let table = Table::new(
            rows,
            [Constraint::Percentage(40), Constraint::Length(6), Constraint::Length(7), Constraint::Length(9), Constraint::Length(18), Constraint::Length(12)],
        )
        .header(Row::new(vec!["model", "calls", "failed", "avg", "tokens in / out", "cost"]).style(Style::new().add_modifier(Modifier::BOLD)))
        .block(Block::bordered().title(" models used (* = Anthropic list price; Bedrock may differ) "));
        f.render_widget(table, models);
    }
}

fn kv(k: &str, v: impl Into<String>) -> Line<'static> {
    Line::from(vec![Span::styled(format!("{k:<22}"), Style::new().fg(Color::Cyan)), Span::raw(v.into())])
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
        let rt: &'static tokio::runtime::Runtime = Box::leak(Box::new(tokio::runtime::Runtime::new().unwrap()));
        let mut cfg = Config::default();
        cfg.llm.provider = "none".into();
        cfg.meeting.notes_dir = std::env::temp_dir().join(format!("whisp-ui-{}", std::process::id()));
        std::fs::create_dir_all(&cfg.meeting.notes_dir).unwrap();
        let note = transcript::note_markdown("Standup", "2026-12-15 10:00", 5, Some("## Summary\n- ok"), "[00:00] Me: hi\n");
        std::fs::write(cfg.meeting.notes_dir.join("2026-12-15 1000 Standup.md"), note).unwrap();
        let llm: Arc<dyn Provider> = Arc::from(crate::llm::from_config(&cfg.llm, rt).unwrap());
        let stt = Arc::new(Transcriber::new("x".into(), "y".into(), 0));
        let (tx, _rx) = channel();
        let mut app = App::new(Arc::new(cfg.clone()), None, stt, llm, tx);
        app.models = vec![ModelInfo { id: "global.anthropic.claude-haiku-5-5".into(), name: "Haiku".into(), provider: "Anthropic".into(), kind: "profile" }];
        app.models_state.select(Some(0));
        app.tests.insert(app.models[0].id.clone(), Ok(("Cleaned.".into(), 420)));
        app.reload_notes();
        status::set_last_dictation("um hi", "Hi.", 300, 700);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        for tab in 0..4 {
            app.tab = tab;
            app.load_preview();
            term.draw(|f| app.draw(f)).unwrap();
            if let Ok(dir) = std::env::var("WHISP_DUMP_UI") {
                let buf = term.backend().buffer();
                let text: String = (0..buf.area.height)
                    .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n")
                    .collect();
                std::fs::write(format!("{dir}/tab{tab}.txt"), text).unwrap();
            }
        }
        let screen = format!("{:?}", term.backend().buffer());
        assert!(screen.contains("Bedrock cost"));
        app.tab = 2;
        term.draw(|f| app.draw(f)).unwrap();
        let screen = format!("{:?}", term.backend().buffer());
        assert!(screen.contains("Standup"));
        std::fs::remove_dir_all(&cfg.meeting.notes_dir).unwrap();
    }

    #[test]
    fn errors_are_shortened() {
        assert_eq!(short_error("a\nb"), "a");
        assert_eq!(short_error(&"x".repeat(500)).len(), 160);
    }
}
