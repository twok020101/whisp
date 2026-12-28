//! Watches the call's window while a call is recorded, on its own thread, so that the looks go on
//! while a stretch of sound is being transcribed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{Lights, Tile};
use crate::callview::{App, Learnt, Reading, Sight};
use crate::platform::CallTiles;
use crate::roster::{Person, Timeline};

/// Time between two looks. A mark is on for a second or more.
const LOOK_EVERY: Duration = Duration::from_millis(350);
/// Looking may take this share of the time at most: a big call in a slow app is looked at less
/// often rather than made slower.
const SHARE: u32 = 8;
const LOOK_AT_LEAST: Duration = Duration::from_millis(1_500);
/// A window that can't be read for this long from the start of a call is not one still opening.
const BLIND_MS: u64 = 90_000;
/// Who is there and who is muted is noted when it changes, and this often.
const NOTE_EVERY_MS: u64 = 3_000;

/// What was seen of the people on a call.
#[derive(Default)]
pub struct Seen {
    pub lights: Lights,
    pub people: Timeline,
    /// A look showed people.
    pub ever: bool,
    /// Since when, without a break from the first look on, no window could be read, and why.
    pub blind: Option<(u64, Sight)>,
    /// A window could be read.
    pub open: bool,
    /// What was last noted in `people`.
    pub noted: Option<(u64, Vec<Person>)>,
}

impl Seen {
    pub fn add(&mut self, at_ms: u64, reading: Reading) {
        match reading.sight {
            Sight::NotAllowed | Sight::Shut => self.blind = Some((self.blind.map_or(at_ms, |(since, _)| since), reading.sight)),
            Sight::Nobody | Sight::People => self.open = true,
        }
        self.ever |= !reading.people.is_empty();
        let others: Vec<Tile> =
            reading.people.iter().filter(|(t, _)| !t.person.me).map(|(t, marks)| Tile { name: t.person.name.clone(), marks: marks.clone() }).collect();
        self.lights.push(at_ms, &others);
        let mut people: Vec<Person> = Vec::new();
        for (t, _) in &reading.people {
            match people.iter_mut().find(|p| p.name == t.person.name && p.me == t.person.me) {
                // Shown twice: muted if either says so.
                Some(p) => p.muted |= t.person.muted,
                None => people.push(t.person.clone()),
            }
        }
        if people.is_empty() || self.noted.as_ref().is_some_and(|(at, before)| *before == people && at_ms < at + NOTE_EVERY_MS) {
            return;
        }
        self.people.push(at_ms, people.clone());
        self.noted = Some((at_ms, people));
    }

    /// Why the call's window has not been readable at all by `now_ms`, for long enough that it is
    /// a setting and not a window still opening.
    pub fn shut_out(&self, now_ms: u64) -> Option<Sight> {
        self.blind.filter(|(since, _)| !self.open && now_ms >= since + BLIND_MS).map(|(_, why)| why)
    }
}

/// What to do when whisp can't read a call app's window. `host` is the app whisp runs in.
pub fn how_to_open(why: Sight, app: App, host: &str) -> String {
    let what = format!("whisp can't read the {} window, so the people on the call stay \"Speaker 1\", \"Speaker 2\". ", app.name());
    let pane = "System Settings → Privacy & Security → Accessibility";
    let fix = match why {
        Sight::NotAllowed => format!("Turn {host} on under {pane}, then quit {host} (⌘Q) and open it again."),
        _ => {
            // Teams shows its calls in a second program, which macOS counts as another app.
            let of = if app == App::Teams { "Microsoft Teams and Microsoft Teams WebView Helper".to_owned() } else { app.name().to_owned() };
            format!("macOS may let {host} read only some apps: under {pane}, allow it for {of}, or remove {host} there and add it again for all apps.")
        }
    };
    what + &fix
}

pub struct Watch {
    /// The marks that name lines during the call.
    known: Vec<(String, i64)>,
    seen: Arc<Mutex<Seen>>,
    on_call: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    pub fn start(started: Instant, app: App, me: &str) -> Self {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let on_call = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        // A call app whisp doesn't know has no window it could read.
        let thread = if app == App::Other {
            None
        } else {
            let (seen, on_call, done, me) = (seen.clone(), on_call.clone(), done.clone(), me.to_owned());
            std::thread::Builder::new()
                .name("call-people".into())
                .spawn(move || {
                    let mut tiles = CallTiles::new(app, &me);
                    let mut told = false;
                    while !done.load(Ordering::Relaxed) {
                        let mut wait = LOOK_EVERY;
                        if on_call.load(Ordering::Relaxed) {
                            let from = Instant::now();
                            let reading = tiles.read();
                            let took = from.elapsed();
                            let at = (started.elapsed() - took / 2).as_millis() as u64;
                            let mut s = seen.lock().unwrap_or_else(|e| e.into_inner());
                            s.add(at, reading);
                            if !told && s.ever {
                                told = true;
                                log::info!("reading the {} window: {} other(s) on the call", app.name(), s.people.names().len());
                            }
                            wait = if s.ever { (took * SHARE).clamp(LOOK_EVERY, LOOK_AT_LEAST) } else { LOOK_AT_LEAST };
                        }
                        let next = Instant::now() + wait;
                        while Instant::now() < next && !done.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                })
                .map_err(|e| log::warn!("who is on the call won't be read: {e}"))
                .ok()
        };
        Self { known: Learnt::load().known(app), seen, on_call, done, thread }
    }

    /// Looks only while the call's own sound is being recorded.
    pub fn on_call(&self, on: bool) {
        self.on_call.store(on, Ordering::Relaxed);
    }

    pub fn now(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Who was marked as speaking in `[start, end)`, as far as known marks say.
    pub fn marked(&self, seen: &Seen, start_ms: u64, end_ms: u64) -> Option<String> {
        seen.lights.who(start_ms, end_ms, &self.known).map(str::to_owned)
    }

    pub fn finish(mut self) -> Seen {
        self.done.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        std::mem::take(&mut *self.now())
    }
}
