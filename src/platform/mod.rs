//! macOS integration (shortcuts, paste, call detection and audio, Teams window reading).
//! Other systems get stubs, so the portable parts build and test anywhere.

/// A global shortcut was used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum Hit {
    Dictation(KeyEvent),
    /// Start or stop a meeting recording.
    Meeting,
    /// The agent's key (hold to talk, tap for hands-free).
    Agent(KeyEvent),
    /// Escape on its own: stops the agent when it is talking or working.
    Escape,
}

/// A change of the dictation key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum KeyEvent {
    Down,
    Up,
    /// Another key was typed while the dictation key was held (e.g. Option+e for é).
    Chord,
}

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(not(target_os = "macos"))]
mod stub;
#[cfg(not(target_os = "macos"))]
pub use stub::*;
