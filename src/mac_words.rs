//! Names on this Mac that Whisper should expect: your apps, command-line tools and projects.
//!
//! Whisper learnt its words before many of today's apps existed, so it writes the nearest word it
//! knows ("What's going on in Claude?" came out as "in Cloud?"). It spells a name right once it
//! is among its hints. This finds those names, so nobody has to add each app to the dictionary.
//! Everything is read on this Mac, in the background, and looked at again once an hour
//! (`[dictation] mac_words = false` turns it off).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use crate::agent::appmap::{App, AppMap};
use crate::agent::{projects, shell};
use crate::config::Config;

const AGAIN_AFTER: Duration = Duration::from_secs(3_600);
const APPS: usize = 22;
const PROJECTS: usize = 8;

struct Found {
    at: Instant,
    words: Vec<String>,
}

static FOUND: Mutex<Option<Found>> = Mutex::new(None);
static LOOKING: AtomicBool = AtomicBool::new(false);

/// The names found so far, the likeliest to be said first. Never waits: the first call starts
/// the search and gets nothing yet.
pub fn get(cfg: &Config) -> Vec<String> {
    if !cfg.dictation.mac_words || cfg!(test) {
        return Vec::new();
    }
    let (words, fresh) = {
        let found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
        found.as_ref().map_or((Vec::new(), false), |f| (f.words.clone(), f.at.elapsed() < AGAIN_AFTER))
    };
    if !fresh && !LOOKING.swap(true, Ordering::SeqCst) {
        let roots = cfg.agent.project_roots.clone();
        let started = std::thread::Builder::new().name("whisp-mac-words".into()).spawn(move || {
            let words = look(&roots);
            log::info!("names on this computer for the speech model: {}", words.len());
            *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = Some(Found { at: Instant::now(), words });
            LOOKING.store(false, Ordering::SeqCst);
        });
        if started.is_err() {
            LOOKING.store(false, Ordering::SeqCst);
        }
    }
    words
}

/// Looks now (a second or so when the app list is not from today).
pub fn look(project_roots: &[PathBuf]) -> Vec<String> {
    let home = crate::config::home();
    let map = AppMap::load_or_scan(&crate::agent::dir().join("app-map.json"), &home);
    let apps: Vec<&App> = map.apps.iter().filter(|a| !a.path.starts_with("/System")).collect();
    let used = last_used(&apps);
    let mut recent: Vec<(String, &App)> = used.into_iter().zip(apps).collect();
    recent.sort_by(|a, b| b.0.cmp(&a.0));
    let apps: Vec<&App> = recent.into_iter().map(|(_, a)| a).collect();
    let mut found = projects::list(&projects::roots(project_roots, &home));
    found.sort_by_key(|p| std::cmp::Reverse(changed(&p.path)));
    let projects: Vec<String> = found.into_iter().map(|p| p.name).collect();
    choose(&map.clis, &apps, &projects)
}

fn changed(dir: &Path) -> SystemTime {
    std::fs::metadata(dir).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH)
}

/// When each app was last opened, as Spotlight writes it ("2026-12-22 08:52:56 +0000"), so the
/// apps in use come first. Empty for one never opened, and for all when Spotlight is off.
fn last_used(apps: &[&App]) -> Vec<String> {
    let none = vec![String::new(); apps.len()];
    if apps.is_empty() || !cfg!(target_os = "macos") {
        return none;
    }
    let paths: Vec<String> = apps.iter().map(|a| a.path.to_string_lossy().into_owned()).collect();
    let mut args = vec!["-name", "kMDItemLastUsedDate", "-raw"];
    args.extend(paths.iter().map(String::as_str));
    let never = AtomicBool::new(false);
    match shell::run_program("/usr/bin/mdls", &args, Duration::from_secs(5), &never) {
        Ok(out) if out.code == Some(0) => {
            let dates: Vec<String> = out.text.split('\0').map(|d| if d.starts_with("20") { d.to_owned() } else { String::new() }).collect();
            if dates.len() == apps.len() { dates } else { none }
        }
        _ => none,
    }
}

/// Command-line tools by the names people say.
const TOOLS: &[(&str, &[&str])] = &[
    ("claude", &["Claude", "Claude Code"]),
    ("codex", &["Codex"]),
    ("gemini", &["Gemini"]),
    ("cursor", &["Cursor"]),
    ("gh", &["GitHub"]),
    ("kubectl", &["Kubernetes", "kubectl"]),
    ("docker", &["Docker"]),
    ("terraform", &["Terraform"]),
    ("psql", &["Postgres"]),
];

/// Apple's own, which Whisper knows and which would only take up room.
const KNOWN: &[&str] = &["safari", "pages", "numbers", "keynote", "imovie", "garageband", "whisp", "developer"];

/// Helpers that come with an app and that nobody asks for by name.
const HELPERS: &[&str] = &["handler", "uninstall", "uninstaller", "installer", "updater", "helper", "agent", "launcher", "setup"];

fn choose(clis: &[String], apps: &[&App], projects: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |w: String| {
        let new = !w.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&w));
        if new {
            out.push(w);
        }
        new
    };
    for (cli, names) in TOOLS {
        if clis.iter().any(|c| c == cli) {
            for n in *names {
                push((*n).to_owned());
            }
        }
    }
    let mut left = APPS;
    for name in apps.iter().filter_map(|a| spoken(&a.name)) {
        if left == 0 {
            break;
        }
        if push(name) {
            left -= 1;
        }
    }
    // Short lower-case folder names ("docs", "api") are ordinary words Whisper already knows.
    let own = |p: &&String| p.chars().count() > 4 && p.chars().count() <= 30;
    for p in projects.iter().filter(own).take(PROJECTS) {
        push(p.clone());
    }
    out
}

/// An app's name the way people say it ("Visual Studio Code" → "VS Code", "zoom.us" → "Zoom"),
/// or `None` for one nobody says.
fn spoken(app: &str) -> Option<String> {
    let name = app.split(" - ").next().unwrap_or(app).trim();
    let lower = name.to_lowercase();
    if KNOWN.contains(&lower.as_str()) || lower.split_whitespace().any(|w| HELPERS.contains(&w)) {
        return None;
    }
    let name = match lower.as_str() {
        "visual studio code" => "VS Code",
        "zoom.us" => "Zoom",
        "google chrome" => "Chrome",
        "iterm" => "iTerm",
        _ => name.strip_prefix("Microsoft ").unwrap_or(name),
    };
    (name.chars().count() > 1 && name.split_whitespace().count() <= 3).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str) -> App {
        App { name: name.into(), path: format!("/Applications/{name}.app").into(), chrome_app: false, scriptable: false }
    }

    #[test]
    fn names_are_the_ones_people_say() {
        assert_eq!(spoken("Microsoft Teams").as_deref(), Some("Teams"));
        assert_eq!(spoken("Visual Studio Code").as_deref(), Some("VS Code"));
        assert_eq!(spoken("zoom.us").as_deref(), Some("Zoom"));
        assert_eq!(spoken("FilterBox - AI Email Management").as_deref(), Some("FilterBox"));
        assert_eq!(spoken("Claude Code URL Handler"), None);
        assert_eq!(spoken("Safari"), None);
    }

    #[test]
    fn tools_apps_and_projects_each_once() {
        let (claude, teams, ghostty) = (app("Claude"), app("Microsoft Teams"), app("Ghostty"));
        let clis = ["claude".to_owned(), "jq".to_owned()];
        let projects = ["docs".to_owned(), "Veronica".to_owned(), "ghostty".to_owned()];
        assert_eq!(
            choose(&clis, &[&teams, &claude, &ghostty], &projects),
            ["Claude", "Claude Code", "Teams", "Ghostty", "Veronica"]
        );
    }

    #[test]
    fn many_apps_leave_room_for_projects() {
        let apps: Vec<App> = (0..60).map(|i| app(&format!("App{i}"))).collect();
        let got = choose(&[], &apps.iter().collect::<Vec<_>>(), &["Veronica".to_owned()]);
        assert_eq!(got.len(), APPS + 1);
        assert_eq!(got.last().unwrap(), "Veronica");
    }
}
