//! Reads the Teams window through Accessibility while a call may be on: whether a meeting is
//! shown (its Leave button and microphone controls), and the participant tiles' titles (each
//! person's name and whether they are muted). Teams can keep the microphone open after a
//! meeting ends; the meeting's controls going away is the end. Nothing is stored or sent.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use accessibility_sys::{AXUIElementCreateApplication, AXUIElementSetMessagingTimeout};

use super::probe::{as_text, children, copy_attr, elements, enable_tree, teams_pids, Element};
use crate::ringing::{self, Clock};

/// Controls only a meeting window has, by their ids in new Teams: Leave, the microphone
/// button and the call clock (also in the small window Teams shows when you look elsewhere).
const CALL_IDS: &[&str] = &["hangup-button", "microphone-button", CLOCK_ID];
/// The call clock. Its own title keeps the time you joined; the text inside it runs.
const CLOCK_ID: &str = "call-duration-custom";
/// While you share your screen, Teams offers to stop it: its Share button changes and a small
/// sharing bar appears. Matched at the start of a button's title or description, any case.
const SHARING_MARKS: &[&str] = &["stop sharing", "stop presenting"];
const SHARING_IDS: &[&str] = &["stop-sharing-button", "stop-presenting-button", "share-stop-button"];
/// The panel Teams fills when live captions are on: one group per caption, the speaker's name
/// then what they said, each an AXStaticText.
const CAPTIONS_TITLE: &str = "Live Captions";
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

struct Scan {
    call: bool,
    /// The clock's texts, when it was seen.
    clock: Option<Vec<String>>,
    sharing: bool,
    captions: Option<Vec<(String, String)>>,
    tiles: Vec<String>,
    complete: bool,
}

fn scan(window: Element) -> Scan {
    let started = Instant::now();
    let mut out = Scan { call: false, clock: None, sharing: false, captions: None, tiles: Vec::new(), complete: false };
    let mut stack = vec![(window, 0usize)];
    let mut nodes = 0;
    while let Some((el, depth)) = stack.pop() {
        nodes += 1;
        if nodes > MAX_NODES || started.elapsed() > WINDOW_BUDGET {
            return out;
        }
        let id = copy_attr(el.0, "AXDOMIdentifier").as_ref().and_then(as_text);
        if !out.call {
            out.call = id.as_deref().is_some_and(|id| CALL_IDS.contains(&id));
        }
        if id.as_deref() == Some(CLOCK_ID) {
            out.clock = Some(texts_in(el));
            continue;
        }
        let title = copy_attr(el.0, "AXTitle").as_ref().and_then(as_text);
        if !out.sharing {
            let says_stop = |t: &str| {
                let t = t.trim().to_lowercase();
                SHARING_MARKS.iter().any(|m| t.starts_with(m))
            };
            out.sharing = id.as_deref().is_some_and(|id| SHARING_IDS.contains(&id))
                || title.as_deref().is_some_and(says_stop)
                || copy_attr(el.0, "AXDescription").as_ref().and_then(as_text).as_deref().is_some_and(says_stop);
        }
        if title.as_deref() == Some(CAPTIONS_TITLE) {
            out.captions = Some(read_captions(el));
            continue;
        }
        if let Some(title) = title {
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

impl Scan {
    fn clock(&self) -> Option<Clock> {
        match &self.clock {
            Some(texts) => ringing::read_clock(texts),
            None => self.complete.then_some(Clock::NotYet),
        }
    }
}

/// The texts inside a small element.
fn texts_in(el: Element) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![el];
    for _ in 0..30 {
        let Some(el) = stack.pop() else { break };
        if role(&el).as_deref() == Some("AXStaticText") {
            out.extend(copy_attr(el.0, "AXValue").as_ref().and_then(as_text));
        }
        stack.extend(children(el.0));
    }
    out
}

fn role(el: &Element) -> Option<String> {
    copy_attr(el.0, "AXRole").as_ref().and_then(as_text)
}

/// The captions inside the "Live Captions" panel: every group whose first two children are
/// texts (the speaker, then the words).
fn read_captions(panel: Element) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![(panel, 0usize)];
    let mut nodes = 0;
    while let Some((el, depth)) = stack.pop() {
        nodes += 1;
        if nodes > 2_000 {
            break;
        }
        let kids = children(el.0);
        let texts: Vec<String> = kids
            .iter()
            .take(2)
            .filter(|k| role(k).as_deref() == Some("AXStaticText"))
            .filter_map(|k| copy_attr(k.0, "AXValue").as_ref().and_then(as_text))
            .collect();
        if kids.len() >= 2 && texts.len() == 2 {
            out.push((texts[0].trim().to_owned(), texts[1].trim().to_owned()));
            continue;
        }
        if depth < 12 {
            // Pushed in reverse, so captions come out in screen order (oldest first).
            stack.extend(kids.into_iter().rev().map(|k| (k, depth + 1)));
        }
    }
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
            let name = copy_attr(window.0, "AXTitle").as_ref().and_then(as_text);
            let s = scan(window);
            all_complete &= s.complete;
            sharing |= s.sharing;
            if s.captions.is_some() {
                captions = s.captions;
            }
            if s.call {
                call = true;
                title = title.or(name.filter(|n| !n.trim().is_empty()));
                call_complete &= s.complete;
                clocks.push(s.clock());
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
    View { in_call, clock: ringing::over_windows(&clocks), tiles: (call && call_complete).then_some(tiles), title, sharing, captions }
}
