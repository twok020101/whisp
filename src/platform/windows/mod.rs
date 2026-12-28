//! Windows: sound from WASAPI, shortcuts from a keyboard hook, pasting as Ctrl+V.

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use arboard::SetExtWindows;

use super::pc::{app_id, with_clipboard};
use crate::calls::{self, Browser, CallState, SeenSites};

mod desk;
#[cfg(test)]
mod desktop_tests;
mod sound;

pub use super::pc::*;
pub use desk::{footprint_bytes, listen_shortcuts, mic_allowed};
pub use sound::AppAudioTap;

/// Time the program in front gets to read the clipboard before it is restored.
const RESTORE_AFTER: Duration = Duration::from_millis(500);

/// Windows asks nobody about the keyboard.
pub fn keyboard_allowed(_ask: bool) -> bool {
    true
}

pub fn accessibility_trusted(_prompt: bool) -> bool {
    true
}

/// The one privacy page whisp depends on.
pub fn open_privacy_pane(_anchor: &str) {
    crate::os::open(std::path::Path::new("ms-settings:privacy-microphone"));
}

/// Pastes text at the caret, then puts back what was on the clipboard.
pub fn paste_text(text: &str) -> Result<()> {
    let saved = with_clipboard(|c| c.get_text()).ok();
    // Windows keeps a history of what is copied, and can send it to the user's other computers.
    // What you dictate is for neither.
    with_clipboard(|c| c.set().exclude_from_history().exclude_from_cloud().text(text.to_owned()))?;
    desk::press_paste().context("copied to the clipboard but not pasted")?;
    std::thread::sleep(RESTORE_AFTER);
    // Unless something new was copied in the meantime.
    if with_clipboard(|c| c.get_text()).is_ok_and(|now| now == text) {
        let _ = match saved {
            Some(old) => with_clipboard(|c| c.set().exclude_from_history().exclude_from_cloud().text(old)),
            None => with_clipboard(|c| c.clear()),
        };
    }
    Ok(())
}

/// The titles of a browser's windows, nothing inside them.
fn window_titles(browser: &Browser) -> Vec<String> {
    desk::windows().into_iter().filter(|(program, _)| browser.is(&app_id(program))).map(|(_, title)| title).collect()
}

/// Calls seen in browsers, shared by everyone who asks.
static SEEN: LazyLock<Mutex<SeenSites>> = LazyLock::new(Default::default);

/// Looks at every program using sound and reports what the calling apps are doing.
pub fn call_state(apps: &[String]) -> Result<CallState> {
    let processes = sound::audio_processes()?;
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    Ok(calls::call_state(&processes, apps, &mut seen, window_titles, Instant::now()).with_unknown(&processes))
}

/// Shows an alert that stays until it is dismissed.
pub fn show_alert(title: &str, body: &str) {
    if cfg!(test) {
        return;
    }
    let (title, body) = (title.to_owned(), body.to_owned());
    std::thread::spawn(move || {
        play_sound("Glass");
        desk::message(&title, &body);
    });
}
