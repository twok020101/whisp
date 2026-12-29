//! Drawing every screen, dialog and toast. Everything here reads the App; the only thing it
//! changes is where the mouse can click (`hits`) and the note preview's area.

use std::time::Duration;

use ratatui::layout::{Alignment, Constraint, Layout, Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Cell, Clear, Paragraph, Row as TableRow, Table, Wrap};
use ratatui::Frame;

use super::settings::{key_label, tilde, Act, Section};
use super::widgets::{self, big_number, big_width, centered, clock, compact, ellipsize, meter, tail};
use super::{note_parts, short_model, App, Hit, Input, NameTest, Overlay, Screen, Tone, NAME_TEST_SECONDS, RANGES, TYPING_WPM};
use crate::diarize::Diarizer;
use crate::llm::Role;
use crate::shortcut::Action;
use crate::status::{self, Phase, Status};
use crate::theme::{
    self, badge, bold, c, chip, dim, fg, heading, hint, keycap, label, panel, panel_hot, spinner, surface, C, ACCENT, ACCENT2,
    BAD, BG, DIM, FG, INK, LINE, MUTED, OK, PANEL, PINK, RAISED, SELECT, SKY, WARN,
};
use crate::transcript;

/// Width of the sidebar.
const SIDEBAR: u16 = 22;
/// Rows of speaker names above a note.
const SPEAKER_ROWS: usize = 3;

impl App {
    pub(super) fn draw(&mut self, f: &mut Frame) {
        self.hits.clear();
        let st = status::snapshot();
        let area = f.area();
        f.render_widget(surface(BG), area);
        if area.width < 44 || area.height < 14 {
            let msg = Paragraph::new(vec![
                Line::from(Span::styled("∿ whisp", bold(ACCENT))),
                Line::from(label("Make the window a little bigger.")),
            ])
            .alignment(Alignment::Center);
            f.render_widget(msg, centered(area, area.width, 2));
            return;
        }
        let [header, body, footer] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1), Constraint::Length(1)]).areas(area);
        self.draw_header(f, header, &st);
        let content = if area.width < 90 {
            let [tabs, rest] = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(body);
            self.draw_tabs(f, tabs);
            rest.inner(Margin { horizontal: 1, vertical: 0 })
        } else {
            let [side, rest] = Layout::horizontal([Constraint::Length(SIDEBAR), Constraint::Min(1)]).areas(body);
            self.draw_sidebar(f, side, &st);
            rest.inner(Margin { horizontal: 2, vertical: 1 })
        };
        match self.screen {
            Screen::Now => self.draw_now(f, content, &st),
            Screen::History => self.draw_history(f, content, &st),
            Screen::Notes => self.draw_notes(f, content),
            Screen::Agent => self.draw_agent(f, content),
            Screen::Insights => self.draw_insights(f, content),
            Screen::Settings => self.draw_settings(f, content),
        }
        self.draw_footer(f, footer, &st);

        // Dialogs. Only the topmost one takes clicks.
        let alert = self.unseen_alert();
        let dialog = self.naming.is_some()
            || !matches!(self.name_test, NameTest::Idle)
            || self.prompt_input()
            || self.overlay.is_some()
            || self.capturing.is_some()
            || alert.is_some();
        if dialog {
            widgets::scrim(f.buffer_mut(), area);
            self.hits.clear();
        }
        if self.naming.is_some() {
            self.draw_naming(f, area);
        }
        match &self.name_test {
            NameTest::Ask(heard) => {
                let heard = heard.clone();
                self.draw_ask(f, area, &heard);
            }
            NameTest::Listening(t) => {
                let left = NAME_TEST_SECONDS.saturating_sub(t.elapsed().as_secs());
                self.draw_listening_name(f, area, left);
            }
            NameTest::Idle => {}
        }
        if let Some(a) = self.capturing {
            self.draw_capture(f, area, a);
        }
        if self.prompt_input() {
            self.draw_prompt(f, area);
        }
        match self.overlay {
            Some(Overlay::Palette { .. }) => self.draw_palette(f, area),
            Some(Overlay::Help) => self.draw_help(f, area),
            Some(Overlay::ConfirmQuit) => self.draw_confirm_quit(f, area),
            None => {}
        }
        if let Some(a) = alert {
            draw_alert(f, area, &a);
        }
        self.draw_toasts(f, area);
    }

    /// Text typed in a dialog of its own (filters are typed in place, speaker names in theirs).
    fn prompt_input(&self) -> bool {
        !matches!(self.input, Input::None | Input::ModelFilter | Input::NoteFilter | Input::ActivityFilter | Input::SpeakerName)
    }

    // ---------- frame ----------

    fn draw_header(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        let mut left = vec![
            Span::styled(" ∿ whisp", bold(ACCENT)),
            Span::styled(format!(" {}", env!("CARGO_PKG_VERSION")), fg(DIM)),
            Span::styled("   ", fg(DIM)),
            Span::styled(self.screen.name(), bold(FG)),
        ];
        if self.screen == Screen::Settings {
            left.push(Span::styled("  ›  ", fg(DIM)));
            left.push(Span::styled(self.section.name(), fg(MUTED)));
        }
        let mut right: Vec<Span> = Vec::new();
        match &st.update {
            Some(status::Update::Available(v)) => right.push(chip(&format!("↑ {v} available"), SKY)),
            Some(status::Update::Installing(v)) => right.push(chip(&format!("{} updating to {v}", spinner(self.tick)), SKY)),
            Some(status::Update::Installed(v)) => right.push(chip(&format!("✓ {v} ready: restart whisp"), OK)),
            Some(status::Update::Failed(_)) => right.push(chip("update failed", BAD)),
            None => {}
        }
        let since = st.live.since.map(|t| t.elapsed().as_secs()).unwrap_or(0);
        let pill = match st.live.phase {
            Phase::Listening => {
                let dot = if (self.tick / 5) % 2 == 0 { "●" } else { "○" };
                let what = if st.live.hands_free { "Hands-free" } else { "Listening" };
                Some(badge(&format!("{dot} {what} {}", clock(since)), BAD))
            }
            Phase::Transcribing => Some(chip(&format!("{} Transcribing", spinner(self.tick)), WARN)),
            Phase::Cleaning => Some(chip(&format!("{} Tidying up", spinner(self.tick)), ACCENT)),
            Phase::Idle => None,
        };
        if let Some(p) = pill {
            if !right.is_empty() {
                right.push(Span::raw(" "));
            }
            right.push(p);
        }
        if st.meeting.is_some() {
            let secs = st.meeting_started.map(|t| t.elapsed().as_secs()).unwrap_or(0);
            if !right.is_empty() {
                right.push(Span::raw(" "));
            }
            right.push(badge(&format!("● REC {}", clock(secs)), BAD));
        }
        if right.is_empty() {
            right.push(Span::styled("○ ", fg(OK)));
            right.push(Span::styled("Ready", fg(MUTED)));
        }
        right.push(Span::raw(" "));
        let rw = Line::from(right.clone()).width() as u16;
        let [l, r] = Layout::horizontal([Constraint::Min(1), Constraint::Length(rw)]).areas(area);
        f.render_widget(Paragraph::new(Line::from(left)), l);
        f.render_widget(Paragraph::new(Line::from(right)).alignment(Alignment::Right), r);
    }

    fn draw_sidebar(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        f.render_widget(surface(PANEL), area);
        let roomy = area.height >= 24;
        let mut y = area.y + 1;
        for s in Screen::ALL {
            if y >= area.bottom() {
                break;
            }
            let row = Rect { x: area.x, y, width: area.width, height: 1 };
            let sel = s == self.screen;
            if sel {
                f.buffer_mut().set_style(row, Style::new().bg(c(SELECT)));
            }
            let count = match s {
                Screen::History if !st.history.is_empty() => st.history.len().to_string(),
                Screen::Notes if !self.notes.is_empty() => self.notes.len().to_string(),
                Screen::Agent if self.agent_on() => "on".to_owned(),
                _ => String::new(),
            };
            let line = Line::from(vec![
                Span::styled(if sel { "▌" } else { " " }, fg(ACCENT)),
                Span::raw(" "),
                Span::styled(s.icon(), if sel { bold(ACCENT) } else { fg(DIM) }),
                Span::raw("  "),
                Span::styled(s.name(), if sel { bold(FG) } else { fg(MUTED) }),
            ]);
            f.render_widget(Paragraph::new(line), row);
            if !count.is_empty() {
                let tag = Span::styled(format!(" {count} "), if sel { Style::new().fg(c(INK)).bg(c(ACCENT)) } else { Style::new().fg(c(MUTED)).bg(c(RAISED)) });
                f.render_widget(Paragraph::new(Line::from(vec![tag, Span::raw(" ")])).alignment(Alignment::Right), row);
            }
            self.hits.push((row, Hit::Screen(s)));
            y += if roomy { 2 } else { 1 };
        }
        let lines = self.side_status(st, area.width.saturating_sub(4));
        let h = lines.len() as u16;
        if area.bottom() > y + h + 1 {
            let r = Rect { x: area.x + 2, y: area.bottom() - h - 1, width: area.width.saturating_sub(3), height: h };
            f.render_widget(Paragraph::new(lines), r);
        }
    }

    /// The bottom of the sidebar: microphone, call, and how to dictate.
    fn side_status(&self, st: &Status, width: u16) -> Vec<Line<'static>> {
        let (mic_c, mic) = match st.live.phase {
            Phase::Idle => (DIM, "Not dictating".to_owned()),
            Phase::Listening => (BAD, "Listening".to_owned()),
            Phase::Transcribing => (WARN, "Transcribing".to_owned()),
            Phase::Cleaning => (ACCENT, "Tidying up".to_owned()),
        };
        let (call_c, call) = match &st.meeting {
            Some(_) => (BAD, format!("Recording {}", clock(st.meeting_started.map(|t| t.elapsed().as_secs()).unwrap_or(0)))),
            None if self.cfg.meeting.auto_record => (DIM, "Ready for calls".to_owned()),
            None => (DIM, "Calls: manual".to_owned()),
        };
        let row = |dot: C, text: String| {
            let active = dot != DIM;
            Line::from(vec![Span::styled("● ", fg(dot)), Span::styled(text, if active { fg(FG) } else { fg(MUTED) })])
        };
        let key = match self.shortcuts.get(Action::Dictation) {
            Some(s) => vec![keycap(&key_label(&s)), label(" to talk")],
            None => vec![Span::styled("no shortcut", fg(WARN))],
        };
        let agent = if self.agent_starting {
            row(WARN, "Agent starting".to_owned())
        } else if self.agent_on() && crate::agent::wake::listening() {
            let word = self.cfg.agent.wake_words.first().cloned().unwrap_or_else(|| "wisp".into());
            row(OK, format!("Agent on · say \"{word}\""))
        } else if self.agent_on() {
            row(OK, "Agent on".to_owned())
        } else {
            row(DIM, "Agent off".to_owned())
        };
        vec![
            Line::from(Span::styled("─".repeat(width as usize), fg(LINE))),
            row(mic_c, mic),
            row(call_c, call),
            agent,
            Line::from(key),
        ]
    }

    fn draw_tabs(&mut self, f: &mut Frame, area: Rect) {
        let mut x = area.x + 1;
        for s in Screen::ALL {
            let text = format!(" {} {} ", s.icon(), s.name());
            let w = text.chars().count() as u16;
            if x + w > area.right() {
                break;
            }
            let sel = s == self.screen;
            let style = if sel { Style::new().fg(c(INK)).bg(c(ACCENT)).add_modifier(Modifier::BOLD) } else { fg(MUTED) };
            f.buffer_mut().set_string(x, area.y, &text, style);
            let r = Rect { x, y: area.y, width: w, height: 1 };
            self.hits.push((r, Hit::Screen(s)));
            x += w + 1;
        }
    }

    fn draw_footer(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        f.render_widget(surface(PANEL), area);
        let mut left = vec![Span::raw(" ")];
        for (k, l) in self.footer_keys(st) {
            left.extend(hint(k, l));
        }
        let mut right: Vec<Span> = Vec::new();
        right.extend(hint("ctrl+k", "commands"));
        right.extend(hint("?", "help"));
        let rw = Line::from(right.clone()).width() as u16;
        let lw = Line::from(left.clone()).width() as u16;
        if lw + rw + 2 <= area.width {
            let [l, r] = Layout::horizontal([Constraint::Min(1), Constraint::Length(rw)]).areas(area);
            f.render_widget(Paragraph::new(Line::from(left)), l);
            f.render_widget(Paragraph::new(Line::from(right)), r);
        } else {
            f.render_widget(Paragraph::new(Line::from(left)), area);
        }
    }

    fn footer_keys(&self, st: &Status) -> Vec<(&'static str, &'static str)> {
        if self.capturing.is_some() {
            return vec![("Esc", "keep the old one"), ("e", "type it instead")];
        }
        match &self.input {
            Input::None => {}
            Input::ActivityFilter => return vec![("type", "to search"), ("↑↓", "pick"), ("Enter", "done"), ("Esc", "clear")],
            Input::ModelFilter | Input::NoteFilter => return vec![("type", "to filter"), ("↑↓", "pick"), ("Enter", "done"), ("Esc", "clear")],
            _ => return vec![("Enter", "save"), ("Esc", "cancel"), ("ctrl+u", "clear")],
        }
        if self.naming.is_some() {
            return vec![("↑↓", "speaker"), ("Enter", "name them"), ("Esc", "done")];
        }
        match self.overlay {
            Some(Overlay::Palette { .. }) => return vec![("↑↓", "move"), ("Enter", "run"), ("Esc", "close")],
            Some(_) => return vec![("any key", "close")],
            None => {}
        }
        match self.screen {
            Screen::Now => {
                let mut v = Vec::new();
                if self.setup.iter().any(|s| !s.done) {
                    v.push(("Enter", "next setup step"));
                }
                v.push(("m", if st.meeting.is_some() { "stop the meeting" } else { "record a meeting" }));
                if !st.history.is_empty() {
                    v.push(("c", "copy the last dictation"));
                }
                v
            }
            Screen::History => vec![("↑↓", "choose"), ("c", "copy"), ("C", "copy as heard"), ("a", "add a word")],
            Screen::Notes => vec![("↑↓", "note"), ("s", "name speakers"), ("t", "title"), ("space", "scroll"), ("r", "rewrite"), ("o", "open"), ("e", "edit"), ("/", "filter")],
            Screen::Agent => {
                let mut v = vec![("o", if self.agent_on() { "switch off" } else { "switch on" })];
                if self.agent_on() {
                    v.extend([("space", "talk"), ("Esc", "stop it")]);
                }
                v.extend([("/", "search"), ("↑↓", "request"), ("c", "copy")]);
                v
            }
            Screen::Insights => vec![("←→", "period")],
            Screen::Settings => {
                if self.section == Section::Models {
                    return vec![("Tab", "section"), ("c", "use for cleanup"), ("n", "for notes"), ("a", "agent"), ("h", "thinking"), ("t", "time it"), ("/", "filter"), ("i", "type an ID")];
                }
                let mut v = vec![("Tab", "section"), ("↑↓", "choose"), ("Enter", "change")];
                let rows = self.setting_rows();
                let sel = self.rows_sel[self.section.index()].min(rows.len().saturating_sub(1));
                match rows.get(sel).map(|r| &r.act) {
                    Some(Act::Shortcut(_)) => v.extend([("e", "type it"), ("x", "off"), ("d", "default")]),
                    Some(Act::Word(_)) | Some(Act::Replacement(_)) => v.push(("x", "remove")),
                    Some(Act::Voice(_)) | Some(Act::MyVoice) => v.push(("x", "forget")),
                    _ => {}
                }
                match self.section {
                    Section::Dictionary => v.extend([("a", "add words"), ("r", "add a replacement")]),
                    Section::You => v.push(("t", "test your name")),
                    _ => {}
                }
                v
            }
        }
    }

    // ---------- Now ----------

    fn draw_now(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        let hero_h = if area.height >= 34 { 12 } else if area.height >= 26 { 10 } else { 8 };
        let [hero, rest] = Layout::vertical([Constraint::Length(hero_h), Constraint::Min(0)]).spacing(1).areas(area);
        self.draw_hero(f, hero, st);
        if rest.height < 4 {
            return;
        }
        let [left, right] = Layout::horizontal([Constraint::Percentage(56), Constraint::Percentage(44)]).spacing(2).areas(rest);
        let setup_left = self.setup.iter().any(|s| !s.done);
        let top_h = if setup_left { self.setup.len() as u16 + 5 } else { 7 };
        let [top, bottom] = Layout::vertical([Constraint::Length(top_h), Constraint::Min(0)]).spacing(1).areas(left);
        if setup_left {
            self.draw_setup(f, top);
        } else {
            self.draw_today(f, top);
        }
        if bottom.height >= 3 {
            self.draw_recent(f, bottom, st);
        }
        self.draw_meetings_column(f, right, st);
    }

    fn draw_hero(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        let live = &st.live;
        let since = live.since.map(|t| t.elapsed()).unwrap_or_default();
        let block = match live.phase {
            Phase::Idle => panel("", ACCENT),
            Phase::Listening => {
                let what = if live.hands_free { "Hands-free" } else { "Listening" };
                panel_hot(&format!("● {what} · {}", clock(since.as_secs())), BAD)
            }
            Phase::Transcribing => panel_hot("Transcribing", WARN),
            Phase::Cleaning => panel_hot("Tidying up", ACCENT),
        };
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height < 2 {
            return;
        }
        match live.phase {
            Phase::Idle => self.hero_idle(f, inner, st),
            Phase::Listening => self.hero_listening(f, inner, st),
            Phase::Transcribing | Phase::Cleaning => self.hero_working(f, inner, st, since),
        }
    }

    fn hero_idle(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        let wave_h = if area.height >= 8 { 3 } else { 1 };
        let [text, wave] = Layout::vertical([Constraint::Min(1), Constraint::Length(wave_h)]).areas(area);
        let dictation = self.shortcuts.get(Action::Dictation);
        let mut lines = vec![Line::default()];
        let greeting = match chrono::Timelike::hour(&chrono::Local::now()) {
            5..=11 => "Good morning",
            12..=16 => "Good afternoon",
            _ => "Good evening",
        };
        let name = if self.cfg.meeting.my_name == "Me" { String::new() } else { format!(", {}", self.cfg.meeting.my_name) };
        lines.push(Line::from(vec![Span::styled(format!("{greeting}{name}."), bold(FG)), Span::styled("  Ready when you are.", fg(MUTED))]));
        lines.push(Line::default());
        match dictation {
            Some(s) => lines.push(Line::from(vec![
                label("Hold "),
                keycap(&key_label(&s)),
                label(" and speak, let go to paste."),
            ])),
            None => lines.push(Line::from(vec![
                Span::styled("No dictation shortcut yet. ", fg(WARN)),
                label("Set one in "),
                keycap("Settings › General"),
            ])),
        }
        let model = self.llm.model(Role::Cleanup);
        let cleanup = if self.cfg.dictation.cleanup && self.cfg.llm.provider != "none" && !model.is_empty() {
            format!("Tidied by {}", short_model(&model))
        } else {
            "Pasted as heard, no cleanup".to_owned()
        };
        if dictation.is_some() {
            let stop = self.cfg.dictation.auto_stop_seconds;
            lines.push(Line::from(if stop > 0.0 {
                vec![label("Or tap it and talk hands-free: whisp finishes after "), Span::styled(format!("{stop:.1} s").replace(".0 s", " s"), bold(FG)), label(" of quiet.")]
            } else {
                vec![label("Or tap it to talk hands-free, and tap again to finish.")]
            }));
        }
        lines.push(Line::default());
        let mut info = vec![dim(&format!("{cleanup} · {}", super::settings::lang_name(&self.cfg.dictation.language)))];
        if let Some(last) = st.history.front() {
            info.push(dim(&format!("  ·  last at {}", last.at)));
        }
        lines.push(Line::from(info));
        let p = Paragraph::new(lines);
        f.render_widget(p, text.inner(Margin { horizontal: 1, vertical: 0 }));
        widgets::breath(f.buffer_mut(), wave, self.tick, ACCENT);
    }

    fn hero_listening(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        let live = &st.live;
        let wave_h = area.height.saturating_sub(4).clamp(1, 5);
        let [wave, _, words, status_row] = Layout::vertical([
            Constraint::Length(wave_h),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let levels: Vec<f32> = live.levels.iter().copied().collect();
        widgets::waveform(f.buffer_mut(), wave, &levels);
        let text = if live.partial.trim().is_empty() {
            Line::from(dim("Speak naturally. Your words show here as whisp hears them."))
        } else {
            let max = (words.width as usize * words.height as usize).saturating_sub(4);
            Line::from(vec![
                Span::styled(format!("“{}", tail(live.partial.trim(), max)), fg(FG).add_modifier(Modifier::ITALIC)),
                Span::styled(if (self.tick / 4) % 2 == 0 { "▍" } else { " " }, fg(ACCENT)),
            ])
        };
        f.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }), words.inner(Margin { horizontal: 1, vertical: 0 }));
        let key = self.shortcuts.get(Action::Dictation).map(|s| key_label(&s)).unwrap_or_else(|| "the shortcut".into());
        let line = match live.auto_stop_in {
            Some(left) => {
                let mut v = vec![Span::styled(format!("◷ Finishing in {left:.1} s"), bold(WARN)), label("   keep talking to carry on  ")];
                v.extend(meter(12, (left / 2.0).clamp(0.0, 1.0), WARN));
                Line::from(v)
            }
            None if live.hands_free => Line::from(vec![label("Tap "), keycap(&key), label(" again to finish, or just stop talking")]),
            None => Line::from(vec![label("Let go of "), keycap(&key), label(" to paste")]),
        };
        f.render_widget(Paragraph::new(line), status_row.inner(Margin { horizontal: 1, vertical: 0 }));
    }

    fn hero_working(&mut self, f: &mut Frame, area: Rect, st: &Status, since: Duration) {
        let (color, what) = match st.live.phase {
            Phase::Cleaning => (ACCENT, format!("Tidying it up with {}", short_model(&self.llm.model(Role::Cleanup)))),
            _ => (WARN, crate::os::here("Turning your speech into text, on this Mac").into_owned()),
        };
        let mid = area.y + area.height.saturating_sub(3) / 2;
        let row = Rect { x: area.x + 1, y: mid, width: area.width.saturating_sub(2), height: 1 };
        let line = Line::from(vec![
            Span::styled(format!("{}  ", spinner(self.tick)), bold(color)),
            Span::styled(what, bold(FG)),
            Span::styled(format!("   {:.1} s", since.as_secs_f32()), fg(DIM)),
        ]);
        f.render_widget(Paragraph::new(line), row);
        if mid + 2 < area.bottom() {
            let bar = Rect { x: area.x + 1, y: mid + 2, width: area.width.saturating_sub(2), height: 1 };
            widgets::shimmer(f.buffer_mut(), bar, self.tick, color);
        }
        if !st.live.partial.trim().is_empty() && mid + 4 < area.bottom() {
            let r = Rect { x: area.x + 1, y: mid + 4, width: area.width.saturating_sub(2), height: area.bottom() - mid - 4 };
            let text = tail(st.live.partial.trim(), r.width as usize * r.height as usize);
            f.render_widget(Paragraph::new(Span::styled(text, fg(DIM).add_modifier(Modifier::ITALIC))).wrap(Wrap { trim: true }), r);
        }
    }

    fn draw_setup(&mut self, f: &mut Frame, area: Rect) {
        let done = self.setup.iter().filter(|s| s.done).count();
        let total = self.setup.len();
        let block = panel_hot(&format!("Get set up · {done} of {total}"), ACCENT);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height < 2 {
            return;
        }
        let bar = Line::from(meter(inner.width as usize, done as f32 / total.max(1) as f32, ACCENT));
        f.buffer_mut().set_line(inner.x, inner.y, &bar, inner.width);
        let next = self.setup.iter().position(|s| !s.done);
        let title_w = self.setup.iter().map(|s| s.title.chars().count()).max().unwrap_or(10) + 3;
        for (i, step) in self.setup.iter().enumerate() {
            let y = inner.y + 2 + i as u16;
            if y >= inner.bottom() {
                break;
            }
            let row = Rect { x: inner.x, y, width: inner.width, height: 1 };
            let is_next = next == Some(i);
            if is_next {
                f.buffer_mut().set_style(Rect { x: row.x.saturating_sub(1), width: row.width + 2, ..row }, Style::new().bg(c(SELECT)));
            }
            let (mark, title_style) = if step.done {
                (Span::styled("✓ ", bold(OK)), fg(DIM).add_modifier(Modifier::CROSSED_OUT))
            } else if is_next {
                (Span::styled("▸ ", bold(ACCENT)), bold(FG))
            } else {
                (Span::styled("○ ", fg(DIM)), fg(MUTED))
            };
            let room = (inner.width as usize).saturating_sub(2 + title_w);
            let detail = if room >= 8 { ellipsize(&step.detail, room) } else { String::new() };
            let spans = vec![
                mark,
                Span::styled(format!("{:<title_w$}", step.title), title_style),
                Span::styled(detail, if step.done { fg(DIM) } else { fg(MUTED) }),
            ];
            f.buffer_mut().set_line(row.x, row.y, &Line::from(spans), row.width);
            self.hits.push((row, Hit::Setup(i)));
        }
    }

    fn draw_today(&mut self, f: &mut Frame, area: Rect) {
        let s = &self.today;
        let saved = saved_minutes(s);
        let block = panel("Today", ACCENT);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let (saved_v, saved_unit) = time_value(saved);
        let tiles = [
            (compact(s.dictated_words), " words".to_owned(), ACCENT),
            (s.dictations.to_string(), if s.dictations == 1 { " dictation".to_owned() } else { " dictations".to_owned() }, ACCENT2),
            (saved_v, format!(" {saved_unit} saved"), OK),
        ];
        let cols = Layout::horizontal([Constraint::Ratio(1, 3); 3]).split(inner);
        for (i, (v, unit, color)) in tiles.into_iter().enumerate() {
            let r = cols[i];
            if r.height >= 4 {
                big_number(f.buffer_mut(), Rect { height: 3, ..r }, &v, "", c(color));
                let label_line = Line::from(Span::styled(unit.trim().to_owned(), fg(MUTED)));
                f.buffer_mut().set_line(r.x, r.y + 3, &label_line, r.width);
            } else {
                big_number(f.buffer_mut(), r, &v, &unit, c(color));
            }
        }
    }

    fn draw_recent(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        let n = st.history.len();
        let title = if n == 0 { "This session".to_owned() } else { format!("This session · {n}") };
        let block = panel(&title, MUTED);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if n == 0 {
            let key = self.shortcuts.get(Action::Dictation).map(|s| key_label(&s)).unwrap_or_else(|| "your shortcut".into());
            let lines = vec![
                Line::from(vec![label("Nothing yet. Hold "), keycap(&key), label(", speak, let go.")]),
                Line::from(dim("What you dictate shows here, kept in memory only.")),
            ];
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
            return;
        }
        for (i, d) in st.history.iter().enumerate().take(inner.height as usize) {
            let y = inner.y + i as u16;
            let time = d.at.get(..5).unwrap_or(&d.at).to_owned();
            let room = (inner.width as usize).saturating_sub(8);
            let line = Line::from(vec![Span::styled(format!("{time}  "), fg(DIM)), Span::styled(ellipsize(&one_line(&d.text), room), fg(FG))]);
            f.buffer_mut().set_line(inner.x, y, &line, inner.width);
            self.hits.push((Rect { x: inner.x, y, width: inner.width, height: 1 }, Hit::History(i)));
        }
    }

    fn draw_meetings_column(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        let alert = st.alerts.first().filter(|a| a.at.elapsed() < Duration::from_secs(3600)).cloned();
        let recording = st.meeting.is_some();
        let meet_h = if recording { area.height.saturating_sub(if alert.is_some() { 9 } else { 0 }).max(6) } else { 9 };
        let mut constraints = vec![Constraint::Length(meet_h.min(area.height))];
        if alert.is_some() {
            constraints.push(Constraint::Length(9));
        }
        if !recording {
            constraints.push(Constraint::Min(0));
        }
        let areas = Layout::vertical(constraints).spacing(1).split(area);
        self.draw_meeting(f, areas[0], st);
        let mut next = 1;
        if let Some(a) = &alert {
            if let Some(r) = areas.get(next) {
                let mut t = vec![Line::from(Span::styled(a.title.clone(), bold(WARN)))];
                t.extend(a.body.lines().map(catch_up_line));
                let age = a.at.elapsed().as_secs() / 60;
                let title = if age == 0 { "◆ Catch-up · just now".to_owned() } else { format!("◆ Catch-up · {age} min ago") };
                f.render_widget(Paragraph::new(t).wrap(Wrap { trim: true }).block(panel_hot(&title, WARN)), *r);
            }
            next += 1;
        }
        if !recording {
            if let Some(r) = areas.get(next).filter(|r| r.height >= 3) {
                let me = self.cfg.meeting.my_name.clone();
                let h = r.height.saturating_sub(2) as usize;
                let items: Vec<Line> = st.log.iter().rev().take(h).rev().map(|l| log_line(l, &me)).collect();
                let body = if items.is_empty() { vec![Line::from(dim("Quiet so far."))] } else { items };
                f.render_widget(Paragraph::new(body).block(panel("Activity", MUTED)), *r);
            }
        }
    }

    fn draw_meeting(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        let m = &self.cfg.meeting;
        if let Some((title, at)) = &st.meeting {
            let secs = st.meeting_started.map(|t| t.elapsed().as_secs()).unwrap_or(0);
            let block = panel_hot(&format!("● Recording · {}", ellipsize(title, 30)), BAD);
            let inner = block.inner(area);
            f.render_widget(block, area);
            let mut lines = vec![
                Line::from(vec![
                    Span::styled(clock(secs), bold(BAD)),
                    label(&format!("  since {at}  ·  ")),
                    keycap("m"),
                    label(" stops and writes the notes"),
                ]),
                if st.meeting_room {
                    Line::from(dim("Everyone here is recorded, and any call."))
                } else {
                    Line::from(vec![keycap("M"), label(" adds the people around the laptop")])
                },
                Line::default(),
            ];
            let me = m.my_name.clone();
            let said: Vec<Line> = st
                .log
                .iter()
                .filter_map(|l| {
                    let rest = l.split_once(' ').map(|(_, r)| r).unwrap_or(l);
                    transcript_line(rest, &me)
                })
                .collect();
            let now: Option<Line> = st.meeting_partial.as_ref().map(|p| {
                let (who, text) = p.split_once(": ").unwrap_or(("", p));
                Line::from(vec![
                    Span::styled("now   ", fg(DIM)),
                    Span::styled(who.to_owned(), Style::new().fg(theme::speaker(who, &me)).add_modifier(Modifier::BOLD)),
                    Span::styled(format!(" {text}"), fg(MUTED).add_modifier(Modifier::ITALIC)),
                ])
            });
            if said.is_empty() && now.is_none() {
                lines.push(Line::from(dim("The transcript appears here as people speak.")));
            } else {
                // Newest at the bottom: keep as many of the last lines as fit once wrapped, so
                // long lines never push the newest out of sight.
                let rows = |l: &Line| l.width().div_ceil((inner.width as usize).saturating_sub(6).max(10)).max(1);
                let mut room = (inner.height as usize).saturating_sub(lines.iter().map(rows).sum());
                let mut newest: Vec<Line> = Vec::new();
                for l in now.into_iter().chain(said.into_iter().rev()) {
                    let r = rows(&l);
                    if r > room {
                        break;
                    }
                    room -= r;
                    newest.push(l);
                }
                lines.extend(newest.into_iter().rev());
            }
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
            return;
        }
        let block = panel("Meetings", ACCENT2);
        let inner = block.inner(area);
        f.render_widget(block, area);
        let narrow = inner.width < 44;
        let kv = |k: &str, mut v: Vec<Span<'static>>| {
            let w = if narrow { 12 } else { 13 };
            let mut s = vec![Span::styled(format!("{k:<w$}"), fg(MUTED))];
            s.append(&mut v);
            Line::from(s)
        };
        let mut start = vec![keycap("m")];
        if let Some(s) = self.shortcuts.get(Action::Meeting) {
            start.push(label(if narrow { " or " } else { " here, or " }));
            start.push(keycap(&key_label(&s)));
            if !narrow {
                start.push(label(" anywhere"));
            }
        }
        let voices = if !m.speakers {
            vec![dim("off: remote people are \"Others\"")]
        } else if Diarizer::available(&self.cfg.models) {
            let n = self.voices.voices.len();
            vec![Span::styled("told apart", fg(FG)), dim(&format!(" · {n} known by name"))]
        } else {
            vec![Span::styled(if narrow { "need models" } else { "needs  whisp models pull" }, fg(WARN))]
        };
        let alerts = if m.my_name == "Me" {
            vec![Span::styled("set your name first", fg(WARN))]
        } else if m.alert_on_name {
            vec![label(if narrow { "on, for " } else { "when someone says " }), Span::styled(m.my_name.clone(), bold(OK))]
        } else {
            vec![dim("off")]
        };
        let lines = vec![
            kv(
                "Calls",
                if m.auto_record {
                    vec![Span::styled(if narrow { "automatic" } else { "recorded automatically" }, fg(FG))]
                } else {
                    vec![Span::styled(if narrow { "manual" } else { "you start them" }, fg(FG))]
                },
            ),
            kv("Record now", start),
            kv("In a room", vec![keycap("M"), label(if narrow { " everyone here" } else { " everyone here, and any call" })]),
            kv("Voices", voices),
            kv("Name alerts", alerts),
        ];
        f.render_widget(Paragraph::new(lines), inner);
    }

    // ---------- History ----------

    fn draw_history(&mut self, f: &mut Frame, area: Rect, st: &Status) {
        if st.history.is_empty() {
            let block = panel("History", ACCENT);
            let inner = block.inner(area);
            f.render_widget(block, area);
            let key = self.shortcuts.get(Action::Dictation).map(|s| key_label(&s)).unwrap_or_else(|| "your shortcut".into());
            let lines = vec![
                Line::from(Span::styled("Nothing dictated yet", bold(FG))),
                Line::default(),
                Line::from(vec![label("Hold "), keycap(&key), label(" in any app, speak, and let go.")]),
                Line::from(label("Each dictation shows up here so you can copy it again.")),
                Line::default(),
                Line::from(dim("Kept in memory only: it is gone when whisp quits.")),
            ];
            let r = centered(inner, 60.min(inner.width), lines.len() as u16);
            f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), r);
            return;
        }
        let len = st.history.len();
        self.history_sel = self.history_sel.min(len - 1);
        let list_w = (area.width * 2 / 5).clamp(30, 60);
        let [list, detail] = Layout::horizontal([Constraint::Length(list_w), Constraint::Min(20)]).spacing(2).areas(area);
        let block = panel(&format!("This session · {len}"), ACCENT);
        let inner = block.inner(list);
        f.render_widget(block, list);
        let h = inner.height as usize;
        let offset = self.history_sel.saturating_sub(h.saturating_sub(1));
        for (row, (i, d)) in st.history.iter().enumerate().skip(offset).take(h).enumerate() {
            let y = inner.y + row as u16;
            let sel = i == self.history_sel;
            let r = Rect { x: inner.x, y, width: inner.width, height: 1 };
            if sel {
                f.buffer_mut().set_style(Rect { x: r.x.saturating_sub(1), width: r.width + 2, ..r }, Style::new().bg(c(SELECT)));
            }
            let room = (inner.width as usize).saturating_sub(11);
            let line = Line::from(vec![
                Span::styled(if sel { "▌" } else { " " }, fg(ACCENT)),
                Span::styled(format!("{}  ", d.at.get(..5).unwrap_or(&d.at)), fg(DIM)),
                Span::styled(ellipsize(&one_line(&d.text), room), if sel { bold(FG) } else { fg(MUTED) }),
            ]);
            f.buffer_mut().set_line(r.x.saturating_sub(1), y, &line, r.width + 1);
            self.hits.push((r, Hit::History(i)));
        }
        let Some(d) = st.history.get(self.history_sel) else { return };
        let words = d.text.split_whitespace().count();
        let block = panel(&format!("{} · {words} words", d.at), ACCENT2);
        let inner = block.inner(detail);
        f.render_widget(block, detail);
        let mut lines = vec![Line::default(), Line::from(Span::styled(d.text.clone(), fg(FG))), Line::default()];
        if d.raw.trim() != d.text.trim() && !d.raw.trim().is_empty() {
            lines.push(heading("AS HEARD", DIM, inner.width.saturating_sub(1)));
            lines.push(Line::from(Span::styled(d.raw.clone(), fg(MUTED))));
            lines.push(Line::default());
        }
        lines.push(Line::from(vec![
            label("speech to text "),
            Span::styled(format!("{} ms", d.speech_ms), Style::new().fg(theme::speed(d.speech_ms)).add_modifier(Modifier::BOLD)),
            label("   ready in "),
            Span::styled(format!("{} ms", d.total_ms), Style::new().fg(theme::speed(d.total_ms)).add_modifier(Modifier::BOLD)),
        ]));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }

    // ---------- Notes ----------

    fn draw_notes(&mut self, f: &mut Frame, area: Rect) {
        let list_w = (area.width * 34 / 100).clamp(28, 46);
        let [list_area, preview_area] = Layout::horizontal([Constraint::Length(list_w), Constraint::Min(20)]).spacing(2).areas(area);
        let notes: Vec<std::path::PathBuf> = self.visible_notes().into_iter().cloned().collect();
        let title = if self.input == Input::NoteFilter || !self.note_filter.is_empty() {
            format!("Notes · /{}{}", self.note_filter, if self.input == Input::NoteFilter { "▏" } else { "" })
        } else {
            format!("Notes · {}", notes.len())
        };
        let block = panel(&title, ACCENT);
        let inner = block.inner(list_area);
        f.render_widget(block, list_area);
        if notes.is_empty() {
            let lines = if self.notes.is_empty() {
                vec![
                    Line::from(label("No notes yet.")),
                    Line::default(),
                    Line::from(label("Join a call, or press")),
                    Line::from(vec![keycap("m"), label(" to record one.")]),
                ]
            } else {
                vec![Line::from(label("No note matches.")), Line::from(vec![keycap("Esc"), label(" clears the filter")])]
            };
            f.render_widget(Paragraph::new(lines), inner);
        } else {
            let sel = self.notes_state.selected().unwrap_or(0).min(notes.len() - 1);
            let regenerating = self.regenerating.clone();
            // Rows: a heading per day, then that day's notes.
            let mut rows: Vec<(Option<usize>, Line)> = Vec::new();
            let mut last_day = String::new();
            for (i, p) in notes.iter().enumerate() {
                let (date, time, title, live) = note_parts(p);
                if date != last_day {
                    if !rows.is_empty() {
                        rows.push((None, Line::default()));
                    }
                    rows.push((None, Line::from(Span::styled(pretty_date(&date).to_uppercase(), bold(DIM)))));
                    last_day = date;
                }
                let is_sel = i == sel;
                let mut spans = vec![
                    Span::styled(if is_sel { "▌" } else { " " }, fg(ACCENT)),
                    Span::styled(format!("{time:<6}"), fg(DIM)),
                ];
                let room = (inner.width as usize).saturating_sub(10);
                spans.push(Span::styled(ellipsize(&title, room), if is_sel { bold(FG) } else { fg(MUTED) }));
                if live {
                    spans.push(Span::styled(" ●", fg(BAD)));
                }
                if regenerating.as_deref() == Some(p.as_path()) {
                    spans.push(Span::styled(format!(" {}", spinner(self.tick)), fg(WARN)));
                }
                rows.push((Some(i), Line::from(spans)));
            }
            let pos = rows.iter().position(|(i, _)| *i == Some(sel)).unwrap_or(0);
            let h = inner.height as usize;
            let offset = (pos + 1).saturating_sub(h);
            for (row, (i, line)) in rows.iter().enumerate().skip(offset).take(h) {
                let y = inner.y + (row - offset) as u16;
                let r = Rect { x: inner.x, y, width: inner.width, height: 1 };
                if *i == Some(sel) {
                    f.buffer_mut().set_style(Rect { x: r.x.saturating_sub(1), width: r.width + 2, ..r }, Style::new().bg(c(SELECT)));
                }
                let x = if i.is_some() { r.x.saturating_sub(1) } else { r.x };
                f.buffer_mut().set_line(x, y, line, r.width + 1);
                if let Some(i) = i {
                    self.hits.push((r, Hit::Note(*i)));
                }
            }
        }
        self.draw_preview(f, preview_area);
    }

    fn draw_preview(&mut self, f: &mut Frame, area: Rect) {
        self.preview_area = area;
        let Some(path) = self.preview_for.clone() else {
            let block = panel("", ACCENT2);
            let inner = block.inner(area);
            f.render_widget(block, area);
            let lines = vec![
                Line::from(Span::styled("Meeting notes live here", bold(FG))),
                Line::default(),
                Line::from(label("After each call whisp writes a summary, action items and")),
                Line::from(label("the full transcript, with every speaker named.")),
                Line::default(),
                Line::from(vec![dim("Saved as Markdown in "), Span::styled(tilde(&self.cfg.meeting.notes_dir), fg(SKY))]),
            ];
            let r = centered(inner, 64.min(inner.width), lines.len() as u16);
            f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), r);
            return;
        };
        let me = self.cfg.meeting.my_name.clone();
        let speakers = transcript::speakers_in(&self.preview);
        let unnamed = speakers.iter().filter(|s| crate::voices::wants_a_name(s)).count();
        let block = if unnamed > 0 { panel_hot("", WARN) } else { panel("", ACCENT2) };
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height < 4 {
            return;
        }
        let (date, time, title, live) = note_parts(&path);
        let mut head = vec![Line::from(vec![
            Span::styled(title, bold(FG)),
            Span::styled(format!("   {} · {time}", pretty_date(&date)), fg(DIM)),
            Span::styled(if live { "   ● recording" } else { "" }, fg(BAD)),
        ])];
        if !speakers.is_empty() {
            let mut chips: Vec<Line> = vec![Line::default()];
            let mut used = 0;
            for (i, s) in speakers.iter().enumerate() {
                let w = s.chars().count() + 5;
                if used > 0 && used + w > inner.width as usize {
                    // A big call's speakers take a few rows, not the whole page.
                    if chips.len() == SPEAKER_ROWS {
                        chips.push(Line::from(label(&format!("and {} more", speakers.len() - i))));
                        break;
                    }
                    chips.push(Line::default());
                    used = 0;
                }
                let row = chips.last_mut().expect("starts with a row");
                row.push_span(Span::styled("● ", Style::new().fg(theme::speaker(s, &me))));
                row.push_span(Span::styled(s.clone(), if crate::voices::wants_a_name(s) { fg(MUTED) } else { fg(FG) }));
                row.push_span(Span::raw("   "));
                used += w;
            }
            head.extend(chips);
        }
        if self.regenerating.as_deref() == Some(path.as_path()) {
            head.push(Line::from(vec![
                Span::styled(format!("{} ", spinner(self.tick)), fg(WARN)),
                label(&format!("Rewriting the summary with {}…", short_model(&self.llm.model(Role::Notes)))),
            ]));
        } else if unnamed > 0 {
            head.push(Line::from(vec![
                Span::styled(format!("{unnamed} voice{} without a name. ", if unnamed == 1 { "" } else { "s" }), bold(WARN)),
                label("Press "),
                keycap("s"),
                label(" to name it"),
            ]));
        }
        let head_h = head.len() as u16 + 1;
        let [head_area, body_area] = Layout::vertical([Constraint::Length(head_h), Constraint::Min(1)]).areas(inner);
        f.render_widget(Paragraph::new(head), head_area);
        let rule = Line::from(Span::styled("─".repeat(head_area.width as usize), fg(LINE)));
        f.buffer_mut().set_line(head_area.x, head_area.bottom() - 1, &rule, head_area.width);
        // The title is in the header already.
        let md: String = {
            let mut lines = self.preview.lines().peekable();
            if lines.peek().is_some_and(|l| l.starts_with("# ")) {
                lines.next();
            }
            lines.collect::<Vec<_>>().join("\n")
        };
        f.render_widget(
            Paragraph::new(render_markdown(md.trim_start(), &me)).wrap(Wrap { trim: false }).scroll((self.scroll, 0)),
            body_area,
        );
    }

    // ---------- Insights ----------

    fn draw_insights(&mut self, f: &mut Frame, area: Rect) {
        let s = self.summary.clone();
        let [chips, tiles, charts, bottom] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(6),
            Constraint::Length(if area.height >= 36 { 11 } else { 9 }),
            Constraint::Min(0),
        ])
        .spacing(1)
        .areas(area);
        // The period.
        let mut x = chips.x;
        for (i, (name, _)) in RANGES.iter().enumerate() {
            let text = format!(" {name} ");
            let w = text.chars().count() as u16;
            let style = if i == self.range {
                Style::new().fg(c(INK)).bg(c(ACCENT)).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(c(MUTED)).bg(c(RAISED))
            };
            if x + w > chips.right() {
                break;
            }
            f.buffer_mut().set_string(x, chips.y, &text, style);
            self.hits.push((Rect { x, y: chips.y, width: w, height: 1 }, Hit::Range(i)));
            x += w + 1;
        }
        if x + 16 < chips.right() {
            f.buffer_mut().set_string(chips.right() - 14, chips.y, "←→ to change", fg(DIM));
        }

        // The big numbers.
        let saved = saved_minutes(&s);
        let (saved_v, saved_unit) = time_value(saved);
        let meeting = s.meeting_minutes as f64;
        let (meet_v, meet_unit) = time_value(meeting);
        let tiles_data = [
            ("Words dictated", compact(s.dictated_words), String::new(), ACCENT, format!("{} dictations", s.dictations)),
            ("Time saved", saved_v, format!(" {saved_unit}"), OK, format!("vs typing at {TYPING_WPM:.0} wpm")),
            ("In meetings", meet_v, format!(" {meet_unit}"), ACCENT2, format!("{} calls, {} with notes", s.meetings, s.meetings_with_notes)),
            ("Model cost", format!("${:.2}", s.cost_usd), String::new(), WARN, "estimated".to_owned()),
        ];
        let cols = Layout::horizontal([Constraint::Ratio(1, 4); 4]).spacing(1).split(tiles);
        for (i, (name, v, unit, color, sub)) in tiles_data.into_iter().enumerate() {
            let block = panel("", color);
            let inner = block.inner(cols[i]);
            f.render_widget(block, cols[i]);
            if inner.height < 4 {
                continue;
            }
            f.buffer_mut().set_line(inner.x, inner.y, &Line::from(Span::styled(name, fg(MUTED))), inner.width);
            let num = Rect { y: inner.y + 1, height: 3, ..inner };
            if big_width(&v, &unit) <= inner.width {
                big_number(f.buffer_mut(), num, &v, &unit, c(color));
            } else {
                f.buffer_mut().set_line(num.x, num.y + 1, &Line::from(Span::styled(format!("{v}{unit}"), bold(color))), num.width);
            }
            let _ = sub;
        }
        // Subtitles under the tiles would crowd them; they go in the chart titles instead.

        // Fourteen days.
        let [words_area, mins_area] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).spacing(2).areas(charts);
        let labels: Vec<String> = self.daily.iter().map(|d| d.0.format("%d").to_string()).collect();
        let words: Vec<u64> = self.daily.iter().map(|d| d.1).collect();
        let mins: Vec<u64> = self.daily.iter().map(|d| d.2).collect();
        for (r, title, values, a, b, unit) in [
            (words_area, "Words a day", &words, ACCENT, PINK, "words"),
            (mins_area, "Meeting minutes a day", &mins, ACCENT2, SKY, "min"),
        ] {
            let max = values.iter().copied().max().unwrap_or(0);
            let t = if max > 0 { format!("{title} · best {} {unit}", compact(max)) } else { format!("{title} · 14 days") };
            let block = panel(&t, a);
            let inner = block.inner(r);
            f.render_widget(block, r);
            if max == 0 {
                f.render_widget(Paragraph::new(dim("Nothing in the last two weeks yet.")), inner);
            } else {
                widgets::bars(f.buffer_mut(), inner, values, &labels, a, b);
            }
        }

        if bottom.height < 5 {
            return;
        }
        let [quality, models] = Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).spacing(2).areas(bottom);
        let block = panel("Quality", OK);
        let inner = block.inner(quality);
        f.render_widget(block, quality);
        let w = inner.width as usize;
        let mut lines = Vec::new();
        for (name, v, color) in [
            ("How sure Whisper was", s.mean_confidence, ACCENT),
            ("Words kept by cleanup", s.mean_kept, ACCENT2),
            ("Dictations tidied", s.cleaned_share, OK),
        ] {
            let pct = v.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "–".into());
            let pad = w.saturating_sub(name.chars().count() + pct.chars().count());
            lines.push(Line::from(vec![label(name), Span::raw(" ".repeat(pad)), Span::styled(pct, bold(color))]));
            lines.push(Line::from(meter(w, v.unwrap_or(0.0), color)));
        }
        let stt = s.mean_stt_ms.map(|m| format!("{m} ms")).unwrap_or_else(|| "–".into());
        lines.push(Line::from(vec![label("Speech to text, on average  "), Span::styled(stt, bold(FG))]));
        if !s.langs.is_empty() {
            let total: u32 = s.langs.values().sum();
            let langs = s.langs.iter().map(|(l, n)| format!("{l} {:.0}%", *n as f32 * 100.0 / total.max(1) as f32)).collect::<Vec<_>>().join("  ");
            lines.push(Line::from(vec![label("Meeting languages  "), Span::styled(langs, fg(FG))]));
        }
        f.render_widget(Paragraph::new(lines), inner);

        let rows: Vec<TableRow> = s
            .models
            .iter()
            .map(|(id, m)| {
                let avg = if m.calls > 0 { (m.total_ms / u64::from(m.calls)) as u32 } else { 0 };
                let cost = match m.cost_usd {
                    Some(v) => Span::styled(format!("${v:.3}{}", if m.price_from_config { "" } else { "*" }), fg(OK)),
                    None => Span::styled("no price", fg(WARN)),
                };
                TableRow::new(vec![
                    Cell::from(Span::styled(short_model(id), fg(FG))),
                    Cell::from(Span::styled(m.calls.to_string(), fg(MUTED))),
                    Cell::from(Span::styled(m.failures.to_string(), fg(if m.failures > 0 { BAD } else { DIM }))),
                    Cell::from(Span::styled(format!("{avg} ms"), Style::new().fg(theme::speed(avg)))),
                    Cell::from(Span::styled(format!("{} / {}", compact(m.input_tokens), compact(m.output_tokens)), fg(MUTED))),
                    Cell::from(cost),
                ])
            })
            .collect();
        let title = if s.unpriced_calls > 0 { "Models · add prices under [prices]" } else { "Models · * list price" };
        let block = panel(title, ACCENT2);
        if rows.is_empty() {
            let inner = block.inner(models);
            f.render_widget(block, models);
            f.render_widget(Paragraph::new(dim("No model calls in this period.")), inner);
        } else {
            let table = Table::new(
                rows,
                [Constraint::Min(14), Constraint::Length(6), Constraint::Length(7), Constraint::Length(9), Constraint::Length(13), Constraint::Length(9)],
            )
            .header(TableRow::new(vec!["model", "calls", "failed", "average", "tokens in/out", "cost"]).style(fg(DIM)))
            .block(block);
            f.render_widget(table, models);
        }
    }

    // ---------- Settings ----------

    fn draw_settings(&mut self, f: &mut Frame, area: Rect) {
        let [tabs, body] = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).spacing(1).areas(area);
        let mut x = tabs.x;
        let under = Line::from(Span::styled("─".repeat(tabs.width as usize), fg(LINE)));
        f.buffer_mut().set_line(tabs.x, tabs.y + 1, &under, tabs.width);
        for s in Section::ALL {
            let text = format!(" {} ", s.name());
            let w = text.chars().count() as u16;
            if x + w > tabs.right() {
                break;
            }
            let sel = s == self.section;
            f.buffer_mut().set_string(x, tabs.y, &text, if sel { bold(FG) } else { fg(MUTED) });
            if sel {
                f.buffer_mut().set_string(x, tabs.y + 1, "━".repeat(w as usize), fg(ACCENT));
            }
            self.hits.push((Rect { x, y: tabs.y, width: w, height: 2 }, Hit::Section(s)));
            x += w + 2;
        }
        if self.section == Section::Models {
            self.draw_models(f, body);
        } else {
            self.draw_rows(f, body);
        }
    }

    fn draw_rows(&mut self, f: &mut Frame, area: Rect) {
        let rows = self.setting_rows();
        let idx = self.section.index();
        let sel = self.rows_sel[idx].min(rows.len().saturating_sub(1));
        let help = rows.get(sel).map(|r| r.help.clone()).unwrap_or_default();
        let help_h = if area.height >= 18 { 5 } else { 0 };
        let [top, list, help_area] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1), Constraint::Length(help_h)]).spacing(1).areas(area);
        f.render_widget(Paragraph::new(Span::styled(self.section.blurb(), fg(MUTED))), top);
        // Lines: group headings and rows.
        let label_w = rows.iter().map(|r| r.label.chars().count()).max().unwrap_or(12).clamp(12, 26) + 4;
        let mut lines: Vec<(Option<usize>, Line)> = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            if let Some(g) = r.group {
                if !lines.is_empty() {
                    lines.push((None, Line::default()));
                }
                lines.push((None, heading(&g.to_uppercase(), DIM, list.width.saturating_sub(2))));
            }
            let is_sel = i == sel;
            let mut spans = vec![
                Span::styled(if is_sel { " ▌ " } else { "   " }, fg(ACCENT)),
                Span::styled(
                    format!("{:<label_w$}", ellipsize(&r.label, label_w - 2)),
                    if is_sel { bold(FG) } else if r.label.starts_with('+') { fg(ACCENT) } else { fg(FG) },
                ),
            ];
            spans.extend(r.value.iter().cloned());
            lines.push((Some(i), Line::from(spans)));
        }
        let pos = lines.iter().position(|(i, _)| *i == Some(sel)).unwrap_or(0);
        let h = list.height as usize;
        let offset = (pos + 1).saturating_sub(h);
        let offset = if offset > 0 && lines.get(offset.saturating_sub(1)).is_some_and(|(i, _)| i.is_none()) { offset - 1 } else { offset };
        for (n, (i, line)) in lines.iter().enumerate().skip(offset).take(h) {
            let y = list.y + (n - offset) as u16;
            let r = Rect { x: list.x, y, width: list.width, height: 1 };
            if *i == Some(sel) {
                f.buffer_mut().set_style(r, Style::new().bg(c(SELECT)));
            }
            let x = if i.is_some() { r.x } else { r.x + 1 };
            f.buffer_mut().set_line(x, y, line, r.width);
            if let Some(i) = i {
                self.hits.push((r, Hit::SettingRow(*i)));
            }
        }
        if help_h > 0 {
            let block = panel("", MUTED);
            let inner = block.inner(help_area);
            f.render_widget(block, help_area);
            f.render_widget(Paragraph::new(Span::styled(help, fg(MUTED))).wrap(Wrap { trim: true }), inner);
        }
    }

    fn draw_models(&mut self, f: &mut Frame, area: Rect) {
        let cleanup = self.llm.model(Role::Cleanup);
        let notes = self.llm.model(Role::Notes);
        let agent = self.agent_model();
        let think = self.cfg.agent.think;
        let [head, table_area, detail] =
            Layout::vertical([Constraint::Length(2), Constraint::Min(5), Constraint::Length(6)]).spacing(1).areas(area);
        let [top, agent_line] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(head);
        let none = |m: &str| if m.is_empty() || m == "none" { "not set".to_owned() } else { short_model(m) };
        f.render_widget(
            Paragraph::new(Line::from(vec![
                label("Cleanup  "),
                chip(&none(&cleanup), OK),
                label("     Notes  "),
                chip(&none(&notes), ACCENT),
                dim("     select a model, then c or n"),
            ])),
            top,
        );
        f.render_widget(
            Paragraph::new(Line::from(vec![
                label("Agent    "),
                chip(&none(&agent), ACCENT2),
                label("     Thinking  "),
                if think { chip("on", WARN) } else { chip("off", OK) },
                dim(if think { "  slower, more careful" } else { "  faster" }),
                dim("     a · h"),
            ])),
            agent_line,
        );
        let list = self.visible_models();
        let rows: Vec<TableRow> = list
            .iter()
            .map(|m| {
                let mut role = Vec::new();
                if m.id == cleanup {
                    role.push(badge("CLEANUP", OK));
                    role.push(Span::raw(" "));
                }
                if m.id == notes {
                    role.push(badge("NOTES", ACCENT));
                    role.push(Span::raw(" "));
                }
                if m.id == agent {
                    role.push(badge("AGENT", ACCENT2));
                }
                let test = match self.tests.get(&m.id) {
                    Some(Ok((_, ms))) => Span::styled(format!("{ms} ms"), Style::new().fg(theme::speed(*ms)).add_modifier(Modifier::BOLD)),
                    Some(Err(e)) if e == "testing…" => Span::styled(format!("{} timing", spinner(self.tick)), fg(WARN)),
                    Some(Err(_)) => Span::styled("failed", fg(BAD)),
                    None => Span::raw(""),
                };
                let (kind, kc) = App::model_kind(m);
                TableRow::new(vec![
                    Cell::from(Line::from(role)),
                    Cell::from(Span::styled(m.id.clone(), fg(FG))),
                    Cell::from(Span::styled(m.name.clone(), fg(MUTED))),
                    Cell::from(Span::styled(kind, fg(kc))),
                    Cell::from(test),
                ])
            })
            .collect();
        let count = list.len();
        let role_w = list.iter().map(|m| u16::from(m.id == cleanup) * 10 + u16::from(m.id == notes) * 8 + u16::from(m.id == agent) * 8).max().unwrap_or(0).max(7);
        drop(list);
        let title = if self.models_loading {
            format!("{} Listing models…", spinner(self.tick))
        } else if let Some(e) = &self.models_error {
            format!("Could not list models ({}) · press i to type an ID", ellipsize(e, 50))
        } else if self.input == Input::ModelFilter || !self.model_filter.is_empty() {
            format!("Models · /{}{}", self.model_filter, if self.input == Input::ModelFilter { "▏" } else { "" })
        } else {
            format!("Models · {count}")
        };
        let block = if self.models_error.is_some() { panel_hot(&title, WARN) } else { panel(&title, ACCENT) };
        let inner = block.inner(table_area);
        let table = Table::new(
            rows,
            [Constraint::Length(role_w), Constraint::Fill(3), Constraint::Fill(2), Constraint::Length(10), Constraint::Length(9)],
        )
        .header(TableRow::new(vec!["in use", "model ID", "name", "type", "speed"]).style(fg(DIM)))
        .row_highlight_style(Style::new().bg(c(SELECT)).add_modifier(Modifier::BOLD))
        .highlight_symbol("▌")
        .block(block);
        f.render_stateful_widget(table, table_area, &mut self.models_state);
        let offset = self.models_state.offset();
        for i in offset..count {
            let y = inner.y + 1 + (i - offset) as u16;
            if y >= inner.bottom() {
                break;
            }
            self.hits.push((Rect { x: inner.x, y, width: inner.width, height: 1 }, Hit::SettingRow(i)));
        }
        let text: Text = match self.selected_model().and_then(|id| self.tests.get(&id).cloned()) {
            Some(Ok((out, ms))) => Text::from(vec![
                Line::from(vec![
                    label("Cleaned in "),
                    Span::styled(format!("{ms} ms"), Style::new().fg(theme::speed(ms)).add_modifier(Modifier::BOLD)),
                    label(":"),
                ]),
                Line::from(Span::styled(out, fg(FG))),
            ]),
            Some(Err(e)) if e == "testing…" => Text::from(Span::styled(format!("{} Timing a cleanup…", spinner(self.tick)), fg(WARN))),
            Some(Err(e)) => Text::from(Span::styled(e, fg(BAD))),
            None => Text::from(vec![
                Line::from(vec![keycap("t"), label(" times a cleanup of your last dictation (or a sample) with the selected model,")]),
                Line::from(label("so you can pick the fastest one your account allows.")),
            ]),
        };
        f.render_widget(Paragraph::new(text).wrap(Wrap { trim: true }).block(panel("Speed test", ACCENT2)), detail);
    }

    // ---------- dialogs ----------

    /// A centred dialog box; returns the area inside it.
    fn dialog(f: &mut Frame, area: Rect, w: u16, h: u16, title: &str, color: C) -> Rect {
        let r = centered(area, w.min(area.width.saturating_sub(4)), h.min(area.height.saturating_sub(2)));
        f.render_widget(Clear, r);
        let block = panel_hot(title, color).style(Style::new().bg(c(RAISED)));
        let inner = block.inner(r);
        f.render_widget(block, r);
        inner
    }

    fn draw_prompt(&mut self, f: &mut Frame, area: Rect) {
        let (title, explain): (String, &str) = match &self.input {
            Input::Shortcut(a) => (format!("{} shortcut", a.label()), if cfg!(target_os = "macos") {
                "Type it like  ctrl+option+m,  f5  or  right_option.  off  turns it off."
            } else {
                "Type it like  ctrl+alt+m,  f5  or  right_control.  off  turns it off."
            }),
            Input::NoteTitle(_) => ("Meeting title".into(), "The note's file is renamed with it."),
            Input::MyName => ("Your name".into(), "How you appear in transcripts. Name alerts listen for it in calls."),
            Input::HeardAs => ("Also heard as".into(), "Nicknames and other spellings, separated by commas. Hindi script works too."),
            Input::CustomModel => ("Model ID".into(), "An inference profile or model ID your account can call, like  global.anthropic.claude-haiku-5-5"),
            Input::DictWord(None) => ("Add words".into(), "Names and terms Whisper should expect, separated by commas."),
            Input::DictWord(Some(_)) => ("Edit word".into(), "Leave it empty to remove the word."),
            Input::DictReplacement(None) => ("Add a replacement".into(), "Type it as  heard = written,  like  cube control = kubectl"),
            Input::DictReplacement(Some(_)) => ("Edit replacement".into(), "heard = written. Leave it empty to remove it."),
            _ => return,
        };
        let inner = Self::dialog(f, area, 66, 10, &title, ACCENT);
        let [text, _, field, _, keys] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(inner);
        f.render_widget(Paragraph::new(Span::styled(explain, fg(MUTED))).wrap(Wrap { trim: true }), text);
        f.buffer_mut().set_style(field, Style::new().bg(c(BG)));
        let shown = tail(&self.buffer, field.width.saturating_sub(4) as usize);
        let cursor = if (self.tick / 4) % 2 == 0 { "▏" } else { " " };
        let line = Line::from(vec![Span::styled(" ", fg(ACCENT)), Span::styled(shown, bold(FG)), Span::styled(cursor, fg(ACCENT))]);
        f.buffer_mut().set_line(field.x, field.y, &line, field.width);
        let mut k = hint("Enter", "save");
        k.extend(hint("Esc", "cancel"));
        k.extend(hint("ctrl+u", "clear"));
        f.render_widget(Paragraph::new(Line::from(k)), keys);
    }

    fn draw_capture(&mut self, f: &mut Frame, area: Rect, action: Action) {
        let inner = Self::dialog(f, area, 62, 11, &format!("New {} shortcut", action.label().to_lowercase()), ACCENT);
        let pulse = if (self.tick / 4) % 2 == 0 { "●" } else { "○" };
        let what = match action {
            Action::Dictation | Action::Agent => if cfg!(target_os = "macos") {
                "A right-hand modifier on its own (Right ⌥, Right ⌘, fn), or a key with modifiers (⌃⌥D, F5)."
            } else {
                "A right-hand modifier on its own (Right Ctrl, Right Shift), or a key with modifiers (Ctrl+Alt+D, F5)."
            },
            Action::Meeting => if cfg!(target_os = "macos") {
                "A key with modifiers, like ⌃⌥M, or a function key like F6."
            } else {
                "A key with modifiers, like Ctrl+Alt+M, or a function key like F6."
            },
        };
        let mut k = hint("Esc", "keep the old one");
        k.extend(hint("e", "type it instead"));
        let lines = vec![
            Line::default(),
            Line::from(vec![Span::styled(format!("{pulse} "), bold(WARN)), Span::styled("Press it now", bold(FG))]),
            Line::default(),
            Line::from(Span::styled(what, fg(MUTED))),
            Line::default(),
            Line::from(Span::styled("whisp only listens: the app in front still gets the key, so pick one it doesn't use.", fg(DIM))),
            Line::default(),
            Line::from(k),
        ];
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
    }

    fn draw_listening_name(&mut self, f: &mut Frame, area: Rect, left: u64) {
        let inner = Self::dialog(f, area, 52, 7, "How your name sounds", BAD);
        let pulse = if (self.tick / 4) % 2 == 0 { "●" } else { "○" };
        let lines = vec![
            Line::default(),
            Line::from(vec![Span::styled(format!("{pulse} Listening  "), bold(BAD)), Span::styled(left.to_string(), bold(FG))]),
            Line::default(),
            Line::from(vec![label("Say "), Span::styled(self.cfg.meeting.my_name.clone(), bold(OK)), label(" the way people say it in calls.")]),
        ];
        f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), inner);
    }

    fn draw_ask(&mut self, f: &mut Frame, area: Rect, heard: &str) {
        let inner = Self::dialog(f, area, 64, 10, "How your name sounds", WARN);
        let mut k = hint("y", "yes, listen for it");
        k.extend(hint("n", "no"));
        let lines = vec![
            Line::from(vec![label("Whisper heard  "), Span::styled(format!("“{heard}”"), bold(WARN))]),
            Line::from(vec![label("instead of  "), Span::styled(self.cfg.meeting.my_name.clone(), bold(OK))]),
            Line::default(),
            Line::from(Span::styled("Listen for that spelling too, so alerts catch your name in calls?", fg(FG))),
            Line::default(),
            Line::from(k),
        ];
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
    }

    fn draw_naming(&mut self, f: &mut Frame, area: Rect) {
        let Some(n) = &self.naming else { return };
        let me = self.cfg.meeting.my_name.clone();
        let typing = self.input == Input::SpeakerName;
        let h = n.speakers.len() as u16 + if typing { 8 } else { 6 };
        let speakers = n.speakers.clone();
        let with_voice = n.with_voice.clone();
        let sel = n.sel;
        let inner = Self::dialog(f, area, 66, h, "Who is who?", ACCENT);
        let mut y = inner.y;
        f.buffer_mut().set_line(
            inner.x,
            y,
            &Line::from(label("Name a voice once and whisp names it in later meetings too.")),
            inner.width,
        );
        y += 2;
        // A big call has more voices than rows: the list scrolls with the chosen one, and never
        // covers the name being typed or the keys.
        let below = if typing { 4 } else { 2 };
        let rows = (inner.bottom().saturating_sub(y + below) as usize).max(1);
        let first = (sel + 1).saturating_sub(rows);
        if speakers.len() > rows && inner.height > 1 {
            let count = format!("{} of {}", sel + 1, speakers.len());
            let w = count.len() as u16;
            f.buffer_mut().set_string(inner.right().saturating_sub(w), inner.y + 1, &count, fg(DIM));
        }
        for (i, s) in speakers.iter().enumerate().skip(first).take(rows) {
            if y >= inner.bottom() {
                break;
            }
            let is_sel = i == sel;
            let r = Rect { x: inner.x, y, width: inner.width, height: 1 };
            if is_sel {
                f.buffer_mut().set_style(r, Style::new().bg(c(SELECT)));
            }
            let line = Line::from(vec![
                Span::styled(if is_sel { "▌ " } else { "  " }, fg(ACCENT)),
                Span::styled("● ", Style::new().fg(theme::speaker(s, &me))),
                Span::styled(s.clone(), if is_sel { bold(FG) } else { fg(FG) }),
                Span::styled(if with_voice.contains(s) { "   voice saved" } else { "" }, fg(DIM)),
            ]);
            f.buffer_mut().set_line(r.x, r.y, &line, r.width);
            self.hits.push((r, Hit::Speaker(i)));
            y += 1;
        }
        if typing && y + 2 <= inner.bottom() {
            y += 1;
            let field = Rect { x: inner.x, y, width: inner.width, height: 1 };
            f.buffer_mut().set_style(field, Style::new().bg(c(BG)));
            let cursor = if (self.tick / 4) % 2 == 0 { "▏" } else { " " };
            let line = Line::from(vec![
                label(&format!(" {} is ", speakers.get(sel).cloned().unwrap_or_default())),
                Span::styled(self.buffer.clone(), bold(OK)),
                Span::styled(cursor, fg(ACCENT)),
            ]);
            f.buffer_mut().set_line(field.x, field.y, &line, field.width);
        }
        let keys = if typing {
            [hint("Enter", "save"), hint("Esc", "cancel")].concat()
        } else {
            [hint("↑↓", "speaker"), hint("Enter", "name them"), hint("Esc", "done")].concat()
        };
        f.buffer_mut().set_line(inner.x, inner.bottom() - 1, &Line::from(keys), inner.width);
    }

    fn draw_confirm_quit(&mut self, f: &mut Frame, area: Rect) {
        let inner = Self::dialog(f, area, 56, 8, "Quit whisp?", WARN);
        let mut k = hint("y", "quit");
        k.extend(hint("any other key", "keep recording"));
        let lines = vec![
            Line::from(Span::styled("A meeting is being recorded.", bold(FG))),
            Line::from(label("Quitting stops it, and whisp writes its notes before it exits.")),
            Line::default(),
            Line::from(k),
        ];
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
    }

    fn draw_palette(&mut self, f: &mut Frame, area: Rect) {
        let Some(Overlay::Palette { query, sel }) = &self.overlay else { return };
        let (query, sel) = (query.clone(), *sel);
        let items = self.palette_items();
        let sel = sel.min(items.len().saturating_sub(1));
        let w = 76.min(area.width.saturating_sub(6));
        let h = (area.height * 3 / 4).clamp(10, 26);
        let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height.saturating_sub(h)) / 4, width: w, height: h };
        f.render_widget(Clear, r);
        let block = panel_hot("", ACCENT).style(Style::new().bg(c(RAISED)));
        let inner = block.inner(r);
        f.render_widget(block, r);
        // Search line.
        let cursor = if (self.tick / 4) % 2 == 0 { "▏" } else { " " };
        let search = if query.is_empty() {
            Line::from(vec![Span::styled("› ", bold(ACCENT)), Span::styled(cursor, fg(ACCENT)), dim("Search commands, settings and notes")])
        } else {
            Line::from(vec![Span::styled("› ", bold(ACCENT)), Span::styled(query.clone(), bold(FG)), Span::styled(cursor, fg(ACCENT))])
        };
        f.buffer_mut().set_line(inner.x, inner.y, &search, inner.width);
        let rule = Line::from(Span::styled("─".repeat(inner.width as usize), fg(LINE)));
        f.buffer_mut().set_line(inner.x, inner.y + 1, &rule, inner.width);
        let list = Rect { x: inner.x, y: inner.y + 2, width: inner.width, height: inner.height.saturating_sub(4) };
        if items.is_empty() {
            f.buffer_mut().set_line(list.x, list.y + 1, &Line::from(dim("Nothing matches. Try fewer letters.")), list.width);
        }
        // Rows with group headings (only while nothing is typed: results are ranked otherwise).
        let grouped = query.trim().is_empty();
        let mut rows: Vec<(Option<usize>, Line)> = Vec::new();
        let mut last_group = "";
        for (i, it) in items.iter().enumerate() {
            if grouped && it.group != last_group {
                if !rows.is_empty() {
                    rows.push((None, Line::default()));
                }
                rows.push((None, Line::from(Span::styled(it.group.to_uppercase(), bold(DIM)))));
                last_group = it.group;
            }
            let is_sel = i == sel;
            let keys_w = if it.keys.is_empty() { 0 } else { it.keys.chars().count() + 2 };
            let room = (list.width as usize).saturating_sub(6 + keys_w);
            let title_len = it.title.chars().count().min(room);
            let detail = if it.detail.is_empty() || title_len + 4 >= room {
                String::new()
            } else {
                format!("  {}", ellipsize(&it.detail, room - title_len - 2))
            };
            let mut spans = vec![
                Span::styled(if is_sel { "▌" } else { " " }, fg(ACCENT)),
                Span::styled(format!(" {} ", it.icon), if is_sel { bold(ACCENT) } else { fg(ACCENT2) }),
                Span::styled(ellipsize(&it.title, room), if is_sel { bold(FG) } else { fg(FG) }),
                Span::styled(detail, fg(DIM)),
            ];
            if !it.keys.is_empty() {
                let used = Line::from(spans.clone()).width();
                spans.push(Span::raw(" ".repeat((list.width as usize).saturating_sub(used + keys_w))));
                spans.push(keycap(it.keys));
            }
            rows.push((Some(i), Line::from(spans)));
        }
        let pos = rows.iter().position(|(i, _)| *i == Some(sel)).unwrap_or(0);
        let hh = list.height as usize;
        let offset = (pos + 1).saturating_sub(hh);
        for (n, (i, line)) in rows.iter().enumerate().skip(offset).take(hh) {
            let y = list.y + (n - offset) as u16;
            let row = Rect { x: list.x, y, width: list.width, height: 1 };
            if *i == Some(sel) {
                f.buffer_mut().set_style(row, Style::new().bg(c(SELECT)));
            }
            f.buffer_mut().set_line(row.x, row.y, line, row.width);
            if let Some(i) = i {
                self.hits.push((row, Hit::PaletteItem(*i)));
            }
        }
        let foot = Line::from(vec![
            dim(&format!("{} result{}", items.len(), if items.len() == 1 { "" } else { "s" })),
            dim("   ↑↓ move · Enter run · Esc close"),
        ]);
        f.buffer_mut().set_line(inner.x, inner.bottom() - 1, &foot, inner.width);
    }

    fn draw_help(&mut self, f: &mut Frame, area: Rect) {
        let groups: [(&str, &[(&str, &str)]); 7] = [
            ("Everywhere", &[("ctrl+k", "commands"), ("1 … 6", "go to a screen"), ("m", "record a meeting"), ("M", "record a room"), ("?", "this help"), ("q", "quit")]),
            ("Now", &[("Enter", "next setup step"), ("c", "copy the last dictation")]),
            ("History", &[("↑↓", "choose"), ("c", "copy"), ("C", "copy as heard"), ("a", "add a word")]),
            ("Agent", &[("o", "switch it on or off"), ("space", "talk to it"), ("/", "search what it did"), ("c", "copy a request")]),
            ("Notes", &[("s", "name the speakers"), ("t", "change the title"), ("r", "rewrite the summary"), ("space", "scroll"), ("o / e", "open / edit"), ("/", "filter")]),
            ("Settings", &[("Tab", "next section"), ("Enter", "change"), ("x", "remove or turn off"), ("d", "default shortcut")]),
            ("Mouse", &[("click", "anything"), ("wheel", "scroll lists and notes")]),
        ];
        let inner = Self::dialog(f, area, 78, 24, "Keys", ACCENT);
        let [l, r] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).spacing(2).areas(inner);
        for (col, half) in [(l, &groups[..4]), (r, &groups[4..])] {
            let mut lines = Vec::new();
            for (name, keys) in half.iter() {
                lines.push(Line::from(Span::styled(name.to_uppercase(), bold(DIM))));
                for (k, what) in keys.iter() {
                    lines.push(Line::from(vec![Span::styled(format!("{k:<8}"), bold(ACCENT)), Span::styled(*what, fg(FG))]));
                }
                lines.push(Line::default());
            }
            f.render_widget(Paragraph::new(lines), col);
        }
    }

    fn draw_toasts(&mut self, f: &mut Frame, area: Rect) {
        let max = (area.width as usize).saturating_sub(10).min(72);
        for (y, t) in (area.y + 1..).zip(self.toasts.iter().rev()) {
            if y >= area.bottom().saturating_sub(1) {
                break;
            }
            let (icon, color) = match t.tone {
                Tone::Good => ("✓", OK),
                Tone::Bad => ("✕", BAD),
                Tone::Warn => ("!", WARN),
                Tone::Info => ("•", SKY),
            };
            let text = ellipsize(t.text.trim_start_matches("✓ "), max);
            let line = Line::from(vec![
                Span::styled("▌", fg(color)),
                Span::styled(format!(" {icon}  "), bold(color)),
                Span::styled(text, fg(FG)),
                Span::raw("  "),
            ]);
            let w = (line.width() as u16).min(area.width.saturating_sub(2));
            let r = Rect { x: area.right().saturating_sub(w + 1), y, width: w, height: 1 };
            f.render_widget(Clear, r);
            f.render_widget(Paragraph::new(line).style(Style::new().bg(c(RAISED))), r);
        }
    }
}

fn draw_alert(f: &mut Frame, area: Rect, a: &status::Alert) {
    let inner = App::dialog(f, area, 78, 15, &format!("◆ {}", a.title), WARN);
    let mut lines: Vec<Line> = a.body.lines().map(catch_up_line).collect();
    lines.push(Line::default());
    lines.push(Line::from(hint("Enter", "got it")));
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

/// Minutes saved by speaking instead of typing.
fn saved_minutes(s: &crate::stats::Summary) -> f64 {
    (s.dictated_words as f64 / TYPING_WPM - s.dictated_audio_s / 60.0).max(0.0)
}

/// Minutes as a short number and its unit: (12, "min") or (1.5, "h").
fn time_value(min: f64) -> (String, &'static str) {
    if min < 60.0 {
        (format!("{}", min.round() as u64), "min")
    } else {
        (format!("{:.1}", min / 60.0), "h")
    }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "2026-12-15" → "Today", "Yesterday", "Monday" (this week) or "Mon 7 Dec".
pub(super) fn pretty_date(date: &str) -> String {
    let Ok(d) = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") else { return date.to_owned() };
    let today = chrono::Local::now().date_naive();
    match (today - d).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => d.format("%A").to_string(),
        _ => d.format("%a %-d %b").to_string(),
    }
}

/// Highlights the "Asked:" / "Context:" / "You could say:" labels of a catch-up.
pub(super) fn catch_up_line(l: &str) -> Line<'static> {
    for key in ["Asked:", "Context:", "You could say:"] {
        if let Some(rest) = l.strip_prefix(key) {
            let color = if key == "Asked:" { WARN } else if key == "Context:" { ACCENT2 } else { OK };
            return Line::from(vec![Span::styled(key.to_owned(), bold(color)), Span::styled(rest.to_owned(), fg(FG))]);
        }
    }
    Line::from(Span::styled(l.to_owned(), fg(FG)))
}

/// A log line, coloured: errors red, warnings amber, transcript speakers in their colour.
pub(super) fn log_line(l: &str, me: &str) -> Line<'static> {
    let (time, rest) = l.split_at(l.find(' ').map(|i| i + 1).unwrap_or(0));
    let time = Span::styled(time.get(..6).unwrap_or(time).to_owned() + " ", fg(DIM));
    if let Some(r) = rest.strip_prefix("ERR ") {
        return Line::from(vec![time, Span::styled(r.to_owned(), fg(BAD))]);
    }
    if let Some(r) = rest.strip_prefix("WARN ") {
        return Line::from(vec![time, Span::styled(r.to_owned(), fg(WARN))]);
    }
    if let Some(line) = transcript_line(rest, me) {
        let mut spans = vec![time];
        spans.extend(line.spans);
        return Line::from(spans);
    }
    Line::from(vec![time, Span::styled(rest.to_owned(), fg(MUTED))])
}

/// `[mm:ss] Speaker (lang): text` with the time dim and the speaker in colour.
pub(super) fn transcript_line(l: &str, me: &str) -> Option<Line<'static>> {
    let rest = l.strip_prefix('[')?;
    let close = rest.find("] ")?;
    let stamp = &rest[..close];
    if !stamp.chars().all(|ch| ch.is_ascii_digit() || ch == ':') {
        return None;
    }
    let rest = &rest[close + 2..];
    let colon = rest.find(": ")?;
    let head = &rest[..colon];
    let (who, lang) = match head.rfind(" (") {
        Some(i) if head.ends_with(')') => (&head[..i], &head[i..]),
        _ => (head, ""),
    };
    Some(Line::from(vec![
        Span::styled(format!("{stamp} "), fg(DIM)),
        Span::styled(who.to_owned(), Style::new().fg(theme::speaker(who, me)).add_modifier(Modifier::BOLD)),
        Span::styled(lang.to_owned(), fg(DIM)),
        Span::styled(format!(" {}", &rest[colon + 2..]), fg(FG)),
    ]))
}

/// The note's Markdown with headings, checkboxes, bullets and speakers styled.
pub(super) fn render_markdown(md: &str, me: &str) -> Text<'static> {
    let mut out = Vec::new();
    for l in md.lines() {
        let line = if l.starts_with("```") {
            continue;
        } else if let Some(h) = l.strip_prefix("# ") {
            Line::from(Span::styled(h.to_owned(), bold(ACCENT)))
        } else if let Some(h) = l.strip_prefix("## ") {
            Line::from(vec![Span::styled("▍", fg(ACCENT2)), Span::styled(h.to_uppercase(), bold(ACCENT2))])
        } else if let Some(h) = l.strip_prefix("### ") {
            Line::from(Span::styled(h.to_owned(), bold(FG)))
        } else if let Some(t) = l.strip_prefix("- [ ] ") {
            Line::from(vec![Span::styled("  ☐ ", fg(WARN)), Span::styled(t.to_owned(), fg(FG))])
        } else if let Some(t) = l.strip_prefix("- [x] ") {
            Line::from(vec![Span::styled("  ☑ ", fg(OK)), Span::styled(t.to_owned(), fg(DIM).add_modifier(Modifier::CROSSED_OUT))])
        } else if let Some(t) = l.strip_prefix("- ") {
            Line::from(vec![Span::styled("  • ", fg(ACCENT)), Span::styled(t.to_owned(), fg(FG))])
        } else if l.starts_with('_') && l.ends_with('_') && l.len() > 2 {
            Line::from(Span::styled(l.trim_matches('_').to_owned(), fg(DIM).add_modifier(Modifier::ITALIC)))
        } else if let Some(t) = transcript_line(l, me) {
            t
        } else if let Some(t) = l.strip_prefix("--- ") {
            Line::from(Span::styled(format!("◆ {}", t.trim_end_matches(" ---")), bold(WARN)))
        } else {
            Line::from(Span::styled(l.to_owned(), fg(FG)))
        };
        out.push(line);
    }
    Text::from(out)
}

