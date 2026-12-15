//! Live state shown by the terminal UI, plus the recent log lines.

use std::collections::VecDeque;
use std::sync::Mutex;

#[derive(Debug, Clone, Default)]
pub struct LastDictation {
    pub raw: String,
    pub text: String,
    pub speech_ms: u32,
    pub total_ms: u32,
    pub at: String,
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub dictating: bool,
    pub meeting: Option<(String, String)>,
    pub last: Option<LastDictation>,
    pub log: VecDeque<String>,
    /// Your name was said in a call: (who and when, catch-up), newest first.
    pub alerts: Vec<Alert>,
}

#[derive(Debug, Clone)]
pub struct Alert {
    pub title: String,
    pub body: String,
    pub at: std::time::Instant,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
const LOG_LINES: usize = 300;

fn with<R>(f: impl FnOnce(&mut Status) -> R) -> R {
    let mut g = STATUS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Status::default))
}

pub fn snapshot() -> Status {
    with(|s| s.clone())
}

pub fn set_dictating(on: bool) {
    with(|s| s.dictating = on);
}

/// Title and start time of the recording in progress, or None.
pub fn set_meeting(title: Option<String>) {
    let now = chrono::Local::now().format("%H:%M").to_string();
    with(|s| s.meeting = title.map(|t| (t, now)));
}

pub fn set_last_dictation(raw: &str, text: &str, speech_ms: u32, total_ms: u32) {
    let at = chrono::Local::now().format("%H:%M:%S").to_string();
    with(|s| s.last = Some(LastDictation { raw: raw.into(), text: text.into(), speech_ms, total_ms, at }));
}

pub fn push_alert(title: String, body: String) {
    with(|s| {
        s.alerts.insert(0, Alert { title, body, at: std::time::Instant::now() });
        s.alerts.truncate(20);
    });
}

pub fn push_log(line: String) {
    with(|s| {
        if s.log.len() >= LOG_LINES {
            s.log.pop_front();
        }
        s.log.push_back(line);
    });
}

/// Sends whisp's own log lines to the UI instead of the terminal.
pub struct UiLogger {
    pub level: log::LevelFilter,
}

impl log::Log for UiLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= self.level && m.target().starts_with("whisp")
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            let t = chrono::Local::now().format("%H:%M:%S");
            let lvl = match r.level() {
                log::Level::Error => "ERR ",
                log::Level::Warn => "WARN ",
                _ => "",
            };
            push_log(format!("{t} {lvl}{}", r.args()));
        }
    }
    fn flush(&self) {}
}
