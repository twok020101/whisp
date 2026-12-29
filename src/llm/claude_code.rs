//! Dictation cleanup, meeting notes and catch-ups through the Claude Code installed and signed in
//! on this Mac, for a Mac without Bedrock (a personal one). Like the agent's Claude Code brain,
//! whisp only starts the unmodified `claude` program, with no tools and without the user's coding
//! setup, and never reads or stores its sign-in.
//!
//! Starting `claude` takes about a second, so for cleanup one is started when you begin to speak
//! ([`Provider::warm`]) and is ready by the time you let go. It is stopped if not used within two
//! minutes, so nothing stays in memory while whisp waits.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use super::{accept_cleanup, cleanup_request, notes_request, ModelInfo, Provider, Role, CATCH_UP_SYSTEM, CLEANUP_SYSTEM, NOTES_SYSTEM};
use crate::agent::claude_code::{signed_out, NotSignedIn};
use crate::agent::shell;
use crate::config::Llm as LlmConfig;
use crate::stats;

/// How long a started `claude` waits for a dictation before it is stopped.
const SPARE_FOR: Duration = Duration::from_secs(120);

/// A started `claude`, waiting for its one request.
struct Process {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    model: String,
    started: Instant,
}

impl Process {
    fn stop(mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct ClaudeCodeText {
    exe: PathBuf,
    cfg: LlmConfig,
    /// (cleanup, notes) model names as Claude Code takes them.
    models: RwLock<(String, String)>,
    /// One `claude` started ahead for the next cleanup.
    spare: Arc<Mutex<Option<Process>>>,
}

/// The name Claude Code takes for a model set as a Bedrock ID ("global.anthropic.claude-haiku-5-5"
/// is "claude-haiku-5-5"). Anything that is not a Claude model becomes `fallback`.
pub fn claude_model(id: &str, fallback: &str) -> String {
    let id = id.trim();
    let bare = id.rsplit('.').next().unwrap_or(id);
    let bare = bare.split(':').next().unwrap_or(bare);
    let bare = bare.strip_suffix("-v1").unwrap_or(bare);
    if bare.starts_with("claude") || ["haiku", "sonnet", "opus", "fable"].contains(&bare) {
        bare.to_owned()
    } else {
        fallback.to_owned()
    }
}

impl ClaudeCodeText {
    pub fn new(exe: PathBuf, cfg: &LlmConfig) -> Self {
        Self {
            exe,
            models: RwLock::new((claude_model(&cfg.cleanup_model, "haiku"), claude_model(&cfg.notes_model, "sonnet"))),
            cfg: cfg.clone(),
            spare: Arc::new(Mutex::new(None)),
        }
    }

    fn spawn(&self, model: &str, system: &str) -> Result<Process> {
        let dir = crate::config::data_dir().join("claude-code-text");
        std::fs::create_dir_all(&dir).ok();
        let mut cmd = Command::new(&self.exe);
        cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
            .args(["--model", model, "--system-prompt", system])
            // Text in, text out: no tools, no MCP servers, nothing from the user's coding setup.
            .args(["--tools", "", "--strict-mcp-config", "--setting-sources", "", "--no-session-persistence"])
            .current_dir(&dir)
            .env("MAX_THINKING_TOKENS", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(env) = shell::login_env() {
            cmd.envs(env);
            cmd.env("MAX_THINKING_TOKENS", "0");
        }
        let mut child = cmd.spawn().with_context(|| format!("starting {}", self.exe.display()))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("Claude Code has no output"))?;
        let (tx, lines) = mpsc::channel();
        std::thread::Builder::new().name("whisp-claude-text".into()).spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })?;
        Ok(Process { child, stdin, lines, model: model.to_owned(), started: Instant::now() })
    }

    /// Sends one request and returns the answer.
    fn ask(&self, purpose: &str, model: &str, system: &str, user: &str, timeout: Duration) -> Result<String> {
        let started = Instant::now();
        let spare = if purpose == "cleanup" { self.spare.lock().ok().and_then(|mut s| s.take()) } else { None };
        let mut p = match spare {
            Some(p) if p.model == model && p.started.elapsed() < SPARE_FOR => p,
            other => {
                if let Some(p) = other {
                    p.stop();
                }
                self.spawn(model, system)?
            }
        };
        let result = (|| {
            let mut stdin = p.stdin.take().ok_or_else(|| anyhow!("Claude Code has no input"))?;
            let message = json!({ "type": "user", "message": { "role": "user", "content": user } });
            writeln!(stdin, "{message}").context("writing to Claude Code")?;
            stdin.flush().ok();
            drop(stdin); // one request: it answers, then exits
            read_answer(&p.lines, started + timeout)
        })();
        p.stop();
        stats::record(stats::Event::Llm {
            at: chrono::Local::now(),
            model: format!("claude-code/{model}"),
            purpose: purpose.to_owned(),
            input_tokens: 0,
            output_tokens: 0,
            ms: started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
            ok: result.is_ok(),
        });
        result
    }
}

/// Reads Claude Code's JSON lines until its result.
fn read_answer(lines: &Receiver<String>, deadline: Instant) -> Result<String> {
    let mut failure: Option<String> = None;
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        let line = match lines.recv_timeout(wait) {
            Ok(l) => l,
            Err(RecvTimeoutError::Timeout) => bail!("Claude Code did not answer in time"),
            Err(RecvTimeoutError::Disconnected) => bail!("Claude Code stopped without answering"),
        };
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        match v["type"].as_str().unwrap_or_default() {
            // A signed-out or out-of-usage Claude Code reports it as a made-up message.
            "assistant" if v["error"].is_string() || v["is_api_error_message"] == true => {
                failure = Some(v["error"].as_str().unwrap_or("unknown").to_owned());
            }
            "result" => {
                let text = v["result"].as_str().unwrap_or_default().trim().to_owned();
                if v["is_error"].as_bool().unwrap_or(false) {
                    let kind = failure.unwrap_or_default();
                    if kind == "authentication_failed" || signed_out(&text) {
                        return Err(NotSignedIn.into());
                    }
                    bail!("Claude Code: {}", if text.is_empty() { kind } else { shell::clip(&text, 300) });
                }
                return Ok(text);
            }
            _ => {}
        }
    }
}

impl Provider for ClaudeCodeText {
    fn model(&self, role: Role) -> String {
        let m = self.models.read().expect("model lock");
        match role {
            Role::Cleanup => m.0.clone(),
            Role::Notes => m.1.clone(),
        }
    }

    fn set_model(&self, role: Role, id: &str) {
        let mut m = self.models.write().expect("model lock");
        match role {
            Role::Cleanup => m.0 = claude_model(id, "haiku"),
            Role::Notes => m.1 = claude_model(id, "sonnet"),
        }
    }

    /// Starts `claude` for the next cleanup while you speak.
    fn warm(&self) {
        let model = self.model(Role::Cleanup);
        let Ok(mut spare) = self.spare.lock() else { return };
        if matches!(&*spare, Some(p) if p.model == model && p.started.elapsed() < SPARE_FOR) {
            return;
        }
        if let Some(old) = spare.take() {
            old.stop();
        }
        match self.spawn(&model, CLEANUP_SYSTEM) {
            Ok(p) => {
                let started = p.started;
                *spare = Some(p);
                // Stop it if no dictation takes it, so it costs no memory while whisp waits.
                let slot = self.spare.clone();
                let _ = std::thread::Builder::new().name("whisp-claude-spare".into()).spawn(move || {
                    std::thread::sleep(SPARE_FOR);
                    let Ok(mut s) = slot.lock() else { return };
                    if matches!(&*s, Some(p) if p.started == started) {
                        if let Some(p) = s.take() {
                            p.stop();
                        }
                    }
                });
            }
            Err(e) => log::debug!("could not start Claude Code ahead: {e:#}"),
        }
    }

    fn clean_with(&self, model: &str, text: &str, words: &[String]) -> Result<String> {
        let user = cleanup_request(text, words);
        // A cold start takes about a second more than Bedrock, so allow it a little longer.
        let timeout = Duration::from_secs(self.cfg.cleanup_timeout_seconds.max(1) + 4);
        let out = self.ask("cleanup", model, CLEANUP_SYSTEM, &user, timeout)?;
        accept_cleanup(text, &out)
    }

    fn notes_with(&self, model: &str, transcript: &str, title: &str, date: &str, my_name: &str) -> Result<String> {
        let user = notes_request(transcript, title, date, my_name);
        self.ask("notes", model, NOTES_SYSTEM, &user, Duration::from_secs(240)).context("writing meeting notes")
    }

    fn catch_up_with(&self, model: &str, recent: &str, my_name: &str, said: &str) -> Result<String> {
        let user = format!(
            "The person away from the keyboard is \"{my_name}\". This line just mentioned them:\n{said}\n\n<transcript>\n{recent}\n</transcript>"
        );
        self.ask("catchup", model, CATCH_UP_SYSTEM, &user, Duration::from_secs(30)).context("writing the catch-up")
    }

    fn ask_with(&self, purpose: &str, model: &str, system: &str, user: &str, _: u32, timeout: Duration) -> Result<String> {
        self.ask(purpose, model, system, user, timeout)
    }

    fn list_models(&self) -> Result<Vec<ModelInfo>> {
        Ok([("haiku", "Claude Haiku (fastest)"), ("sonnet", "Claude Sonnet"), ("opus", "Claude Opus")]
            .into_iter()
            .map(|(id, name)| ModelInfo { id: id.into(), name: name.into(), provider: "Claude Code".into(), kind: "claude-code" })
            .collect())
    }

    fn ping(&self) -> Result<String> {
        let mut report = String::new();
        for (label, role) in [("cleanup", Role::Cleanup), ("notes", Role::Notes)] {
            let model = self.model(role);
            let started = Instant::now();
            let out = self.ask("test", &model, "Reply with the single word: ok", "ping", Duration::from_secs(60))?;
            report.push_str(&format!("{label}: Claude Code {model} answered \"{out}\" in {:.1} s\n", started.elapsed().as_secs_f32()));
        }
        Ok(report)
    }

    fn describe(&self) -> String {
        crate::os::here("Claude Code signed in on this Mac").into_owned()
    }
}

impl Drop for ClaudeCodeText {
    fn drop(&mut self) {
        if let Some(p) = self.spare.lock().ok().and_then(|mut s| s.take()) {
            p.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Times a cleanup through the real Claude Code, cold and started ahead.
    /// `cargo test live_cleanup -- --ignored --nocapture` on a Mac where it is signed in.
    /// Costs tokens: `cargo test live_tasks -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_tasks() {
        let exe = crate::agent::claude_code::find_exe().expect("claude installed");
        let cc = ClaudeCodeText::new(exe, &LlmConfig::default());
        let said = "[00:04] Asha (en): Morning. The payments release is on Friday, so let's see what is open.
[00:12] Me (en): I'll share the rollback steps with everyone today.
[00:20] Ravi? (hi): Load test ke numbers main kal shaam tak de dunga.
[00:31] Asha (en): And the bank's test account, is it open yet?
[00:36] Speaker 2 (en): I'll check with them and confirm by Wednesday.
[00:48] Asha (en): Vendor contracts have to be with finance before the year closes. Somebody has to look at that.
[00:59] Me (en): I'll move the settings page once the release is out.
[01:08] Ravi? (en): We should probably look at the dashboards some day, no hurry.
[01:15] Asha (en): I had sent the old report last Friday, that is done.
[01:22] Asha (en): Good. Next sync is on the fifth of January, I'll send the invite tomorrow.
";
        let notes = cc.notes(said, "Payments release", "2026-12-28 10:30", "Me").unwrap();
        println!("{}", notes.text);
        assert!(notes.text.contains("(2026-12-29)") && notes.text.contains("(2026-12-30)") && notes.text.contains("[00:36]"));
        assert!(!notes.text.contains("last Friday ("));
    }

    #[test]
    #[ignore]
    fn live_cleanup() {
        let exe = crate::agent::claude_code::find_exe().expect("claude installed");
        let cc = ClaudeCodeText::new(exe, &LlmConfig::default());
        let text = "um so hello this is uh Kshitij speaking and I wanted to like check the build";
        let words = vec!["Kshitij".to_owned()];
        let t = Instant::now();
        let cold = cc.clean(text, &words).unwrap();
        println!("cold:  {:.2} s  {cold}", t.elapsed().as_secs_f32());
        cc.warm();
        std::thread::sleep(Duration::from_secs(4)); // you speaking
        let t = Instant::now();
        let warm = cc.clean(text, &words).unwrap();
        println!("ahead: {:.2} s  {warm}", t.elapsed().as_secs_f32());
    }

    #[test]
    fn bedrock_ids_become_claude_code_names() {
        assert_eq!(claude_model("global.anthropic.claude-haiku-5-5", "haiku"), "claude-haiku-5-5");
        assert_eq!(claude_model("us.anthropic.claude-sonnet-4-6-v1:0", "sonnet"), "claude-sonnet-4-6");
        assert_eq!(claude_model("sonnet", "haiku"), "sonnet");
        assert_eq!(claude_model("amazon.nova-pro-v1:0", "haiku"), "haiku");
    }
}
