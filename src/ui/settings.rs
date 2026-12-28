//! Settings: every option in one place, in six sections. Each row says what it is, shows its
//! value, and changes with Enter. Changes apply at once where whisp can, and are saved in the
//! config file, keeping the rest of the file as written.

use std::borrow::Cow;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::Span;

use super::{move_sel, short_model, App, Input, Msg, Tone};
use crate::config::Config;
use crate::diarize::Diarizer;
use crate::llm::{ModelInfo, Role};
use crate::os::here;
use crate::samples::State;
use crate::shortcut::{Action, Shortcut};
use crate::status;
use crate::theme::{self, ACCENT, ACCENT2, DIM, OK, WARN};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    General,
    Models,
    You,
    Dictionary,
    Meetings,
    About,
}

impl Section {
    pub const ALL: [Section; 6] =
        [Section::General, Section::Models, Section::You, Section::Dictionary, Section::Meetings, Section::About];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    pub fn name(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Models => "Models",
            Section::You => "You",
            Section::Dictionary => "Dictionary",
            Section::Meetings => "Meetings",
            Section::About => "About",
        }
    }

    /// One line under the section's name.
    pub fn blurb(self) -> Cow<'static, str> {
        here(match self {
            Section::General => "Your shortcuts, and what happens to what you dictate.",
            Section::Models => "The organization's models that tidy dictation, write meeting notes and think for the agent. Text only: audio never leaves this Mac.",
            Section::You => "Your name, how it sounds, and the voices whisp has learned.",
            Section::Dictionary => "Names and terms Whisper should expect, and fixes for what it keeps getting wrong.",
            Section::Meetings => "Calls: recording, telling voices apart, language, and where the notes go.",
            Section::About => "This version, its files, and what stays on this Mac.",
        })
    }
}

/// Spoken languages whisp offers. Whisper knows more; the config file takes any of its codes.
const LANGS: [(&str, &str); 3] = [("en", "English"), ("hi", "Hindi"), ("auto", "Detect (English or Hindi)")];
/// Minutes a catch-up can cover.
const CATCH_UP: [u32; 4] = [2, 5, 10, 15];
/// Seconds of quiet that finish hands-free dictation (0: never).
const AUTO_STOP: [f32; 5] = [1.5, 2.0, 3.0, 5.0, 0.0];
/// How much quieter than you a voice must be to be dropped, in dB, and what that is called.
const ONLY_ME: [(f32, &str); 3] = [(8.0, "strict"), (12.0, "normal"), (18.0, "gentle")];
/// What whisp does when a new version is out, and how it reads.
const UPDATE_MODES: [(&str, &str); 3] = [("install", "install by themselves"), ("notify", "tell me, I'll run whisp update"), ("off", "never check")];

pub(crate) fn lang_name(code: &str) -> String {
    LANGS.iter().find(|(c, _)| *c == code).map(|(_, n)| (*n).to_owned()).unwrap_or_else(|| code.to_owned())
}

fn next_lang(code: &str) -> &'static str {
    let i = LANGS.iter().position(|(c, _)| *c == code).map(|i| i + 1).unwrap_or(0);
    LANGS[i % LANGS.len()].0
}

/// What Enter does on a row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Act {
    Shortcut(Action),
    Cleanup,
    Sounds,
    DictLang,
    MeetLang,
    Name,
    HeardAs,
    TestName,
    Alerts,
    CatchUp,
    AutoStop,
    LivePreview,
    MacWords,
    Overlay,
    OnlyMe,
    /// Your own voiceprint (x forgets it).
    MyVoice,
    UpdateMode,
    ShareUsage,
    Speakers,
    Captions,
    AutoRecord,
    NotesDir,
    /// A learned voice (x forgets it).
    Voice(String),
    /// A dictionary word, by index.
    Word(usize),
    /// A replacement, by what is heard.
    Replacement(String),
    AddWord,
    AddReplacement,
    OpenConfig,
    Update,
    /// Shows something; nothing to change.
    Info,
}

/// One line of a settings section.
pub(crate) struct Row {
    /// A heading drawn above the row, starting a group.
    pub group: Option<&'static str>,
    pub label: String,
    pub value: Vec<Span<'static>>,
    /// Explains the row while it is selected.
    pub help: String,
    pub act: Act,
}

impl Row {
    fn new(label: impl Into<String>, value: Vec<Span<'static>>, help: impl Into<String>, act: Act) -> Self {
        let (label, help) = (label.into(), help.into());
        Self { group: None, label: here(&label).into_owned(), value, help: here(&help).into_owned(), act }
    }

    fn group(mut self, g: &'static str) -> Self {
        self.group = Some(g);
        self
    }
}

pub(crate) fn key_label(s: &Shortcut) -> String {
    s.label()
}

/// 1.5 → "1.5", 2.0 → "2".
fn secs(s: f32) -> String {
    let t = format!("{s:.1}");
    t.trim_end_matches(".0").to_owned()
}

fn update_mode_name(mode: &str) -> &'static str {
    UPDATE_MODES.iter().find(|(m, _)| *m == mode).map(|(_, n)| *n).unwrap_or("install by themselves")
}

/// The name of an "Only my voice" setting: strict, normal, gentle, or the dB itself.
fn only_me_name(db: f32) -> String {
    ONLY_ME.iter().find(|(d, _)| (d - db).abs() < 0.5).map(|(_, n)| (*n).to_owned()).unwrap_or_else(|| format!("{} dB", secs(db)))
}

fn on_off(on: bool, rest: &str) -> Vec<Span<'static>> {
    let mut v = theme::switch(on);
    if !rest.is_empty() {
        v.push(theme::label(&format!("   {rest}")));
    }
    v
}

impl App {
    fn next_section(&mut self, d: i64) {
        let n = Section::ALL.len() as i64;
        let i = (self.section.index() as i64 + d).rem_euclid(n) as usize;
        self.section = Section::ALL[i];
    }

    /// The rows of the section on screen (the Models section draws its own table instead).
    pub(super) fn setting_rows(&self) -> Vec<Row> {
        let d = &self.cfg.dictation;
        let m = &self.cfg.meeting;
        match self.section {
            Section::General => {
                let shortcut_row = |a: Action, help: &str| {
                    let value = if self.shortcuts.keyboard_blocked() {
                        vec![Span::styled("can't see the keyboard", theme::bold(WARN)), theme::label("   allow your terminal under Input Monitoring")]
                    } else if self.capturing == Some(a) {
                        vec![Span::styled("● press the new shortcut now…", theme::bold(WARN))]
                    } else {
                        match self.shortcuts.get(a) {
                            Some(s) => vec![theme::keycap(&key_label(&s)), theme::dim(&format!("   {}", s.describe()))],
                            None => vec![theme::dim("off")],
                        }
                    };
                    Row::new(format!("{} shortcut", a.label()), value, help, Act::Shortcut(a))
                };
                let cleanup_model = self.llm.model(Role::Cleanup);
                let has_model = self.cfg.llm.provider != "none" && !cleanup_model.is_empty() && cleanup_model != "none";
                let cleanup = if has_model {
                    on_off(d.cleanup, &format!("with {}", short_model(&cleanup_model)))
                } else {
                    vec![Span::styled("no model set", theme::fg(WARN)), theme::label("   pick one under Models")]
                };
                vec![
                    shortcut_row(
                        Action::Dictation,
                        "Hold it to talk and let go to paste. Or tap it to talk hands-free: whisp finishes when you pause (see Finish on a pause), or tap it again. Enter records a new one, e types it, x turns it off, d restores the default.",
                    )
                    .group("Shortcuts"),
                    shortcut_row(
                        Action::Meeting,
                        "Starts recording a meeting from any app; press it again to stop and write the notes. Enter records a new one, e types it, x turns it off, d restores the default.",
                    ),
                    Row::new(
                        "Clean up dictation",
                        cleanup,
                        "Sends the text (never the audio) to your organization's model to remove filler words and fix punctuation before pasting. Off pastes exactly what Whisper heard.",
                        Act::Cleanup,
                    )
                    .group("Dictation"),
                    Row::new(
                        "Language",
                        vec![Span::styled(lang_name(&d.language), theme::bold(theme::FG))],
                        "The language you dictate in. Detect is slower and can mistake one language for another, so pick yours if you always use the same one.",
                        Act::DictLang,
                    ),
                    Row::new(
                        "Finish on a pause",
                        if d.auto_stop_seconds > 0.0 {
                            on_off(true, &format!("after {} s of quiet, in hands-free dictation", secs(d.auto_stop_seconds)))
                        } else {
                            on_off(false, "tap the shortcut again to finish")
                        },
                        "Tap the shortcut (instead of holding it) to dictate hands-free. whisp then finishes by itself once you stop talking for this long, and pastes. Enter changes it: 1.5, 2, 3 or 5 seconds, or off.",
                        Act::AutoStop,
                    ),
                    Row::new(
                        "Only my voice",
                        if d.only_my_voice {
                            on_off(true, &format!("{}: drops voices {} dB quieter than yours", only_me_name(d.background_db), secs(d.background_db)))
                        } else {
                            on_off(false, "every voice the microphone hears is typed")
                        },
                        "For a busy office: whisp drops voices quieter than yours, like people behind you, and once it knows your voice, other voices close by. Enter: strict (8 dB), normal (12), gentle (18), off. Strict if colleagues still get typed, gentle if your soft words go missing.",
                        Act::OnlyMe,
                    ),
                    Row::new(
                        "Names on this Mac",
                        on_off(d.mac_words, "your apps, tools and projects are expected by name"),
                        "Whisper is older than many apps and writes the nearest word it knows (Cloud for Claude). whisp tells it the names of the apps, command-line tools and projects on this Mac, for dictation and the agent. For other words, use the Dictionary.",
                        Act::MacWords,
                    ),
                    Row::new(
                        "Words as you speak",
                        on_off(d.live_preview, "shown while you talk, then replaced by the final text"),
                        "Re-reads the last few seconds about once a second so the words appear while you speak. Uses a little more of the Mac while you talk; the pasted text is always the full, careful pass.",
                        Act::LivePreview,
                    ),
                    Row::new(
                        "Floating overlay",
                        on_off(d.overlay, "a small panel over every app while you dictate"),
                        "Shows the level, the words, the pause countdown and what was pasted, at the bottom of the screen, whichever app you are in.",
                        Act::Overlay,
                    ),
                    Row::new(
                        "Sounds",
                        on_off(d.sounds, "a soft tick when recording starts and stops"),
                        "Plays a short sound when the microphone opens and closes. Applies when whisp next starts.",
                        Act::Sounds,
                    ),
                ]
            }
            Section::Models => Vec::new(),
            Section::You => {
                let unset = m.my_name == "Me";
                let name = if unset {
                    vec![Span::styled("not set", theme::bold(WARN)), theme::label("   press Enter to type it")]
                } else {
                    vec![Span::styled(m.my_name.clone(), theme::bold(OK))]
                };
                let heard = if m.name_heard_as.is_empty() {
                    vec![theme::dim("none yet: nicknames, other spellings, Hindi script")]
                } else {
                    m.name_heard_as.iter().flat_map(|h| [theme::chip(h, ACCENT2), Span::raw(" ")]).collect()
                };
                let test = match &self.name_test {
                    super::NameTest::Listening(t) => {
                        let left = super::NAME_TEST_SECONDS.saturating_sub(t.elapsed().as_secs());
                        vec![Span::styled(format!("● listening, say your name… {left}"), theme::bold(theme::BAD))]
                    }
                    _ => vec![theme::label("record yourself saying it")],
                };
                let mut rows = vec![
                    Row::new(
                        "Your name",
                        name,
                        "How you appear in transcripts, and the name alerts listen for in calls.",
                        Act::Name,
                    )
                    .group("Name"),
                    Row::new(
                        "Also heard as",
                        heard,
                        "Other ways your name is said or spelled. Alerts listen for these too. Separate them with commas.",
                        Act::HeardAs,
                    ),
                    Row::new(
                        "Test how it sounds",
                        test,
                        "Records 3 seconds of you saying your name and shows what Whisper writes. If it hears something else, whisp offers to listen for that too.",
                        Act::TestName,
                    ),
                    Row::new(
                        "Name alerts",
                        on_off(m.alert_on_name, "a catch-up over every app when your name is said"),
                        "When someone in a call says your name, whisp shows what you were asked and what was said just before, so you can answer without asking them to repeat.",
                        Act::Alerts,
                    ),
                    Row::new(
                        "Catch-up covers",
                        vec![Span::styled(format!("last {} minutes", m.catch_up_minutes), theme::bold(theme::FG))],
                        "How much of the call a catch-up summarises. Enter changes it.",
                        Act::CatchUp,
                    ),
                ];
                let known = &self.my_voice;
                let mine = match known.state {
                    State::Sure => vec![Span::styled("● ", theme::fg(OK)), theme::label("known")],
                    State::Likely => vec![theme::label(&format!("nearly known: {} of {} recordings agree", known.agree, known.heard))],
                    State::Learning => vec![theme::dim("learning: a few more dictations or requests, at different times")],
                    State::None if d.only_my_voice => vec![theme::dim("learned from your next dictations and requests")],
                    State::None => vec![theme::dim("not learned: Only my voice is off")],
                };
                rows.push(
                    Row::new(
                        "Your voice",
                        mine,
                        "With Only my voice on, whisp learns your voice from what you dictate and ask the agent. Dictation then drops other voices close to the microphone, and the agent tells you from other people from the first word. `whisp agent voice` teaches it in 30 seconds. Only numbers describing the voice are kept, never audio. x forgets it, and whisp learns it again.",
                        Act::MyVoice,
                    )
                    .group("Voices whisp knows"),
                );
                if self.voices.voices.is_empty() {
                    rows.push(
                        Row::new(
                            "No other voices yet",
                            vec![theme::dim("name speakers in a note (Notes, then s)")],
                            "After a call, open its note and press s to name Speaker 1, Speaker 2… whisp remembers each voice and names it in later meetings. Only numbers describing the voice are kept, never audio.",
                            Act::Info,
                        ),
                    );
                } else {
                    for (name, v) in &self.voices.voices {
                        let row = Row::new(
                            name.clone(),
                            vec![
                                Span::styled("● ", ratatui::style::Style::new().fg(theme::speaker(name, &m.my_name))),
                                theme::label(&format!("learned from {} meeting{}", v.samples, if v.samples == 1 { "" } else { "s" })),
                            ],
                            "whisp names this voice in new meetings. x forgets it (their past notes keep the name).",
                            Act::Voice(name.clone()),
                        );
                        rows.push(row);
                    }
                }
                rows
            }
            Section::Dictionary => {
                let mut rows = Vec::new();
                for (i, w) in d.words.iter().enumerate() {
                    let row = Row::new(
                        w.clone(),
                        Vec::new(),
                        "Whisper expects this word, and the cleanup spells it this way. Enter edits it, x removes it.",
                        Act::Word(i),
                    );
                    rows.push(if i == 0 { row.group("Words and names") } else { row });
                }
                let add = Row::new(
                    "+ Add words",
                    vec![theme::dim("Kubernetes, Kshitij, Bedrock…")],
                    "Names and terms Whisper should expect. Type several at once, separated by commas.",
                    Act::AddWord,
                );
                rows.push(if d.words.is_empty() { add.group("Words and names") } else { add });
                for (i, (h, w)) in d.replacements.iter().enumerate() {
                    let row = Row::new(
                        h.clone(),
                        vec![Span::styled("→  ", theme::fg(ACCENT2)), Span::styled(w.clone(), theme::bold(OK))],
                        "Whenever Whisper writes the left side, whisp writes the right side instead: whole words, any capitalisation. Enter edits it, x removes it.",
                        Act::Replacement(h.clone()),
                    );
                    rows.push(if i == 0 { row.group("Replacements") } else { row });
                }
                let add = Row::new(
                    "+ Add a replacement",
                    vec![theme::dim("cube control = kubectl")],
                    "For words Whisper keeps getting wrong. Type it as  heard = written.",
                    Act::AddReplacement,
                );
                rows.push(if d.replacements.is_empty() { add.group("Replacements") } else { add });
                rows
            }
            Section::Meetings => {
                let voices = if !m.speakers {
                    on_off(false, "remote people are all \"Others\"")
                } else if Diarizer::available(&self.cfg.models) {
                    on_off(true, &format!("{} voice{} known by name", self.voices.voices.len(), if self.voices.voices.len() == 1 { "" } else { "s" }))
                } else {
                    let mut v = theme::switch(true);
                    v.push(Span::styled("   needs the voice models: whisp models pull", theme::fg(WARN)));
                    v
                };
                vec![
                    Row::new(
                        "Record calls",
                        on_off(m.auto_record, if m.auto_record { "automatically, when a call starts" } else { "only when you start it" }),
                        "Starts recording on its own when a call starts in Teams, Zoom, Google Meet, Slack or Webex, and writes the notes when the call ends. Applies when whisp next starts.",
                        Act::AutoRecord,
                    )
                    .group("Recording"),
                    Row::new(
                        "Live captions",
                        on_off(m.captions, "a floating panel with what is being said"),
                        "While a call is recorded, a small panel over every app shows the last line and the words said now, with who said them. whisp asks macOS to keep it out of screen shares; check once before you present. From the next call.",
                        Act::Captions,
                    ),
                    Row::new(
                        "Tell voices apart",
                        voices,
                        "After a call, whisp separates the remote voices into Speaker 1, Speaker 2… and uses names it has learned. Runs on this Mac.",
                        Act::Speakers,
                    ),
                    Row::new(
                        "Meeting language",
                        vec![Span::styled(lang_name(&m.language), theme::bold(theme::FG))],
                        "Detect works out English or Hindi for each turn, for calls that mix both.",
                        Act::MeetLang,
                    ),
                    Row::new(
                        "Notes folder",
                        vec![Span::styled(tilde(&m.notes_dir), theme::fg(theme::SKY))],
                        "Where meeting notes are written, as Markdown. Enter opens the folder in Finder.",
                        Act::NotesDir,
                    )
                    .group("Notes"),
                ]
            }
            Section::About => {
                let ok = |b: bool| if b { Span::styled("✓ ", theme::bold(OK)) } else { Span::styled("✗ ", theme::bold(WARN)) };
                let speech = self.cfg.models.whisper_path().exists();
                let voices_ready = Diarizer::available(&self.cfg.models);
                let update = match status::snapshot().update {
                    Some(status::Update::Available(v)) => vec![Span::styled(format!("{v} is out"), theme::bold(theme::SKY)), theme::label("   run  whisp update")],
                    Some(status::Update::Installing(v)) => vec![Span::styled(format!("installing {v}…"), theme::fg(WARN))],
                    Some(status::Update::Installed(v)) => vec![Span::styled(format!("{v} installed"), theme::bold(OK)), theme::label("   restart whisp to use it")],
                    Some(status::Update::Failed(e)) => vec![Span::styled(format!("could not update: {e}"), theme::fg(theme::BAD))],
                    None => vec![theme::label("checked once a day"), theme::dim("   whisp update checks now")],
                };
                let cfg_path = self.cfg_path.clone().unwrap_or_else(crate::config::config_path);
                let mut rows = vec![
                    Row::new(
                        "whisp",
                        vec![Span::styled(format!("v{}", env!("CARGO_PKG_VERSION")), theme::bold(ACCENT))],
                        "Local dictation and meeting notes for macOS.",
                        Act::Info,
                    )
                    .group("Version"),
                    Row::new("Updates", update, "whisp checks for a new version once a day. whisp update installs it.", Act::Update),
                    Row::new(
                        "New versions",
                        vec![Span::styled(update_mode_name(&self.cfg.update.auto).to_owned(), theme::bold(theme::FG))],
                        "What whisp does when a new version is out: install it by itself (it is used from the next start), only tell you, or not check at all. Applies when whisp next starts.",
                        Act::UpdateMode,
                    ),
                    Row::new(
                        "Speech model",
                        vec![ok(speech), theme::label(&self.cfg.models.whisper)],
                        "Whisper, running on this Mac. whisp models pull downloads it.",
                        Act::Info,
                    )
                    .group(if cfg!(target_os = "macos") { "On this Mac" } else { "On this computer" }),
                    Row::new(
                        "Model for Hindi",
                        match self.cfg.models.hindi_path() {
                            Some(p) if p.exists() => vec![ok(true), theme::label(&self.cfg.models.hindi)],
                            Some(_) => vec![theme::label("comes with the first Hindi in a meeting")],
                            None => vec![theme::label("off")],
                        },
                        "A second Whisper that gets more of the Hindi in a meeting right, about 570 MB. whisp downloads it the first time a meeting has Hindi in it; whisp models pull --hindi downloads it now.",
                        Act::Info,
                    ),
                    Row::new(
                        "Voice models",
                        vec![ok(voices_ready), theme::label(if voices_ready { "ready" } else { "not downloaded" })],
                        "Two small models that tell speakers apart and recognise voices. whisp models pull downloads them.",
                        Act::Info,
                    ),
                    Row::new(
                        "Config file",
                        vec![Span::styled(tilde(&cfg_path), theme::fg(theme::SKY))],
                        "Every setting, as TOML. Enter opens it. No credentials ever go in it.",
                        Act::OpenConfig,
                    ),
                    Row::new(
                        "Model access",
                        vec![theme::label(&self.llm.describe())],
                        "Bedrock through the AWS profile on this Mac (SSO or keys you already have), or, on a Mac without it, the Claude Code signed in here. `provider = \"openai\"` uses your own server, or a model on this Mac. whisp never stores credentials.",
                        Act::Info,
                    )
                    .group("Privacy"),
                    Row::new(
                        "What leaves this Mac",
                        vec![theme::label("text only, to your organization's model")],
                        "Audio is transcribed here and never sent anywhere. Usage stats count words and times, never what you said. This session's history is kept in memory only.",
                        Act::Info,
                    ),
                ];
                if crate::usage::available() {
                    let value = match self.cfg.usage.share.trim() {
                        "yes" => Span::styled("on", theme::bold(OK)),
                        "no" => theme::label("off"),
                        _ => Span::styled("off   not answered yet", theme::bold(theme::SKY)),
                    };
                    rows.push(Row::new(
                        "Share how whisp does",
                        vec![value],
                        "Once a day, sends whisp's developer numbers: words you had to fix, crashes, which parts you use. Never what you said, wrote or asked, and no names. It shows them what to repair and what to build. whisp usage prints exactly what goes out.",
                        Act::ShareUsage,
                    ));
                }
                rows
            }
        }
    }

    pub(super) fn settings_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab | KeyCode::Right => return self.next_section(1),
            KeyCode::BackTab | KeyCode::Left => return self.next_section(-1),
            _ => {}
        }
        if self.section == Section::Models {
            self.models_key(key);
            return;
        }
        let rows = self.setting_rows();
        let idx = self.section.index();
        let sel = self.rows_sel[idx].min(rows.len().saturating_sub(1));
        self.rows_sel[idx] = sel;
        let act = rows.get(sel).map(|r| r.act.clone());
        drop(rows);
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.rows_sel[idx] = (sel + 1).min(self.setting_rows().len().saturating_sub(1)),
            KeyCode::Up | KeyCode::Char('k') => self.rows_sel[idx] = sel.saturating_sub(1),
            KeyCode::Home => self.rows_sel[idx] = 0,
            KeyCode::End => self.rows_sel[idx] = self.setting_rows().len().saturating_sub(1),
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(a) = act {
                    self.activate(a);
                }
            }
            KeyCode::Char('e') => match act {
                Some(Act::Shortcut(a)) => {
                    self.buffer = self.shortcuts.get(a).map(|s| s.to_string()).unwrap_or_default();
                    self.input = Input::Shortcut(a);
                }
                Some(a) => self.activate(a),
                None => {}
            },
            KeyCode::Char('x') | KeyCode::Delete | KeyCode::Backspace => match act {
                Some(Act::Shortcut(a)) => self.set_shortcut(a, None),
                Some(Act::Word(i)) => {
                    let mut words = self.cfg.dictation.words.clone();
                    if i < words.len() {
                        let w = words.remove(i);
                        self.store_words(words, format!("Removed {w}"));
                    }
                }
                Some(Act::Replacement(h)) => {
                    let mut map = self.cfg.dictation.replacements.clone();
                    map.remove(&h);
                    self.store_replacements(map, format!("Removed {h}"));
                }
                Some(Act::Voice(name)) => self.forget_voice(&name),
                Some(Act::MyVoice) => self.forget_my_voice(),
                _ => {}
            },
            KeyCode::Char('d') => {
                if let Some(Act::Shortcut(a)) = act {
                    let default = Config::default();
                    let text = match a {
                        Action::Dictation => default.dictation.hotkey,
                        Action::Meeting => default.meeting.hotkey,
                        Action::Agent => default.agent.hotkey,
                    };
                    self.set_shortcut(a, Shortcut::parse(&text).ok());
                }
            }
            KeyCode::Char('a') if self.section == Section::Dictionary => self.activate(Act::AddWord),
            KeyCode::Char('r') if self.section == Section::Dictionary => self.activate(Act::AddReplacement),
            KeyCode::Char('t') if self.section == Section::You => self.test_name(),
            _ => {}
        }
    }

    /// Selects the row with this action in its section, if it is there.
    pub(super) fn select_row(&mut self, act: &Act) {
        if let Some(i) = self.setting_rows().iter().position(|r| &r.act == act) {
            self.rows_sel[self.section.index()] = i;
        }
    }

    /// What Enter does on a row.
    pub(super) fn activate(&mut self, act: Act) {
        match act {
            Act::Shortcut(a) => self.capture_shortcut(a),
            Act::Cleanup => {
                let model = self.llm.model(Role::Cleanup);
                if !self.cfg.dictation.cleanup && (self.cfg.llm.provider == "none" || model.is_empty() || model == "none") {
                    self.section = Section::Models;
                    self.notify_tone("Pick a cleanup model first: select one and press c", Tone::Warn);
                    return;
                }
                let on = !self.cfg.dictation.cleanup;
                self.save_flag("dictation", "cleanup", on, "Cleanup", "from the next dictation", |c| c.dictation.cleanup = on);
            }
            Act::Sounds => {
                let on = !self.cfg.dictation.sounds;
                self.save_flag("dictation", "sounds", on, "Sounds", "when whisp next starts", |c| c.dictation.sounds = on);
            }
            Act::DictLang => {
                let l = next_lang(&self.cfg.dictation.language);
                self.save_text("dictation", "language", l, &format!("Dictation language: {}", lang_name(l)), "from the next dictation", |c| {
                    c.dictation.language = l.into()
                });
            }
            Act::MeetLang => {
                let l = next_lang(&self.cfg.meeting.language);
                self.save_text("meeting", "language", l, &format!("Meeting language: {}", lang_name(l)), "from the next call", |c| {
                    c.meeting.language = l.into()
                });
            }
            Act::Name => {
                self.buffer = if self.cfg.meeting.my_name == "Me" { String::new() } else { self.cfg.meeting.my_name.clone() };
                self.input = Input::MyName;
            }
            Act::HeardAs => {
                self.buffer = self.cfg.meeting.name_heard_as.join(", ");
                self.input = Input::HeardAs;
            }
            Act::TestName => self.test_name(),
            Act::Alerts => {
                let on = !self.cfg.meeting.alert_on_name;
                self.save_flag("meeting", "alert_on_name", on, "Name alerts", "from the next call", |c| c.meeting.alert_on_name = on);
            }
            Act::CatchUp => {
                let cur = self.cfg.meeting.catch_up_minutes;
                let next = CATCH_UP.iter().copied().find(|m| *m > cur).unwrap_or(CATCH_UP[0]);
                let saved = crate::config::save_setting_item(
                    self.cfg_path.as_deref(),
                    "meeting",
                    "catch_up_minutes",
                    toml_edit::value(i64::from(next)),
                );
                self.cfg = crate::config::update_live(&self.cfg, |c| c.meeting.catch_up_minutes = next);
                self.after_save(saved, &format!("Catch-ups cover the last {next} minutes"), "from the next call");
            }
            Act::AutoStop => {
                let cur = self.cfg.dictation.auto_stop_seconds;
                let i = AUTO_STOP.iter().position(|s| (s - cur).abs() < 0.05).map(|i| i + 1).unwrap_or(0);
                let next = AUTO_STOP[i % AUTO_STOP.len()];
                let saved = crate::config::save_setting_item(
                    self.cfg_path.as_deref(),
                    "dictation",
                    "auto_stop_seconds",
                    toml_edit::value(f64::from(next)),
                );
                self.cfg = crate::config::update_live(&self.cfg, |c| c.dictation.auto_stop_seconds = next);
                let what = if next > 0.0 { format!("Hands-free finishes after {} s of quiet", secs(next)) } else { "Hands-free finishes when you tap again".to_owned() };
                self.after_save(saved, &what, "from the next dictation");
            }
            Act::MacWords => {
                let on = !self.cfg.dictation.mac_words;
                self.save_flag("dictation", "mac_words", on, "Names on this Mac", "from the next dictation", |c| c.dictation.mac_words = on);
            }
            Act::LivePreview => {
                let on = !self.cfg.dictation.live_preview;
                self.save_flag("dictation", "live_preview", on, "Words as you speak", "from the next dictation", |c| c.dictation.live_preview = on);
            }
            Act::Overlay => {
                let on = !self.cfg.dictation.overlay;
                self.save_flag("dictation", "overlay", on, "Floating overlay", "from the next dictation", |c| c.dictation.overlay = on);
            }
            Act::UpdateMode => {
                let cur = self.cfg.update.auto.clone();
                let i = UPDATE_MODES.iter().position(|(m, _)| *m == cur).map(|i| i + 1).unwrap_or(0);
                let (mode, name) = UPDATE_MODES[i % UPDATE_MODES.len()];
                self.save_text("update", "auto", mode, &format!("New versions: {name}"), "when whisp next starts", |c| c.update.auto = mode.into());
            }
            Act::ShareUsage => {
                let on = self.cfg.usage.share.trim() != "yes";
                let (value, what) = if on { ("yes", "Sharing how whisp does: on") } else { ("no", "Sharing how whisp does: off") };
                self.save_text("usage", "share", value, what, "from now on", |c| c.usage.share = value.into());
            }
            Act::Speakers => {
                let on = !self.cfg.meeting.speakers;
                self.save_flag("meeting", "speakers", on, "Telling voices apart", "from the next call", |c| c.meeting.speakers = on);
            }
            Act::Captions => {
                let on = !self.cfg.meeting.captions;
                self.save_flag("meeting", "captions", on, "Live captions", "from the next call", |c| c.meeting.captions = on);
            }
            Act::AutoRecord => {
                let on = !self.cfg.meeting.auto_record;
                self.save_flag("meeting", "auto_record", on, "Recording calls automatically", "when whisp next starts", |c| {
                    c.meeting.auto_record = on
                });
            }
            Act::NotesDir => {
                let dir = self.cfg.meeting.notes_dir.clone();
                let _ = crate::folders::create(&dir);
                crate::os::open(&dir);
            }
            Act::Voice(_) | Act::MyVoice => self.notify("x forgets this voice"),
            Act::OnlyMe => {
                let d = &self.cfg.dictation;
                // strict → normal → gentle → off → strict
                let next = if !d.only_my_voice {
                    Some(ONLY_ME[0].0)
                } else {
                    ONLY_ME.iter().map(|(db, _)| *db).find(|db| *db > d.background_db + 0.5)
                };
                let on = next.is_some();
                let db = next.unwrap_or(d.background_db);
                let mut saved = crate::config::save_setting_item(self.cfg_path.as_deref(), "dictation", "only_my_voice", toml_edit::value(on));
                if on && saved.is_ok() {
                    saved = crate::config::save_setting_item(
                        self.cfg_path.as_deref(),
                        "dictation",
                        "background_db",
                        toml_edit::value(f64::from(db)),
                    );
                }
                self.cfg = crate::config::update_live(&self.cfg, |c| {
                    c.dictation.only_my_voice = on;
                    c.dictation.background_db = db;
                });
                let what = if on { format!("Only my voice: {}", only_me_name(db)) } else { "Only my voice off".to_owned() };
                self.after_save(saved, &what, "from the next dictation");
            }
            Act::Word(i) => {
                if let Some(w) = self.cfg.dictation.words.get(i) {
                    self.buffer = w.clone();
                    self.input = Input::DictWord(Some(i));
                }
            }
            Act::Replacement(h) => {
                if let Some(w) = self.cfg.dictation.replacements.get(&h) {
                    self.buffer = format!("{h} = {w}");
                    self.input = Input::DictReplacement(Some(h));
                }
            }
            Act::AddWord => {
                self.buffer.clear();
                self.input = Input::DictWord(None);
            }
            Act::AddReplacement => {
                self.buffer.clear();
                self.input = Input::DictReplacement(None);
            }
            Act::OpenConfig => {
                let path = self.cfg_path.clone().unwrap_or_else(crate::config::config_path);
                if !path.exists() {
                    let _ = Config::write_default();
                }
                crate::os::edit(&path);
            }
            Act::Update => match status::snapshot().update {
                Some(status::Update::Available(v)) => self.notify_tone(format!("Run  whisp update  in a terminal to install {v}"), Tone::Info),
                _ => self.notify_tone("whisp checks for updates once a day; whisp update checks now", Tone::Info),
            },
            Act::Info => {}
        }
    }

    /// Waits for the user to press a new shortcut (the key listener catches it).
    pub(super) fn capture_shortcut(&mut self, action: Action) {
        // Recording a key goes through the same keyboard watch, so it could never finish.
        if self.shortcuts.keyboard_blocked() {
            self.notify_tone(crate::shortcut::keyboard_blocked_help(), Tone::Bad);
            return;
        }
        self.capturing = Some(action);
        let tx = self.tx.clone();
        if let Some(r) = self.remote.clone() {
            // Whisp.app's engine watches the keyboard; it hands back the next shortcut pressed.
            std::thread::spawn(move || {
                let pressed = r.capture().unwrap_or_else(|e| {
                    log::warn!("recording the shortcut: {e:#}");
                    None
                });
                let _ = tx.send(Msg::Captured(action, pressed));
            });
            return;
        }
        self.shortcuts.start_capture(move |pressed| {
            let _ = tx.send(Msg::Captured(action, pressed));
        });
    }

    pub(super) fn cancel_capture(&self) {
        self.shortcuts.cancel_capture();
        if let Some(r) = &self.remote {
            let _ = r.request("capture_cancel", serde_json::json!({}));
        }
    }

    fn save_flag(&mut self, section: &str, key: &str, on: bool, what: &str, when: &str, set: impl FnOnce(&mut Config)) {
        let saved = crate::config::save_setting_item(self.cfg_path.as_deref(), section, key, toml_edit::value(on));
        self.cfg = crate::config::update_live(&self.cfg, set);
        self.after_save(saved, &format!("{what} {}", if on { "on" } else { "off" }), when);
    }

    fn save_text(&mut self, section: &str, key: &str, value: &str, what: &str, when: &str, set: impl FnOnce(&mut Config)) {
        let saved = crate::config::save_setting(self.cfg_path.as_deref(), section, key, value);
        self.cfg = crate::config::update_live(&self.cfg, set);
        self.after_save(saved, what, when);
    }

    fn after_save(&mut self, saved: anyhow::Result<std::path::PathBuf>, what: &str, when: &str) {
        match saved {
            Ok(_) => self.notify_tone(format!("{what} (saved, {when})"), Tone::Good),
            Err(e) if e.is::<crate::managed::Refused>() => self.notify_tone(format!("Not changed: {e}"), Tone::Warn),
            Err(e) => self.notify_tone(format!("{what} for now, but not saved: {e:#}"), Tone::Bad),
        }
    }

    fn forget_my_voice(&mut self) {
        match crate::myvoice::forget() {
            Ok(()) => self.notify_tone("Forgot your voice: whisp learns it again from your next dictations", Tone::Good),
            Err(e) => self.notify_tone(format!("Could not save: {e:#}"), Tone::Bad),
        }
        self.voices = crate::voices::Voices::load();
        self.my_voice = crate::myvoice::known();
    }

    fn forget_voice(&mut self, name: &str) {
        // Read the file again, so your own voice learned since this screen loaded it is kept.
        self.voices = crate::voices::Voices::load();
        self.voices.forget(name);
        // The terms they use go with the voice.
        let mut profiles = crate::profiles::Profiles::load();
        if profiles.forget(name) {
            if let Err(e) = profiles.save() {
                log::warn!("terms {name} used not forgotten: {e:#}", name = crate::logfile::private(&name));
            }
        }
        match self.voices.save() {
            Ok(()) => self.notify_tone(format!("Forgot {name}'s voice"), Tone::Good),
            Err(e) => self.notify_tone(format!("Could not save: {e:#}"), Tone::Bad),
        }
        let len = self.setting_rows().len();
        let i = self.section.index();
        self.rows_sel[i] = self.rows_sel[i].min(len.saturating_sub(1));
    }

    /// Uses a new shortcut at once and saves it in the config file.
    pub(super) fn set_shortcut(&mut self, action: Action, shortcut: Option<Shortcut>) {
        if action == Action::Meeting && shortcut.is_some_and(|s| s.is_hold()) {
            let example = if cfg!(target_os = "macos") { "ctrl+option+m" } else { "ctrl+alt+m" };
            self.notify_tone(format!("A modifier on its own only works for dictation: add a key, like {example}"), Tone::Warn);
            return;
        }
        if let Err(e) = self.shortcuts.set(action, shortcut) {
            self.notify_tone(format!("{e:#}"), Tone::Bad);
            return;
        }
        if let Some(r) = &self.remote {
            if let Err(e) = r.set_shortcut(action, shortcut) {
                self.notify_tone(format!("Whisp.app did not take the shortcut: {e:#}"), Tone::Bad);
            }
        }
        let text = shortcut.map(|s| s.to_string()).unwrap_or_default();
        let shown = shortcut.map(|s| key_label(&s)).unwrap_or_else(|| "off".into());
        let what = action.label();
        match crate::config::save_setting(self.cfg_path.as_deref(), action.section(), "hotkey", &text) {
            Ok(_) => self.notify_tone(format!("{what} shortcut: {shown} (saved)"), Tone::Good),
            Err(e) => self.notify_tone(format!("{what} shortcut is {shown} now, but not saved: {e:#}"), Tone::Bad),
        }
    }

    pub(super) fn save_my_name(&mut self, name: &str) {
        if name.is_empty() {
            self.notify("Name unchanged");
            return;
        }
        let saved = crate::config::save_setting(self.cfg_path.as_deref(), "meeting", "my_name", name);
        self.cfg = crate::config::update_live(&self.cfg, |c| c.meeting.my_name = name.to_owned());
        match saved {
            Ok(_) => self.notify_tone(format!("Hello, {name}. Next: test how Whisper hears your name"), Tone::Good),
            Err(e) => self.notify_tone(format!("Using {name} now, but not saved: {e:#}"), Tone::Bad),
        }
        self.refresh_summary();
        if self.screen == super::Screen::Settings && self.section == Section::You {
            self.select_row(&Act::TestName);
        }
    }

    pub(super) fn save_heard_as(&mut self, list: Vec<String>) {
        let mut arr = toml_edit::Array::new();
        for h in &list {
            arr.push(h.as_str());
        }
        let saved = crate::config::save_setting_item(self.cfg_path.as_deref(), "meeting", "name_heard_as", toml_edit::value(arr));
        let shown = if list.is_empty() { "nothing else".to_owned() } else { list.join(", ") };
        self.cfg = crate::config::update_live(&self.cfg, |c| c.meeting.name_heard_as = list);
        match saved {
            Ok(_) => self.notify_tone(format!("Also listening for: {shown} (saved)"), Tone::Good),
            Err(e) => self.notify_tone(format!("Listening for {shown} now, but not saved: {e:#}"), Tone::Bad),
        }
    }

    // ---------- dictionary ----------

    /// Adds the typed words (comma-separated), or changes the word at `row` (empty removes it).
    pub(super) fn save_dict_word(&mut self, row: Option<usize>, text: &str) {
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
            (Some(_), true) => "Word removed".to_owned(),
            (_, true) => {
                self.notify_tone("Already in your dictionary", Tone::Info);
                return;
            }
            (Some(_), false) => format!("Changed to {}", added.join(", ")),
            (None, false) => format!("Added {}", added.join(", ")),
        };
        self.store_words(words, what);
    }

    /// Adds or changes a replacement typed as "heard = written".
    pub(super) fn save_dict_replacement(&mut self, old: Option<String>, text: &str) {
        let mut map = self.cfg.dictation.replacements.clone();
        if text.trim().is_empty() {
            if let Some(h) = old {
                map.remove(&h);
                self.store_replacements(map, format!("Removed {h}"));
            }
            return;
        }
        let Some((heard, written)) = crate::dictionary::parse_replacement(text) else {
            self.notify_tone("Type it as  heard = written,  like  cube control = kubectl", Tone::Warn);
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

    /// Changes the dictionary here and puts it in force for the rest of whisp.
    fn set_dictation(&mut self, f: impl FnOnce(&mut crate::config::Dictation)) {
        let mut d = self.cfg.dictation.clone();
        f(&mut d);
        self.cfg = crate::config::update_live(&self.cfg, |c| c.dictation = d);
    }

    fn after_dict_change(&mut self, saved: anyhow::Result<std::path::PathBuf>, what: String) {
        if self.section == Section::Dictionary {
            let len = self.setting_rows().len();
            let i = self.section.index();
            self.rows_sel[i] = self.rows_sel[i].min(len.saturating_sub(1));
        }
        self.after_save(saved, &what, "used from the next dictation");
    }

    // ---------- models ----------

    fn models_key(&mut self, key: KeyEvent) {
        let len = self.visible_models().len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => move_sel(&mut self.models_state, len, 1),
            KeyCode::Up | KeyCode::Char('k') => move_sel(&mut self.models_state, len, -1),
            KeyCode::PageDown => move_sel(&mut self.models_state, len, 15),
            KeyCode::PageUp => move_sel(&mut self.models_state, len, -15),
            KeyCode::Char('/') => self.input = Input::ModelFilter,
            KeyCode::Char('i') => {
                self.buffer.clear();
                self.input = Input::CustomModel;
            }
            KeyCode::Char('r') => {
                self.load_models();
                self.notify("Listing models again…");
            }
            KeyCode::Char('c') | KeyCode::Enter => self.pick(Role::Cleanup),
            KeyCode::Char('n') => self.pick(Role::Notes),
            KeyCode::Char('a') => self.pick_for_agent(),
            KeyCode::Char('h') => self.toggle_agent_thinking(),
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
        let (key, what) = if role == Role::Cleanup { ("cleanup_model", "Cleanup") } else { ("notes_model", "Notes") };
        match crate::config::save_llm_setting(self.cfg_path.as_deref(), key, &id) {
            Ok(_) => self.notify_tone(format!("{what} model: {} (saved)", short_model(&id)), Tone::Good),
            Err(e) => self.notify_tone(format!("Using {id} now, but not saved: {e:#}"), Tone::Bad),
        }
        self.refresh_summary();
    }

    /// The selected model becomes the agent's brain. A Claude Code model (on a Mac without the
    /// AWS profile) switches the agent to Claude Code; any other is called through Bedrock.
    fn pick_for_agent(&mut self) {
        let Some(m) = self.selected_model_info() else { return };
        if !crate::llm::agent_can_use(m.kind) {
            self.notify_tone("The agent works with Bedrock or Claude Code. This model can do cleanup and notes.", Tone::Warn);
            return;
        }
        let claude = m.kind == "claude-code";
        let (key, brain) = if claude { ("claude_code_model", "claude-code") } else { ("model", "bedrock") };
        let saved = crate::config::save_setting(self.cfg_path.as_deref(), "agent", key, &m.id)
            .and_then(|_| crate::config::save_setting(self.cfg_path.as_deref(), "agent", "brain", brain));
        let id = m.id.clone();
        self.cfg = crate::config::update_live(&self.cfg, |c| {
            if claude {
                c.agent.claude_code_model = id.clone();
            } else {
                c.agent.model = id.clone();
            }
            c.agent.brain = brain.to_owned();
        });
        match saved {
            Ok(_) => self.notify_tone(format!("Agent model: {} (saved)", short_model(&id)), Tone::Good),
            Err(e) => self.notify_tone(format!("Agent uses {id} now, but not saved: {e:#}"), Tone::Bad),
        }
        self.restart_agent();
    }

    /// Thinking on (slower, more careful) or off (faster) for the agent.
    fn toggle_agent_thinking(&mut self) {
        let on = !self.cfg.agent.think;
        let saved = crate::config::save_setting_item(self.cfg_path.as_deref(), "agent", "think", toml_edit::value(on));
        self.cfg = crate::config::update_live(&self.cfg, |c| c.agent.think = on);
        let what = if on { "Agent thinking on: slower, more careful" } else { "Agent thinking off: faster" };
        match saved {
            Ok(_) => self.notify_tone(format!("{what} (saved)"), Tone::Good),
            Err(e) => self.notify_tone(format!("{what}, but not saved: {e:#}"), Tone::Bad),
        }
        self.restart_agent();
    }

    /// The model the agent uses with the current settings, for the Models screen.
    pub(super) fn agent_model(&self) -> String {
        let a = &self.cfg.agent;
        let claude = match a.brain.trim().to_lowercase().as_str() {
            "bedrock" => false,
            "claude-code" | "claude_code" | "claude" => true,
            _ => crate::agent::claude_code::find_exe().is_some() && !crate::llm::bedrock_configured(&self.cfg.llm),
        };
        if claude { a.claude_code_model.clone() } else { a.model.clone() }
    }

    /// The model's kind, for the table.
    pub(super) fn model_kind(m: &ModelInfo) -> (&'static str, theme::C) {
        match m.kind {
            "profile" => ("profile", ACCENT2),
            "local" => (if cfg!(target_os = "macos") { "this Mac" } else { "local" }, ACCENT2),
            "openai" => ("server", DIM),
            "claude-code" => ("Claude Code", DIM),
            "custom" => ("typed in", WARN),
            _ => ("on demand", DIM),
        }
    }
}

/// `/Users/me/Notes` → `~/Notes`.
pub(crate) fn tilde(p: &std::path::Path) -> String {
    let s = p.display().to_string();
    match dirs::home_dir().map(|h| h.display().to_string()) {
        Some(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_texts_name_the_system_they_are_read_on() {
        let row = Row::new("Names on this Mac", vec![], "Enter opens the folder in Finder.", Act::Info);
        let (label, help) = if cfg!(target_os = "macos") {
            ("Names on this Mac", "Enter opens the folder in Finder.")
        } else {
            ("Names on this computer", "Enter opens the folder in the file manager.")
        };
        assert_eq!((row.label.as_str(), row.help.as_str()), (label, help));
    }

    #[test]
    fn languages_cycle() {
        assert_eq!(next_lang("en"), "hi");
        assert_eq!(next_lang("auto"), "en");
        assert_eq!(next_lang("fr"), "en");
        assert_eq!(lang_name("hi"), "Hindi");
    }
}
