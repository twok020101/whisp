//! Finding a file by the words of its name, anywhere in the user's folders.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use anyhow::{bail, Result};

use super::super::docs;
use super::super::projects::squash;
use super::super::tools::Toolbox;
use super::words;

/// Files that show something when opened. Everything else (apps, scripts, installers, shortcuts
/// to elsewhere) can run something, so a name heard by ear only ever shows it in Finder.
const SAFE_TO_OPEN: &[&str] = &[
    "pdf", "doc", "docx", "docm", "rtf", "txt", "md", "pages", "odt", "xls", "xlsx", "xlsm", "csv", "tsv", "numbers", "ods", "ppt", "pptx",
    "ppsx", "key", "odp", "png", "jpg", "jpeg", "heic", "gif", "webp", "tiff", "bmp", "mp3", "m4a", "wav", "aac", "flac", "mp4", "mov",
    "m4v", "mkv", "webm", "json", "log", "epub", "eml", "msg", "vsdx", "drawio", "fig", "sketch", "psd", "ai", "one",
];
const IMAGES: &[&str] = &["png", "jpg", "jpeg", "heic", "gif", "webp", "tiff", "bmp"];
/// The most files read back when several fit.
const CHOICES: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    /// 3: the whole name; 2: the name starts with it; 1: its words are in there.
    fit: u8,
    when: SystemTime,
}

fn kinds(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind.trim().to_lowercase().as_str() {
        "excel" | "sheet" | "spreadsheet" => &["xlsx", "xlsm", "xls", "csv", "numbers"],
        "powerpoint" | "ppt" | "deck" | "slides" | "presentation" => &["pptx", "ppsx", "ppt", "key"],
        "pdf" => &["pdf"],
        "word" => &["docx", "docm", "doc", "rtf", "pages"],
        "image" | "photo" | "picture" | "screenshot" => IMAGES,
        _ => return None,
    })
}

/// Whether a file is one the user could mean: theirs, and not part of an app or of a program's
/// own store.
fn theirs(path: &Path, home: &Path) -> bool {
    let Ok(rest) = path.strip_prefix(home) else { return false };
    let parts: Vec<String> = rest.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
    if parts.iter().any(|p| p.starts_with('.') || p.starts_with("~$") || ["node_modules", "target", "deriveddata", "site-packages", "__pycache__"].contains(&p.as_str())) {
        return false;
    }
    // Cloud drives live in the Library folder; nothing else in there is the user's.
    if parts.first().is_some_and(|p| p == "library") && !parts.get(1).is_some_and(|p| p == "cloudstorage" || p == "mobile documents") {
        return false;
    }
    let folders = &parts[..parts.len().saturating_sub(1)];
    !folders.iter().any(|p| [".app", ".photoslibrary", ".framework", ".bundle", ".xcodeproj"].iter().any(|e| p.ends_with(e)))
}

/// The files that fit, best first.
fn rank(paths: Vec<PathBuf>, name: &str, kind: &str, home: &Path) -> Vec<Found> {
    let wanted = words(name);
    let want = squash(name);
    let folder = kind.eq_ignore_ascii_case("folder");
    let mut found: Vec<Found> = paths
        .into_iter()
        .filter(|p| theirs(p, home))
        .filter_map(|path| {
            let meta = path.metadata().ok()?;
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if folder != (meta.is_dir() && ext.is_empty()) || kinds(kind).is_some_and(|k| !k.contains(&ext.as_str())) {
                return None;
            }
            let full = path.file_name()?.to_string_lossy().to_lowercase();
            let stem = if meta.is_dir() { full.clone() } else { path.file_stem()?.to_string_lossy().to_lowercase() };
            if !wanted.iter().all(|w| full.contains(w.as_str())) {
                return None;
            }
            let fit = match squash(&stem) {
                s if s == want || squash(&full) == want => 3,
                s if s.starts_with(&want) => 2,
                _ => 1,
            };
            Some(Found { fit, when: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), path })
        })
        .collect();
    found.sort_by(|a, b| b.fit.cmp(&a.fit).then(b.when.cmp(&a.when)));
    found.dedup_by(|a, b| a.path == b.path);
    found
}

/// The one that is surely meant: the only one, or the only one with exactly this name.
fn sure(found: &[Found]) -> Option<&Found> {
    match found {
        [one] => Some(one),
        [first, second, ..] if first.fit == 3 && second.fit < 3 => Some(first),
        _ => None,
    }
}

/// The Mac's own index of files: every folder in a fraction of a second.
fn indexed(name: &str, home: &Path) -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let wanted = words(name);
    if wanted.is_empty() {
        return Vec::new();
    }
    // Letters and digits only, so nothing in a name can change the question.
    let query = wanted.iter().map(|w| format!("kMDItemFSName == \"*{w}*\"cd")).collect::<Vec<_>>().join(" && ");
    let out = Command::new("/usr/bin/mdfind").arg("-onlyin").arg(home).arg(query).stdin(Stdio::null()).stderr(Stdio::null()).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).lines().map(PathBuf::from).collect()).unwrap_or_default()
}

/// Where a file is, as you would say it: "Downloads", "Reports in Documents".
fn place(path: &Path, home: &Path) -> String {
    let Some(folder) = path.parent() else { return "the top folder".into() };
    let Ok(rest) = folder.strip_prefix(home) else { return folder.display().to_string() };
    let parts: Vec<String> = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    match parts.as_slice() {
        [] => "your home folder".into(),
        [one] => one.clone(),
        [library, _, drive, more @ ..] if library == "Library" => {
            let drive = drive.split('-').next().unwrap_or(drive);
            more.last().map_or_else(|| drive.to_owned(), |last| format!("{last} in {drive}"))
        }
        [first, .., last] => format!("{last} in {first}"),
    }
}

impl Toolbox {
    pub(super) fn file_errand(&self, name: &str, kind: &str, open: bool) -> Result<String> {
        if words(name).is_empty() {
            bail!("which file? give words of its name");
        }
        let mut found = rank(indexed(name, &self.home), name, kind, &self.home);
        if found.is_empty() {
            // Not on a Mac, or the index is off or behind.
            let folders = self.document_folders();
            found = rank(docs::find(name, if kinds(kind).is_some() { kind } else { "" }, &folders, 50), name, kind, &self.home);
        }
        // Spotlight also knows the folders macOS refused: whisp asks before it goes on into one.
        for f in found.iter().take(CHOICES) {
            self.not_refused_before("everyday", &serde_json::json!(f.path.to_string_lossy()))?;
        }
        let Some(one) = sure(&found) else {
            if found.is_empty() {
                bail!("there is no file with \"{name}\" in its name. Say so in a few words and ask what else it could be called; a name may also have been misheard.");
            }
            let list: Vec<String> = found
                .iter()
                .take(CHOICES)
                .map(|f| format!("- {} ({}, changed {})", f.path.display(), place(&f.path, &self.home), chrono::DateTime::<chrono::Local>::from(f.when).format("%-d %B %Y")))
                .collect();
            let more = found.len().saturating_sub(CHOICES);
            bail!(
                "{} files fit \"{name}\", best first:\n{}{}\nIf the request makes clear which, `open` that path. Otherwise ask, naming what tells them apart.",
                found.len(),
                list.join("\n"),
                if more > 0 { format!("\n… and {more} more") } else { String::new() }
            );
        };
        let file = one.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ext = one.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let where_ = place(&one.path, &self.home);
        if open && (one.path.is_dir() || SAFE_TO_OPEN.contains(&ext.as_str())) {
            self.open_with(&one.path.to_string_lossy(), None)?;
            return Ok(format!("opened {}", one.path.display()));
        }
        self.may(&format!("show {file} in Finder"))?;
        if cfg!(target_os = "macos") {
            self.program("/usr/bin/open", &["-R", &one.path.to_string_lossy()])?;
        }
        let why = if open { " whisp doesn't open that kind of file by name." } else { "" };
        Ok(format!("showed {} in Finder.\nSay: It's in {where_}.{why}", one.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tools::testing::bench;
    use crate::agent::tools::NoScreen;
    use serde_json::json;
    use std::sync::Arc;

    fn touch(home: &Path, rel: &str) -> PathBuf {
        let p = home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "x").unwrap();
        p
    }

    #[test]
    fn the_file_with_exactly_that_name_wins_and_others_are_offered() {
        let b = bench("files-rank", true, Arc::new(NoScreen));
        let home = &b.tools.home;
        let all = vec![
            touch(home, "Documents/Reports/Brokerage_Plan.xlsx"),
            touch(home, "Downloads/brokerage plan v2.xlsx"),
            touch(home, "Downloads/old brokerage plan.pdf"),
            touch(home, "Library/Caches/brokerage plan.xlsx"),
            touch(home, "Projects/x/node_modules/brokerage plan.xlsx"),
            touch(home, "Downloads/.brokerage plan.xlsx"),
        ];
        let found = rank(all.clone(), "brokerage plan", "", home);
        assert_eq!(found.iter().map(|f| f.fit).collect::<Vec<_>>(), [3, 2, 1], "{found:?}");
        assert_eq!(sure(&found).unwrap().path, all[0]);
        assert_eq!(sure(&rank(all.clone(), "brokerage plan", "pdf", home)).unwrap().path, all[2]);
        // Two of them, and nothing says which.
        assert!(sure(&rank(all.clone(), "plan", "excel", home)).is_none());
        assert_eq!(place(&all[0], home), "Reports in Documents");
        assert_eq!(place(&all[1], home), "Downloads");
        assert_eq!(place(&home.join("Library/CloudStorage/OneDrive-Acme/Plans/a.pdf"), home), "Plans in OneDrive");
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    #[test]
    fn a_file_in_a_folder_macos_refused_is_asked_about_first() {
        let b = bench("files-refused", true, Arc::new(NoScreen));
        touch(&b.tools.home, "Desktop/atlantis budget.pdf");
        assert!(b.tools.policy.seen.refused(&json!({"command":"ls ~/Desktop"}), "ls: Desktop: Operation not permitted"));
        b.front.answer.lock().unwrap().0 = crate::agent::meant::Answer::No;
        for open in [true, false] {
            let out = b.tools.call("everyday", &json!({"action":"file","name":"atlantis budget","open":open}));
            assert!(out.error && out.text.contains("macOS refused") && !out.text.contains("atlantis budget.pdf"), "{out:?}");
        }
        std::fs::remove_dir_all(&b.dir).unwrap();
    }

    #[test]
    fn a_file_is_shown_or_opened_and_a_program_is_only_ever_shown() {
        // On a Mac this would open windows on somebody's screen.
        if cfg!(target_os = "macos") {
            return;
        }
        let b = bench("files-open", true, Arc::new(NoScreen));
        touch(&b.tools.home, "Downloads/Travel policy.pdf");
        touch(&b.tools.home, "Downloads/notes one.txt");
        touch(&b.tools.home, "Downloads/notes two.txt");
        let shown = b.tools.call("everyday", &json!({"action":"file","name":"travel policy"}));
        assert!(!shown.error && shown.text.ends_with("Say: It's in Downloads."), "{shown:?}");
        let opened = b.tools.call("everyday", &json!({"action":"file","name":"travel policy","open":true}));
        assert!(!opened.error && opened.text.starts_with("opened "), "{opened:?}");
        let which = b.tools.call("everyday", &json!({"action":"file","name":"notes","open":true}));
        assert!(which.error && which.text.contains("2 files fit") && which.text.contains("notes two.txt"), "{which:?}");
        let none = b.tools.call("everyday", &json!({"action":"file","name":"atlantis"}));
        assert!(none.error && none.text.contains("no file"), "{none:?}");
        for runs in ["command", "app", "sh", "pkg", "dmg", "scpt", "terminal", "jar", "mobileconfig", "webloc", "html"] {
            assert!(!SAFE_TO_OPEN.contains(&runs), "{runs} must not open by name");
        }
        std::fs::remove_dir_all(&b.dir).unwrap();
    }
}
