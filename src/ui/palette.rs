//! The command palette (ctrl+k): type a few letters of anything whisp can do, or of a note, and
//! press Enter. Every screen and setting is two keystrokes away.

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::DefaultTerminal;

use super::settings::Act;
use super::widgets::fuzzy;
use super::{note_parts, App, Input, Overlay, Screen, Section, Tone};
use crate::shortcut::Action;
use crate::status;

/// What a palette entry (or a setup step) does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Cmd {
    Go(Screen),
    Section(Section),
    Meeting,
    Room,
    SetShortcut(Action),
    AddWords,
    AddReplacement,
    SetName,
    TestName,
    Toggle(Act),
    NameSpeakers,
    Rewrite,
    RenameNote,
    EditNote,
    OpenNotesFolder,
    CopyLast,
    OpenNote(std::path::PathBuf),
    ReloadModels,
    OpenConfig,
    Help,
    Quit,
    /// Shows a short explanation (for steps done outside whisp's screen).
    Hint(&'static str),
    /// Opens System Settings at the first macOS permission still missing.
    Privacy,
    /// Switches the voice agent on or off.
    ToggleAgent,
    /// Listens for a request to the agent.
    TalkToAgent,
    /// Opens the agent's activity with the search started.
    SearchActivity,
}

pub(crate) struct Item {
    pub icon: &'static str,
    pub title: String,
    pub detail: String,
    /// The key that does the same without the palette.
    pub keys: &'static str,
    pub group: &'static str,
    pub cmd: Cmd,
}

fn item(group: &'static str, icon: &'static str, title: impl Into<String>, detail: impl Into<String>, keys: &'static str, cmd: Cmd) -> Item {
    let detail = detail.into();
    Item { icon, title: title.into(), detail: crate::os::here(&detail).into_owned(), keys, group, cmd }
}

impl App {
    fn all_items(&self) -> Vec<Item> {
        let on = |b: bool| if b { "on now" } else { "off now" };
        let recording = status::snapshot().meeting.is_some();
        let d = &self.cfg.dictation;
        let m = &self.cfg.meeting;
        let mut v = vec![
            item("Go to", Screen::Now.icon(), "Now", "live dictation, meetings, today", "1", Cmd::Go(Screen::Now)),
            item("Go to", Screen::History.icon(), "History", "this session's dictations", "2", Cmd::Go(Screen::History)),
            item("Go to", Screen::Notes.icon(), "Notes", "meeting notes and speakers", "3", Cmd::Go(Screen::Notes)),
            item("Go to", Screen::Agent.icon(), "Agent", "switch it on, talk to it, what it did", "4", Cmd::Go(Screen::Agent)),
            item("Go to", Screen::Insights.icon(), "Insights", "words, time saved, models, cost", "5", Cmd::Go(Screen::Insights)),
            item("Go to", Screen::Settings.icon(), "Settings", "everything you can change", "6", Cmd::Go(Screen::Settings)),
        ];
        for s in Section::ALL {
            v.push(item("Go to", "⚙", format!("Settings › {}", s.name()), s.blurb(), "", Cmd::Section(s)));
        }
        v.extend([
            item(
                "Do",
                "◎",
                if recording { "Stop recording the meeting" } else { "Record a meeting" },
                if recording { "and write its notes" } else { "transcribe the call and write notes after" },
                "m",
                Cmd::Meeting,
            ),
            item(
                "Do",
                "◎",
                if recording { "Record the room too" } else { "Record a room meeting" },
                "everyone around the laptop, and a call if there is one",
                "M",
                Cmd::Room,
            ),
            item(
                "Do",
                "✦",
                if self.agent_on() { "Switch the agent off" } else { "Switch the agent on" },
                if self.agent_on() { "it stops listening" } else { "talk to whisp and it does things on the Mac" },
                "",
                Cmd::ToggleAgent,
            ),
            item("Do", "✦", "Talk to the agent", "it listens now, hands-free", "", Cmd::TalkToAgent),
            item("Do", "⌕", "Search what the agent did", "every request, step and answer", "", Cmd::SearchActivity),
            item("Do", "⧉", "Copy the last dictation", "to the clipboard", "c", Cmd::CopyLast),
            item("Do", "¶", "Add words to the dictionary", "names and terms Whisper should expect", "", Cmd::AddWords),
            item("Do", "⇄", "Add a replacement", "heard = written, for words Whisper gets wrong", "", Cmd::AddReplacement),
            item("Do", "⌨", "Change the dictation shortcut", "press the new one", "", Cmd::SetShortcut(Action::Dictation)),
            item("Do", "⌨", "Change the meeting shortcut", "press the new one", "", Cmd::SetShortcut(Action::Meeting)),
            item("Do", "☺", "Set your name", "for transcripts and name alerts", "", Cmd::SetName),
            item("Do", "◌", "Test how Whisper hears your name", "say it into the microphone", "", Cmd::TestName),
            item("Do", "❖", "Name the speakers in this note", "teaches whisp their voices", "s", Cmd::NameSpeakers),
            item("Do", "✎", "Rename this meeting", "its title and file name", "t", Cmd::RenameNote),
            item("Do", "↻", "Rewrite this note's summary", "with the notes model", "r", Cmd::Rewrite),
            item("Do", "✎", "Edit this note", "in $EDITOR", "e", Cmd::EditNote),
            item("Do", "⌂", "Open the notes folder", "in Finder", "", Cmd::OpenNotesFolder),
            item("Do", "◇", "List the models again", "from your provider", "", Cmd::ReloadModels),
            item("Do", "⚒", "Open the config file", "every setting, as TOML", "", Cmd::OpenConfig),
            item("Switch", "✦", "Clean up dictation", on(d.cleanup), "", Cmd::Toggle(Act::Cleanup)),
            item("Switch", "♪", "Sounds", on(d.sounds), "", Cmd::Toggle(Act::Sounds)),
            item("Switch", "▭", "Floating overlay", on(d.overlay), "", Cmd::Toggle(Act::Overlay)),
            item("Switch", "≋", "Words as you speak", on(d.live_preview), "", Cmd::Toggle(Act::LivePreview)),
            item("Switch", "◷", "Finish hands-free dictation on a pause", if d.auto_stop_seconds > 0.0 { "on now" } else { "off now" }, "", Cmd::Toggle(Act::AutoStop)),
            item("Switch", "◐", "Only my voice", if d.only_my_voice { "on now" } else { "off now" }, "", Cmd::Toggle(Act::OnlyMe)),
            item("Switch", "◆", "Name alerts", on(m.alert_on_name), "", Cmd::Toggle(Act::Alerts)),
            item("Switch", "❝", "Live captions in calls", on(m.captions), "", Cmd::Toggle(Act::Captions)),
            item("Switch", "◉", "Tell voices apart", on(m.speakers), "", Cmd::Toggle(Act::Speakers)),
            item("Switch", "◎", "Record calls automatically", on(m.auto_record), "", Cmd::Toggle(Act::AutoRecord)),
            item("Switch", "⌁", "Dictation language", super::settings::lang_name(&d.language), "", Cmd::Toggle(Act::DictLang)),
            item("Switch", "⌁", "Meeting language", super::settings::lang_name(&m.language), "", Cmd::Toggle(Act::MeetLang)),
            item("whisp", "?", "Keyboard shortcuts", "every key on every screen", "?", Cmd::Help),
            item("whisp", "⏻", "Quit whisp", if recording { "finishes the meeting's notes first" } else { "" }, "q", Cmd::Quit),
        ]);
        for p in &self.notes {
            let (date, time, title, live) = note_parts(p);
            let detail = if live { format!("{date} {time} · recording") } else { format!("{date} {time}") };
            v.push(item("Notes", "❖", title, detail, "", Cmd::OpenNote(p.clone())));
        }
        v
    }

    /// The entries matching what is typed, best first. With nothing typed: everything but notes,
    /// then the five newest notes.
    pub(super) fn palette_items(&self) -> Vec<Item> {
        let query = match &self.overlay {
            Some(Overlay::Palette { query, .. }) => query.clone(),
            _ => String::new(),
        };
        let all = self.all_items();
        if query.trim().is_empty() {
            let mut notes = 0;
            return all
                .into_iter()
                .filter(|i| {
                    if i.group != "Notes" {
                        return i.group != "Switch";
                    }
                    notes += 1;
                    notes <= 5
                })
                .collect();
        }
        let mut scored: Vec<(i32, usize, Item)> = all
            .into_iter()
            .enumerate()
            .filter_map(|(n, it)| {
                // "Settings › Dictionary" also matches as "Dictionary".
                let short = it.title.rsplit("› ").next().unwrap_or(&it.title);
                let title = fuzzy(&query, &it.title).max(fuzzy(&query, short)).map(|s| s * 2);
                let detail = fuzzy(&query, &format!("{} {}", it.title, it.detail));
                let best = title.max(detail)?;
                // Notes are many: put commands first when both match about as well.
                let best = if it.group == "Notes" { best - 2 } else { best };
                Some((best, n, it))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, it)| it).collect()
    }

    pub(super) fn palette_key(&mut self, key: KeyEvent, terminal: &mut DefaultTerminal) -> Result<()> {
        let items = self.palette_items();
        let len = items.len();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(Overlay::Palette { query, sel }) = &mut self.overlay else { return Ok(()) };
        *sel = (*sel).min(len.saturating_sub(1));
        match key.code {
            KeyCode::Esc => self.overlay = None,
            KeyCode::Down | KeyCode::Tab => *sel = (*sel + 1).min(len.saturating_sub(1)),
            KeyCode::Char('n') | KeyCode::Char('j') if ctrl => *sel = (*sel + 1).min(len.saturating_sub(1)),
            KeyCode::Up | KeyCode::BackTab => *sel = sel.saturating_sub(1),
            KeyCode::Char('p') | KeyCode::Char('k') if ctrl => *sel = sel.saturating_sub(1),
            KeyCode::PageDown => *sel = (*sel + 8).min(len.saturating_sub(1)),
            KeyCode::PageUp => *sel = sel.saturating_sub(8),
            KeyCode::Enter => {
                let chosen = items.get(*sel).map(|i| i.cmd.clone());
                self.overlay = None;
                match chosen {
                    Some(Cmd::EditNote) => {
                        self.go(Screen::Notes);
                        self.edit_note(terminal);
                    }
                    Some(cmd) => self.run_cmd(cmd),
                    None => {}
                }
            }
            KeyCode::Backspace => {
                if key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL) {
                    let keep = query.trim_end().rfind(' ').map(|i| i + 1).unwrap_or(0);
                    query.truncate(keep);
                } else {
                    query.pop();
                }
                *sel = 0;
            }
            KeyCode::Char('u') if ctrl => {
                query.clear();
                *sel = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                query.push(c);
                *sel = 0;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn run_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Go(s) => self.go(s),
            Cmd::Section(s) => self.go_section(s),
            Cmd::Meeting => self.toggle_meeting(),
            Cmd::Room => self.room_meeting(),
            Cmd::SetShortcut(a) => {
                self.go_section(Section::General);
                self.select_row(&Act::Shortcut(a));
                self.capture_shortcut(a);
            }
            Cmd::AddWords => {
                self.go_section(Section::Dictionary);
                self.select_row(&Act::AddWord);
                self.activate(Act::AddWord);
            }
            Cmd::AddReplacement => {
                self.go_section(Section::Dictionary);
                self.select_row(&Act::AddReplacement);
                self.activate(Act::AddReplacement);
            }
            Cmd::SetName => {
                self.go_section(Section::You);
                self.select_row(&Act::Name);
                self.activate(Act::Name);
            }
            Cmd::TestName => {
                self.go_section(Section::You);
                self.select_row(&Act::TestName);
                self.test_name();
            }
            Cmd::Toggle(act) => self.activate(act),
            Cmd::ToggleAgent => {
                self.go(Screen::Agent);
                self.toggle_agent();
            }
            Cmd::TalkToAgent => {
                self.go(Screen::Agent);
                self.talk_to_agent();
            }
            Cmd::SearchActivity => {
                self.go(Screen::Agent);
                self.input = Input::ActivityFilter;
            }
            Cmd::NameSpeakers => {
                self.go(Screen::Notes);
                self.load_preview();
                self.start_naming();
            }
            Cmd::RenameNote => {
                self.go(Screen::Notes);
                self.start_renaming();
            }
            Cmd::Rewrite => {
                self.go(Screen::Notes);
                self.regenerate();
            }
            Cmd::EditNote => self.notify("Press e on a note to edit it"),
            Cmd::OpenNotesFolder => self.activate(Act::NotesDir),
            Cmd::CopyLast => self.copy_history(0, false),
            Cmd::OpenNote(p) => {
                self.go(Screen::Notes);
                self.note_filter.clear();
                if let Some(i) = self.visible_notes().iter().position(|n| **n == p) {
                    self.notes_state.select(Some(i));
                    self.scroll = 0;
                }
            }
            Cmd::ReloadModels => {
                self.go_section(Section::Models);
                self.load_models();
            }
            Cmd::OpenConfig => self.activate(Act::OpenConfig),
            Cmd::Help => self.overlay = Some(Overlay::Help),
            Cmd::Quit => {
                if status::snapshot().meeting.is_some() {
                    self.overlay = Some(Overlay::ConfirmQuit);
                } else {
                    self.quit = true;
                }
            }
            Cmd::Hint(text) => self.notify_tone(text, Tone::Info),
            Cmd::Privacy => match crate::permissions::missing().first() {
                Some(p) => {
                    crate::platform::open_privacy_pane(p.pane);
                    if let Some(help) = crate::permissions::missing_help() {
                        self.notify_tone(help, Tone::Info);
                    }
                }
                None => self.notify_tone("Everything whisp needs is allowed", Tone::Good),
            },
        }
        if self.input != Input::None && !matches!(self.input, Input::ModelFilter | Input::NoteFilter) {
            self.overlay = None;
        }
    }
}
