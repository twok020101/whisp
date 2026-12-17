//! `whisp start` and `whisp stop`: whisp running with no terminal window, so dictation, call
//! recording and the agent are there all day without the UI open.
//!
//! `start` launches `whisp run` as a process of its own, detached from the terminal, writing its
//! log to a file. macOS keeps treating it as started from your terminal app, so the permissions
//! you gave that app (microphone, Accessibility, Input Monitoring) still apply.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::config;

/// Set on the background whisp, so it logs to its day file and keeps its terminal output short.
pub const CHILD_ENV: &str = "WHISP_BACKGROUND";

fn pid_file() -> PathBuf {
    config::data_dir().join("whisp.pid")
}

pub fn log_file() -> PathBuf {
    config::data_dir().join("whisp.log")
}

/// The background whisp's process id, if it is still running.
fn running() -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(pid_file()).ok()?.trim().parse().ok()?;
    let out = Command::new("ps").args(["-p", &pid.to_string(), "-o", "comm="]).output().ok()?;
    let name = String::from_utf8_lossy(&out.stdout);
    // The id may have been reused by another program since.
    name.trim().rsplit('/').next().is_some_and(|n| n.starts_with("whisp")).then_some(pid)
}

/// Whether `whisp start` left a whisp running.
pub fn is_running() -> bool {
    running().is_some()
}

pub fn start(config_file: Option<&Path>) -> Result<()> {
    if let Some(pid) = running() {
        println!("whisp is already running in the background (pid {pid}). `whisp stop` ends it.");
        return Ok(());
    }
    let exe = std::env::current_exe().context("finding whisp's own program file")?;
    std::fs::create_dir_all(config::data_dir())?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(log_file())?;
    let mut cmd = Command::new(exe);
    if let Some(c) = config_file {
        cmd.arg("--config").arg(c);
    }
    cmd.env(CHILD_ENV, "1");
    cmd.arg("run").stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group: closing the terminal or Ctrl+C there does not reach it.
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().context("starting whisp in the background")?;
    std::fs::write(pid_file(), child.id().to_string())?;
    // Give it a moment: a missing model or a bad setting ends it at once.
    std::thread::sleep(Duration::from_millis(1_500));
    if let Ok(Some(status)) = child.try_wait() {
        let _ = std::fs::remove_file(pid_file());
        bail!("whisp stopped right away ({status}); see {}", log_file().display());
    }
    println!("whisp is running in the background (pid {}).", child.id());
    println!("log: {}", crate::logfile::dir().display());
    println!("`whisp stop` ends it.");
    Ok(())
}

pub fn stop() -> Result<()> {
    let Some(pid) = running() else {
        let _ = std::fs::remove_file(pid_file());
        println!("whisp is not running in the background.");
        return Ok(());
    };
    // Like Ctrl+C: a meeting being recorded is saved first.
    let _ = Command::new("kill").args(["-INT", &pid.to_string()]).status();
    for _ in 0..300 {
        std::thread::sleep(Duration::from_millis(100));
        if running().is_none() {
            let _ = std::fs::remove_file(pid_file());
            println!("stopped.");
            return Ok(());
        }
    }
    bail!("whisp (pid {pid}) is still finishing, probably a meeting's notes; it will stop when done")
}
