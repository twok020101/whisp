mod ax;
mod privacy;
mod calls;
mod hotkey;
mod overlay;
mod paste;
mod probe;
mod tap;
mod teams;

pub use calls::call_state;
pub use hotkey::{keyboard_allowed, listen_shortcuts};
pub use privacy::{ask_system_audio, automation_allowed, mic_allowed, open_privacy_pane, system_audio_allowed};
pub use overlay::run_overlay;
pub use paste::{accessibility_trusted, copy_text, paste_text};
pub use probe::probe_teams;
pub use tap::AppAudioTap;
pub use teams::{teams_call_window, teams_captions, teams_sharing, teams_tiles};

/// The screen the agent reads and drives: Accessibility on the Mac.
pub fn screen() -> std::sync::Arc<dyn crate::agent::uiplan::Screen> {
    std::sync::Arc::new(ax::MacScreen::default())
}

/// Plays one of the system sounds without waiting for it.
pub fn play_sound(name: &str) {
    let path = format!("/System/Library/Sounds/{name}.aiff");
    let _ = std::process::Command::new("afplay")
        .args(["-v", "0.4", &path])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Puts a catch-up on screen over every app: a notification banner with a sound at once, then
/// a window that stays until dismissed (or for ten minutes), so it is there when you come back.
pub fn show_alert(title: &str, body: &str) {
    let (title, body) = (title.to_owned(), body.to_owned());
    std::thread::spawn(move || {
        let short: String = body.lines().next().unwrap_or("").chars().take(120).collect();
        let _ = std::process::Command::new("osascript")
            .args([
                "-e", "on run argv",
                "-e", "display notification (item 2 of argv) with title (item 1 of argv) sound name \"Ping\"",
                "-e", "end run",
                &title, &short,
            ])
            .output();
        let _ = std::process::Command::new("osascript")
            .args([
                "-e", "on run argv",
                "-e", "tell application \"System Events\"",
                "-e", "activate",
                "-e", "display dialog (item 2 of argv) with title (item 1 of argv) buttons {\"OK\"} default button 1 with icon note giving up after 600",
                "-e", "end tell",
                "-e", "end run",
                &title, &body,
            ])
            .output();
    });
}
