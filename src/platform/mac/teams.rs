//! Reads the Teams window through Accessibility while a call may be on: whether a meeting is
//! shown (its Leave button and microphone controls), and the participant tiles' titles (each
//! person's name and whether they are muted). Teams can keep the microphone open after a
//! meeting ends; the meeting's controls going away is the end. Nothing is stored or sent.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use accessibility_sys::{AXUIElementCreateApplication, AXUIElementSetMessagingTimeout};

use super::probe::{as_text, children, copy_attr, elements, enable_tree, teams_pids, Element};

/// Controls only a meeting window has, by their ids in new Teams: Leave, the microphone
/// button and the call clock (also in the small window Teams shows when you look elsewhere).
const CALL_IDS: &[&str] = &["hangup-button", "microphone-button", "call-duration-custom"];
/// What every participant tile's title carries.
const TILE_MARKS: &[&str] = &["Context menu is available", "Has context menu"];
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
    /// The meeting's participant tiles, when the meeting window was read to the end.
    tiles: Option<Vec<String>>,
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

/// The titles of the meeting's participant tiles, as Teams writes them for VoiceOver.
pub fn teams_tiles() -> Option<Vec<String>> {
    view().tiles
}

struct Scan {
    call: bool,
    tiles: Vec<String>,
    complete: bool,
}

fn scan(window: Element) -> Scan {
    let started = Instant::now();
    let mut out = Scan { call: false, tiles: Vec::new(), complete: false };
    let mut stack = vec![(window, 0usize)];
    let mut nodes = 0;
    while let Some((el, depth)) = stack.pop() {
        nodes += 1;
        if nodes > MAX_NODES || started.elapsed() > WINDOW_BUDGET {
            return out;
        }
        if !out.call {
            let id = copy_attr(el.0, "AXDOMIdentifier").as_ref().and_then(as_text);
            out.call = id.as_deref().is_some_and(|id| CALL_IDS.contains(&id));
        }
        if let Some(title) = copy_attr(el.0, "AXTitle").as_ref().and_then(as_text) {
            if TILE_MARKS.iter().any(|m| title.contains(m)) {
                out.tiles.push(title);
                continue; // a tile's insides are its name again and its icons
            }
        }
        if depth < MAX_DEPTH {
            stack.extend(children(el.0).into_iter().map(|c| (c, depth + 1)));
        }
    }
    out.complete = true;
    out
}

fn read() -> View {
    if !super::accessibility_trusted(false) {
        return View::default();
    }
    let mut windows = 0;
    let mut all_complete = true;
    let mut call = false;
    let mut call_complete = true;
    let mut tiles = Vec::new();
    for pid in pids() {
        let app = Element(unsafe { AXUIElementCreateApplication(pid) });
        unsafe { AXUIElementSetMessagingTimeout(app.0, 0.25) };
        // Teams builds its tree only when asked (as for VoiceOver); asking again is harmless.
        enable_tree(app.0);
        for window in elements(app.0, "AXWindows") {
            windows += 1;
            let s = scan(window);
            all_complete &= s.complete;
            if s.call {
                call = true;
                call_complete &= s.complete;
                tiles.extend(s.tiles);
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
    View { in_call, tiles: (call && call_complete).then_some(tiles) }
}
