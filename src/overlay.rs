//! The dictation overlay: a small floating panel at the bottom of the screen that shows the
//! microphone level and the words as you speak, over whatever app you are dictating into.
//!
//! It runs as a child process (`whisp overlay`) with its own AppKit main thread, so the terminal
//! UI keeps the main thread, and a crash there can never take dictation down. whisp writes one
//! JSON line per update to its stdin; the child exits when whisp does (stdin closes).

use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Bars in the overlay's level meter.
pub const LEVELS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Hidden,
    Listening,
    Transcribing,
    Cleaning,
    /// Pasted (shown for a moment).
    Done,
    /// Copied to the clipboard only (no Accessibility permission).
    Copied,
    /// Nothing was heard, or something failed: `text` says what.
    Failed,
    /// A call being recorded: live captions in `text`.
    Meeting,
    /// The agent is working out an answer.
    Thinking,
    /// The agent is doing something on the Mac: `text` says what.
    Acting,
    /// The agent is answering aloud: `text` is the answer so far.
    Speaking,
    /// The agent asks a yes/no question and is listening for the answer.
    Asking,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct State {
    pub phase: Phase,
    pub text: String,
    /// Recent levels 0..1, oldest first.
    pub levels: Vec<f32>,
    pub hands_free: bool,
    /// Seconds left before a hands-free pause ends the dictation.
    pub auto_stop_in: Option<f32>,
    /// Seconds since the recording started.
    pub seconds: f32,
    /// What is being recorded (captions only: the call's title).
    pub title: String,
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
}

static PROC: Mutex<Option<Proc>> = Mutex::new(None);
/// After a failed start, don't try again for a while (and don't spam the log).
static GAVE_UP: Mutex<Option<Instant>> = Mutex::new(None);

/// Set in the overlay child's environment, so a process that is itself the overlay never starts
/// another one.
const CHILD_ENV: &str = "WHISP_OVERLAY_CHILD";

fn spawn() -> Option<Proc> {
    // `current_exe()` is only whisp in whisp itself. In `cargo test` it is the test harness, and
    // `<harness> overlay` runs every test whose name contains "overlay", including the ones here
    // that show the panel, which then start the harness again: a chain of processes that never
    // ends and outlives `cargo test`. So tests never start the child.
    if cfg!(test) || std::env::var_os(CHILD_ENV).is_some() {
        return None;
    }
    if let Ok(g) = GAVE_UP.lock() {
        if g.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return None;
        }
    }
    let exe = std::env::current_exe().ok()?;
    let started = Command::new(exe)
        .arg("overlay")
        .env(CHILD_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match started {
        Ok(mut child) => {
            let stdin = child.stdin.take()?;
            Some(Proc { child, stdin })
        }
        Err(e) => {
            log::warn!("overlay: {e}");
            if let Ok(mut g) = GAVE_UP.lock() {
                *g = Some(Instant::now());
            }
            None
        }
    }
}

fn send(state: &State) {
    if let Ok(mut l) = LAST.lock() {
        *l = Some(state.clone());
    }
    if crate::serve::serving() {
        // Whisp.app draws the pill, captions and agent panel itself.
        crate::serve::overlay(state);
        return;
    }
    if !cfg!(target_os = "macos") {
        return;
    }
    let Ok(line) = serde_json::to_string(state) else { return };
    let mut guard = PROC.lock().unwrap_or_else(|e| e.into_inner());
    // A hidden overlay that isn't running needn't be started.
    if guard.is_none() && state.phase == Phase::Hidden {
        return;
    }
    for _ in 0..2 {
        if guard.is_none() {
            *guard = spawn();
        }
        let Some(p) = guard.as_mut() else { return };
        if writeln!(p.stdin, "{line}").and_then(|_| p.stdin.flush()).is_ok() {
            return;
        }
        // It quit (or crashed): start a new one once.
        let _ = p.child.kill();
        let _ = p.child.wait();
        *guard = None;
    }
}

/// Shows (or updates) the overlay. Under a line that `aside` put up, what the agent is doing
/// waits until that has been read.
pub fn show(state: &State) {
    let mut aside = ASIDE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(a) = aside.as_mut() {
        if matches!(state.phase, Phase::Hidden | Phase::Thinking | Phase::Acting | Phase::Speaking) {
            a.under = state.clone();
            return;
        }
        *aside = None;
    }
    drop(aside);
    send(state);
}

/// A line over what the panel shows, and what comes back after it.
struct Aside {
    number: u64,
    under: State,
}

static ASIDE: Mutex<Option<Aside>> = Mutex::new(None);

/// Says something for a moment without taking the panel from what it shows: `under`, or what
/// was shown since, comes back.
pub fn aside(line: State, under: State, for_how_long: Duration) {
    static NUMBERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let number = NUMBERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *ASIDE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Aside { number, under });
    send(&line);
    std::thread::spawn(move || {
        std::thread::sleep(for_how_long);
        let mut aside = ASIDE.lock().unwrap_or_else(|e| e.into_inner());
        // Another line, or something more important, may be up by now.
        if let Some(a) = aside.take_if(|a| a.number == number) {
            drop(aside);
            if a.under.phase == Phase::Hidden { hide() } else { send(&a.under) }
        }
    });
}

/// Live captions while a call is recorded (`None` when it ends). A dictation in progress keeps
/// the panel; the captions come back when it is done.
pub fn meeting(state: Option<State>) {
    if let Ok(mut m) = MEETING.lock() {
        *m = state.clone();
    }
    let dictating = LAST.lock().map(|l| l.as_ref().is_some_and(|s| !matches!(s.phase, Phase::Hidden | Phase::Meeting))).unwrap_or(false);
    if !dictating {
        send(&captions(state));
    }
}

/// You are sharing your screen: the captions stay off it until you stop. (macOS no longer keeps
/// windows out of screen shares itself; Teams records everything on screen.)
static SHARING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_sharing(on: bool) {
    if SHARING.swap(on, std::sync::atomic::Ordering::Relaxed) == on {
        return;
    }
    if on {
        log::info!("you are sharing your screen: captions hidden until you stop");
    }
    let back = MEETING.lock().ok().and_then(|m| m.clone());
    meeting(back);
}

/// The captions to show, or nothing while the screen is shared.
fn captions(state: Option<State>) -> State {
    if SHARING.load(std::sync::atomic::Ordering::Relaxed) {
        return State::default();
    }
    state.unwrap_or_default()
}

/// The captions to go back to when a dictation's panel closes.
static MEETING: Mutex<Option<State>> = Mutex::new(None);

/// Shows a last state for a moment, then hides the overlay.
pub fn flash(state: State, for_how_long: Duration) {
    *ASIDE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    send(&state);
    std::thread::spawn(move || {
        std::thread::sleep(for_how_long);
        // Only hide it if nothing newer (a new dictation) has been shown since.
        if LAST.lock().map(|l| *l == Some(state.clone())).unwrap_or(false) {
            hide();
        }
    });
}

/// Hides the panel, or goes back to the call's captions if one is being recorded.
pub fn hide() {
    let mut aside = ASIDE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(a) = aside.as_mut() {
        a.under = State::default();
        return;
    }
    drop(aside);
    let back = MEETING.lock().ok().and_then(|m| m.clone());
    send(&captions(back));
}

/// What was shown last, so `flash` knows whether to hide it.
static LAST: Mutex<Option<State>> = Mutex::new(None);

/// Shortens text to its last `max` characters, at a word boundary, so the newest words show.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn tail(text: &str, max: usize) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let start = text.char_indices().nth(count - max).map(|(i, _)| i).unwrap_or(0);
    let rest = &text[start..];
    let rest = rest.split_once(char::is_whitespace).map(|(_, r)| r).unwrap_or(rest);
    format!("…{}", rest.trim_start_matches('…').trim_start())
}

/// The child process: `whisp overlay`.
pub fn run() -> anyhow::Result<()> {
    crate::platform::run_overlay()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown() -> Phase {
        LAST.lock().unwrap().as_ref().map(|s| s.phase).unwrap_or_default()
    }

    #[test]
    fn captions_give_way_to_dictation_and_come_back() {
        let captions = |text: &str| State { phase: Phase::Meeting, text: text.into(), ..State::default() };
        meeting(Some(captions("Others: hello")));
        assert_eq!(shown(), Phase::Meeting);
        show(&State { phase: Phase::Listening, ..State::default() });
        meeting(Some(captions("Others: still talking")));
        assert_eq!(shown(), Phase::Listening, "a dictation keeps the panel");
        hide();
        assert_eq!(LAST.lock().unwrap().as_ref().map(|s| s.text.clone()).as_deref(), Some("Others: still talking"));
        meeting(None);
        assert_eq!(shown(), Phase::Hidden);
        hide();
        assert_eq!(shown(), Phase::Hidden);

        // Sharing the screen hides the captions and they come back after.
        meeting(Some(captions("Others: hi")));
        set_sharing(true);
        assert_eq!(shown(), Phase::Hidden);
        meeting(Some(captions("Others: more")));
        assert_eq!(shown(), Phase::Hidden, "new captions stay off the shared screen");
        set_sharing(false);
        assert_eq!(shown(), Phase::Meeting);
        assert_eq!(LAST.lock().unwrap().as_ref().map(|s| s.text.clone()).as_deref(), Some("Others: more"));
        meeting(None);

        // A line the agent says in passing stays up while the work goes on, and gives way after.
        let agent = |phase: Phase, text: &str| State { phase, text: text.into(), ..State::default() };
        show(&agent(Phase::Acting, "Opening Mail"));
        aside(agent(Phase::Thinking, "Next: open Slack"), agent(Phase::Acting, "Opening Mail"), Duration::from_millis(150));
        show(&agent(Phase::Acting, "Reading"));
        assert_eq!(LAST.lock().unwrap().as_ref().map(|s| s.text.clone()).as_deref(), Some("Next: open Slack"));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(LAST.lock().unwrap().as_ref().map(|s| s.text.clone()).as_deref(), Some("Reading"));
        // The microphone matters more.
        aside(agent(Phase::Thinking, "Next: open Slack"), agent(Phase::Acting, "Reading"), Duration::from_millis(150));
        show(&State { phase: Phase::Listening, ..State::default() });
        assert_eq!(shown(), Phase::Listening);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(shown(), Phase::Listening);
        hide();
        assert!(PROC.lock().unwrap().is_none(), "tests must never start the overlay process");
    }

    #[test]
    fn tests_never_start_the_overlay_process() {
        // In a test, `current_exe()` is the harness: starting it would run these tests again.
        assert!(spawn().is_none(), "the test harness would run itself again");
    }

    #[test]
    fn state_round_trips_as_one_line() {
        let s = State {
            phase: Phase::Listening,
            text: "hello \"there\"\nnew line".into(),
            levels: vec![0.1, 0.5],
            hands_free: true,
            auto_stop_in: Some(1.2),
            seconds: 3.0,
            title: "Teams call".into(),
        };
        let line = serde_json::to_string(&s).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<State>(&line).unwrap(), s);
        assert_eq!(serde_json::from_str::<State>("{}").unwrap().phase, Phase::Hidden);
    }

    #[test]
    fn tail_keeps_the_newest_words() {
        assert_eq!(tail("short", 20), "short");
        assert_eq!(tail("one two three four five", 10), "…four five");
        assert_eq!(tail("नमस्ते दुनिया आज कैसे हो", 8), "…कैसे हो");
    }
}
