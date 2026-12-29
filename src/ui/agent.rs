//! The Agent screen: switch the voice agent on or off, talk to it, and look back over
//! everything it did, searchable. Each request is one row; the right side shows every step it
//! took for it, what went in and what came out.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

use super::draw::pretty_date;
use super::settings::key_label;
use super::widgets::{centered, ellipsize};
use super::{move_sel, App, Hit, Input, Msg, Tone};
use crate::agent::activity::{self, Kind, Request};
use crate::shortcut::{Action, Shortcut};
use crate::theme::{self, bold, c, dim, fg, keycap, label, panel, panel_hot, spinner, ACCENT, ACCENT2, BAD, DIM, FG, LINE, MUTED, OK, SELECT, WARN};

/// How often the screen looks at the activity file for news.
const CHECK_EVERY: Duration = Duration::from_millis(800);

impl App {
    // ---------- data ----------

    /// Reads the activity again when the file changed (at most a few times a second).
    pub(super) fn refresh_activity(&mut self, force: bool) {
        if !force && self.activity_checked.elapsed() < CHECK_EVERY {
            return;
        }
        self.activity_checked = Instant::now();
        let changed = activity::log().changed();
        if !force && changed == self.activity_seen {
            return;
        }
        self.activity_seen = changed;
        let selected = self.selected_request().map(|r| r.id);
        self.activity = activity::group(activity::log().load());
        // Keep the same request selected as new ones arrive on top.
        if let Some(id) = selected {
            if let Some(i) = self.visible_requests().iter().position(|r| r.id == id) {
                self.activity_state.select(Some(i));
            }
        }
    }

    pub(super) fn visible_requests(&self) -> Vec<&Request> {
        let words = activity::query_words(&self.activity_filter);
        self.activity.iter().filter(|r| r.matches(&words)).collect()
    }

    fn selected_request(&self) -> Option<&Request> {
        let v = self.visible_requests();
        let i = self.activity_state.selected().unwrap_or(0).min(v.len().saturating_sub(1));
        v.get(i).copied()
    }

    pub(super) fn agent_on(&self) -> bool {
        match &self.remote {
            Some(r) => r.agent_on(),
            None => self.agent.as_ref().is_some_and(|a| a.on()),
        }
    }

    // ---------- doing ----------

    /// Switches the agent on or off now, and saves it for next time.
    pub(super) fn toggle_agent(&mut self) {
        if self.agent_starting {
            return;
        }
        if !crate::agent::AVAILABLE {
            self.notify_tone(format!("Not here yet: {}", crate::agent::NOT_HERE), Tone::Info);
            return;
        }
        if let Err(e) = crate::managed::may_change("agent", "enabled") {
            self.notify_tone(format!("Not changed: {e}"), Tone::Warn);
            return;
        }
        let on = !self.agent_on();
        let saved = crate::config::save_setting_item(self.cfg_path.as_deref(), "agent", "enabled", toml_edit::value(on));
        self.cfg = crate::config::update_live(&self.cfg, |c| c.agent.enabled = on);
        if let Err(e) = saved {
            self.notify_tone(format!("Not saved for next time: {e:#}"), Tone::Warn);
        }
        if let Some(r) = self.remote.clone() {
            // Whisp.app saves it too; it reads the app map and loads the wake word, off this thread.
            self.agent_starting = on;
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let r = r.request("agent", serde_json::json!({"on": on})).map_err(|e| format!("{e:#}"));
                if on {
                    let problem = r.map(|v| v.get("problem").and_then(serde_json::Value::as_str).map(str::to_owned));
                    let _ = tx.send(Msg::AgentStarted(problem));
                }
            });
            if !on {
                self.notify_tone("Agent off: it stopped listening (saved)", Tone::Info);
            }
            return;
        }
        let Some(switch) = self.agent.clone() else {
            self.notify_tone(format!("Agent {} (saved): restart whisp for it to take effect", if on { "on" } else { "off" }), Tone::Info);
            return;
        };
        if on {
            // Starting reads the app map and loads the wake word: a moment, off the screen's thread.
            self.agent_starting = true;
            let (cfg, tx) = (self.cfg.clone(), self.tx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(Msg::AgentStarted(switch.start(cfg).map_err(|e| format!("{e:#}"))));
            });
        } else {
            switch.stop();
            self.notify_tone("Agent off: it stopped listening (saved)", Tone::Info);
        }
    }

    /// Starts the agent again with the current settings (a new model or thinking setting), if
    /// it is on. A request it is working on is stopped.
    pub(super) fn restart_agent(&mut self) {
        if self.agent_starting || !self.agent_on() {
            return;
        }
        let Some(switch) = self.agent.clone() else { return };
        switch.stop();
        self.agent_starting = true;
        let (cfg, tx) = (self.cfg.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::AgentStarted(switch.start(cfg).map_err(|e| format!("{e:#}"))));
        });
    }

    pub(super) fn agent_started(&mut self, r: Result<Option<String>, String>) {
        self.agent_starting = false;
        match r {
            Ok(problem) => {
                let how = match self.shortcuts.get(Action::Agent) {
                    Some(s) => format!("hold {} and speak, or press space here", key_label(&s)),
                    None => "press space here to talk to it".to_owned(),
                };
                self.notify_tone(format!("✓ Agent on: {how}"), Tone::Good);
                if let Some(p) = problem {
                    self.notify_tone(p, Tone::Warn);
                }
            }
            Err(e) => {
                let _ = crate::config::save_setting_item(self.cfg_path.as_deref(), "agent", "enabled", toml_edit::value(false));
                self.cfg = crate::config::update_live(&self.cfg, |c| c.agent.enabled = false);
                self.notify_tone(format!("Could not start the agent: {e}"), Tone::Bad);
            }
        }
    }

    /// Listens for a request, hands-free, as if its key were tapped.
    pub(super) fn talk_to_agent(&mut self) {
        let listening = match (&self.remote, &self.agent) {
            (Some(r), _) => r.request("agent_listen", serde_json::json!({})).ok().and_then(|v| v.as_bool()).unwrap_or(false),
            (None, Some(a)) => a.listen(),
            _ => false,
        };
        match &self.agent {
            _ if listening => self.notify_tone("Listening: say what you want, it goes when you pause", Tone::Info),
            _ if self.agent_starting => self.notify("The agent is still starting"),
            _ => self.notify_tone("The agent is off: press o to switch it on", Tone::Warn),
        }
    }

    pub(super) fn agent_key(&mut self, key: KeyEvent) {
        let len = self.visible_requests().len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                move_sel(&mut self.activity_state, len, 1);
                self.activity_scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                move_sel(&mut self.activity_state, len, -1);
                self.activity_scroll = 0;
            }
            KeyCode::Home => {
                self.activity_state.select(Some(0));
                self.activity_scroll = 0;
            }
            KeyCode::PageDown | KeyCode::Char('J') => self.activity_scroll = self.activity_scroll.saturating_add(10),
            KeyCode::PageUp | KeyCode::Char('K') => self.activity_scroll = self.activity_scroll.saturating_sub(10),
            KeyCode::Char('/') => self.input = Input::ActivityFilter,
            KeyCode::Char('o') => self.toggle_agent(),
            KeyCode::Char(' ') | KeyCode::Enter => self.talk_to_agent(),
            KeyCode::Esc => {
                if !self.activity_filter.is_empty() {
                    self.activity_filter.clear();
                } else if let Some(r) = &self.remote {
                    let _ = r.request("agent_stop", serde_json::json!({}));
                } else if let Some(a) = &self.agent {
                    a.escape();
                }
            }
            KeyCode::Char('c') => {
                if let Some(text) = self.selected_request().map(request_text) {
                    match crate::platform::copy_text(&text) {
                        Ok(()) => self.notify_tone("✓ Copied: the request and every step", Tone::Good),
                        Err(e) => self.notify_tone(format!("Could not copy: {e:#}"), Tone::Bad),
                    }
                }
            }
            KeyCode::Char('f') => {
                crate::os::reveal(activity::log().path());
            }
            _ => {}
        }
    }

    // ---------- drawing ----------

    pub(super) fn draw_agent(&mut self, f: &mut Frame, area: Rect) {
        self.refresh_activity(false);
        let [top, rest] = Layout::vertical([Constraint::Length(5), Constraint::Min(4)]).spacing(1).areas(area);
        self.draw_agent_card(f, top);
        let list_w = (rest.width * 38 / 100).clamp(30, 54);
        let [list, detail] = Layout::horizontal([Constraint::Length(list_w), Constraint::Min(20)]).spacing(2).areas(rest);
        self.draw_activity_list(f, list);
        self.draw_activity_detail(f, detail);
    }

    fn draw_agent_card(&mut self, f: &mut Frame, area: Rect) {
        let on = self.agent_on();
        let block = if on { panel_hot("", OK) } else { panel("", ACCENT) };
        let inner = block.inner(area);
        f.render_widget(block, area);
        let state: Vec<Span> = if self.agent_starting {
            vec![Span::styled(format!("{} starting…", spinner(self.tick)), bold(WARN))]
        } else {
            theme::switch(on)
        };
        let mut first = vec![Span::styled("✦ Voice agent   ", bold(FG))];
        first.extend(state);
        first.push(Span::raw("   "));
        first.push(keycap("o"));
        first.push(label(if on { " switch off" } else { " switch on" }));
        let key = self
            .shortcuts
            .get(Action::Agent)
            .or_else(|| Shortcut::parse(&self.cfg.agent.hotkey).ok())
            .map(|s| key_label(&s));
        let mut how = Vec::new();
        if !crate::agent::AVAILABLE {
            how.push(label("Not here yet: "));
            how.push(label(crate::agent::NOT_HERE));
            how.push(label("."));
        } else if on {
            how.push(keycap("space"));
            how.push(label(" talk to it here   "));
            if let Some(k) = &key {
                how.push(keycap(k));
                how.push(label(" hold to talk, tap for hands-free   "));
            }
            if self.cfg.agent.wake_word {
                let word = self.cfg.agent.wake_words.first().cloned().unwrap_or_else(|| "wisp".into());
                how.push(label(&format!("or say \"{word}\"   ")));
            }
            how.push(keycap("Esc"));
            how.push(label(" stop it"));
        } else {
            how.push(label("Off: it isn't listening and holds nothing in memory. Switch it on to talk to it"));
            if let Some(k) = &key {
                how.push(label(" with "));
                how.push(keycap(k));
            }
            how.push(label("."));
        }
        let brain = self.agent_brain.clone().unwrap_or_else(|| "…".into());
        let lines = vec![
            Line::from(first),
            Line::from(how),
            Line::from(vec![dim("Brain  "), Span::styled(brain, fg(MUTED)), dim("   ·   asks before  "), Span::styled(asks(&self.cfg.agent.confirm), fg(MUTED))]),
        ];
        f.render_widget(Paragraph::new(lines), inner);
        let toggle = Rect { height: 1, ..inner };
        self.hits.push((toggle, Hit::AgentToggle));
    }

    fn draw_activity_list(&mut self, f: &mut Frame, area: Rect) {
        let requests: Vec<Request> = self.visible_requests().into_iter().cloned().collect();
        let filtering = self.input == Input::ActivityFilter;
        let title = if filtering || !self.activity_filter.is_empty() {
            format!("Activity · /{}{} · {}", self.activity_filter, if filtering { "▏" } else { "" }, requests.len())
        } else {
            format!("Activity · {}", requests.len())
        };
        let block = panel(&title, ACCENT);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if requests.is_empty() {
            let lines = if self.activity.is_empty() {
                vec![
                    Line::from(label("Nothing yet.")),
                    Line::default(),
                    Line::from(label("Every request, each step the agent")),
                    Line::from(label("takes and what it answers shows up")),
                    Line::from(label("here, and stays searchable.")),
                ]
            } else {
                vec![Line::from(label("Nothing matches.")), Line::from(vec![keycap("Esc"), label(" clears the search")])]
            };
            f.render_widget(Paragraph::new(lines), inner);
            return;
        }
        let sel = self.activity_state.selected().unwrap_or(0).min(requests.len() - 1);
        let mut rows: Vec<(Option<usize>, Line)> = Vec::new();
        let mut last_day = String::new();
        for (i, r) in requests.iter().enumerate() {
            let (day, time) = day_time(&r.at);
            if day != last_day {
                if !rows.is_empty() {
                    rows.push((None, Line::default()));
                }
                rows.push((None, Line::from(Span::styled(pretty_date(&day).to_uppercase(), bold(DIM)))));
                last_day = day;
            }
            let is_sel = i == sel;
            let (mark, color) = mark(r);
            let room = (inner.width as usize).saturating_sub(10);
            rows.push((
                Some(i),
                Line::from(vec![
                    Span::styled(if is_sel { "▌" } else { " " }, fg(ACCENT)),
                    Span::styled(format!("{time:<6}"), fg(DIM)),
                    Span::styled(format!("{mark} "), fg(color)),
                    Span::styled(ellipsize(&one_line(&r.asked), room), if is_sel { bold(FG) } else { fg(MUTED) }),
                ]),
            ));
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
                self.hits.push((r, Hit::Activity(*i)));
            }
        }
    }

    fn draw_activity_detail(&mut self, f: &mut Frame, area: Rect) {
        self.preview_area = area;
        let Some(r) = self.selected_request().cloned() else {
            let block = panel("", ACCENT2);
            let inner = block.inner(area);
            f.render_widget(block, area);
            let lines = vec![
                Line::from(Span::styled("What the agent did", bold(FG))),
                Line::default(),
                Line::from(label("Pick a request to see each step: the command it ran, the app it")),
                Line::from(label("worked, what it asked you, and what it answered.")),
                Line::default(),
                Line::from(vec![keycap("/"), label(" searches all of it: words, commands, output, dates")]),
            ];
            let rect = centered(inner, 70.min(inner.width), lines.len() as u16);
            f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), rect);
            return;
        };
        let (mark_s, color) = mark(&r);
        let block = if r.failed() { panel_hot("", BAD) } else { panel("", ACCENT2) };
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height < 3 {
            return;
        }
        let (day, time) = day_time(&r.at);
        let words = activity::query_words(&self.activity_filter);
        let mut lines = vec![
            Line::from(vec![Span::styled(format!("{mark_s} "), bold(color)), Span::styled(one_line(&r.asked), bold(FG))]),
            Line::from(vec![
                dim(&format!("{} · {time} · ", pretty_date(&day))),
                dim(&format!("via {} · ", if r.source.is_empty() { "?" } else { &r.source })),
                dim(&match r.steps() {
                    0 => "no steps".to_owned(),
                    1 => "1 step".to_owned(),
                    n => format!("{n} steps"),
                }),
                dim(&match status_word(&r) {
                    "" => String::new(),
                    s => format!(" · {s}"),
                }),
            ]),
            Line::from(Span::styled("─".repeat(inner.width as usize), fg(LINE))),
        ];
        for e in r.entries.iter().skip(1) {
            match e.kind {
                Kind::Request => {}
                Kind::Step => {
                    lines.push(Line::from(vec![
                        Span::styled(if e.error { "✗ " } else { "▸ " }, fg(if e.error { BAD } else { ACCENT })),
                        Span::styled(e.text.clone(), fg(FG)),
                        dim(&format!("   {}", clock(&e.at))),
                    ]));
                    for l in detail_lines(&e.detail, &words) {
                        lines.push(Line::from(vec![Span::raw("  "), Span::styled(l, fg(if e.error { BAD } else { DIM }))]));
                    }
                }
                Kind::Asked => lines.push(Line::from(vec![
                    Span::styled("? ", fg(WARN)),
                    Span::styled(e.text.clone(), fg(FG)),
                    Span::styled(format!("  → {}", e.detail), bold(if e.detail == "yes" { OK } else { WARN })),
                ])),
                Kind::Answer => {
                    lines.push(Line::default());
                    lines.push(Line::from(Span::styled("ANSWER", bold(DIM))));
                    for l in e.text.lines() {
                        lines.push(Line::from(Span::styled(l.to_owned(), fg(FG))));
                    }
                    if !e.detail.is_empty() {
                        lines.push(Line::from(dim(&e.detail)));
                    }
                }
                Kind::Failed => lines.push(Line::from(vec![
                    Span::styled(if e.error { "✗ " } else { "■ " }, fg(if e.error { BAD } else { WARN })),
                    Span::styled(e.text.clone(), fg(if e.error { BAD } else { WARN })),
                ])),
            }
        }
        if r.entries.len() <= 1 && !r.failed() {
            lines.push(Line::from(label("No steps or answer recorded (still working, or whisp was stopped).")));
        }
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((self.activity_scroll, 0)), inner);
    }
}

/// A request as plain text, for the clipboard.
fn request_text(r: &Request) -> String {
    let mut out = format!("{} ({}, via {})\n", r.asked, r.at, r.source);
    for e in r.entries.iter().skip(1) {
        let line = match e.kind {
            Kind::Request => continue,
            Kind::Step => format!("- {}{}\n{}", e.text, if e.error { " (failed)" } else { "" }, indent(&e.detail)),
            Kind::Asked => format!("? {} → {}", e.text, e.detail),
            Kind::Answer => format!("Answer: {}", e.text),
            Kind::Failed => format!("Stopped: {}", e.text),
        };
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn indent(s: &str) -> String {
    s.lines().map(|l| format!("    {l}\n")).collect()
}

/// A step's input and output, a few lines of it. Lines that hold what is searched for are
/// always among them, so a search finds its words on screen.
fn detail_lines(detail: &str, words: &[String]) -> Vec<String> {
    const MAX: usize = 4;
    let all: Vec<&str> = detail.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
    let mut picked: Vec<&str> = if words.is_empty() {
        Vec::new()
    } else {
        all.iter().copied().filter(|l| {
            let l = l.to_lowercase();
            words.iter().any(|w| l.contains(w.as_str()))
        })
        .take(MAX)
        .collect()
    };
    for l in &all {
        if picked.len() >= MAX {
            break;
        }
        if !picked.contains(l) {
            picked.push(l);
        }
    }
    // Back in their own order.
    picked.sort_by_key(|p| all.iter().position(|l| l == p));
    let mut out: Vec<String> = picked.into_iter().map(|l| ellipsize(l, 160)).collect();
    if all.len() > out.len() {
        out.push(format!("… {} more line{}", all.len() - out.len(), if all.len() - out.len() == 1 { "" } else { "s" }));
    }
    out
}

fn mark(r: &Request) -> (&'static str, theme::C) {
    if r.failed() {
        ("✗", BAD)
    } else if r.stopped() {
        ("■", WARN)
    } else if r.answer().is_some() {
        if r.had_errors() {
            ("✓", WARN)
        } else {
            ("✓", OK)
        }
    } else {
        ("…", DIM)
    }
}

fn status_word(r: &Request) -> &'static str {
    if r.failed() {
        "failed"
    } else if r.stopped() {
        "stopped by you"
    } else if r.answer().is_some() && r.had_errors() {
        "done, some steps failed"
    } else if r.answer().is_some() {
        "done"
    } else {
        ""
    }
}

/// "2026-12-16T23:02:31+05:30" → ("2026-12-16", "23:02").
fn day_time(at: &str) -> (String, String) {
    let day = at.get(..10).unwrap_or(at).to_owned();
    let time = at.get(11..16).unwrap_or("").to_owned();
    (day, time)
}

/// The time of day with seconds.
fn clock(at: &str) -> String {
    at.get(11..19).unwrap_or("").to_owned()
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn asks(mode: &str) -> &'static str {
    match crate::agent::policy::Mode::parse(mode) {
        crate::agent::policy::Mode::All => "anything that changes something",
        crate::agent::policy::Mode::Never => "nothing (the never-list still holds)",
        crate::agent::policy::Mode::Risky => "sending, deleting, installing, pushing",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_words_bring_their_lines_forward() {
        let detail = "{\"command\":\"npm run dev\"}\n→ > wakanda@1.0 dev\n> vite\nready in 300 ms\nLocal: http://localhost:5173\nNetwork: off";
        let plain = detail_lines(detail, &[]);
        assert_eq!(plain.len(), 5, "four lines and a count: {plain:?}");
        assert!(plain.last().unwrap().contains("2 more lines"));
        let found = detail_lines(detail, &["5173".into()]);
        assert!(found.iter().any(|l| l.contains("localhost:5173")), "{found:?}");
        assert!(found[0].contains("npm run dev"), "still in order: {found:?}");
    }

    #[test]
    fn times_read_from_the_stamp() {
        assert_eq!(day_time("2026-12-16T23:02:31+05:30"), ("2026-12-16".into(), "23:02".into()));
        assert_eq!(clock("2026-12-16T23:02:31+05:30"), "23:02:31");
    }
}
