//! What Linux and Windows share: which program is which calling app, a recording that keeps time,
//! the small sounds, and stand-ins for what only the Mac has so far.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{bail, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::audio::SharedBuffer;
use crate::calls::AudioProcess;

const ONLY_MAC: &str = "this part of whisp works on macOS only, for now";

/// Programs by the start of their name (lower case, without `.exe`), and the Mac app they are.
/// `[meeting] apps` names apps by the Mac's IDs, and one config serves all of a user's computers.
const PROGRAMS: &[(&str, &str)] = &[
    ("ms-teams", "com.microsoft.teams2"),
    ("teams", "com.microsoft.teams2"),
    ("zoom", "us.zoom.xos"),
    ("slack", "com.tinyspeck.slackmacgap"),
    ("ciscocollabhost", "Cisco-Systems.Spark"),
    ("webex", "com.webex.meetingmanager"),
    ("atmgr", "com.webex.meetingmanager"),
    ("whatsapp", "net.whatsapp.WhatsApp"),
    ("discord", "com.hnc.Discord"),
    ("telegram", "ru.keepcoder.Telegram"),
    ("google-chrome", "com.google.Chrome"),
    ("chrome", "com.google.Chrome"),
    ("chromium", "org.chromium.Chromium"),
    ("brave", "com.brave.Browser"),
    ("msedge", "com.microsoft.edgemac"),
    ("microsoft-edge", "com.microsoft.edgemac"),
    ("vivaldi", "com.vivaldi.Vivaldi"),
    ("opera", "com.operasoftware.Opera"),
    ("firefox", "org.mozilla.firefox"),
];

/// The ID a program goes by in `[meeting] apps`. One whisp doesn't know goes by its own name.
pub fn app_id(program: &str) -> String {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program).to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    PROGRAMS.iter().find(|(p, _)| name.starts_with(p)).map_or_else(|| name.to_owned(), |(_, id)| (*id).to_owned())
}

/// Puts a program's streams together: one entry for each process, that takes the microphone if any
/// of its streams does and plays if any does.
pub fn by_process(streams: impl IntoIterator<Item = AudioProcess>) -> Vec<AudioProcess> {
    let mut all: Vec<AudioProcess> = Vec::new();
    for s in streams {
        match all.iter_mut().find(|p| p.pid == s.pid && p.bundle_id == s.bundle_id) {
            Some(p) => {
                p.mic |= s.mic;
                p.sound |= s.sound;
            }
            None => all.push(s),
        }
    }
    all
}

/// Sound from a source that says nothing while nothing plays, written so that its length is the
/// time that has passed: a line's time in the notes counts samples.
pub struct Steady {
    buffer: SharedBuffer,
    started: Instant,
    pushed: u64,
}

/// How far the sound may be behind the clock before silence takes the place of what is missing.
/// More than a busy computer holds sound up for.
const LATE: f64 = 0.25;

impl Steady {
    pub fn new(buffer: SharedBuffer, now: Instant) -> Self {
        Self { buffer, started: now, pushed: 0 }
    }

    pub fn push(&mut self, samples: &[f32], now: Instant) {
        self.fill(now, samples.len() as u64);
        self.buffer.push(samples);
        self.pushed += samples.len() as u64;
    }

    /// Silence for the time in which nothing came, `coming` samples from its end.
    pub fn fill(&mut self, now: Instant, coming: u64) {
        let rate = f64::from(self.buffer.rate);
        let due = (now.duration_since(self.started).as_secs_f64() * rate) as u64;
        let missing = due.saturating_sub(self.pushed + coming);
        if missing as f64 > LATE * rate {
            self.buffer.push(&vec![0.0; missing as usize]);
            self.pushed += missing;
        }
    }
}

/// The clipboard. Its owner has to stay around: on Linux the text goes when whoever copied it does.
static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

pub fn with_clipboard<T>(f: impl FnOnce(&mut arboard::Clipboard) -> Result<T, arboard::Error>) -> Result<T> {
    let mut slot = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
    let clipboard = match &mut *slot {
        Some(c) => c,
        None => slot.insert(arboard::Clipboard::new().map_err(|e| anyhow::anyhow!("clipboard: {e}"))?),
    };
    f(clipboard).map_err(|e| anyhow::anyhow!("clipboard: {e}"))
}

/// Puts text on the clipboard (no paste).
pub fn copy_text(text: &str) -> Result<()> {
    with_clipboard(|c| c.set_text(text.to_owned()))
}

/// A soft note: its pitch, how long it rings, and when it starts, in seconds.
type Note = (f32, f32, f32);

/// The Mac's sound names, played as short notes of whisp's own.
fn notes(name: &str) -> &'static [Note] {
    match name {
        "Tink" => &[(1320.0, 0.09, 0.0)],
        "Pop" => &[(660.0, 0.09, 0.0)],
        _ => &[(880.0, 0.35, 0.0), (1320.0, 0.45, 0.12)],
    }
}

fn synth(notes: &[Note], rate: u32) -> Vec<f32> {
    let seconds = notes.iter().map(|(_, rings, at)| rings + at).fold(0.0, f32::max);
    (0..(seconds * rate as f32) as usize)
        .map(|i| {
            let t = i as f32 / rate as f32;
            let sum: f32 = notes
                .iter()
                .filter(|(_, rings, at)| t >= *at && t < at + rings)
                .map(|(pitch, rings, at)| {
                    let t = t - at;
                    let swell = (t / 0.004).min(1.0) * (1.0 - t / rings).powi(2);
                    (t * pitch * std::f32::consts::TAU).sin() * swell
                })
                .sum();
            sum * 0.12
        })
        .collect()
}

/// Plays a small sound without waiting for it. Not in tests.
pub fn play_sound(name: &str) {
    if cfg!(test) {
        return;
    }
    let notes = notes(name);
    std::thread::spawn(move || {
        if let Err(e) = play(notes) {
            log::debug!("no sound: {e:#}");
        }
    });
}

fn play(notes: &[Note]) -> Result<()> {
    let device = cpal::default_host().default_output_device().ok_or_else(|| anyhow::anyhow!("no speaker found"))?;
    let format = device.default_output_config()?;
    let (channels, rate) = (format.channels() as usize, format.sample_rate().0);
    let samples = synth(notes, rate);
    let length = std::time::Duration::from_secs_f32(samples.len() as f32 / rate as f32);
    let mut at = 0;
    let mut next = move || {
        at += 1;
        samples.get(at - 1).copied().unwrap_or(0.0)
    };
    let failed = |e| log::debug!("sound: {e}");
    let config = format.config();
    let stream = match format.sample_format() {
        cpal::SampleFormat::I16 => device.build_output_stream(
            &config,
            move |out: &mut [i16], _: &_| out.chunks_mut(channels).for_each(|frame| frame.fill((next() * f32::from(i16::MAX)) as i16)),
            failed,
            None,
        )?,
        _ => device.build_output_stream(&config, move |out: &mut [f32], _: &_| out.chunks_mut(channels).for_each(|frame| frame.fill(next())), failed, None)?,
    };
    stream.play()?;
    std::thread::sleep(length + std::time::Duration::from_millis(250));
    Ok(())
}

// What only the Mac has so far: reading what is inside other apps' windows (Teams' names and
// captions, the agent's view of the screen), and the panels over other apps.

pub fn system_audio_allowed() -> Option<bool> {
    None
}

pub fn ask_system_audio() -> bool {
    false
}

pub fn screen_recording_allowed(_ask: bool) -> bool {
    false
}

pub fn teams_sharing() -> bool {
    false
}

pub fn teams_captions() -> Option<Vec<(String, String)>> {
    None
}

pub fn teams_call_window() -> Option<bool> {
    None
}

pub fn teams_clock() -> Option<crate::ringing::Clock> {
    None
}

pub fn teams_tiles() -> Option<Vec<String>> {
    None
}

pub fn teams_title() -> Option<String> {
    None
}

/// The people in a call's window. Another system fills a `callview::Tree` from its own way of
/// reading windows; the rest is the same everywhere.
pub struct CallTiles;

impl CallTiles {
    pub fn new(_app: crate::callview::App, _me: &str) -> Self {
        Self
    }

    pub fn read(&mut self) -> crate::callview::Reading {
        crate::callview::Reading::nothing(crate::callview::Sight::Shut)
    }
}

pub struct Field;

pub fn focused_field() -> Option<Field> {
    None
}

impl Field {
    pub fn text(&self) -> Option<String> {
        None
    }
}

pub fn automation_allowed(_bundle_id: &str, _ask: bool) -> Option<bool> {
    None
}

pub fn probe_teams(_out_dir: &Path, _seconds: u64) -> Result<PathBuf> {
    bail!(ONLY_MAC)
}

pub fn probe_app(_out_dir: &Path, _seconds: u64, _name: &str, _mask: bool) -> Result<PathBuf> {
    bail!(ONLY_MAC)
}

pub fn run_overlay() -> Result<()> {
    bail!(ONLY_MAC)
}

pub fn screen() -> Arc<dyn crate::agent::uiplan::Screen> {
    Arc::new(crate::agent::tools::NoScreen)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn programs_go_by_the_ids_the_config_has() {
        for (program, id) in [
            ("/opt/zoom/zoom", "us.zoom.xos"),
            ("C:\\Users\\me\\AppData\\Roaming\\Zoom\\bin\\Zoom.exe", "us.zoom.xos"),
            ("ms-teams.exe", "com.microsoft.teams2"),
            ("teams-for-linux", "com.microsoft.teams2"),
            ("chrome", "com.google.Chrome"),
            ("firefox-bin", "org.mozilla.firefox"),
            ("Jitsi Meet.exe", "jitsi meet"),
        ] {
            assert_eq!(app_id(program), id, "{program}");
        }
    }

    #[test]
    fn a_programs_streams_count_as_one() {
        let stream = |pid, mic, sound| AudioProcess { object: pid, pid: pid as i32, bundle_id: "us.zoom.xos".into(), mic, sound };
        assert_eq!(by_process([stream(4, true, false), stream(9, false, true), stream(4, false, true)]), [stream(4, true, true), stream(9, false, true)]);
    }

    #[test]
    fn a_quiet_stretch_keeps_its_length() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let buffer = SharedBuffer::new(1000);
        let mut s = Steady::new(buffer.clone(), start);
        s.push(&[0.5; 100], at(100));
        s.push(&[0.5; 100], at(300)); // a little late is only late
        assert_eq!(buffer.len(), 200);
        s.fill(at(1300), 0);
        assert_eq!(buffer.len(), 1300);
        s.push(&[0.5; 100], at(2000));
        assert_eq!(buffer.len(), 2000, "and what comes after it is where it belongs");
        assert_eq!(buffer.copy_from(1899)[..2], [0.0, 0.5]);
    }

    #[test]
    fn the_small_sounds_are_short_and_soft() {
        for name in ["Tink", "Pop", "Glass"] {
            let s = synth(notes(name), 48_000);
            assert!(s.len() < 48_000 && s.iter().all(|v| v.abs() < 0.25), "{name}");
            assert!(s.iter().any(|v| v.abs() > 0.03), "{name}");
        }
    }
}
