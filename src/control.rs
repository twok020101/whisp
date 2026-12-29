//! `whisp dictate`, `whisp record` and `whisp stop`: a word to the whisp that is already running.
//!
//! On a Mac the shortcuts and Whisp.app do this. Elsewhere a desktop may not let a program watch
//! the keyboard (Ubuntu's Wayland session), and then the desktop's own keyboard settings run these
//! commands instead. The running whisp listens on a socket in its data folder that only this user
//! can open; one connection carries one line in and one line back.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::os::{self, UnixListener, UnixStream};

/// How long the running whisp may take to answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// The longest line read: more than any command, and little to hold for a stranger.
const LONGEST: u64 = 200;

fn socket() -> PathBuf {
    crate::config::data_dir().join("control.sock")
}

/// Answers commands for as long as whisp runs. `answer` gets the word and says what happened.
pub fn listen(answer: impl Fn(&str) -> Result<String> + Send + 'static) -> Result<()> {
    listen_at(&socket(), answer)
}

fn listen_at(path: &Path, answer: impl Fn(&str) -> Result<String> + Send + 'static) -> Result<()> {
    if UnixStream::connect(path).is_ok() {
        bail!("another whisp is already running, and gets the commands");
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).with_context(|| format!("listening on {}", path.display()))?;
    os::only_you(path)?;
    std::thread::Builder::new().name("whisp-control".into()).spawn(move || {
        for conn in listener.incoming().flatten() {
            if let Err(e) = serve(conn, &answer) {
                log::debug!("control socket: {e:#}");
            }
        }
    })?;
    Ok(())
}

fn serve(mut conn: UnixStream, answer: &impl Fn(&str) -> Result<String>) -> Result<()> {
    conn.set_read_timeout(Some(PATIENCE))?;
    let mut line = String::new();
    BufReader::new(std::io::Read::take(conn.try_clone()?, LONGEST)).read_line(&mut line)?;
    // Only a look at whether anyone is here.
    if line.is_empty() {
        return Ok(());
    }
    match answer(line.trim()) {
        Ok(said) => writeln!(conn, "ok {said}")?,
        Err(e) => writeln!(conn, "no {e:#}")?,
    }
    Ok(())
}

/// Sends a word to the running whisp and returns what it says.
pub fn send(word: &str) -> Result<String> {
    send_to(&socket(), word)
}

fn send_to(path: &Path, word: &str) -> Result<String> {
    let mut conn = UnixStream::connect(path).context("whisp is not running. `whisp start` runs it in the background")?;
    conn.set_read_timeout(Some(PATIENCE))?;
    writeln!(conn, "{word}")?;
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).context("whisp did not answer")?;
    match line.trim().split_once(' ') {
        Some(("ok", said)) => Ok(said.to_owned()),
        Some(("no", why)) => bail!("{why}"),
        _ => Ok(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_reaches_the_running_whisp_and_its_answer_comes_back() {
        let path = std::env::temp_dir().join(format!("whisp-control-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert!(send_to(&path, "dictate").unwrap_err().to_string().contains("not running"));
        listen_at(&path, |word| match word {
            "dictate" => Ok("listening".into()),
            other => bail!("no such command: {other}"),
        })
        .unwrap();
        assert_eq!(send_to(&path, "dictate").unwrap(), "listening");
        assert_eq!(send_to(&path, "dance").unwrap_err().to_string(), "no such command: dance");
        assert!(listen_at(&path, |_| Ok(String::new())).is_err(), "a second whisp leaves the first one its commands");
        assert_eq!(send_to(&path, "dictate").unwrap(), "listening");
        let _ = std::fs::remove_file(&path);
    }
}
