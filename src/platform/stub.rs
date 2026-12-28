//! Stand-ins for systems other than macOS.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use anyhow::{bail, Result};

use super::Hit;
use crate::calls::CallState;
use crate::audio::SharedBuffer;

const ONLY_MAC: &str = "this part of whisp works on macOS only";

pub fn listen_shortcuts(_shortcuts: Arc<crate::shortcut::Shortcuts>, _tx: Sender<Hit>) -> Result<()> {
    bail!(ONLY_MAC)
}

pub fn keyboard_allowed(_ask: bool) -> bool {
    false
}

pub fn mic_allowed() -> Option<bool> {
    None
}

pub fn open_privacy_pane(_anchor: &str) {}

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

pub fn automation_allowed(_bundle_id: &str, _ask: bool) -> Option<bool> {
    None
}

pub fn paste_text(_text: &str) -> Result<()> {
    bail!(ONLY_MAC)
}

pub fn copy_text(_text: &str) -> Result<()> {
    bail!(ONLY_MAC)
}

pub fn call_state(_apps: &[String]) -> Result<CallState> {
    bail!(ONLY_MAC)
}

pub struct AppAudioTap {
    pub buffer: SharedBuffer,
}

impl AppAudioTap {
    #[allow(dead_code)]
    pub fn start(_process_objects: &[u32]) -> Result<Self> {
        bail!(ONLY_MAC)
    }

    pub fn start_all() -> Result<Self> {
        bail!(ONLY_MAC)
    }
}

pub fn probe_teams(_out_dir: &Path, _seconds: u64) -> Result<PathBuf> {
    bail!(ONLY_MAC)
}

pub fn probe_app(_out_dir: &Path, _seconds: u64, _name: &str, _mask: bool) -> Result<PathBuf> {
    bail!(ONLY_MAC)
}

pub fn play_sound(_name: &str) {}

pub fn run_overlay() -> Result<()> {
    anyhow::bail!("the overlay needs macOS")
}

pub fn accessibility_trusted(_prompt: bool) -> bool {
    false
}

pub fn show_alert(_title: &str, _body: &str) {}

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

/// No screen to act on outside macOS.
pub fn screen() -> Arc<dyn crate::agent::uiplan::Screen> {
    Arc::new(crate::agent::tools::NoScreen)
}

pub fn footprint_bytes() -> Option<u64> {
    None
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
