//! Live state shown by the terminal UI, plus the recent log lines.

use std::collections::VecDeque;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LastDictation {
    pub raw: String,
    pub text: String,
    pub speech_ms: u32,
    pub total_ms: u32,
    pub at: String,
}

/// Where the dictation in progress is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    #[default]
    Idle,
    /// The microphone is open.
    Listening,
    /// Whisper is turning the recording into text.
    Transcribing,
    /// The organization's model is tidying the text.
    Cleaning,
}

/// The dictation in progress, for the live views (terminal UI and overlay).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Live {
    pub phase: Phase,
    /// When the current phase began.
    #[serde(skip)]
    pub since: Option<std::time::Instant>,
    /// Hands-free (tapped) rather than held.
    pub hands_free: bool,
    /// Microphone level of the last ~100 ms, 0..1 (already scaled for display).
    pub level: f32,
    /// Recent levels, oldest first, for a waveform.
    pub levels: VecDeque<f32>,
    /// Words heard so far, while the user is still speaking.
    pub partial: String,
    /// Seconds of silence left before hands-free dictation finishes on its own.
    pub auto_stop_in: Option<f32>,
}

/// whisp's own updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Update {
    /// A newer version is out (its version).
    Available(String),
    Installing(String),
    /// Installed; takes effect when whisp restarts.
    Installed(String),
    Failed(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub dictating: bool,
    pub live: Live,
    pub meeting: Option<(String, String)>,
    /// The recording in progress keeps everyone in the room (`room.rs`), not only you.
    #[serde(default)]
    pub meeting_room: bool,
    /// When the meeting recording began.
    #[serde(skip)]
    pub meeting_started: Option<std::time::Instant>,
    /// Words being said in the call right now, before their chunk is transcribed ("Others: …").
    pub meeting_partial: Option<String>,
    pub last: Option<LastDictation>,
    /// This session's dictations, newest first. Kept in memory only, never written to disk.
    pub history: VecDeque<LastDictation>,
    pub log: VecDeque<String>,
    /// Your name was said in a call: (who and when, catch-up), newest first.
    pub alerts: Vec<Alert>,
    pub update: Option<Update>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Alert {
    pub title: String,
    pub body: String,
    #[serde(skip, default = "std::time::Instant::now")]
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

/// Puts another process's status in place of this one's (the terminal mirroring Whisp.app).
pub fn replace(s: Status) {
    with(|mine| *mine = s);
}

/// The status as JSON for another process. Instants travel as ages in milliseconds.
pub fn to_wire(s: &Status) -> serde_json::Value {
    let age = |i: Instant| i.elapsed().as_millis() as u64;
    serde_json::json!({
        "status": s,
        "since_ms": s.live.since.map(age),
        "meeting_ms": s.meeting_started.map(age),
        "alert_ms": s.alerts.iter().map(|a| age(a.at)).collect::<Vec<_>>(),
    })
}

pub fn from_wire(v: serde_json::Value) -> Option<Status> {
    let back = |key: &str| v.get(key).and_then(serde_json::Value::as_u64).and_then(|ms| Instant::now().checked_sub(Duration::from_millis(ms)));
    let mut s: Status = serde_json::from_value(v.get("status")?.clone()).ok()?;
    s.live.since = back("since_ms");
    s.meeting_started = back("meeting_ms");
    if let Some(ages) = v.get("alert_ms").and_then(serde_json::Value::as_array) {
        for (a, ms) in s.alerts.iter_mut().zip(ages) {
            if let Some(at) = ms.as_u64().and_then(|ms| Instant::now().checked_sub(Duration::from_millis(ms))) {
                a.at = at;
            }
        }
    }
    Some(s)
}

const HISTORY: usize = 100;
const LEVELS: usize = 120;

pub fn set_dictating(on: bool) {
    with(|s| {
        s.dictating = on;
        if on {
            s.live = Live { phase: Phase::Listening, since: Some(std::time::Instant::now()), ..Live::default() };
        } else if s.live.phase == Phase::Listening {
            set_phase_in(s, Phase::Transcribing);
        }
    });
}

/// A dictation has the microphone: what is said now is typed.
pub fn dictating() -> bool {
    with(|s| s.dictating)
}

fn set_phase_in(s: &mut Status, phase: Phase) {
    if s.live.phase != phase {
        s.live.phase = phase;
        s.live.since = Some(std::time::Instant::now());
    }
    if phase != Phase::Listening {
        s.live.auto_stop_in = None;
        s.live.level = 0.0;
    }
    if phase == Phase::Idle {
        s.live.partial.clear();
        s.live.levels.clear();
        s.live.hands_free = false;
    }
}

/// Moves the dictation in progress on (Transcribing, Cleaning, back to Idle).
pub fn set_phase(phase: Phase) {
    with(|s| set_phase_in(s, phase));
}

pub fn set_hands_free(on: bool) {
    with(|s| s.live.hands_free = on);
}

/// The microphone level now, 0..1.
pub fn set_level(level: f32) {
    with(|s| {
        let level = level.clamp(0.0, 1.0);
        s.live.level = level;
        if s.live.levels.len() >= LEVELS {
            s.live.levels.pop_front();
        }
        s.live.levels.push_back(level);
    });
}

/// The words heard so far while the user speaks.
pub fn set_partial(text: &str) {
    with(|s| s.live.partial = text.to_owned());
}

/// Seconds of silence left before hands-free dictation ends by itself (None: not counting).
pub fn set_auto_stop_in(secs: Option<f32>) {
    with(|s| s.live.auto_stop_in = secs);
}

pub fn set_update(u: Option<Update>) {
    with(|s| s.update = u);
}

/// Title and start time of the recording in progress, or None.
pub fn set_meeting(title: Option<String>) {
    let now = chrono::Local::now().format("%H:%M").to_string();
    with(|s| {
        s.meeting_started = title.as_ref().map(|_| std::time::Instant::now());
        s.meeting = title.map(|t| (t, now));
        s.meeting_room = false;
    });
}

/// The recording in progress is of a room.
pub fn set_meeting_room() {
    with(|s| s.meeting_room = s.meeting.is_some());
}

pub fn set_meeting_partial(text: Option<String>) {
    with(|s| s.meeting_partial = text);
}

pub fn set_last_dictation(raw: &str, text: &str, speech_ms: u32, total_ms: u32) {
    let at = chrono::Local::now().format("%H:%M:%S").to_string();
    let d = LastDictation { raw: raw.into(), text: text.into(), speech_ms, total_ms, at };
    with(|s| {
        s.history.push_front(d.clone());
        s.history.truncate(HISTORY);
        s.last = Some(d);
    });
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

#[cfg(test)]
mod wire_tests {
    use super::*;

    #[test]
    fn travels_between_processes() {
        let mut s = Status { dictating: true, ..Default::default() };
        s.live.phase = Phase::Transcribing;
        s.live.since = Some(Instant::now() - Duration::from_secs(3));
        s.meeting = Some(("Weekly sync".into(), "10:00".into()));
        s.meeting_started = Some(Instant::now() - Duration::from_secs(90));
        s.alerts.push(Alert { title: "Your name".into(), body: "Sam: can Alex take this?".into(), at: Instant::now() - Duration::from_secs(20) });
        s.update = Some(Update::Available("9.9.9".into()));
        let back = from_wire(serde_json::from_str(&to_wire(&s).to_string()).unwrap()).unwrap();
        assert!(back.dictating);
        assert_eq!(back.live.phase, Phase::Transcribing);
        assert_eq!(back.meeting, s.meeting);
        assert_eq!(back.update, s.update);
        let secs = |i: Instant| i.elapsed().as_secs();
        assert_eq!(secs(back.live.since.unwrap()), 3);
        assert_eq!(secs(back.meeting_started.unwrap()), 90);
        assert_eq!(secs(back.alerts[0].at), 20);
    }
}
