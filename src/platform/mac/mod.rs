mod calls;
mod hotkey;
mod paste;
mod probe;
mod tap;

pub use calls::call_state;
pub use hotkey::listen_shortcuts;
pub use paste::{accessibility_trusted, paste_text};
pub use probe::probe_teams;
pub use tap::AppAudioTap;

/// Plays one of the system sounds without waiting for it.
pub fn play_sound(name: &str) {
    let path = format!("/System/Library/Sounds/{name}.aiff");
    let _ = std::process::Command::new("afplay")
        .args(["-v", "0.4", &path])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}
