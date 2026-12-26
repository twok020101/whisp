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
    /// The agent asks a yes/no question: `text` is the question. It is listening for the answer
    /// while `hands_free`.
    Asking,
    /// You stopped the agent: `text` is what it was doing, which it can go on with.
    Stopped,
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
    /// What the agent does after this ("Next: open Slack").
    pub next: String,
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

/// What there is to show, in layers: a recording, a dictation or a moment's message covers what
/// the agent is doing, that covers a call's captions, and each comes back when the one above goes.
struct Screen {
    top: Option<State>,
    /// What the agent is doing, for as long as it does it.
    work: Option<State>,
    /// What it does after that.
    next: String,
    /// Said on the work's card for a moment, in place of its hint.
    note: Option<String>,
    /// Counts the changes to `top` and `note`, so that what is shown for a moment takes down
    /// only itself.
    turn: u64,
    /// Live captions while a call is recorded.
    captions: Option<State>,
    /// You are sharing your screen: the captions stay off it until you stop. (macOS no longer
    /// keeps windows out of screen shares itself; Teams records everything on screen.)
    sharing: bool,
    /// What the panel was told last.
    shown: Option<State>,
    /// The captions Whisp.app was told last.
    told: Option<State>,
}

static SCREEN: Mutex<Screen> = Mutex::new(Screen::new());

impl Screen {
    const fn new() -> Self {
        Screen { top: None, work: None, next: String::new(), note: None, turn: 0, captions: None, sharing: false, shown: None, told: None }
    }

    fn put(&mut self, top: Option<State>) -> u64 {
        self.top = top;
        self.turn += 1;
        self.turn
    }

    /// Only if nothing newer (a new dictation) has been shown since.
    fn take_down(&mut self, turn: u64) {
        if self.turn == turn {
            self.put(None);
        }
    }

    fn now(&self) -> State {
        match (&self.top, &self.work) {
            (Some(top), _) => top.clone(),
            (None, Some(work)) => State { next: self.next.clone(), hint: self.note.as_ref().unwrap_or(&work.hint).clone(), ..work.clone() },
            _ if self.sharing => State::default(),
            _ => self.captions.clone().unwrap_or_default(),
        }
    }
}

impl Screen {
    /// The captions, when they change while something else shows. Whisp.app has a window of its
    /// own for them: they go on there beside a question that waits, and leave it when you share
    /// your screen.
    fn beside(&mut self, now: &State) -> Option<State> {
        let captions = Some(if self.sharing { State::default() } else { self.captions.clone().unwrap_or_default() });
        let covered = !matches!(now.phase, Phase::Hidden | Phase::Meeting);
        let changed = self.told != captions;
        self.told = captions;
        self.told.clone().filter(|_| covered && changed)
    }
}

/// Makes a change and shows what comes of it. One at a time, so that the panel never gets an
/// older state after a newer one.
fn change<R>(how: impl FnOnce(&mut Screen) -> R) -> R {
    let mut screen = SCREEN.lock().unwrap_or_else(|e| e.into_inner());
    let r = how(&mut screen);
    let now = screen.now();
    if let Some(captions) = screen.beside(&now).filter(|_| crate::serve::serving()) {
        crate::serve::captions(&captions);
    }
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

/// What the agent is doing (`None` when it is done). A recording, a dictation or a moment's
/// message covers it, and it comes back after them.
pub fn work(state: Option<State>) {
    change(|s| s.work = state);
}

/// The recording is over and `work` takes its place, in one go.
pub fn hand_over(work: Option<State>) {
    change(|s| {
        s.put(None);
        s.work = work;
    });
}

/// The bars on the work's card, while it listens for an answer.
pub fn work_levels(levels: &[f32]) {
    change(|s| {
        if let Some(w) = &mut s.work {
            w.levels = levels.to_vec();
        }
    });
}

/// What the agent does after this (empty: nothing). Shown on the work's card.
pub fn next(line: String) {
    change(|s| s.next = line);
}

/// Says something on the work's card for a moment.
pub fn note(text: &str) {
    let mine = change(|s| {
        s.note = Some(text.to_owned());
        s.turn += 1;
        s.turn
    });
    later(Duration::from_secs(4), move |s| {
        if s.turn == mine {
            s.note = None;
        }
    });
}

fn later(wait: Duration, how: impl FnOnce(&mut Screen) + Send + 'static) {
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        change(how);
    });
}

/// Shows a last state for a moment, then hides the overlay. The number is for `take_down`.
pub fn flash(state: State, for_how_long: Duration) -> u64 {
    let mine = change(|s| s.put(Some(state)));
    later(for_how_long, move |s| s.take_down(mine));
    mine
}

/// Takes a flash down before its time.
pub fn take_down(flash: u64) {
    change(|s| s.take_down(flash));
}

/// Hides the panel, or goes back to the agent's work or the call's captions.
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
    fn the_work_comes_back_after_whatever_covered_it() {
        let mut s = Screen::new();
        s.captions = Some(says(Phase::Meeting, "Others: hello"));
        s.work = Some(State { hint: "Press Esc to stop".into(), ..says(Phase::Acting, "open Slack") });
        s.next = "Next: then mail".into();
        assert_eq!((s.now().phase, s.now().next.as_str()), (Phase::Acting, "Next: then mail"));
        // The user says something while it works. The work goes on underneath.
        s.put(Some(says(Phase::Listening, "")));
        assert_eq!((s.now().phase, s.now().next.as_str()), (Phase::Listening, ""));
        s.work = Some(says(Phase::Acting, "find the report"));
        assert_eq!(s.now().phase, Phase::Listening);
        s.put(None);
        assert_eq!(s.now().text, "find the report");
        s.note = Some("Heard someone else, carrying on".into());
        assert_eq!((s.now().text.as_str(), s.now().hint.as_str()), ("find the report", "Heard someone else, carrying on"));
        s.work = None;
        assert_eq!(s.now(), says(Phase::Meeting, "Others: hello"), "nothing of the work is left on the captions");
    }

    #[test]
    fn captions_go_on_beside_a_question_and_leave_a_shared_screen() {
        let mut s = Screen::new();
        let told = |s: &mut Screen| {
            let now = s.now();
            s.beside(&now).map(|c| (c.phase, c.text))
        };
        s.captions = Some(says(Phase::Meeting, "Others: hello"));
        assert_eq!(told(&mut s), None, "the panel itself shows them");
        s.work = Some(says(Phase::Asking, "Send it?"));
        assert_eq!(told(&mut s), None, "nothing new");
        s.captions = Some(says(Phase::Meeting, "Others: next topic"));
        assert_eq!(told(&mut s), Some((Phase::Meeting, "Others: next topic".into())));
        s.sharing = true;
        assert_eq!(told(&mut s), Some((Phase::Hidden, String::new())));
        s.captions = Some(says(Phase::Meeting, "Others: secret"));
        assert_eq!(told(&mut s), None);
    }

    #[test]
    fn a_moments_message_takes_down_only_itself() {
        let mut s = Screen::new();
        let flash = s.put(Some(says(Phase::Done, "")));
        s.put(Some(says(Phase::Listening, "")));
        s.take_down(flash);
        assert_eq!(s.now().phase, Phase::Listening);
        let flash = s.put(Some(says(Phase::Done, "")));
        s.take_down(flash);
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
            next: "Next: open Slack".into(),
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
