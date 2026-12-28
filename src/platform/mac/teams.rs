//! Reads the Teams window through Accessibility while a call may be on: whether a meeting is
//! shown (its Leave button and microphone controls), and the participant tiles' titles (each
//! person's name and whether they are muted). Teams can keep the microphone open after a
//! meeting ends; the meeting's controls going away is the end. Nothing is stored or sent.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use accessibility_sys::{AXUIElementCreateApplication, AXUIElementSetMessagingTimeout};

use super::probe::{elements, enable_tree, teams_pids, Element};
use super::tiles::Reader;
use crate::callview;
use crate::ringing::{self, Clock};

/// One window is not searched past this; a big chat window counts as unreadable.
const MAX_NODES: usize = 6_000;
const MAX_DEPTH: usize = 40;
const WINDOW_BUDGET: Duration = Duration::from_millis(1_500);
/// How long a reading is reused, so a call costs Teams one search every couple of seconds.
const REUSE: Duration = Duration::from_secs(2);

static PIDS: Mutex<Option<(Instant, Vec<i32>)>> = Mutex::new(None);
static LAST: Mutex<Option<(Instant, View)>> = Mutex::new(None);

#[derive(Debug, Clone, Default)]
struct View {
    /// A window shows a meeting; `None` when that could not be told.
    in_call: Option<bool>,
    /// The call's clock; `None` when that could not be told.
    clock: Option<Clock>,
    /// The meeting's participant tiles, when the meeting window was read to the end.
    tiles: Option<Vec<String>>,
    /// The title of the window showing the meeting.
    title: Option<String>,
    /// You are sharing your screen in Teams.
    sharing: bool,
    /// Live captions on screen, oldest first: (speaker as Teams writes it, words).
    captions: Option<Vec<(String, String)>>,
}

fn pids() -> Vec<i32> {
    let mut slot = PIDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, p)) = slot.as_ref() {
        if at.elapsed() < Duration::from_secs(30) && !p.is_empty() {
            return p.clone();
        }
    }
    let p = teams_pids();
    *slot = Some((Instant::now(), p.clone()));
    p
}

fn view() -> View {
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, v)) = last.as_ref() {
        if at.elapsed() < REUSE {
            return v.clone();
        }
    }
    let v = read();
    *last = Some((Instant::now(), v.clone()));
    v
}

/// `Some(true)` when a Teams window shows a meeting, `Some(false)` when Teams has windows and
/// none does, `None` when that cannot be told (no Accessibility permission, Teams not running,
/// no window, or Teams not answering in time).
pub fn teams_call_window() -> Option<bool> {
    view().in_call
}

/// The call's clock, which runs once someone has answered. `None` when no meeting window could be
/// read to the end, or the clock's text is not a time.
pub fn teams_clock() -> Option<Clock> {
    view().clock
}

/// Whether you are sharing your screen in Teams (false when that can't be read).
pub fn teams_sharing() -> bool {
    view().sharing
}

/// The live captions Teams shows, oldest first, as (speaker, words); None when they are off.
pub fn teams_captions() -> Option<Vec<(String, String)>> {
    view().captions
}

/// The titles of the meeting's participant tiles, as Teams writes them for VoiceOver.
pub fn teams_tiles() -> Option<Vec<String>> {
    view().tiles
}

/// The title of the window that shows the meeting, as Teams writes it: the meeting's name, or the
/// other person's on a call with one.
pub fn teams_title() -> Option<String> {
    view().title
}

fn read() -> View {
    if !super::accessibility_trusted(false) {
        return View::default();
    }
    let reader = Reader::new();
    let mut windows = 0;
    let mut all_complete = true;
    let mut call = false;
    let mut call_complete = true;
    let mut clocks = Vec::new();
    let mut tiles = Vec::new();
    let mut sharing = false;
    let mut captions = None;
    let mut title = None;
    for pid in pids() {
        let app = Element(unsafe { AXUIElementCreateApplication(pid) });
        unsafe { AXUIElementSetMessagingTimeout(app.0, 0.25) };
        // Teams builds its tree only when asked (as for VoiceOver); asking again is harmless.
        enable_tree(app.0);
        for window in elements(app.0, "AXWindows") {
            windows += 1;
            let Some(g) = reader.grab(&window, MAX_NODES, MAX_DEPTH, Instant::now() + WINDOW_BUDGET) else {
                all_complete = false;
                continue;
            };
            let w = callview::teams_window(&g.tree);
            all_complete &= g.whole;
            sharing |= w.sharing;
            if w.captions.is_some() {
                captions = w.captions;
            }
            if w.in_call {
                call = true;
                title = title.or(g.tree.nodes.first().map(|n| n.title.clone()).filter(|t| !t.trim().is_empty()));
                call_complete &= g.whole;
                clocks.push(match &w.clock {
                    Some(texts) => ringing::read_clock(texts),
                    None => g.whole.then_some(Clock::NotYet),
                });
                tiles.extend(w.tiles);
            }
        }
    }
    let in_call = if call {
        Some(true)
    } else if windows > 0 && all_complete {
        Some(false)
    } else {
        None
    };
    View { in_call, clock: ringing::over_windows(&clocks), tiles: (call && call_complete).then_some(tiles), title, sharing, captions }
}
