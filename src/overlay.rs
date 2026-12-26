//! The dictation overlay: a small floating panel at the bottom of the screen that shows the
//! microphone level and the words as you speak, over whatever app you are dictating into.
//!
//! It runs as a child process (`whisp overlay`) with its own AppKit main thread, so the terminal
//! UI keeps the main thread, and a crash there can never take dictation down. whisp writes one
//! JSON line per update to its stdin; the child exits when whisp does (stdin closes).

use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Other people are talking while the agent listens, so a pause may not end it.
    pub crowded: bool,
    /// One short line on what to do now ("Tap right ⌘ to send").
    pub hint: String,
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

/// What there is to show, in layers: a recording, a dictation or a moment's message covers a
/// call's captions, and they come back when it goes.
struct Screen {
    top: Option<State>,
    /// Counts the changes to `top`, so that a moment's message takes down only itself.
    turn: u64,
    /// Live captions while a call is recorded.
    captions: Option<State>,
    /// You are sharing your screen: the captions stay off it until you stop. (macOS no longer
    /// keeps windows out of screen shares itself; Teams records everything on screen.)
    sharing: bool,
    /// What the panel was told last.
    shown: Option<State>,
}

static SCREEN: Mutex<Screen> = Mutex::new(Screen::new());

impl Screen {
    const fn new() -> Self {
        Screen { top: None, turn: 0, captions: None, sharing: false, shown: None }
    }

    fn put(&mut self, top: Option<State>) -> u64 {
        self.top = top;
        self.turn += 1;
        self.turn
    }

    fn now(&self) -> State {
        match &self.top {
            Some(top) => top.clone(),
            None if self.sharing => State::default(),
            None => self.captions.clone().unwrap_or_default(),
        }
    }
}

/// Makes a change and shows what comes of it. One at a time, so that the panel never gets an
/// older state after a newer one.
fn change<R>(how: impl FnOnce(&mut Screen) -> R) -> R {
    let mut screen = SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    let r = how(&mut screen);
    let now = screen.now();
    if screen.shown.as_ref() != Some(&now) {
        send(&now);
        screen.shown = Some(now);
    }
    r
}

/// What the panel shows now, for an app that has just connected.
pub fn now() -> State {
    SCREEN.lock().unwrap_or_else(|e| e.into_inner()).now()
}

/// Shows (or updates) the overlay.
pub fn show(state: &State) {
    change(|s| s.put(Some(state.clone())));
}

/// Shows a recording, unless it is `over`: the thread that draws it is a moment behind, and a
/// "Listening" drawn after the microphone closed would stay up until something else came.
pub fn show_unless(over: &AtomicBool, state: &State) {
    change(|s| {
        if !over.load(Ordering::Relaxed) {
            s.put(Some(state.clone()));
        }
    });
}

/// Live captions while a call is recorded (`None` when it ends). A dictation in progress keeps
/// the panel; the captions come back when it is done.
pub fn meeting(state: Option<State>) {
    change(|s| s.captions = state);
}

pub fn set_sharing(on: bool) {
    if change(|s| std::mem::replace(&mut s.sharing, on)) != on && on {
        log::info!("you are sharing your screen: captions hidden until you stop");
    }
}

/// Shows a last state for a moment, then hides the overlay.
pub fn flash(state: State, for_how_long: Duration) {
    let mine = change(|s| s.put(Some(state)));
    std::thread::spawn(move || {
        std::thread::sleep(for_how_long);
        // Only hide it if nothing newer (a new dictation) has been shown since.
        change(|s| {
            if s.turn == mine {
                s.put(None);
            }
        });
    });
}

/// Hides the panel, or goes back to the call's captions if one is being recorded.
pub fn hide() {
    change(|s| s.put(None));
}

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

    fn says(phase: Phase, text: &str) -> State {
        State { phase, text: text.into(), ..State::default() }
    }

    #[test]
    fn captions_give_way_to_dictation_and_come_back() {
        let mut s = Screen::new();
        s.captions = Some(says(Phase::Meeting, "Others: hello"));
        assert_eq!(s.now().phase, Phase::Meeting);
        s.put(Some(says(Phase::Listening, "")));
        s.captions = Some(says(Phase::Meeting, "Others: still talking"));
        assert_eq!(s.now().phase, Phase::Listening, "a dictation keeps the panel");
        s.put(None);
        assert_eq!(s.now().text, "Others: still talking");
        // Sharing the screen hides the captions and they come back after.
        s.sharing = true;
        assert_eq!(s.now().phase, Phase::Hidden);
        s.captions = Some(says(Phase::Meeting, "Others: more"));
        assert_eq!(s.now().phase, Phase::Hidden, "new captions stay off the shared screen");
        s.put(Some(says(Phase::Listening, "")));
        assert_eq!(s.now().phase, Phase::Listening, "a dictation still shows");
        s.put(None);
        s.sharing = false;
        assert_eq!(s.now().text, "Others: more");
        s.captions = None;
        assert_eq!(s.now(), State::default());
    }

    #[test]
    fn a_recording_that_is_over_is_not_drawn_again() {
        let mine = says(Phase::Listening, "only this test says so");
        let over = AtomicBool::new(true);
        show_unless(&over, &mine);
        assert_ne!(now(), mine);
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
            crowded: true,
            hint: "Others are talking. Tap right ⌘ to send.".into(),
        };
        let line = serde_json::to_string(&s).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<State>(&line).unwrap(), s);
        let bare = serde_json::from_str::<State>("{}").unwrap();
        assert_eq!((bare.phase, bare.crowded), (Phase::Hidden, false));
    }

    #[test]
    fn tail_keeps_the_newest_words() {
        assert_eq!(tail("short", 20), "short");
        assert_eq!(tail("one two three four five", 10), "…four five");
        assert_eq!(tail("नमस्ते दुनिया आज कैसे हो", 8), "…कैसे हो");
    }
}
