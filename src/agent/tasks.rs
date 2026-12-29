//! Long-running work the agent keeps an eye on: a dev server, a build, a test run, a watch on
//! something ("tell me when the deploy finishes").
//!
//! A task runs in its own process group and writes to a log file. whisp does not wait for it;
//! a small thread per task notices when it is ready (a local address appears), when it stops,
//! and how, and tells the agent, which says it aloud. Tasks outlive whisp: the list is kept on
//! disk and picked up again at the next start.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::shell;

/// Something a task wants said: it is ready, it ended, a watch came true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub task: String,
    pub text: String,
    /// The text is the answer to something the user asked, to be told in full, not a status line.
    pub answer: bool,
}

/// A question a task is answering: its command writes the answer to `file`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asked {
    pub question: String,
    pub about: String,
    pub file: PathBuf,
}

/// The most of an answer handed to the brain to tell: the spoken part and the detail behind it.
const ANSWER_CHARS: usize = 8_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    name: String,
    command: String,
    cwd: PathBuf,
    pid: u32,
    log: PathBuf,
    started: String,
    #[serde(default)]
    watch: bool,
    #[serde(default)]
    asked: Option<Asked>,
}

struct Task {
    rec: Record,
    /// `None` while running.
    ended: Option<String>,
    ready: Option<String>,
    stop: Arc<AtomicBool>,
}

pub struct Tasks {
    dir: PathBuf,
    list: Mutex<Vec<Task>>,
    notes: Mutex<Sender<Note>>,
}

const REGISTRY: &str = "tasks.json";

/// Deletes what tasks printed, and the answers about code, last written before `day` (`[keep]
/// agent_days`). A task still running keeps its file.
pub fn forget_before(dir: &Path, day: chrono::NaiveDate) {
    let records = std::fs::read_to_string(dir.join(REGISTRY)).ok().and_then(|t| serde_json::from_str::<Vec<Record>>(&t).ok()).unwrap_or_default();
    let running: Vec<PathBuf> = records.into_iter().filter(|r| shell::alive(r.pid)).map(|r| r.log).collect();
    for file in [dir.to_owned(), dir.join("answers")].iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten() {
        let path = file.path();
        let written = file.metadata().ok().filter(|m| m.is_file()).and_then(|m| m.modified().ok()).map(|t| chrono::DateTime::<chrono::Local>::from(t).date_naive());
        if !path.ends_with(REGISTRY) && !running.contains(&path) && written.is_some_and(|d| d < day) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// What a `watch` waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Until {
    Contains(String),
    Gone(String),
    Changes,
    Succeeds,
    Fails,
}

impl Until {
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        let lower = s.to_lowercase();
        Ok(match lower.as_str() {
            "changes" | "change" => Until::Changes,
            "succeeds" | "success" | "ok" => Until::Succeeds,
            "fails" | "failure" => Until::Fails,
            _ => {
                if let Some(t) = s.strip_prefix("contains:") {
                    Until::Contains(t.trim().to_owned())
                } else if let Some(t) = s.strip_prefix("gone:") {
                    Until::Gone(t.trim().to_owned())
                } else {
                    bail!("until must be changes, succeeds, fails, contains:<text> or gone:<text>")
                }
            }
        })
    }

    fn met(&self, first: &shell::Output, now: &shell::Output) -> bool {
        match self {
            Until::Contains(t) => now.text.to_lowercase().contains(&t.to_lowercase()),
            Until::Gone(t) => !now.text.to_lowercase().contains(&t.to_lowercase()),
            Until::Changes => now.text != first.text || now.code != first.code,
            Until::Succeeds => now.code == Some(0),
            Until::Fails => now.code.is_some_and(|c| c != 0),
        }
    }
}

impl Tasks {
    pub fn new(dir: &Path, notes: Sender<Note>) -> Arc<Self> {
        let tasks = Arc::new(Self { dir: dir.to_owned(), list: Mutex::new(Vec::new()), notes: Mutex::new(notes) });
        tasks.adopt();
        tasks
    }

    fn registry(&self) -> PathBuf {
        self.dir.join(REGISTRY)
    }

    /// Picks up tasks a previous whisp left running.
    fn adopt(self: &Arc<Self>) {
        let Ok(text) = std::fs::read_to_string(self.registry()) else { return };
        let Ok(records) = serde_json::from_str::<Vec<Record>>(&text) else { return };
        for rec in records.into_iter().filter(|r| !r.watch && shell::alive(r.pid)) {
            let stop = Arc::new(AtomicBool::new(false));
            let (me, name, pid) = (self.clone(), rec.name.clone(), rec.pid);
            if let Ok(mut list) = self.list.lock() {
                list.push(Task { rec, ended: None, ready: None, stop });
            }
            std::thread::spawn(move || {
                while shell::alive(pid) {
                    std::thread::sleep(Duration::from_secs(2));
                }
                me.finished(&name, pid, None);
            });
        }
    }

    fn persist(&self, list: &[Task]) {
        let records: Vec<&Record> = list.iter().filter(|t| t.ended.is_none()).map(|t| &t.rec).collect();
        std::fs::create_dir_all(&self.dir).ok();
        if let Ok(json) = serde_json::to_string_pretty(&records) {
            let _ = std::fs::write(self.registry(), json);
        }
    }

    fn note(&self, task: &str, text: String) {
        if let Ok(tx) = self.notes.lock() {
            let _ = tx.send(Note { task: task.to_owned(), text, answer: false });
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether a task of exactly this name is running.
    pub fn is_running(&self, name: &str) -> bool {
        self.list.lock().map(|l| l.iter().any(|t| t.rec.name == name && t.ended.is_none())).unwrap_or(false)
    }

    /// Starts a command that answers a question into `asked.file`. Nothing is said until it ends;
    /// then the answer itself goes to the agent to tell.
    pub fn ask(self: &Arc<Self>, name: &str, command: &str, cwd: &Path, asked: Asked) -> Result<String> {
        self.begin(name, command, Some(cwd), Duration::ZERO, Some(asked))
    }

    fn unique(&self, list: &[Task], wanted: &str) -> String {
        let base: String = wanted
            .trim()
            .to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_owned();
        let base = if base.is_empty() { "task".to_owned() } else { base };
        let running = |n: &str| list.iter().any(|t| t.rec.name == n && t.ended.is_none());
        if !running(&base) {
            return base;
        }
        (2..).map(|i| format!("{base}-{i}")).find(|n| !running(n)).unwrap_or(base)
    }

    /// Starts a command in the background. Waits up to `wait` to see it come up (or fall over),
    /// so the answer can say which.
    pub fn start(self: &Arc<Self>, name: &str, command: &str, cwd: Option<&Path>, wait: Duration) -> Result<String> {
        self.begin(name, command, cwd, wait, None)
    }

    fn begin(self: &Arc<Self>, name: &str, command: &str, cwd: Option<&Path>, wait: Duration, asked: Option<Asked>) -> Result<String> {
        let answering = asked.is_some();
        std::fs::create_dir_all(&self.dir).with_context(|| format!("creating {}", self.dir.display()))?;
        let cwd = cwd.map(Path::to_owned).or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("/"));
        if !cwd.is_dir() {
            bail!("no such folder: {}", cwd.display());
        }
        let (name, log, pid) = {
            let mut list = self.list.lock().map_err(|_| anyhow::anyhow!("task lock"))?;
            let name = self.unique(&list, name);
            let log = self.dir.join(format!("{name}.log"));
            let file = std::fs::File::create(&log).with_context(|| format!("creating {}", log.display()))?;
            let mut child = shell::command(command, Some(&cwd))
                .stdout(Stdio::from(file.try_clone()?))
                .stderr(Stdio::from(file))
                .spawn()
                .with_context(|| format!("could not start: {command}"))?;
            let pid = child.id();
            let stop = Arc::new(AtomicBool::new(false));
            list.retain(|t| !(t.rec.name == name && t.ended.is_some()));
            list.push(Task {
                rec: Record {
                    name: name.clone(),
                    command: command.to_owned(),
                    cwd: cwd.clone(),
                    pid,
                    log: log.clone(),
                    started: chrono::Local::now().format("%H:%M").to_string(),
                    watch: false,
                    asked,
                },
                ended: None,
                ready: None,
                stop: stop.clone(),
            });
            self.persist(&list);
            let (me, task) = (self.clone(), name.clone());
            std::thread::Builder::new().name("whisp-task".into()).spawn(move || {
                let code = child.wait().ok().and_then(|s| s.code());
                me.finished(&task, pid, code);
            })?;
            (name, log, pid)
        };
        if answering {
            return Ok(format!("task \"{name}\" (pid {pid}) is working on it"));
        }
        // Watch the first output: a server says where it listens, a broken command dies at once.
        let started = Instant::now();
        let mut said_ready = false;
        while started.elapsed() < wait {
            std::thread::sleep(Duration::from_millis(80));
            if let Some(ended) = self.ended(&name, pid) {
                return Ok(format!("task \"{name}\" {ended}\n{}", tail(&log, 1_500)));
            }
            if let Some(ready) = readiness(&tail(&log, 4_000)) {
                self.set_ready(&name, pid, &ready);
                said_ready = true;
                break;
            }
        }
        if !said_ready {
            // Keep looking after the answer went back, and speak up when it comes up.
            let (me, task, log) = (self.clone(), name.clone(), log.clone());
            std::thread::spawn(move || {
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(180) && me.ended(&task, pid).is_none() {
                    std::thread::sleep(Duration::from_millis(400));
                    if let Some(ready) = readiness(&tail(&log, 4_000)) {
                        me.set_ready(&task, pid, &ready);
                        me.note(&task, format!("{task} is up: {ready}"));
                        return;
                    }
                }
            });
        }
        let state = match self.ready(&name, pid) {
            Some(r) => format!("is up ({r})"),
            None => "is running; it has not said it is ready yet, and I will tell the user when it does or if it stops".into(),
        };
        Ok(format!("task \"{name}\" (pid {pid}) {state}. Log: {}\n{}", log.display(), tail(&log, 800)))
    }

    fn ended(&self, name: &str, pid: u32) -> Option<String> {
        let list = self.list.lock().ok()?;
        list.iter().find(|t| t.rec.name == name && t.rec.pid == pid)?.ended.clone()
    }

    fn ready(&self, name: &str, pid: u32) -> Option<String> {
        let list = self.list.lock().ok()?;
        list.iter().find(|t| t.rec.name == name && t.rec.pid == pid)?.ready.clone()
    }

    fn set_ready(&self, name: &str, pid: u32, ready: &str) {
        if let Ok(mut list) = self.list.lock() {
            if let Some(t) = list.iter_mut().find(|t| t.rec.name == name && t.rec.pid == pid) {
                t.ready = Some(ready.to_owned());
            }
        }
    }

    fn finished(&self, name: &str, pid: u32, code: Option<i32>) {
        let (stopped_by_us, log, young, asked) = {
            let Ok(mut list) = self.list.lock() else { return };
            let Some(t) = list.iter_mut().find(|t| t.rec.name == name && t.rec.pid == pid) else { return };
            let by_us = t.stop.load(Ordering::Relaxed);
            t.ended = Some(match (by_us, code) {
                (true, _) => "was stopped".into(),
                (false, Some(0)) => "finished".into(),
                (false, Some(c)) => format!("failed with exit code {c}"),
                (false, None) => "ended".into(),
            });
            let out = (by_us, t.rec.log.clone(), t.ready.is_none(), t.rec.asked.clone());
            self.persist(&list);
            out
        };
        if stopped_by_us {
            return;
        }
        if let Some(asked) = asked {
            let answer = std::fs::read_to_string(&asked.file).unwrap_or_default();
            let answer = strip_ansi(answer.trim());
            let (text, ok) = if code != Some(0) && code.is_some() || answer.is_empty() {
                let why = tail(&log, 600);
                let why = if why.is_empty() { shell::clip(&answer, 600) } else { why };
                (format!("The question about {} (\"{}\") could not be answered: the reader stopped{}.\n{why}", asked.about, asked.question, code.map(|c| format!(" with exit code {c}")).unwrap_or_default()), false)
            } else {
                (
                    format!(
                        "Answer to the user's question about {}: \"{}\"\nFull text saved at {}\n\n{}",
                        asked.about,
                        asked.question,
                        asked.file.display(),
                        shell::clip(&answer, ANSWER_CHARS)
                    ),
                    true,
                )
            };
            if let Ok(tx) = self.notes.lock() {
                let _ = tx.send(Note { task: name.to_owned(), text, answer: ok });
            }
            return;
        }
        let last = tail(&log, 500);
        let what = match code {
            Some(0) => format!("{name} finished."),
            Some(c) => format!("{name} stopped with an error (exit code {c})."),
            None => format!("{name} ended."),
        };
        let _ = young;
        self.note(name, if last.trim().is_empty() { what } else { format!("{what} Last output:\n{last}") });
    }

    /// Runs `command` every `every` until the condition holds, then says `say`.
    pub fn watch(self: &Arc<Self>, name: &str, command: &str, cwd: Option<&Path>, until: Until, every: Duration, say: &str) -> Result<String> {
        let every = every.clamp(Duration::from_secs(2), Duration::from_secs(3_600));
        let never = AtomicBool::new(false);
        let first = shell::run(command, cwd, Duration::from_secs(30), &never)?;
        if !matches!(until, Until::Changes) && until.met(&first, &first) {
            return Ok(format!("that is already true now:\n{}", shell::clip(&first.text, 600)));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let name = {
            let mut list = self.list.lock().map_err(|_| anyhow::anyhow!("task lock"))?;
            let name = self.unique(&list, name);
            list.retain(|t| !(t.rec.name == name && t.ended.is_some()));
            list.push(Task {
                rec: Record {
                    name: name.clone(),
                    command: format!("watch every {}s: {command}", every.as_secs()),
                    cwd: cwd.map(Path::to_owned).unwrap_or_default(),
                    pid: 0,
                    log: PathBuf::new(),
                    started: chrono::Local::now().format("%H:%M").to_string(),
                    watch: true,
                    asked: None,
                },
                ended: None,
                ready: None,
                stop: stop.clone(),
            });
            name
        };
        let (me, task, command, cwd, say) = (self.clone(), name.clone(), command.to_owned(), cwd.map(Path::to_owned), say.to_owned());
        std::thread::Builder::new().name("whisp-watch".into()).spawn(move || {
            let started = Instant::now();
            let outcome = loop {
                let slept = Instant::now();
                while slept.elapsed() < every {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                if started.elapsed() > Duration::from_secs(24 * 3_600) {
                    break None;
                }
                match shell::run(&command, cwd.as_deref(), Duration::from_secs(30), &stop) {
                    Ok(now) if until.met(&first, &now) => break Some(now),
                    _ => {}
                }
            };
            if let Ok(mut list) = me.list.lock() {
                if let Some(t) = list.iter_mut().find(|t| t.rec.name == task && t.rec.watch) {
                    t.ended = Some(if outcome.is_some() { "came true".into() } else { "gave up after a day".into() });
                }
            }
            match outcome {
                Some(now) => {
                    let said = if say.trim().is_empty() { format!("The watch \"{task}\" came true.") } else { say };
                    me.note(&task, format!("{said}\n{}", shell::clip(&now.text, 400)));
                }
                None => me.note(&task, format!("I stopped watching \"{task}\" after a day; it never came true.")),
            }
        })?;
        Ok(format!("watching as \"{name}\", checking every {} seconds; I will speak up when it happens", every.as_secs()))
    }

    pub fn list(&self) -> String {
        let Ok(list) = self.list.lock() else { return String::new() };
        if list.is_empty() {
            return "no background tasks".into();
        }
        list.iter()
            .map(|t| {
                let state = match (&t.ended, &t.ready) {
                    (Some(e), _) => e.clone(),
                    (None, Some(r)) => format!("running, up ({r})"),
                    (None, None) => "running".into(),
                };
                format!("- {} [{state}] since {}: {} (in {})", t.rec.name, t.rec.started, t.rec.command, t.rec.cwd.display())
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Names of what is running now, for the context line of each request.
    pub fn running(&self) -> Vec<String> {
        self.list.lock().map(|l| l.iter().filter(|t| t.ended.is_none()).map(|t| t.rec.name.clone()).collect()).unwrap_or_default()
    }

    fn find(&self, list: &[Task], name: &str) -> Result<usize> {
        let want = name.trim().to_lowercase();
        let hits: Vec<usize> = list
            .iter()
            .enumerate()
            .filter(|(_, t)| t.rec.name == want || (!want.is_empty() && t.rec.name.contains(&want)))
            .map(|(i, _)| i)
            .collect();
        // Prefer the one still running, then the newest.
        hits.iter()
            .rev()
            .find(|i| list[**i].ended.is_none())
            .or(hits.last())
            .copied()
            .with_context(|| format!("no task called \"{name}\". Tasks:\n{}", if list.is_empty() { "none".into() } else { list.iter().map(|t| t.rec.name.clone()).collect::<Vec<_>>().join(", ") }))
    }

    pub fn output(&self, name: &str, chars: usize) -> Result<String> {
        let list = self.list.lock().map_err(|_| anyhow::anyhow!("task lock"))?;
        let t = &list[self.find(&list, name)?];
        if t.rec.watch {
            return Ok(format!("{} is a watch: {}", t.rec.name, t.ended.clone().unwrap_or_else(|| "still waiting".into())));
        }
        let state = t.ended.clone().unwrap_or_else(|| "running".into());
        Ok(format!("{} [{state}]\n{}", t.rec.name, tail(&t.rec.log, chars.clamp(200, 8_000))))
    }

    pub fn stop(&self, name: &str) -> Result<String> {
        let (name, pid, watch) = {
            let mut list = self.list.lock().map_err(|_| anyhow::anyhow!("task lock"))?;
            let i = self.find(&list, name)?;
            let t = &mut list[i];
            if let Some(e) = &t.ended {
                return Ok(format!("{} already {e}", t.rec.name));
            }
            t.stop.store(true, Ordering::Relaxed);
            if t.rec.watch {
                t.ended = Some("was stopped".into());
            }
            (t.rec.name.clone(), t.rec.pid, t.rec.watch)
        };
        if !watch {
            crate::os::stop_tree(pid, false);
            let started = Instant::now();
            while shell::alive(pid) && started.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(50));
            }
            if shell::alive(pid) {
                crate::os::stop_tree(pid, true);
            }
        }
        Ok(format!("stopped {name}"))
    }
}

/// The end of a log file.
fn tail(path: &Path, chars: usize) -> String {
    let Ok(mut f) = std::fs::File::open(path) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let want = (chars as u64).saturating_mul(4);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(want)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let text = strip_ansi(&String::from_utf8_lossy(&buf));
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(chars)).collect::<String>().trim().to_owned()
}

/// Dev servers colour their output; the escape codes mean nothing to a model or a voice.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.next() == Some('[') {
                for d in chars.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

/// A local address or a "ready" line in a server's output.
pub fn readiness(output: &str) -> Option<String> {
    for line in output.lines() {
        for scheme in ["http://", "https://"] {
            if let Some(at) = line.find(scheme) {
                let url: String = line[at..].chars().take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | ')' | ',' | '>')).collect();
                let host = url.trim_start_matches(scheme);
                if ["localhost", "127.0.0.1", "0.0.0.0", "[::1]", "[::]"].iter().any(|h| host.starts_with(h)) {
                    return Some(url.replace("0.0.0.0", "localhost").replace("[::]", "localhost").trim_end_matches(['/', '.']).to_owned());
                }
            }
        }
    }
    let lower = output.to_lowercase();
    ["ready in", "compiled successfully", "listening on", "listening at", "server started", "started server", "running at", "running on", "watching for file changes"]
        .iter()
        .find(|p| lower.contains(*p))
        .map(|p| format!("it says \"{p}\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("whisp-tasks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_server_is_reported_ready_with_its_address() {
        let d = dir("ready");
        let (tx, _rx) = mpsc::channel();
        let tasks = Tasks::new(&d, tx);
        let said = tasks
            .start("Wakanda dev", "echo 'starting'; echo '  ➜  Local:   http://localhost:3000/'; sleep 30", None, Duration::from_secs(5))
            .unwrap();
        assert!(said.contains("task \"wakanda-dev\""), "{said}");
        assert!(said.contains("is up (http://localhost:3000)"), "{said}");
        assert_eq!(tasks.running(), ["wakanda-dev"]);
        assert!(tasks.output("wakanda", 500).unwrap().contains("Local:"));
        assert_eq!(tasks.stop("wakanda").unwrap(), "stopped wakanda-dev");
        std::thread::sleep(Duration::from_millis(300));
        assert!(tasks.running().is_empty());
        assert!(tasks.list().contains("was stopped"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn old_output_is_deleted_and_a_running_task_keeps_its_own() {
        let d = dir("forget");
        std::fs::create_dir_all(d.join("answers")).unwrap();
        for f in ["done.log", "server.log", "answers/wakanda.md"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        let running = Record { name: "server".into(), command: String::new(), cwd: d.clone(), pid: std::process::id(), log: d.join("server.log"), started: String::new(), watch: false, asked: None };
        std::fs::write(d.join(REGISTRY), serde_json::to_string(&[running]).unwrap()).unwrap();
        let today = chrono::Local::now().date_naive();
        forget_before(&d, today - chrono::Days::new(1));
        assert!(d.join("done.log").exists(), "written since");
        forget_before(&d, today + chrono::Days::new(2));
        assert!(!d.join("done.log").exists() && !d.join("answers/wakanda.md").exists());
        assert!(d.join("server.log").exists() && d.join(REGISTRY).exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_command_that_dies_at_once_says_why() {
        let d = dir("dies");
        let (tx, rx) = mpsc::channel();
        let tasks = Tasks::new(&d, tx);
        let said = tasks.start("broken", "echo 'Error: port 3000 in use' >&2; exit 1", None, Duration::from_secs(5)).unwrap();
        assert!(said.contains("failed with exit code 1"), "{said}");
        assert!(said.contains("port 3000 in use"), "{said}");
        let note = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(note.text.contains("stopped with an error"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_question_comes_back_as_its_answer_or_as_why_not() {
        let d = dir("ask");
        let (tx, rx) = mpsc::channel();
        let tasks = Tasks::new(&d, tx);
        std::fs::create_dir_all(&d).unwrap();
        let asked = |file: &str| Asked { question: "how does brokerage work".into(), about: "wakanda's code".into(), file: d.join(file) };
        let said = tasks.ask("ask-wakanda", &format!("sleep 0.3; echo 'SHORT: a flat fee per order.' > '{}'", d.join("a.md").display()), &d, asked("a.md")).unwrap();
        assert!(said.contains("is working on it"), "{said}");
        assert!(tasks.is_running("ask-wakanda"));
        let note = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(note.answer);
        assert!(note.text.starts_with("Answer to the user's question about wakanda's code: \"how does brokerage work\""), "{}", note.text);
        assert!(note.text.contains("a.md") && note.text.ends_with("SHORT: a flat fee per order."), "{}", note.text);
        // A reader that fails says why, as a status, not as an answer.
        tasks.ask("ask-wakanda", "echo 'Not signed in' >&2; exit 1", &d, asked("b.md")).unwrap();
        let note = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(!note.answer);
        assert!(note.text.contains("could not be answered") && note.text.contains("exit code 1") && note.text.contains("Not signed in"), "{}", note.text);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_task_that_ends_later_speaks_up() {
        let d = dir("later");
        let (tx, rx) = mpsc::channel();
        let tasks = Tasks::new(&d, tx);
        let said = tasks.start("build", "sleep 0.6; echo 'built 42 files'", None, Duration::from_millis(200)).unwrap();
        assert!(said.contains("is running"), "{said}");
        let note = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(note.task, "build");
        assert!(note.text.starts_with("build finished.") && note.text.contains("built 42 files"), "{}", note.text);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn a_watch_speaks_when_its_condition_holds() {
        let d = dir("watch");
        std::fs::create_dir_all(&d).unwrap();
        let flag = d.join("flag");
        let (tx, rx) = mpsc::channel();
        let tasks = Tasks::new(&d, tx);
        let cmd = format!("cat {} 2>/dev/null || echo pending", flag.display());
        let said = tasks.watch("deploy", &cmd, None, Until::parse("contains: done").unwrap(), Duration::from_secs(2), "The deploy finished.").unwrap();
        assert!(said.contains("watching as \"deploy\""));
        std::fs::write(&flag, "status: DONE").unwrap();
        let note = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(note.text.starts_with("The deploy finished."), "{}", note.text);
        assert!(tasks.list().contains("came true"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn readiness_reads_common_servers() {
        assert_eq!(readiness("  ➜  Local:   http://localhost:5173/\n").as_deref(), Some("http://localhost:5173"));
        assert_eq!(readiness("Starting development server at http://127.0.0.1:8000/").as_deref(), Some("http://127.0.0.1:8000"));
        assert_eq!(readiness("Uvicorn running on http://0.0.0.0:8080 (Press CTRL+C)").as_deref(), Some("http://localhost:8080"));
        assert_eq!(readiness("fetching https://registry.npmjs.org/x"), None);
        assert!(readiness("webpack compiled successfully").is_some());
        assert_eq!(readiness("installing dependencies"), None);
        assert_eq!(strip_ansi("\u{1b}[32mok\u{1b}[0m\r\n"), "ok\n");
    }

    #[test]
    fn until_is_parsed() {
        assert_eq!(Until::parse("changes").unwrap(), Until::Changes);
        assert_eq!(Until::parse("contains: Running").unwrap(), Until::Contains("Running".into()));
        assert_eq!(Until::parse("gone:Pending").unwrap(), Until::Gone("Pending".into()));
        assert!(Until::parse("whenever").is_err());
    }
}
