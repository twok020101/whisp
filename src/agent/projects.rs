//! Finding a coding project by the name you say and working out how it is started.
//!
//! "Start Wakanda" means: find the folder called something like wakanda under the folders your
//! projects live in, read how it runs (package.json scripts, Makefile, docker compose, Cargo,
//! Django, Go, Procfile), and start that as a background task. Nothing here is specific to one
//! project; what worked is remembered by the agent's memory, not hard-coded.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunCommand {
    /// "dev", "start", "test", "build"…
    pub label: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
}

const USUAL_ROOTS: &[&str] = &[
    "Projects", "projects", "Code", "code", "dev", "Developer", "src", "work", "Work", "repos", "Repos", "workspace",
    "git", "GitHub", "Documents/GitHub", "Documents/Projects", "Desktop",
];

/// The folders to look in: the configured ones, or the usual places under the home folder.
pub fn roots(configured: &[PathBuf], home: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = if configured.is_empty() {
        USUAL_ROOTS.iter().map(|r| home.join(r)).collect()
    } else {
        configured.iter().map(|p| expand(p, home)).collect()
    };
    out.retain(|p| p.is_dir());
    // On a case-insensitive disk ~/Projects and ~/projects are one folder.
    let mut seen = Vec::new();
    out.retain(|p| {
        let real = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        if seen.contains(&real) {
            false
        } else {
            seen.push(real);
            true
        }
    });
    out
}

fn expand(p: &Path, home: &Path) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => p.to_owned(),
    }
}

const MARKERS: &[&str] = &[
    ".git", "package.json", "Cargo.toml", "go.mod", "pyproject.toml", "requirements.txt", "Makefile", "pom.xml",
    "build.gradle", "build.gradle.kts", "docker-compose.yml", "docker-compose.yaml", "compose.yaml", "compose.yml",
    "manage.py", "Gemfile", "mix.exs", "Procfile",
];

fn is_project(dir: &Path) -> bool {
    MARKERS.iter().any(|m| dir.join(m).exists())
}

/// Every project under the roots: a root's folders, and one level below folders that only
/// group projects (`~/Projects/work/api`).
pub fn list(roots: &[PathBuf]) -> Vec<Project> {
    let mut out = Vec::new();
    for root in roots {
        for dir in subdirs(root) {
            if is_project(&dir) {
                out.push(project(&dir));
            } else {
                out.extend(subdirs(&dir).into_iter().filter(|d| is_project(d)).map(|d| project(&d)));
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.path.cmp(&b.path)));
    out.dedup_by(|a, b| a.path == b.path);
    out
}

fn project(dir: &Path) -> Project {
    Project { name: dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), path: dir.to_owned() }
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    read.flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            !name.starts_with('.') && !matches!(name.as_str(), "node_modules" | "target" | "dist" | "build" | "venv" | "Library")
        })
        .collect()
}

/// The names of what is in a folder, for the agent to go on with.
pub fn contents(dir: &Path) -> String {
    const SHOWN: usize = 40;
    let Ok(read) = std::fs::read_dir(dir) else { return "it can't be opened".to_owned() };
    let mut names: Vec<String> = read
        .flatten()
        .map(|e| format!("{}{}", e.file_name().to_string_lossy(), if e.path().is_dir() { "/" } else { "" }))
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    let more = names.len().saturating_sub(SHOWN);
    names.truncate(SHOWN);
    match (names.is_empty(), more) {
        (true, _) => "nothing".to_owned(),
        (_, 0) => names.join(", "),
        _ => format!("{} and {more} more", names.join(", ")),
    }
}

/// The projects whose name sounds like `spoken`, best first. Speech recognition spells names
/// its own way ("open whisper" for openwhispr), so close spellings count.
pub fn find(spoken: &str, projects: &[Project]) -> Vec<Project> {
    let want = squash(spoken);
    if want.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(u32, &Project)> = projects.iter().map(|p| (fit(spoken, &squash(&p.name)), p)).filter(|(s, _)| *s > 0).collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.len().cmp(&b.1.name.len())));
    // A clear winner stands alone; otherwise the model (or the user) picks among the close ones.
    if scored.len() > 1 && scored[0].0 == 100 && scored[1].0 < 100 {
        scored.truncate(1);
    }
    scored.into_iter().take(5).map(|(_, p)| p.clone()).collect()
}

/// The folder right under `home` with the very name that was said. Nothing else is opened for it:
/// macOS asks the user before a program may look into Desktop, Documents or Downloads.
pub fn right_under(home: &Path, spoken: &str) -> Option<Project> {
    let bare = |s: &str| s.split_whitespace().map(squash).filter(|w| !["the", "my", "folder", "directory"].contains(&w.as_str())).collect::<String>();
    let want = bare(spoken);
    let named = |p: &PathBuf| p.file_name().is_some_and(|n| bare(&n.to_string_lossy()) == want);
    (want.len() >= 3).then(|| subdirs(home).into_iter().find(named)).flatten().map(|p| project(&p))
}

/// Folders anywhere under `tops` (a few levels down) whose name sounds like `spoken`, for a
/// project that lives outside the usual places or deeper than [`list`] looks. Best first.
pub fn search(spoken: &str, tops: &[PathBuf]) -> Vec<Project> {
    let want = squash(spoken);
    if want.len() < 3 {
        return Vec::new();
    }
    let mut found: Vec<(u32, Project)> = Vec::new();
    let mut seen = 0usize;
    for top in tops {
        dig(top, 0, spoken, &mut found, &mut seen);
    }
    // A folder that is a project beats a folder that merely has the name.
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.path.components().count().cmp(&b.1.path.components().count())).then(a.1.path.cmp(&b.1.path)));
    found.dedup_by(|a, b| a.1.path == b.1.path);
    if found.iter().any(|f| f.0 >= 100) {
        found.retain(|f| f.0 >= 100);
    }
    if found.len() > 1 && found[0].0 > found[1].0 {
        found.truncate(1);
    }
    found.into_iter().take(5).map(|(_, p)| p).collect()
}

/// How deep [`search`] goes, and how many folders it opens before giving up.
const SEARCH_DEPTH: usize = 5;
const SEARCH_FOLDERS: usize = 20_000;

fn dig(dir: &Path, depth: usize, spoken: &str, found: &mut Vec<(u32, Project)>, seen: &mut usize) {
    if depth > SEARCH_DEPTH || *seen > SEARCH_FOLDERS {
        return;
    }
    for sub in subdirs(dir) {
        *seen += 1;
        let name = sub.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.ends_with(".app") || matches!(name.as_str(), "Applications" | "Pictures" | "Music" | "Movies" | "Public") {
            continue;
        }
        let fits = fit(spoken, &squash(&name));
        if fits >= 60 {
            found.push((fits + if is_project(&sub) { 100 } else { 0 }, project(&sub)));
            continue;
        }
        dig(&sub, depth + 1, spoken, found, seen);
    }
}

/// How well what was said fits a folder's name: all of it, or failing that one of its words,
/// since people say more than the name ("the Wakanda brokerage module" for wakanda-be).
fn fit(spoken: &str, have: &str) -> u32 {
    let whole = score(&squash(spoken), have);
    if whole > 0 {
        return whole;
    }
    spoken
        .split(|c: char| !c.is_alphanumeric())
        .map(squash)
        .filter(|w| w.len() >= 4 && !["project", "module", "code", "repo", "service", "backend", "frontend", "implementation"].contains(&w.as_str()))
        .map(|w| score(&w, have).min(80))
        .max()
        .unwrap_or(0)
        .saturating_sub(5)
}

/// How well a heard name fits a real one, 0 (not at all) to 100 (the same). Both squashed.
pub(super) fn score(want: &str, have: &str) -> u32 {
    if want.is_empty() || have.is_empty() {
        0
    } else if have == want {
        100
    } else if have.starts_with(want) || want.starts_with(have) {
        80
    } else if have.contains(want) || (have.len() >= 4 && want.contains(have)) {
        65
    } else {
        let sim = similarity(want, have);
        if sim >= 0.72 {
            (sim * 60.0) as u32
        } else {
            0
        }
    }
}

pub(super) fn squash(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// 1.0 for the same string, lower the more letters differ (Levenshtein, as a share of length).
fn similarity(a: &str, b: &str) -> f32 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut row = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            row.push((prev[j] + cost).min(prev[j + 1] + 1).min(row[j] + 1));
        }
        prev = row;
    }
    1.0 - prev[b.len()] as f32 / a.len().max(b.len()) as f32
}

/// The ways this project runs, the one that starts a local server first.
pub fn detect(dir: &Path) -> Vec<RunCommand> {
    let mut out = Vec::new();
    let has = |f: &str| dir.join(f).exists();
    let add = |out: &mut Vec<RunCommand>, label: &str, command: String| {
        if !out.iter().any(|c: &RunCommand| c.command == command) {
            out.push(RunCommand { label: label.into(), command });
        }
    };
    if let Ok(text) = std::fs::read_to_string(dir.join("package.json")) {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
            let pm = if has("pnpm-lock.yaml") {
                "pnpm"
            } else if has("yarn.lock") {
                "yarn"
            } else if has("bun.lockb") || has("bun.lock") {
                "bun"
            } else {
                "npm"
            };
            if let Some(scripts) = json.get("scripts").and_then(|s| s.as_object()) {
                for name in ["dev", "start", "serve", "develop", "start:dev", "test", "build"] {
                    if scripts.contains_key(name) {
                        let label = match name {
                            "serve" | "develop" | "start:dev" => "dev",
                            other => other,
                        };
                        add(&mut out, label, format!("{pm} run {name}"));
                    }
                }
            }
            if !has("node_modules") {
                add(&mut out, "install", format!("{pm} install"));
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(dir.join("Makefile")) {
        for target in ["dev", "run", "start", "serve", "up", "test", "build"] {
            if text.lines().any(|l| l.starts_with(&format!("{target}:"))) {
                let label = match target {
                    "run" | "serve" | "up" => "dev",
                    other => other,
                };
                add(&mut out, label, format!("make {target}"));
            }
        }
    }
    if ["docker-compose.yml", "docker-compose.yaml", "compose.yaml", "compose.yml"].iter().any(|f| has(f)) {
        add(&mut out, "dev", "docker compose up".into());
    }
    if let Ok(text) = std::fs::read_to_string(dir.join("Procfile")) {
        if let Some(web) = text.lines().find_map(|l| l.strip_prefix("web:")) {
            add(&mut out, "dev", web.trim().to_owned());
        }
    }
    if has("manage.py") {
        add(&mut out, "dev", "python3 manage.py runserver".into());
    }
    if has("Cargo.toml") {
        add(&mut out, "dev", "cargo run".into());
        add(&mut out, "test", "cargo test".into());
    }
    if has("go.mod") {
        add(&mut out, "dev", "go run .".into());
        add(&mut out, "test", "go test ./...".into());
    }
    if has("Gemfile") && has("bin/rails") {
        add(&mut out, "dev", "bin/rails server".into());
    }
    if has("pom.xml") {
        add(&mut out, "dev", "mvn spring-boot:run".into());
    }
    if has("gradlew") {
        add(&mut out, "dev", "./gradlew bootRun".into());
    }
    // The server first: "start X" most often means that.
    out.sort_by_key(|c| match c.label.as_str() {
        "dev" => 0,
        "start" => 1,
        "install" => 2,
        "test" => 3,
        _ => 4,
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("whisp-projects-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mk = |rel: &str, body: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        };
        mk("Projects/wakanda/package.json", r#"{"scripts":{"dev":"next dev","build":"next build","test":"vitest"}}"#);
        mk("Projects/wakanda/pnpm-lock.yaml", "");
        mk("Projects/openwhispr/package.json", r#"{"scripts":{"start":"electron ."}}"#);
        mk("Projects/work/billing-api/go.mod", "module billing");
        mk("Projects/work/billing-web/Makefile", "run:\n\techo hi\ntest:\n\techo t\n");
        mk("Projects/notes/readme.txt", "not a project");
        mk("Projects/infra/docker-compose.yml", "services: {}");
        mk("Projects/django-site/manage.py", "");
        root
    }

    #[test]
    fn projects_are_found_one_level_into_groups() {
        let root = tree("list");
        let all = list(&roots(&[root.join("Projects")], &root));
        let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["billing-api", "billing-web", "django-site", "infra", "openwhispr", "wakanda"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_spoken_name_finds_the_project() {
        let root = tree("find");
        let all = list(&roots(&[], &root));
        assert_eq!(find("Wakanda", &all)[0].name, "wakanda");
        assert_eq!(find("wakanda.", &all).len(), 1);
        assert_eq!(find("open whisper", &all)[0].name, "openwhispr", "a close spelling counts");
        let billing: Vec<String> = find("billing", &all).into_iter().map(|p| p.name).collect();
        assert_eq!(billing, ["billing-api", "billing-web"], "two candidates: the model asks which");
        assert_eq!(find("billing api", &all)[0].name, "billing-api");
        assert!(find("zebra", &all).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn how_a_project_runs_is_read_from_its_files() {
        let root = tree("detect");
        let p = root.join("Projects");
        let cmds = |d: &str| detect(&p.join(d)).into_iter().map(|c| format!("{}={}", c.label, c.command)).collect::<Vec<_>>();
        assert_eq!(cmds("wakanda"), ["dev=pnpm run dev", "install=pnpm install", "test=pnpm run test", "build=pnpm run build"]);
        assert_eq!(cmds("openwhispr"), ["start=npm run start", "install=npm install"]);
        assert_eq!(cmds("work/billing-api"), ["dev=go run .", "test=go test ./..."]);
        assert_eq!(cmds("work/billing-web"), ["dev=make run", "test=make test"]);
        assert_eq!(cmds("infra"), ["dev=docker compose up"]);
        assert_eq!(cmds("django-site"), ["dev=python3 manage.py runserver"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_project_outside_the_usual_places_is_found_by_digging() {
        let home = std::env::temp_dir().join(format!("whisp-projects-dig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let deep = home.join("office/kcp2/services/Wakanda");
        std::fs::create_dir_all(deep.join(".git")).unwrap();
        std::fs::create_dir_all(home.join("Documents/wakanda notes")).unwrap();
        std::fs::create_dir_all(home.join("office/node_modules/wakanda")).unwrap();
        let hits = search("Wakanda.", std::slice::from_ref(&home));
        assert_eq!(hits.iter().map(|p| p.path.clone()).collect::<Vec<_>>(), std::slice::from_ref(&deep));
        // Said with more words than the name, and split into a back end and a front end.
        std::fs::remove_dir_all(&deep).unwrap();
        for part in ["wakanda-be", "wakanda-fe"] {
            std::fs::create_dir_all(home.join("office/kcp2").join(part).join(".git")).unwrap();
        }
        let both = search("the brokerage module on Wakanda", std::slice::from_ref(&home));
        assert_eq!(both.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["wakanda-be", "wakanda-fe"]);
        let listed = [project(&home.join("office/kcp2/wakanda-be")), project(&home.join("office/kcp2/wakanda-fe")), project(&home.join("office/kcp2/vision"))];
        assert_eq!(find("Wakanda brokerage", &listed).len(), 2);
        assert!(search("atlantis", std::slice::from_ref(&home)).is_empty());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_folder_right_under_home_is_found_by_its_name() {
        let home = std::env::temp_dir().join(format!("whisp-projects-near-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for d in ["office-test", "Documents/mango prices"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        for said in ["Office test", "the office test folder", "my office-test folder."] {
            assert_eq!(right_under(&home, said).map(|p| p.path), Some(home.join("office-test")), "{said}");
        }
        for said in ["mango prices", "office", "the folder"] {
            assert!(right_under(&home, said).is_none(), "{said}");
        }
        std::fs::remove_dir_all(home).unwrap();
    }
}
