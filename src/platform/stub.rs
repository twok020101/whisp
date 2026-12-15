//! Stand-ins for systems other than macOS.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use anyhow::{bail, Result};

use super::{CallState, KeyEvent};
use crate::audio::SharedBuffer;

const ONLY_MAC: &str = "this part of whisp works on macOS only";

pub fn listen_hotkey(_key: &str, _tx: Sender<KeyEvent>) -> Result<()> {
    bail!(ONLY_MAC)
}

pub fn paste_text(_text: &str) -> Result<()> {
    bail!(ONLY_MAC)
}

pub fn call_state(_apps: &[String]) -> Result<CallState> {
    bail!(ONLY_MAC)
}

pub struct AppAudioTap {
    pub buffer: SharedBuffer,
}

impl AppAudioTap {
    pub fn start(_process_objects: &[u32]) -> Result<Self> {
        bail!(ONLY_MAC)
    }
}

pub fn probe_teams(_out_dir: &Path, _seconds: u64) -> Result<PathBuf> {
    bail!(ONLY_MAC)
}

pub fn play_sound(_name: &str) {}

pub fn accessibility_trusted(_prompt: bool) -> bool {
    false
}

pub fn show_alert(_title: &str, _body: &str) {}
