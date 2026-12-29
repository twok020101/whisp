//! The macOS permissions whisp needs, checked every time whisp starts. What macOS has not asked
//! about yet is asked for then, together; what was refused (macOS never asks twice) gets its
//! System Settings page opened, at most once a day. macOS gives these to the app whisp runs in
//! (Warp, Terminal, iTerm…), never to whisp, so the steps name that app.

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
    if std::env::var_os("WHISP_APP").is_some() {
        return "Whisp";
    }
    match std::env::var("TERM_PROGRAM").as_deref() {
        Ok("WarpTerminal") => "Warp",
        Ok("Apple_Terminal") => "Terminal",
        Ok("iTerm.app") => "iTerm",
        Ok("ghostty") => "Ghostty",
        Ok("vscode") => "your editor (VS Code or Cursor)",
        _ => "your terminal app",
    }
}

/// Every permission whisp uses, as macOS reports it now. Windows has one switch that matters, the
/// microphone's, and Linux none.
pub fn current() -> Vec<Permission> {
    if !cfg!(target_os = "macos") {
        let microphone = |allowed| Permission { name: "Microphone", why: "dictation and meetings", pane: "", allowed: Some(allowed) };
        return platform::mic_allowed().map(microphone).into_iter().collect();
    }
    let mut list = vec![
        Permission { name: "Microphone", why: "dictation", pane: "Privacy_Microphone", allowed: platform::mic_allowed() },
        Permission {
            name: "Input Monitoring",
            why: "the shortcuts",
            pane: "Privacy_ListenEvent",
            allowed: Some(platform::keyboard_allowed(false)),
        },
        Permission {
            name: "Accessibility",
            why: "pasting, names of the people on a call, and the agent pressing buttons",
            pane: "Privacy_Accessibility",
            allowed: Some(platform::accessibility_trusted(false)),
        },
        Permission {
            name: "System Audio Recording",
            why: "the other people's voices in meetings",
            // "Screen & System Audio Recording"; its "System Audio Recording Only" list is the one.
            pane: "Privacy_ScreenCapture",
            allowed: platform::system_audio_allowed(),
        },
    ];
    let agent = crate::config::live().map(|c| c.agent.clone()).or_else(|| crate::config::Config::load(None).ok().map(|c| c.agent)).unwrap_or_default();
    // The agent looks at the screen when reading it as text is not enough.
    if agent.enabled && agent.screenshots {
        list.push(Permission {
            name: "Screen Recording",
            why: "the agent looking at the screen",
            // The top list of "Screen & System Audio Recording".
            pane: "Privacy_ScreenCapture",
            allowed: Some(platform::screen_recording_allowed(false)),
        });
    }
    // In Whisp.app the agent opens projects and files anywhere in the home folder, and macOS
    // would otherwise ask once per folder (Desktop, Documents, Downloads…). One Full Disk Access
    // covers them all. macOS has no prompt for it, so it is always "open Settings". It is a lot to
    // hand over, so whisp doesn't ask for it while the agent is off.
    if agent.enabled && std::env::var_os("WHISP_APP").is_some() {
        list.push(Permission {
            name: "Full Disk Access",
            why: "opening your projects and files without a prompt per folder",
            pane: "Privacy_AllFiles",
            allowed: Some(full_disk_access()),
        });
    }
    list
}

/// Only a process with Full Disk Access can open the system's privacy database.
fn full_disk_access() -> bool {
    cfg!(target_os = "macos") && std::fs::File::open("/Library/Application Support/com.apple.TCC/TCC.db").is_ok()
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
    if !cfg!(target_os = "macos") {
        return Some(
            "Windows keeps the microphone from desktop apps, so whisp hears nothing. Turn on \"Let desktop apps access your microphone\" \
             under Settings → Privacy & security → Microphone"
                .into(),
        );
    }
    let list = missing.iter().map(|p| format!("{} ({})", p.name, p.why)).collect::<Vec<_>>().join(", ");
    let audio = match (
        missing.iter().any(|p| p.name == "System Audio Recording"),
        missing.iter().any(|p| p.name == "Screen Recording"),
    ) {
        (true, true) => " (both are under Screen & System Audio Recording: Screen Recording in the top list, System Audio Recording under \"System Audio Recording Only\")",
        (true, false) => " (System Audio Recording is under Screen & System Audio Recording → \"System Audio Recording Only\")",
        (false, true) => " (Screen Recording is the top list of Screen & System Audio Recording)",
        (false, false) => "",
    };
    Some(format!(
        "macOS still needs {app} allowed for {list}. Turn {app} on in each under System Settings → \
         Privacy & Security{audio}, then quit {app} (Cmd+Q) and open it again",
        app = host_app()
    ))
}

fn marker() -> std::path::PathBuf {
    crate::config::data_dir().join("permissions-asked")
}

/// When the Settings pages for refused permissions were last opened.
fn opened_marker() -> std::path::PathBuf {
    crate::config::data_dir().join("permissions-opened")
}

/// Settings pages open themselves at most this often; the status line says it every time.
const REOPEN_AFTER: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Every start: asks macOS for whatever it has not asked about yet, all at once, so the prompts
/// come up now rather than one by one the first time each feature is used. For what was refused,
/// opens its System Settings page (once a day at most) and says on the status line how to fix
/// it. Runs on its own thread.
pub fn ask_on_start() {
    if !cfg!(target_os = "macos") {
        say_what_is_missing(false);
        return;
    }
    let first = !marker().exists();
    let before = current();
    let unasked = |name: &str| before.iter().any(|p| p.name == name && p.allowed != Some(true));
    // Each of these puts the terminal in its System Settings list and, if macOS has not asked
    // yet, shows its prompt. Asking about something already answered shows nothing.
    if unasked("Input Monitoring") {
        platform::keyboard_allowed(true);
    }
    if unasked("Accessibility") {
        platform::accessibility_trusted(true);
    }
    if unasked("Screen Recording") {
        platform::screen_recording_allowed(true);
    }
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
    // Meeting recordings hear the other people through the Mac's sound. Until it is allowed,
    // ask every start (macOS shows nothing once it has been answered). A terminal app may not
    // get that prompt, so on the first run, or when the ask can't be made, starting a tap is
    // the ask too.
    let audio = platform::system_audio_allowed();
    // `ask_system_audio` must run first: it is the ask; the tap is the fallback.
    if audio != Some(true) && (!platform::ask_system_audio() || first) {
        if let Ok(tap) = platform::AppAudioTap::start_all() {
            std::thread::sleep(Duration::from_secs(1));
            drop(tap);
        }
    }
    if let Some(dir) = marker().parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(marker(), "1\n");

    // Give the prompts a moment to be answered, then see what is still missing.
    let deadline = Instant::now() + Duration::from_secs(20);
    while !missing().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(500));
    }
    say_what_is_missing(first);
}

/// Says how to allow what was refused, and opens its Settings page once a day at most.
fn say_what_is_missing(first: bool) {
    let refused: Vec<Permission> = current().into_iter().filter(|p| p.allowed == Some(false)).collect();
    match missing_help() {
        Some(help) => {
            log::warn!("{help}");
            crate::status::push_alert(if cfg!(target_os = "macos") { "macOS permissions missing" } else { "The microphone is turned off" }.to_owned(), help);
        }
        None if first && cfg!(target_os = "macos") => log::info!("macOS permissions are all set"),
        None => {}
    }
    let recently = std::fs::metadata(opened_marker())
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|e| e < REOPEN_AFTER));
    if let Some(p) = refused.first().filter(|_| !recently) {
        // One page at a time; the next start opens the next one.
        platform::open_privacy_pane(p.pane);
        let _ = std::fs::write(opened_marker(), "1\n");
    }
}
