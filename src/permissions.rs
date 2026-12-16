//! The macOS permissions whisp needs, asked for together on the first run. macOS gives them to
//! the app whisp runs in (Warp, Terminal, iTerm…), never to whisp, so the steps name that app.

use std::time::{Duration, Instant};

use crate::platform;

/// One permission, as macOS reports it now.
pub struct Permission {
    pub name: &'static str,
    /// What whisp needs it for.
    pub why: &'static str,
    /// Its pane under System Settings → Privacy & Security.
    pub pane: &'static str,
    /// None: macOS has not asked yet.
    pub allowed: Option<bool>,
}

/// The app whisp is running in, as the user knows it.
pub fn host_app() -> &'static str {
    match std::env::var("TERM_PROGRAM").as_deref() {
        Ok("WarpTerminal") => "Warp",
        Ok("Apple_Terminal") => "Terminal",
        Ok("iTerm.app") => "iTerm",
        Ok("ghostty") => "Ghostty",
        Ok("vscode") => "your editor (VS Code or Cursor)",
        _ => "your terminal app",
    }
}

/// The permissions macOS can report on. System Audio Recording can't be read, only asked for.
pub fn current() -> Vec<Permission> {
    vec![
        Permission { name: "Microphone", why: "dictation", pane: "Privacy_Microphone", allowed: platform::mic_allowed() },
        Permission {
            name: "Input Monitoring",
            why: "the shortcuts",
            pane: "Privacy_ListenEvent",
            allowed: Some(platform::keyboard_allowed(false)),
        },
        Permission {
            name: "Accessibility",
            why: "pasting, and the agent pressing buttons",
            pane: "Privacy_Accessibility",
            allowed: Some(platform::accessibility_trusted(false)),
        },
    ]
}

/// The ones not allowed yet.
pub fn missing() -> Vec<Permission> {
    current().into_iter().filter(|p| p.allowed != Some(true)).collect()
}

/// One sentence on what is missing and how to fix it, or None when all is allowed.
pub fn missing_help() -> Option<String> {
    let missing = missing();
    if missing.is_empty() {
        return None;
    }
    let list = missing.iter().map(|p| format!("{} ({})", p.name, p.why)).collect::<Vec<_>>().join(", ");
    Some(format!(
        "macOS still needs {app} allowed for {list}. Turn {app} on in each under System Settings → \
         Privacy & Security, then quit {app} (Cmd+Q) and open it again",
        app = host_app()
    ))
}

fn marker() -> std::path::PathBuf {
    crate::config::data_dir().join("permissions-asked")
}

/// On the first run, asks macOS for everything at once, so its prompts come up now rather than
/// one by one the first time each feature is used. Afterwards, says on the status line what is
/// still missing. Runs on its own thread.
pub fn ask_on_first_run() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let first = !marker().exists();
    if first {
        // Each of these puts the terminal in its System Settings list and shows macOS's prompt.
        platform::keyboard_allowed(true);
        platform::accessibility_trusted(true);
        if platform::mic_allowed().is_none() {
            // Opening the microphone is what asks for it; wait for the answer before the next.
            if let Ok(mic) = crate::audio::MicRecorder::start() {
                let start = Instant::now();
                while platform::mic_allowed().is_none() && start.elapsed() < Duration::from_secs(120) {
                    std::thread::sleep(Duration::from_millis(300));
                }
                drop(mic);
            }
        }
        // Meeting recordings hear the other people through the Mac's sound; starting the tap
        // once asks for System Audio Recording.
        if let Ok(tap) = platform::AppAudioTap::start_all() {
            std::thread::sleep(Duration::from_secs(1));
            drop(tap);
        }
        if let Some(dir) = marker().parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(marker(), "1\n");
    }
    match missing_help() {
        Some(help) => log::warn!("{help}"),
        None if first => log::info!("macOS permissions are all set"),
        None => {}
    }
}
