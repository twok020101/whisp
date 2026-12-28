//! Running shell commands the way the user's own terminal would: their PATH, their tools.
//!
//! whisp may have been started from a place with a bare environment (a background start, a
//! login item), where `node`, `pnpm` or `aws` are not on the PATH. The environment of the user's
//! interactive login shell is read once, in the background, and used for every command after.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::os;

static ENV: OnceLock<Option<HashMap<String, String>>> = OnceLock::new();

/// Git's bash is what Claude Code and most developers use on Windows; PowerShell is always there.
/// Both take a command line after `-c`.
#[cfg(windows)]
fn user_shell() -> String {
    let programs = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let bash = Path::new(&programs).join(r"Git\bin\bash.exe");
    if bash.exists() { bash.display().to_string() } else { "powershell".into() }
}

#[cfg(unix)]
fn user_shell() -> String {
    let shell = std::env::var("SHELL").unwrap_or_default();
    if !shell.is_empty() && Path::new(&shell).exists() {
        return shell;
    }
    ["/bin/zsh", "/bin/bash", "/bin/sh"].iter().find(|s| Path::new(s).exists()).unwrap_or(&"/bin/sh").to_string()
}

/// The login shell's environment, read once (about half a second with a heavy `.zshrc`).
pub fn login_env() -> Option<&'static HashMap<String, String>> {
    ENV.get_or_init(|| {
        let shell = user_shell();
        // On Windows every program already has the user's environment.
        if shell.ends_with("/sh") || cfg!(windows) {
            return None;
        }
        let mut cmd = Command::new(&shell);
        cmd.args(["-l", "-i", "-c", "printf '\\0WHISPENV\\0'; env -0"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = os::on_its_own(&mut cmd).spawn().ok()?;
        let mut out = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf);
            buf
        });
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if started.elapsed() > Duration::from_secs(8) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => return None,
            }
        }
        let buf = reader.join().ok()?;
        let text = String::from_utf8_lossy(&buf);
        let (_, env) = text.split_once("\0WHISPENV\0")?;
        let map: HashMap<String, String> = env
            .split('\0')
            .filter_map(|kv| kv.split_once('='))
            .filter(|(k, _)| !k.is_empty() && !matches!(*k, "_" | "SHLVL" | "PWD" | "OLDPWD"))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        map.contains_key("PATH").then_some(map)
    })
    .as_ref()
}

/// Reads the shell environment ahead of the first command.
pub fn warm() {
    std::thread::spawn(|| {
        let _ = login_env();
    });
}

/// A command line ready to spawn, in its own process group so the whole tree can be stopped.
pub fn command(line: &str, cwd: Option<&Path>) -> Command {
    let mut cmd = Command::new(user_shell());
    cmd.arg("-c").arg(line);
    if let Some(env) = login_env() {
        cmd.envs(env);
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    } else if let Some(home) = dirs::home_dir() {
        cmd.current_dir(home);
    }
    // Tools that would open a pager or ask a question get no terminal to do it in.
    cmd.env("PAGER", "cat").env("GIT_PAGER", "cat").env("GIT_TERMINAL_PROMPT", "0").env("CI", "1").env("NO_COLOR", "1");
    os::on_its_own(cmd.stdin(Stdio::null()));
    cmd
}

pub fn alive(pid: u32) -> bool {
    if cfg!(windows) {
        return os::process_name(pid).is_some();
    }
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// The exit code; `None` when it was stopped (time ran out, or the user interrupted).
    pub code: Option<i32>,
    pub text: String,
    pub timed_out: bool,
}

/// Runs a command to its end and returns what it printed (both streams, in the order read).
pub fn run(line: &str, cwd: Option<&Path>, timeout: Duration, cancel: &AtomicBool) -> Result<Output> {
    run_command(command(line, cwd), timeout, cancel).with_context(|| format!("could not start: {line}"))
}

/// The same for a program started directly (no shell in between).
pub fn run_program(program: &str, args: &[&str], timeout: Duration, cancel: &AtomicBool) -> Result<Output> {
    let mut cmd = Command::new(program);
    os::on_its_own(cmd.args(args).stdin(Stdio::null()));
    if let Some(env) = login_env() {
        cmd.envs(env);
    }
    run_command(cmd, timeout, cancel).with_context(|| format!("could not start {program}"))
}

fn run_command(mut cmd: Command, timeout: Duration, cancel: &AtomicBool) -> Result<Output> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let pid = child.id();
    let read = |mut stream: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stream.read_to_end(&mut buf);
            buf
        })
    };
    let out = child.stdout.take().map(|s| read(Box::new(s)));
    let err = child.stderr.take().map(|s| read(Box::new(s)));
    let started = Instant::now();
    let mut timed_out = false;
    let code = loop {
        match child.try_wait()? {
            Some(status) => break status.code(),
            None if cancel.load(Ordering::Relaxed) || started.elapsed() > timeout => {
                timed_out = !cancel.load(Ordering::Relaxed);
                os::stop_tree(pid, false);
                std::thread::sleep(Duration::from_millis(150));
                os::stop_tree(pid, true);
                let _ = child.wait();
                break None;
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let mut text = String::new();
    for handle in [out, err].into_iter().flatten() {
        if let Ok(buf) = handle.join() {
            let s = String::from_utf8_lossy(&buf);
            if !s.trim().is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&s);
            }
        }
    }
    Ok(Output { code, text: clip(text.trim_end(), 6_000), timed_out })
}

/// Keeps the start and the end of long output: the end is where errors and results are.
pub fn clip(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let head: String = text.chars().take(max / 3).collect();
    let tail: String = text.chars().skip(count - (max - max / 3)).collect();
    format!("{head}\n… ({} characters left out) …\n{tail}", count - max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_and_exit_code_come_back() {
        let never = AtomicBool::new(false);
        let out = run("echo hello; echo oops >&2; exit 3", None, Duration::from_secs(10), &never).unwrap();
        assert_eq!(out.code, Some(3));
        assert!(out.text.contains("hello") && out.text.contains("oops"));
        assert!(!out.timed_out);
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn a_command_that_hangs_is_stopped_with_its_children() {
        let never = AtomicBool::new(false);
        let started = Instant::now();
        let out = run("echo before; sleep 60 & sleep 60", None, Duration::from_millis(300), &never).unwrap();
        assert!(out.timed_out);
        assert_eq!(out.code, None);
        assert!(out.text.contains("before"));
        assert!(started.elapsed() < Duration::from_secs(30), "the group was killed, so the pipes closed");
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn it_runs_in_the_folder_given() {
        let never = AtomicBool::new(false);
        let dir = std::env::temp_dir();
        let out = run("pwd", Some(&dir), Duration::from_secs(10), &never).unwrap();
        let real = std::fs::canonicalize(&dir).unwrap();
        assert!(out.text.trim() == dir.to_string_lossy().trim_end_matches('/') || out.text.trim() == real.to_string_lossy());
    }

    #[test]
    fn long_output_keeps_both_ends() {
        let text = format!("START{}END", "x".repeat(10_000));
        let c = clip(&text, 600);
        assert!(c.starts_with("START") && c.ends_with("END") && c.contains("left out"));
        assert_eq!(clip("short", 600), "short");
    }
}
