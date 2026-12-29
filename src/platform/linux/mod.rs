//! Linux: sound from PipeWire or PulseAudio, shortcuts and pasting through X11.

use std::sync::mpsc::Sender;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use arboard::{ClearExtLinux, GetExtLinux, LinuxClipboardKind, SetExtLinux};

use super::pc::{app_id, with_clipboard};
use super::Hit;
use crate::calls::{self, Browser, CallState, SeenSites};
use crate::shortcut::Shortcuts;

#[cfg(test)]
mod desktop_tests;
mod sound;
mod x11;

pub use super::pc::*;
pub use sound::{microphone_name, AppAudioTap};

/// Time the program in front gets to read the clipboard before it is restored.
const RESTORE_AFTER: Duration = Duration::from_millis(500);

/// A Wayland session: programs see neither the keyboard nor each other's windows.
fn wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland") || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

pub fn keyboard_allowed(_ask: bool) -> bool {
    !wayland() && x11::listenable().is_ok()
}

pub fn listen_shortcuts(shortcuts: Arc<Shortcuts>, tx: Sender<Hit>) -> Result<()> {
    if wayland() {
        shortcuts.set_keyboard_blocked(true);
        bail!(crate::shortcut::keyboard_blocked_help());
    }
    let blocked = shortcuts.clone();
    x11::listen_shortcuts(shortcuts, tx).inspect_err(|_| blocked.set_keyboard_blocked(true))
}

/// Linux asks nobody about the microphone.
pub fn mic_allowed() -> Option<bool> {
    None
}

pub fn accessibility_trusted(_prompt: bool) -> bool {
    !wayland()
}

pub fn open_privacy_pane(_anchor: &str) {}

/// Pastes text at the caret, then puts back what was on the clipboard. Terminals paste what was
/// last selected on Shift+Insert, everything else the clipboard, so the text goes on both.
pub fn paste_text(text: &str) -> Result<()> {
    let both = [LinuxClipboardKind::Clipboard, LinuxClipboardKind::Primary];
    let saved: Vec<Option<String>> = both.iter().map(|k| with_clipboard(|c| c.get().clipboard(*k).text()).ok()).collect();
    for kind in both {
        // Clipboard managers keep what is copied; what you dictate is not theirs to keep.
        with_clipboard(|c| c.set().clipboard(kind).exclude_from_history().text(text.to_owned()))?;
    }
    if wayland() {
        // Nothing else shows that the words are there.
        notify(vec!["--transient".into(), "--".into(), "Your words are copied".into(), "Press Ctrl+V to paste them.".into()]);
        bail!("copied to the clipboard but not pasted: press Ctrl+V");
    }
    x11::press_paste().context("copied to the clipboard but not pasted")?;
    std::thread::sleep(RESTORE_AFTER);
    // Unless something new was copied in the meantime.
    for (kind, old) in both.into_iter().zip(saved) {
        if with_clipboard(|c| c.get().clipboard(kind).text()).is_ok_and(|now| now == text) {
            let _ = match old {
                // It may be a password, whose own mark was lost when it was read.
                Some(old) => with_clipboard(|c| c.set().clipboard(kind).exclude_from_history().text(old)),
                None => with_clipboard(|c| c.clear_with().clipboard(kind)),
            };
        }
    }
    Ok(())
}

/// The titles of a browser's windows, nothing inside them.
fn window_titles(browser: &Browser) -> Vec<String> {
    let windows = x11::windows().unwrap_or_default();
    windows.into_iter().filter(|(program, _)| browser.is(&app_id(program))).map(|(_, title)| title).collect()
}

/// Calls seen in browsers, shared by everyone who asks.
static SEEN: LazyLock<Mutex<SeenSites>> = LazyLock::new(Default::default);

/// Looks at every program using sound and reports what the calling apps are doing.
pub fn call_state(apps: &[String]) -> Result<CallState> {
    let processes = sound::audio_processes()?;
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    Ok(calls::call_state(&processes, apps, &mut seen, window_titles, Instant::now()).with_unknown(&processes))
}

/// Shows a notification that stays until it is dismissed.
pub fn show_alert(title: &str, body: &str) {
    play_sound("Glass");
    notify(vec!["--urgency=critical".into(), "--".into(), title.into(), body.into()]);
}

fn notify(args: Vec<String>) {
    if cfg!(test) {
        return;
    }
    std::thread::spawn(move || {
        if let Err(e) = std::process::Command::new("notify-send").arg("--app-name=whisp").args(args).output() {
            log::warn!("no notification shown (is libnotify-bin installed?): {e}");
        }
    });
}

/// The memory only this process uses, in bytes.
pub fn footprint_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb = |name: &str| status.lines().find_map(|l| l.strip_prefix(name)).and_then(|l| l.trim().trim_end_matches(" kB").parse::<u64>().ok());
    Some((kb("RssAnon:")? + kb("VmSwap:").unwrap_or(0)) * 1024)
}
