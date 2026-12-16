//! Whether the Teams window shows a meeting, read through Accessibility. Teams can keep the
//! microphone open after a meeting ends; the meeting's own controls going away is the end.
//! Nothing is stored or sent: only whether those controls are there.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use accessibility_sys::{AXUIElementCreateApplication, AXUIElementSetMessagingTimeout};

use super::probe::{as_text, children, copy_attr, elements, enable_tree, teams_pids, Element};

/// Controls only a meeting window has, by their ids in new Teams: Leave, the microphone
/// button and the call clock (also in the small window Teams shows when you look elsewhere).
const CALL_IDS: &[&str] = &["hangup-button", "microphone-button", "call-duration-custom"];
/// A big Teams window is not searched to the end: past this it counts as unreadable.
const MAX_NODES: usize = 10_000;
const MAX_DEPTH: usize = 40;
const BUDGET: Duration = Duration::from_secs(3);
/// How long an answer is reused, so a call costs Teams one search every few seconds.
const REUSE: Duration = Duration::from_secs(5);

static PIDS: Mutex<Option<(Instant, Vec<i32>)>> = Mutex::new(None);
static LAST: Mutex<Option<(Instant, Option<bool>)>> = Mutex::new(None);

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

/// `Some(true)` when a Teams window shows a meeting, `Some(false)` when Teams has windows and
/// none does, `None` when that cannot be told (no Accessibility permission, Teams not running,
/// no window, or Teams not answering in time).
pub fn teams_call_window() -> Option<bool> {
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, answer)) = *last {
        if at.elapsed() < REUSE {
            return answer;
        }
    }
    let answer = search();
    *last = Some((Instant::now(), answer));
    answer
}

fn search() -> Option<bool> {
    if !super::accessibility_trusted(false) {
        return None;
    }
    let pids = pids();
    if pids.is_empty() {
        return None;
    }
    let started = Instant::now();
    let mut nodes = 0;
    let mut windows_seen = 0;
    for pid in pids {
        let app = Element(unsafe { AXUIElementCreateApplication(pid) });
        unsafe { AXUIElementSetMessagingTimeout(app.0, 0.25) };
        // Teams builds its tree only when asked (as for VoiceOver); asking again is harmless.
        enable_tree(app.0);
        let mut stack: Vec<(Element, usize)> = elements(app.0, "AXWindows").into_iter().map(|w| (w, 0)).collect();
        windows_seen += stack.len();
        while let Some((el, depth)) = stack.pop() {
            nodes += 1;
            if nodes > MAX_NODES || started.elapsed() > BUDGET {
                return None;
            }
            let id = copy_attr(el.0, "AXDOMIdentifier").as_ref().and_then(as_text);
            if id.as_deref().is_some_and(|id| CALL_IDS.contains(&id)) {
                return Some(true);
            }
            if depth < MAX_DEPTH {
                stack.extend(children(el.0).into_iter().map(|c| (c, depth + 1)));
            }
        }
    }
    (windows_seen > 0).then_some(false)
}
