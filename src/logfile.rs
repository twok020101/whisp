//! whisp's log on disk: every run (the UI, `whisp run`, `whisp start`, the agent) writes what it
//! does to one file a day in whisp's data folder (`logs/whisp-2026-12-17.log`), so a problem can
//! be traced afterwards and usage seen over time. Files older than two weeks are deleted.
//! `whisp logs` prints where they are; `whisp logs --bundle` zips the last few days for sharing.
//!
//! The files stay on this Mac. They hold what whisp heard and did (dictated words, agent
//! requests), so look one over before sending it to anyone.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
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

pub fn dir() -> PathBuf {
    config::data_dir().join("logs")
}

fn day_file(dir: &Path, day: NaiveDate) -> PathBuf {
    dir.join(format!("whisp-{}.log", day.format("%Y-%m-%d")))
}

struct Open {
    day: NaiveDate,
    file: File,
    written: u64,
    full: bool,
}

/// Sends each record to the terminal or UI logger it wraps, and to today's file.
pub struct Tee {
    inner: Box<dyn log::Log>,
    level: log::LevelFilter,
    /// Which whisp wrote the line: "ui", "run", "agent"…
    who: &'static str,
    dir: PathBuf,
    open: Mutex<Option<Open>>,
}

impl Tee {
    pub fn new(inner: Box<dyn log::Log>, level: log::LevelFilter, who: &'static str) -> Self {
        let dir = dir();
        prune(&dir, Local::now().date_naive());
        Tee { inner, level, who, dir, open: Mutex::new(None) }
    }

    fn write_line(&self, line: &str) {
        let Ok(mut open) = self.open.lock() else { return };
        let today = Local::now().date_naive();
        if open.as_ref().is_none_or(|o| o.day != today) {
            *open = open_day(&self.dir, today);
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

fn open_day(dir: &Path, day: NaiveDate) -> Option<Open> {
    std::fs::create_dir_all(dir).ok()?;
    let path = day_file(dir, day);
    let file = OpenOptions::new().create(true).append(true).open(&path).ok()?;
    let written = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some(Open { day, file, written, full: written >= MAX_DAY_BYTES })
}

impl log::Log for Tee {
    fn enabled(&self, m: &log::Metadata) -> bool {
        self.inner.enabled(m) || (m.level() <= self.level && m.target().starts_with("whisp"))
    }

    fn log(&self, r: &log::Record) {
        if self.inner.enabled(r.metadata()) {
            self.inner.log(r);
        }
        if r.level() <= self.level && r.target().starts_with("whisp") {
            self.write_line(&format_line(Local::now(), r.level(), self.who, &r.args().to_string()));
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
    let day = name.strip_prefix("whisp-")?.strip_suffix(".log")?;
    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()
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
        if recordings {
            println!("Holds the last {BUNDLE_DAYS} days of logs, your settings and the last few things you said to the agent, as audio.");
        } else {
            println!("Holds the last {BUNDLE_DAYS} days of logs and your settings (no recordings, no voices).");
        }
        println!("It includes what you dictated and asked the agent: look it over before sending it.");
        return Ok(());
    }
    println!("logs: {}", dir.display());
    let today = day_file(&dir, Local::now().date_naive());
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
    let staging = std::env::temp_dir().join(&name);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let today = Local::now().date_naive();
    for back in 0..BUNDLE_DAYS {
        let day = today - chrono::Duration::days(back);
        let f = day_file(dir, day);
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
    let cfg = config::config_path();
    if cfg.exists() {
        std::fs::copy(&cfg, staging.join("config.toml"))?;
    }
    std::fs::write(staging.join("version.txt"), format!("whisp {}\n{}\n", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH))?;
    let out_dir = dirs::desktop_dir().filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir);
    let zip = out_dir.join(format!("{name}.zip"));
    let status = if cfg!(target_os = "macos") {
        std::process::Command::new("ditto").arg("-c").arg("-k").arg("--keepParent").arg(&staging).arg(&zip).status()
    } else {
        std::process::Command::new("zip").arg("-qr").arg(&zip).arg(&name).current_dir(std::env::temp_dir()).status()
    }
    .context("making the zip")?;
    let _ = std::fs::remove_dir_all(&staging);
    anyhow::ensure!(status.success(), "making the zip failed ({status})");
    Ok(zip)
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
        let old = day_file(&dir, today - chrono::Duration::days(20));
        let recent = day_file(&dir, today - chrono::Duration::days(3));
        let other = dir.join("notes.txt");
        for f in [&old, &recent, &other] {
            std::fs::write(f, "x").unwrap();
        }
        prune(&dir, today);
        assert!(!old.exists());
        assert!(recent.exists());
        assert!(other.exists(), "only whisp's day files are touched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_day_stops_growing() {
        let dir = std::env::temp_dir().join(format!("whisp-logs-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tee = Tee { inner: Box::new(Quiet), level: log::LevelFilter::Info, who: "test", dir: dir.clone(), open: Mutex::new(None) };
        tee.write_line("first\n");
        if let Some(o) = tee.open.lock().unwrap().as_mut() {
            o.written = MAX_DAY_BYTES;
        }
        tee.write_line("dropped\n");
        tee.write_line("dropped too\n");
        let text = std::fs::read_to_string(day_file(&dir, Local::now().date_naive())).unwrap();
        assert!(text.starts_with("first\n"));
        assert!(text.contains("log full"));
        assert!(!text.contains("dropped"));
        let _ = std::fs::remove_dir_all(&dir);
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
