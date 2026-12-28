//! What the agent did, kept so you can look back and search it: each request, every step it
//! took (with what went in and what came out), what it asked you and what you said, and its
//! answer. One JSON line per entry in the agent's folder, on this Mac only. The file is cut in
//! two once it grows past a few megabytes, keeping the older half as `activity-old.jsonl`.

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// The file is set aside (one older copy kept) once it is this big.
const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Longest text kept for one entry.
const MAX_TEXT: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// What you asked (or what a background task reported).
    Request,
    /// A tool it used.
    Step,
    /// A yes/no question it asked you; `detail` is the answer.
    Asked,
    /// What it answered.
    Answer,
    /// The request failed or was stopped.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Local time, RFC 3339.
    pub at: String,
    /// The request this belongs to (its start, in milliseconds).
    pub request: u64,
    pub kind: Kind,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub error: bool,
    /// How the request came in (requests only): key, wake word, follow-up, app, typed, background.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

/// One request and everything that happened for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: u64,
    pub at: String,
    pub source: String,
    pub asked: String,
    pub entries: Vec<Entry>,
}

impl Request {
    pub fn steps(&self) -> usize {
        self.entries.iter().filter(|e| e.kind == Kind::Step).count()
    }

    pub fn answer(&self) -> Option<&str> {
        self.entries.iter().rev().find(|e| e.kind == Kind::Answer).map(|e| e.text.as_str())
    }

    /// It did not finish: it failed.
    pub fn failed(&self) -> bool {
        self.entries.iter().any(|e| e.kind == Kind::Failed && e.error)
    }

    /// You stopped it.
    pub fn stopped(&self) -> bool {
        self.entries.iter().any(|e| e.kind == Kind::Failed && !e.error)
    }

    pub fn had_errors(&self) -> bool {
        self.entries.iter().any(|e| e.error)
    }

    /// Whether every word of the query is somewhere in it (any case): what was asked, the
    /// steps and their output, the answer, the date ("2026-12-16") or how it came in.
    pub fn matches(&self, words: &[String]) -> bool {
        if words.is_empty() {
            return true;
        }
        let mut hay = format!("{} {}", self.at, self.source).to_lowercase();
        for e in &self.entries {
            hay.push('\n');
            hay.push_str(&e.text.to_lowercase());
            hay.push('\n');
            hay.push_str(&e.detail.to_lowercase());
        }
        words.iter().all(|w| hay.contains(w.as_str()))
    }
}

/// The words of a search, lower-cased.
pub fn query_words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// Entries grouped into requests, newest first. Entries with no request line of their own
/// (the start fell into the older file) still make a request.
pub fn group(entries: Vec<Entry>) -> Vec<Request> {
    let mut out: Vec<Request> = Vec::new();
    let mut index = std::collections::HashMap::new();
    for e in entries {
        let i = *index.entry(e.request).or_insert_with(|| {
            out.push(Request { id: e.request, at: e.at.clone(), source: String::new(), asked: String::new(), entries: Vec::new() });
            out.len() - 1
        });
        let r = &mut out[i];
        if e.kind == Kind::Request && r.asked.is_empty() {
            r.asked = e.text.clone();
            r.source = e.source.clone();
            r.at = e.at.clone();
        } else if e.kind == Kind::Request {
            // They had paused, and went on: this is all of it.
            r.asked = e.text.clone();
        }
        r.entries.push(e);
    }
    for r in &mut out {
        if r.asked.is_empty() {
            r.asked = r.entries.first().map(|e| e.text.clone()).unwrap_or_default();
        }
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.id));
    out
}

/// The agent's activity file.
pub struct Log {
    path: PathBuf,
    write: Mutex<()>,
    current: AtomicU64,
}

impl Log {
    pub fn at(path: PathBuf) -> Self {
        Self { path, write: Mutex::new(()), current: AtomicU64::new(0) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn old_path(&self) -> PathBuf {
        self.path.with_file_name(format!(
            "{}-old.jsonl",
            self.path.file_stem().and_then(|s| s.to_str()).unwrap_or("activity")
        ))
    }

    /// Starts a request: what came in and how. Later entries belong to it until the next one.
    pub fn begin(&self, source: &str, text: &str) -> u64 {
        let now = chrono::Local::now().timestamp_millis().max(0) as u64;
        // Always later than the one before, even within the same millisecond.
        let mut prev = self.current.load(Ordering::SeqCst);
        let id = loop {
            let id = now.max(prev + 1);
            match self.current.compare_exchange(prev, id, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => break id,
                Err(seen) => prev = seen,
            }
        };
        self.write(Entry { at: now_text(), request: id, kind: Kind::Request, text: clip(text), detail: String::new(), error: false, source: source.into() });
        id
    }

    pub fn add(&self, kind: Kind, text: &str, detail: &str, error: bool) {
        let request = self.current.load(Ordering::SeqCst);
        if request == 0 {
            return; // nothing asked yet (a step from outside a request)
        }
        self.write(Entry { at: now_text(), request, kind, text: clip(text), detail: clip(detail), error, source: String::new() });
    }

    fn write(&self, e: Entry) {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::metadata(&self.path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
            let _ = std::fs::rename(&self.path, self.old_path());
        }
        let Ok(line) = serde_json::to_string(&e) else { return };
        match OpenOptions::new().create(true).append(true).open(&self.path) {
            Ok(mut f) => {
                let _ = writeln!(f, "{line}");
            }
            Err(err) => log::warn!("agent activity not saved: {err}"),
        }
    }

    /// Every entry kept, oldest first. Lines that do not read are skipped.
    pub fn load(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        for p in [self.old_path(), self.path.clone()] {
            let Ok(f) = std::fs::File::open(&p) else { continue };
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                if let Ok(e) = serde_json::from_str::<Entry>(&line) {
                    out.push(e);
                }
            }
        }
        out
    }

    /// Deletes the entries from before `day` (`[keep] agent_days`).
    pub fn forget_before(&self, day: chrono::NaiveDate) {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let old = |line: &str| serde_json::from_str::<Entry>(line).is_ok_and(|e| e.at.get(..10).and_then(|d| d.parse::<chrono::NaiveDate>().ok()).is_some_and(|d| d < day));
        for file in [self.old_path(), self.path.clone()] {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            if !text.lines().any(old) {
                continue;
            }
            let kept: String = text.lines().filter(|l| !old(l)).flat_map(|l| [l, "\n"]).collect();
            if let Err(e) = crate::voices::write_whole(&file, &kept) {
                log::warn!("the agent's old activity not deleted: {e:#}");
            }
        }
    }

    /// When the file last changed, to read it again only then.
    pub fn changed(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(&self.path).and_then(|m| m.modified()).ok()
    }
}

/// The agent's own log, in its folder.
pub fn log() -> &'static Log {
    static LOG: std::sync::OnceLock<Log> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        if cfg!(test) {
            Log::at(std::env::temp_dir().join(format!("whisp-test-activity-{}", std::process::id())).join("activity.jsonl"))
        } else {
            Log::at(super::dir().join("activity.jsonl"))
        }
    })
}

fn now_text() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

fn clip(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() <= MAX_TEXT {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(MAX_TEXT).collect();
    out.push('…');
    out
}

/// A line for a tool call: the tool and its main argument, like `run: npm run dev`.
pub fn describe_call(name: &str, input: &serde_json::Value) -> String {
    const MAIN: [&str; 9] = ["command", "target", "app", "script", "name", "query", "path", "what", "action"];
    // An errand: what kind, then who or what it is for. The words of a message stay in the detail.
    let errand = (name == "everyday").then(|| {
        let part = |k: &str| input.get(k).and_then(|v| v.as_str().map(str::to_owned).or_else(|| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))));
        let about = ["name", "what", "command", "do", "combo", "to", "from", "subject", "app"].iter().find_map(|k| part(k).filter(|v| !v.trim().is_empty()));
        [part("action"), about].into_iter().flatten().collect::<Vec<_>>().join(" ")
    });
    let main = errand.as_deref().or_else(|| MAIN
        .iter()
        .find_map(|k| input.get(*k).and_then(|v| v.as_str()))
        .or_else(|| input.as_object().and_then(|o| o.values().find_map(|v| v.as_str()))))
        .unwrap_or("");
    let main: String = main.split_whitespace().collect::<Vec<_>>().join(" ");
    let main: String = if main.chars().count() > 140 { main.chars().take(140).collect::<String>() + "…" } else { main };
    if main.is_empty() {
        name.to_owned()
    } else {
        format!("{name}: {main}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("whisp-activity-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("activity.jsonl")
    }

    #[test]
    fn requests_keep_their_steps_and_answer() {
        let log = Log::at(temp("steps"));
        log.add(Kind::Step, "before anything", "", false); // ignored: no request yet
        let first = log.begin("key", "start wakanda");
        log.add(Kind::Step, "project: wakanda", "{\"name\":\"wakanda\"}\n→ started npm run dev", false);
        log.add(Kind::Asked, "Install the packages first?", "yes", false);
        log.add(Kind::Answer, "Wakanda is up on localhost:3000.", "", false);
        let second = log.begin("wake word", "play zara zara");
        log.add(Kind::Step, "open: music://", "", true);
        log.add(Kind::Failed, "could not open YouTube Music", "", true);
        assert!(second > first);

        let all = group(log.load());
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].asked, "play zara zara", "newest first");
        assert!(all[0].failed());
        assert_eq!(all[1].source, "key");
        assert_eq!(all[1].steps(), 1);
        assert_eq!(all[1].answer(), Some("Wakanda is up on localhost:3000."));
        assert!(!all[1].failed());
    }

    #[test]
    fn what_is_too_old_is_deleted_and_the_rest_stays() {
        let log = Log::at(temp("forget"));
        std::fs::create_dir_all(log.path().parent().unwrap()).unwrap();
        let entry = |at: &str, text: &str| format!("{{\"at\":\"{at}T10:00:00+05:30\",\"request\":1,\"kind\":\"request\",\"text\":\"{text}\"}}\n");
        std::fs::write(log.old_path(), entry("2026-10-01", "oldest")).unwrap();
        std::fs::write(log.path(), entry("2026-11-30", "older") + &entry("2026-12-01", "newer")).unwrap();
        log.forget_before("2026-12-01".parse().unwrap());
        assert_eq!(log.load().iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["newer"]);
        for f in [log.old_path(), log.path().to_owned()] {
            assert!(!std::fs::read_to_string(f).unwrap().contains("old"), "nothing of it is left in the files");
        }
    }

    #[test]
    fn search_reaches_steps_output_and_dates() {
        let log = Log::at(temp("search"));
        log.begin("key", "start wakanda");
        log.add(Kind::Step, "run: npm run dev", "→ Local: http://localhost:5173", false);
        log.begin("typed", "what's on my calendar");
        let all = group(log.load());
        let hits = |q: &str| all.iter().filter(|r| r.matches(&query_words(q))).map(|r| r.asked.clone()).collect::<Vec<_>>();
        assert_eq!(hits("5173"), vec!["start wakanda"]);
        assert_eq!(hits("NPM wakanda"), vec!["start wakanda"]);
        assert_eq!(hits("calendar typed"), vec!["what's on my calendar"]);
        assert!(hits("wakanda calendar").is_empty(), "every word must match");
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        assert_eq!(hits(&today).len(), 2);
        assert_eq!(hits("").len(), 2);
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn a_big_file_is_set_aside_and_still_read() {
        let path = temp("rotate");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let log = Log::at(path.clone());
        log.begin("key", "old request");
        // Make the file look big, then write: it moves to the old file first.
        let f = OpenOptions::new().append(true).open(&path).unwrap();
        f.set_len(MAX_BYTES + 10).unwrap();
        log.add(Kind::Answer, "done", "", false);
        assert!(log.old_path().exists());
        let all = group(log.load());
        assert!(all.iter().any(|r| r.answer() == Some("done")));
    }

    #[test]
    fn calls_read_as_one_line() {
        let v = serde_json::json!({"command": "npm run   dev\n --port 3000", "cwd": "~/Projects/wakanda"});
        assert_eq!(describe_call("run", &v), "run: npm run dev --port 3000");
        assert_eq!(describe_call("look", &serde_json::json!({"app": "Notes"})), "look: Notes");
        assert_eq!(describe_call("screenshot", &serde_json::json!({})), "screenshot");
    }
}
