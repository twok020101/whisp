//! What is installed on this Mac: apps (including web apps installed from Chrome), the
//! command-line tools worth knowing about, and the user's Shortcuts.
//!
//! The model gets this list, so "play music" can become "open the YouTube Music app that is
//! installed" without anyone writing that rule. It is scanned in the background, kept in
//! `app-map.json`, and refreshed once a day or with `whisp probe-apps`.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::projects::{score, squash};
use super::shell;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub name: String,
    pub path: PathBuf,
    /// A web app installed from Chrome: its window belongs to Chrome.
    #[serde(default)]
    pub chrome_app: bool,
    /// Has an AppleScript dictionary, so it can be driven without clicking.
    #[serde(default)]
    pub scriptable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppMap {
    pub apps: Vec<App>,
    pub clis: Vec<String>,
    pub shortcuts: Vec<String>,
    #[serde(default)]
    pub scanned: String,
}

const CLIS: &[&str] = &[
    "git", "gh", "aws", "kubectl", "docker", "code", "cursor", "claude", "codex", "gemini", "node", "npm", "pnpm",
    "yarn", "bun", "python3", "uv", "go", "cargo", "brew", "terraform", "make", "jq", "rg", "tmux", "psql",
];

/// The folders apps live in.
pub fn app_dirs(home: &Path) -> Vec<PathBuf> {
    vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
        home.join("Applications"),
        home.join("Applications/Chrome Apps.localized"),
        home.join("Applications/Edge Apps.localized"),
        home.join("Applications/Brave Browser Apps.localized"),
    ]
}

/// The apps in these folders (one level of sub-folder is looked into).
pub fn scan_apps(dirs: &[PathBuf]) -> Vec<App> {
    let mut apps = Vec::new();
    for dir in dirs {
        collect(dir, 1, &mut apps);
    }
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.path.cmp(&b.path)));
    // The same app in /Applications and ~/Applications is listed once.
    apps.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    apps
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<App>) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for entry in read.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(app) = name.strip_suffix(".app") {
            let resources = path.join("Contents/Resources");
            let scriptable = std::fs::read_dir(&resources)
                .map(|r| r.flatten().any(|e| e.file_name().to_string_lossy().ends_with(".sdef")))
                .unwrap_or(false);
            let folder = dir.to_string_lossy();
            let chrome_app = folder.contains(" Apps.localized") || folder.ends_with(" Apps");
            out.push(App { name: app.to_owned(), path, chrome_app, scriptable });
        } else if depth > 0 && path.is_dir() && !name.starts_with('.') && !name.ends_with(".localized") {
            collect(&path, depth - 1, out);
        }
    }
}

impl AppMap {
    /// Scans everything now (about a second).
    pub fn scan(home: &Path) -> Self {
        let never = AtomicBool::new(false);
        let probe = format!("for c in {}; do command -v $c >/dev/null 2>&1 && echo $c; done", CLIS.join(" "));
        let clis = shell::run(&probe, None, Duration::from_secs(10), &never)
            .map(|o| o.text.lines().map(str::to_owned).filter(|l| CLIS.contains(&l.as_str())).collect())
            .unwrap_or_default();
        let shortcuts = if cfg!(target_os = "macos") {
            shell::run("shortcuts list", None, Duration::from_secs(10), &never)
                .ok()
                .filter(|o| o.code == Some(0))
                .map(|o| o.text.lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).take(60).collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Self {
            apps: scan_apps(&app_dirs(home)),
            clis,
            shortcuts,
            scanned: chrono::Local::now().format("%Y-%m-%d").to_string(),
        }
    }

    /// The saved map when it is from today, otherwise a fresh scan (saved for next time).
    pub fn load_or_scan(file: &Path, home: &Path) -> Self {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        if let Some(map) = std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str::<AppMap>(&t).ok()) {
            if map.scanned == today && !map.apps.is_empty() {
                return map;
            }
        }
        let map = Self::scan(home);
        map.save(file);
        map
    }

    pub fn save(&self, file: &Path) {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(file, json);
        }
    }

    /// Apps whose name sounds like `spoken`, best first.
    pub fn find(&self, spoken: &str) -> Vec<&App> {
        let want = squash(spoken);
        let mut hits: Vec<(u32, &App)> =
            self.apps.iter().map(|a| (score(&want, &squash(&a.name)), a)).filter(|(s, _)| *s > 0).collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.len().cmp(&b.1.name.len())));
        if hits.len() > 1 && hits[0].0 == 100 && hits[1].0 < 100 {
            hits.truncate(1);
        }
        hits.into_iter().take(4).map(|(_, a)| a).collect()
    }

    /// The list as the model reads it.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let names = |pick: &dyn Fn(&App) -> bool| self.apps.iter().filter(|a| pick(a)).map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
        let web = names(&|a| a.chrome_app);
        if !web.is_empty() {
            out.push_str(&format!("Web apps installed as their own apps (windows belong to the browser): {web}\n"));
        }
        let scriptable = names(&|a| a.scriptable && !a.chrome_app);
        if !scriptable.is_empty() {
            out.push_str(&format!("Apps with AppleScript support: {scriptable}\n"));
        }
        let other = names(&|a| !a.scriptable && !a.chrome_app);
        if !other.is_empty() {
            out.push_str(&format!("Other apps: {other}\n"));
        }
        if !self.clis.is_empty() {
            out.push_str(&format!("Command-line tools: {}\n", self.clis.join(", ")));
        }
        if !self.shortcuts.is_empty() {
            out.push_str(&format!("The user's Shortcuts (run with `shortcuts run \"name\"`): {}\n", self.shortcuts.join(", ")));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("whisp-apps-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for app in [
            "Applications/Notes.app/Contents/Resources/Notes.sdef",
            "Applications/Google Chrome.app/Contents/Resources/scripting.sdef",
            "Applications/Slack.app/Contents/Info.plist",
            "Applications/Utilities/Terminal.app/Contents/Resources/Terminal.sdef",
            "Applications/Microsoft Outlook.app/Contents/Resources/Outlook.sdef",
            "home/Applications/Chrome Apps.localized/YouTube Music.app/Contents/Info.plist",
            "home/Applications/Slack.app/Contents/Info.plist",
        ] {
            let p = root.join(app);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        root
    }

    fn map(root: &Path) -> AppMap {
        let dirs = vec![root.join("Applications"), root.join("home/Applications"), root.join("home/Applications/Chrome Apps.localized")];
        AppMap { apps: scan_apps(&dirs), clis: vec!["gh".into()], shortcuts: vec![], scanned: String::new() }
    }

    #[test]
    fn apps_are_listed_once_with_what_they_can_do() {
        let root = fake("scan");
        let m = map(&root);
        let names: Vec<&str> = m.apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Google Chrome", "Microsoft Outlook", "Notes", "Slack", "Terminal", "YouTube Music"]);
        let yt = m.apps.iter().find(|a| a.name == "YouTube Music").unwrap();
        assert!(yt.chrome_app && !yt.scriptable);
        assert!(m.apps.iter().find(|a| a.name == "Notes").unwrap().scriptable);
        let text = m.render();
        assert!(text.contains("Web apps installed as their own apps (windows belong to the browser): YouTube Music"));
        assert!(text.contains("Apps with AppleScript support: Google Chrome, Microsoft Outlook, Notes, Terminal"));
        assert!(text.contains("Other apps: Slack"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_spoken_name_finds_the_app() {
        let root = fake("find");
        let m = map(&root);
        assert_eq!(m.find("outlook")[0].name, "Microsoft Outlook");
        assert_eq!(m.find("YouTube music")[0].name, "YouTube Music");
        assert_eq!(m.find("chrome")[0].name, "Google Chrome");
        assert_eq!(m.find("notes").len(), 1);
        assert!(m.find("photoshop").is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_map_is_kept_for_the_day() {
        let root = fake("cache");
        let file = root.join("app-map.json");
        let mut m = map(&root);
        m.scanned = chrono::Local::now().format("%Y-%m-%d").to_string();
        m.save(&file);
        assert_eq!(AppMap::load_or_scan(&file, &root.join("home")), m);
        std::fs::remove_dir_all(root).unwrap();
    }
}
