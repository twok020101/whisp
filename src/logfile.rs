//! whisp's log on disk: every run (the UI, `whisp run`, `whisp start`, the agent) writes what it
//! does to one file a day in whisp's data folder (`logs/2026-12-17.log`), so a problem can be
//! traced afterwards and usage seen over time. Files older than two weeks are deleted.
//! `whisp logs` prints where they are; `whisp logs --bundle` zips the last few days for sharing.
//!
//! A file says that eleven words were said, never which: calls are other people's words too, and
//! a log outlives them and gets passed on. So a log line hands anything said, written, or the name
//! of a person or meeting to [`private`]. Where you watch whisp work (the terminal, the app) the
//! words are there. With `[logs] words = true` they are also written down, into files of their own
//! (`whisp-2026-12-17.log`, the name older versions used for all), which `--bundle` leaves out.

use std::cell::Cell;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use anyhow::{Context, Result};
use chrono::{Local, NaiveDate};

use crate::config;
use crate::stats::Level;

/// The log target of crash messages.
const CRASH: &str = "whisp::crash";

/// Days of logs kept.
const KEEP_DAYS: i64 = 14;
/// A day's file stops growing past this (a loop gone wrong must not fill the disk).
const MAX_DAY_BYTES: u64 = 50_000_000;
/// Days of logs `--bundle` takes.
const BUNDLE_DAYS: i64 = 3;

/// `[logs] words`.
static KEEP_WORDS: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Whether the line being put together is for eyes that may see the words.
    static SHOWN: Cell<bool> = const { Cell::new(false) };
}

/// Writes what is said into the log files from now on, or stops doing so.
pub fn keep_words(on: bool) {
    KEEP_WORDS.store(on, Ordering::Relaxed);
}

pub fn keeps_words() -> bool {
    KEEP_WORDS.load(Ordering::Relaxed)
}

/// Runs `f` with [`private`] text shown or only counted.
pub fn with_words<T>(shown: bool, f: impl FnOnce() -> T) -> T {
    let before = SHOWN.replace(shown);
    let out = f();
    SHOWN.set(before);
    out
}

/// Something said, written, or somebody's name, for a log line. In a file it reads "[11 words]".
pub fn private<T: fmt::Display>(text: T) -> Private<T> {
    Private(text)
}

pub struct Private<T>(T);

impl<T: fmt::Display> fmt::Display for Private<T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if SHOWN.get() {
            return self.0.fmt(f);
        }
        match self.0.to_string().split_whitespace().count() {
            1 => f.write_str("[1 word]"),
            n => write!(f, "[{n} words]"),
        }
    }
}

pub fn dir() -> PathBuf {
    config::data_dir().join("logs")
}

fn day_file(dir: &Path, day: NaiveDate, words: bool) -> PathBuf {
    dir.join(format!("{}{}.log", if words { "whisp-" } else { "" }, day.format("%Y-%m-%d")))
}

struct Open {
    day: NaiveDate,
    words: bool,
    file: File,
    written: u64,
    full: bool,
}

/// Sends each record to the terminal or UI logger it wraps, and to today's file.
pub struct Tee {
    inner: Box<dyn log::Log>,
    /// Whether someone watches what it writes, rather than a file.
    watched: bool,
    level: log::LevelFilter,
    /// Which whisp wrote the line: "ui", "run", "agent"…
    who: &'static str,
    dir: PathBuf,
    open: Mutex<Option<Open>>,
}

impl Tee {
    pub fn new(inner: Box<dyn log::Log>, watched: bool, level: log::LevelFilter, who: &'static str) -> Self {
        let dir = dir();
        prune(&dir, Local::now().date_naive());
        Tee { inner, watched, level, who, dir, open: Mutex::new(None) }
    }

    fn write_line(&self, line: &str, words: bool) {
        let Ok(mut open) = self.open.lock() else { return };
        let today = Local::now().date_naive();
        if open.as_ref().is_none_or(|o| o.day != today || o.words != words) {
            *open = open_day(&self.dir, today, words);
        }
        let Some(o) = open.as_mut() else { return };
        if o.full {
            return;
        }
        if o.written + line.len() as u64 > MAX_DAY_BYTES {
            o.full = true;
            let _ = writeln!(o.file, "(log full for today: nothing more is written until tomorrow)");
            return;
        }
        // One write per line, so lines from whisp's other processes never interleave.
        if o.file.write_all(line.as_bytes()).is_ok() {
            o.written += line.len() as u64;
        }
    }
}

fn open_day(dir: &Path, day: NaiveDate, words: bool) -> Option<Open> {
    std::fs::create_dir_all(dir).ok()?;
    let path = day_file(dir, day, words);
    let file = OpenOptions::new().create(true).append(true).open(&path).ok()?;
    let written = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some(Open { day, words, file, written, full: written >= MAX_DAY_BYTES })
}

impl log::Log for Tee {
    fn enabled(&self, m: &log::Metadata) -> bool {
        self.inner.enabled(m) || (m.level() <= self.level && m.target().starts_with("whisp"))
    }

    fn log(&self, r: &log::Record) {
        let words = keeps_words();
        if self.inner.enabled(r.metadata()) {
            with_words(self.watched || words, || self.inner.log(r));
        }
        if r.level() <= self.level && r.target().starts_with("whisp") {
            let text = with_words(words, || r.args().to_string());
            self.write_line(&format_line(Local::now(), r.level(), self.who, &text), words);
            // Counted by where it was logged, without what it said. A crash is counted below.
            if r.level() <= log::Level::Warn && r.target() != CRASH {
                let level = if r.level() == log::Level::Error { Level::Error } else { Level::Warning };
                crate::usage::trouble(level, r.file().unwrap_or(""), r.line().unwrap_or(0));
            }
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

fn format_line(at: chrono::DateTime<Local>, level: log::Level, who: &str, text: &str) -> String {
    // A message over several lines stays one entry: the rest is indented.
    let text = text.trim_end().replace('\n', "\n    ");
    format!("{} {:<5} [{who}] {text}\n", at.format("%Y-%m-%d %H:%M:%S%.3f"), level)
}

/// Deletes day files older than [`KEEP_DAYS`].
fn prune(dir: &Path, today: NaiveDate) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(day) = file_day(&name) {
            if (today - day).num_days() > KEEP_DAYS {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

fn file_day(name: &str) -> Option<NaiveDate> {
    let day = name.strip_suffix(".log")?;
    NaiveDate::parse_from_str(day.strip_prefix("whisp-").unwrap_or(day), "%Y-%m-%d").ok()
}

/// A crash goes in the log too, not only to a terminal nobody may be looking at.
pub fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!(target: CRASH, "whisp crashed: {info}");
        if let Some(at) = info.location() {
            crate::usage::trouble(Level::Crash, at.file(), at.line());
        }
        default(info);
    }));
}

/// `whisp logs`: where the logs are, the newest lines, or a zip of the last days.
pub fn command(bundle: bool, lines: usize, recordings: bool) -> Result<()> {
    let dir = dir();
    if bundle {
        let zip = make_bundle(&dir, recordings)?;
        println!("{}", zip.display());
        println!("Holds the last {BUNDLE_DAYS} days of logs and your settings, without anything said or written, and without names.");
        if recordings {
            println!("It also holds the last few things you said to the agent, as audio: listen to them before sending it.");
        }
        return Ok(());
    }
    println!("logs: {}", dir.display());
    let today = day_file(&dir, Local::now().date_naive(), keeps_words());
    if lines > 0 {
        if let Ok(text) = std::fs::read_to_string(&today) {
            let all: Vec<&str> = text.lines().collect();
            for l in &all[all.len().saturating_sub(lines)..] {
                println!("{l}");
            }
        }
    }
    println!("`whisp logs --bundle` makes a zip to share.");
    Ok(())
}

/// Zips the recent logs and settings to the Desktop (Whisp.app's "Send logs").
pub fn bundle() -> Result<PathBuf> {
    make_bundle(&dir(), false)
}

fn make_bundle(dir: &Path, recordings: bool) -> Result<PathBuf> {
    let stamp = Local::now().format("%Y-%m-%d-%H%M");
    let name = format!("whisp-logs-{stamp}");
    let staging = crate::folders::passing()?.join(&name);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let today = Local::now().date_naive();
    for back in 0..BUNDLE_DAYS {
        let day = today - chrono::Duration::days(back);
        let f = day_file(dir, day, false);
        if f.exists() {
            std::fs::copy(&f, staging.join(f.file_name().unwrap_or_default()))?;
        }
    }
    // The background whisp's own output (crash messages land there).
    let bg = crate::background::log_file();
    if bg.exists() {
        std::fs::copy(&bg, staging.join("background.log"))?;
    }
    if recordings {
        if let Ok(heard) = std::fs::read_dir(crate::agent::heard_dir()) {
            for f in heard.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wav")) {
                std::fs::copy(&f, staging.join(f.file_name().unwrap_or_default()))?;
            }
        }
    }
    if let Ok(cfg) = std::fs::read_to_string(config::config_path()) {
        std::fs::write(staging.join("config.toml"), settings_to_share(&cfg))?;
    }
    std::fs::write(staging.join("version.txt"), format!("whisp {}\n{}\n", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH))?;
    let out_dir = dirs::desktop_dir().filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir);
    let zip = out_dir.join(format!("{name}.zip"));
    let status = if cfg!(target_os = "macos") {
        std::process::Command::new("ditto").arg("-c").arg("-k").arg("--keepParent").arg(&staging).arg(&zip).status()
    } else {
        std::process::Command::new("zip").arg("-qr").arg(&zip).arg(&name).current_dir(crate::folders::passing()?).status()
    }
    .context("making the zip")?;
    let _ = std::fs::remove_dir_all(&staging);
    anyhow::ensure!(status.success(), "making the zip failed ({status})");
    Ok(zip)
}

/// Settings whose text says how whisp is set up, not who you are.
const PLAIN_SETTINGS: &[&str] = &[
    "auto", "auto_stop_seconds", "aws_region", "brain", "claude_code_model", "cleanup_model", "confirm", "hindi", "hotkey", "language", "model",
    "notes_model", "provider", "segmentation", "speaker_embedding", "vad", "voice", "voice_engine", "whisper",
];

/// The settings as they go into a bundle: switches and numbers, and text only where it can't be
/// yours. Your name, your words, folders, addresses and commands are left out.
fn settings_to_share(text: &str) -> String {
    let Ok(all) = text.parse::<toml::Table>() else { return "# the settings file does not read\n".into() };
    let mut out = String::new();
    for (section, value) in all {
        let Some(table) = value.as_table() else { continue };
        out.push_str(&format!("[{section}]\n"));
        // Its keys are model names of your own.
        let settings = table.iter().filter(|_| section != "prices");
        for (key, value) in settings {
            let shown = match value {
                toml::Value::Boolean(_) | toml::Value::Integer(_) | toml::Value::Float(_) => value.to_string(),
                toml::Value::String(_) if PLAIN_SETTINGS.contains(&key.as_str()) => value.to_string(),
                toml::Value::String(s) if s.is_empty() => value.to_string(),
                toml::Value::Array(a) => format!("\"({} left out)\"", a.len()),
                toml::Value::Table(t) => format!("\"({} left out)\"", t.len()),
                _ => "\"(left out)\"".into(),
            };
            out.push_str(&format!("{key} = {shown}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_carry_the_time_level_and_which_whisp() {
        let at = Local::now();
        let line = format_line(at, log::Level::Info, "agent", "heard \"send\"\nsecond line\n");
        assert!(line.ends_with("[agent] heard \"send\"\n    second line\n"), "{line}");
        assert!(line.starts_with(&at.format("%Y-%m-%d %H:%M:%S").to_string()));
        assert!(line.contains(" INFO  [agent]"));
    }

    #[test]
    fn old_days_are_deleted_and_recent_ones_kept() {
        let dir = std::env::temp_dir().join(format!("whisp-logs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let old = day_file(&dir, today - chrono::Duration::days(20), false);
        let old_words = day_file(&dir, today - chrono::Duration::days(20), true);
        let recent = day_file(&dir, today - chrono::Duration::days(3), true);
        let other = dir.join("notes.txt");
        for f in [&old, &old_words, &recent, &other] {
            std::fs::write(f, "x").unwrap();
        }
        prune(&dir, today);
        assert!(!old.exists() && !old_words.exists());
        assert!(recent.exists());
        assert!(other.exists(), "only whisp's day files are touched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_day_stops_growing() {
        let dir = std::env::temp_dir().join(format!("whisp-logs-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tee = tee(Box::new(Quiet), true, &dir);
        tee.write_line("first\n", false);
        if let Some(o) = tee.open.lock().unwrap().as_mut() {
            o.written = MAX_DAY_BYTES;
        }
        tee.write_line("dropped\n", false);
        tee.write_line("dropped too\n", false);
        let text = std::fs::read_to_string(day_file(&dir, Local::now().date_naive(), false)).unwrap();
        assert!(text.starts_with("first\n"));
        assert!(text.contains("log full"));
        assert!(!text.contains("dropped"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tee(inner: Box<dyn log::Log>, watched: bool, dir: &Path) -> Tee {
        Tee { inner, watched, level: log::LevelFilter::Info, who: "test", dir: dir.to_path_buf(), open: Mutex::new(None) }
    }

    #[test]
    fn a_file_counts_the_words_that_the_screen_shows() {
        /// A terminal that remembers what it showed.
        struct Screen(std::sync::Arc<Mutex<String>>);
        impl log::Log for Screen {
            fn enabled(&self, _: &log::Metadata) -> bool {
                true
            }
            fn log(&self, r: &log::Record) {
                self.0.lock().unwrap().push_str(&r.args().to_string());
            }
            fn flush(&self) {}
        }
        for watched in [true, false] {
            let dir = std::env::temp_dir().join(format!("whisp-logs-words-{watched}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let screen = std::sync::Arc::new(Mutex::new(String::new()));
            let tee = tee(Box::new(Screen(screen.clone())), watched, &dir);
            let (said, name) = ("we let Priya go on Friday", "Rahul");
            log::Log::log(
                &tee,
                &log::Record::builder().level(log::Level::Info).target("whisp").args(format_args!("{}: \"{}\" in 40 ms", private(name), private(said))).build(),
            );
            let file = std::fs::read_to_string(day_file(&dir, Local::now().date_naive(), false)).unwrap();
            assert!(file.ends_with("[1 word]: \"[6 words]\" in 40 ms\n"), "{file}");
            assert_eq!(screen.lock().unwrap().contains("Priya"), watched, "a screen shows it, a file it is sent to doesn't");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn shared_settings_say_how_whisp_is_set_up_not_who_you_are() {
        let mine = "[dictation]\nhotkey = \"fn\"\nwords = [\"Zerodha\", \"Priya\"]\ncleanup = true\nteam_file = \"/Users/me/acme.toml\"\n\
                    [dictation.replacements]\n\"cube\" = \"kube\"\n[meeting]\nmy_name = \"Rahul\"\nname_heard_as = [\"Rahool\"]\nend_after_seconds = 20\n\
                    [llm]\nprovider = \"openai\"\nbase_url = \"https://llm.acme.example\"\napi_key_command = \"echo sk-123\"\n[prices.\"acme-model\"]\ninput = 1.0\noutput = 2.0\n";
        let shared = settings_to_share(mine);
        for text in ["Zerodha", "Priya", "acme", "kube", "Rah", "sk-123", "/Users"] {
            assert!(!shared.contains(text), "{text} in:\n{shared}");
        }
        for text in ["hotkey = \"fn\"", "words = \"(2 left out)\"", "cleanup = true", "end_after_seconds = 20", "provider = \"openai\""] {
            assert!(shared.contains(text), "{text} not in:\n{shared}");
        }
        assert!(shared.parse::<toml::Table>().is_ok());
    }

    /// The names whisp's code gives to what people say. A log line with one of them has to say
    /// that it is private.
    #[test]
    fn no_log_line_writes_down_what_was_said() {
        fn files(dir: &Path, out: &mut Vec<PathBuf>) {
            for p in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
                if p.is_dir() {
                    files(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let mut all = Vec::new();
        files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
        let mut seen = 0;
        for file in all.iter().filter(|f| !f.ends_with("logfile.rs")) {
            let code = std::fs::read_to_string(file).unwrap();
            for (at, _) in code.match_indices("log::").filter(|(i, _)| code[i + 5..].starts_with(['i', 'd', 'w', 'e', 't'])) {
                let call = code[at..].split(");\n").next().unwrap_or_default();
                let holds = ["{text", "{said", "{what}", "{asked", "{title", "{input", "{question", "{answer}", "{reply", ".text", ".title", "transcript}"];
                let Some(word) = holds.iter().find(|w| call.contains(**w)) else { continue };
                seen += 1;
                assert!(call.contains("private("), "{}: a log line with {word} goes through logfile::private:\n{call}", file.display());
            }
        }
        assert!(seen > 20, "only {seen} lines looked at");
    }

    struct Quiet;
    impl log::Log for Quiet {
        fn enabled(&self, _: &log::Metadata) -> bool {
            false
        }
        fn log(&self, _: &log::Record) {}
        fn flush(&self) {}
    }
}
