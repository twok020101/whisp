//! What each system does its own way: shortcuts, pasting, call detection, the sound of a call, and
//! on the Mac reading Teams' window. One module each for macOS, Linux and Windows, with the same
//! functions; `pc` holds what Linux and Windows share.

/// A global shortcut was used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
pub enum KeyEvent {
    Down,
    Up,
    /// Another key was typed while the dictation key was held (e.g. Option+e for é).
    Chord,
}

mod keys;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(not(target_os = "macos"))]
mod pc;
#[cfg(all(feature = "vulkan", not(target_os = "macos")))]
mod vulkan;

#[cfg(all(test, not(target_os = "macos")))]
mod desktop;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
