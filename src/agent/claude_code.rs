//! The Claude Code installed on this Mac as the brain, for people who have it signed in.
//!
//! whisp starts the ordinary `claude` program and talks to it in JSON lines; it never reads,
//! stores or handles Claude's sign-in. Claude Code's own tools (shell, files, web) are switched
//! off and whisp's tools are offered through a small MCP bridge (`mcp.rs`), so the same safety
//! rules apply as with the Bedrock brain.
//!
//! The process is started when you begin to speak and stopped when the conversation goes idle,
//! so it costs no memory while whisp just waits.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

use super::brain::Brain;
use super::tools::Toolbox;
use super::{mcp, shell};

/// Claude Code answered that nobody is signed in.
#[derive(Debug)]
pub struct NotSignedIn;

impl std::fmt::Display for NotSignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Claude Code is not signed in on this Mac. Run `claude` once in a terminal and sign in.")
    }
}

impl std::error::Error for NotSignedIn {}

/// Where `claude` is installed, if it is.
pub fn find_exe() -> Option<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let path = shell::login_env().and_then(|e| e.get("PATH").cloned()).or_else(|| std::env::var("PATH").ok()).unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    dirs.extend([
        home.join(".claude/local"),
        home.join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    dirs.into_iter().map(|d| d.join("claude")).find(|p| p.is_file())
}

/// How long Claude Code gets to stop by itself after an interruption.
const INTERRUPT_GRACE: Duration = Duration::from_secs(3);

struct Running {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    /// The end of what it wrote to its error output, for the log when it dies.
    errors: Arc<Mutex<String>>,
}

impl Running {
    fn stop(mut self) {
        // Closing its input asks it to finish; then make sure.
        drop(self.stdin);
        let deadline = Instant::now() + Duration::from_millis(400);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct ClaudeCode {
    exe: PathBuf,
    /// Arguments before Claude Code's own (tests run a script through `sh`).
    lead: Vec<String>,
    model: String,
    think: bool,
    /// Load the user's own Claude Code settings (hooks, instructions, plugins).
    pub user_settings: bool,
    system: String,
    tools: Arc<Toolbox>,
    /// whisp's folder for the agent: the socket, the bridge's settings, an empty working folder.
    dir: PathBuf,
    server: Option<mcp::Server>,
    running: Option<Running>,
    requests: u64,
}

impl ClaudeCode {
    pub fn new(exe: PathBuf, model: &str, think: bool, system: String, tools: Arc<Toolbox>, dir: &Path) -> Self {
        Self { exe, lead: Vec::new(), model: model.to_owned(), think, user_settings: false, system, tools, dir: dir.to_owned(), server: None, running: None, requests: 0 }
    }

    fn start(&mut self) -> Result<()> {
        if let Some(run) = &mut self.running {
            if matches!(run.child.try_wait(), Ok(None)) {
                return Ok(());
            }
            self.running = None;
        }
        // An empty folder to work in, so no project's own instructions are picked up.
        let cwd = self.dir.join("claude-code");
        std::fs::create_dir_all(&cwd)?;
        let socket = self.dir.join("agent.sock");
        if self.server.is_none() {
            self.server = Some(mcp::serve(self.tools.clone(), &socket)?);
        }
        let settings = self.dir.join("mcp.json");
        mcp::write_config(&settings, &socket)?;

        let mut cmd = Command::new(&self.exe);
        cmd.args(&self.lead)
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages"])
            .args(["--model", &self.model, "--system-prompt", &self.system])
            // No tools of its own: everything goes through whisp's, and whisp's rules.
            .args(["--tools", ""])
            .arg("--mcp-config")
            .arg(&settings)
            .args(["--strict-mcp-config", "--allowedTools", &format!("mcp__{}", mcp::SERVER_NAME), "--no-session-persistence"])
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !self.user_settings {
            // Without the user's hooks, instructions and plugins: measured on a Mac, the first
            // answer starts in 1.4 s instead of 3.6 s, and a coding setup cannot steer the agent.
            // The sign-in is not a setting, so it still applies.
            cmd.args(["--setting-sources", ""]);
        }
        // The environment of a terminal, so it finds node and whatever its own setup needs.
        if let Some(env) = shell::login_env() {
            cmd.envs(env);
        }
        if !self.think {
            cmd.env("MAX_THINKING_TOKENS", "0");
        }
        let started = Instant::now();
        let mut child = cmd.spawn().with_context(|| format!("starting {}", self.exe.display()))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("Claude Code has no input"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("Claude Code has no output"))?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow!("Claude Code has no error output"))?;
        let (tx, lines) = mpsc::channel();
        std::thread::Builder::new().name("whisp-claude-out".into()).spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })?;
        let errors = Arc::new(Mutex::new(String::new()));
        {
            let errors = errors.clone();
            std::thread::Builder::new().name("whisp-claude-err".into()).spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if let Ok(mut e) = errors.lock() {
                        e.push_str(&line);
                        e.push('\n');
                        if e.len() > 4_000 {
                            let cut = e.len() - 2_000;
                            let cut = (cut..e.len()).find(|i| e.is_char_boundary(*i)).unwrap_or(0);
                            e.drain(..cut);
                        }
                    }
                }
            })?;
        }
        log::debug!("Claude Code started in {} ms", started.elapsed().as_millis());
        self.running = Some(Running { child, stdin, lines, errors });
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(run) = self.running.take() {
            run.stop();
        }
    }
}

impl Drop for ClaudeCode {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Brain for ClaudeCode {
    fn label(&self) -> String {
        format!("Claude Code ({})", self.model)
    }

    fn prepare(&mut self) {
        if let Err(e) = self.start() {
            log::warn!("Claude Code: {e:#}");
        }
    }

    fn turn(&mut self, user: &str, out: &mut dyn FnMut(&str), cancel: &AtomicBool) -> Result<String> {
        self.start()?;
        let mut run = self.running.take().ok_or_else(|| anyhow!("Claude Code is not running"))?;
        let mut turn = Turn::default();
        // Anything left from before this request (its hello, the tail of an interrupted answer).
        while let Ok(line) = run.lines.try_recv() {
            turn.between(&line);
        }
        let message = json!({ "type": "user", "message": { "role": "user", "content": user } });
        if writeln!(run.stdin, "{message}").and_then(|_| run.stdin.flush()).is_err() {
            let why = run.errors.lock().map(|e| e.trim().to_owned()).unwrap_or_default();
            run.stop();
            return Err(died(&why));
        }
        let mut interrupted: Option<Instant> = None;
        loop {
            if interrupted.is_none() && cancel.load(Ordering::Relaxed) {
                self.requests += 1;
                let stop = json!({ "type": "control_request", "request_id": format!("whisp-{}", self.requests), "request": { "subtype": "interrupt" } });
                let _ = writeln!(run.stdin, "{stop}").and_then(|_| run.stdin.flush());
                interrupted = Some(Instant::now());
            }
            if interrupted.is_some_and(|t| t.elapsed() > INTERRUPT_GRACE) {
                // It did not stop by itself: end it. The next request starts a new one.
                run.stop();
                return Ok(turn.said);
            }
            match run.lines.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    // After an interruption nothing more is spoken; only the end is waited for.
                    let mut quiet = |_: &str| {};
                    let sink: &mut dyn FnMut(&str) = if interrupted.is_some() { &mut quiet } else { out };
                    let end = turn.on_line(&line, sink);
                    if std::mem::take(&mut turn.next_message) {
                        self.tools.meanwhile.new_reply();
                    }
                    if let Some(end) = end {
                        self.running = Some(run);
                        return match end {
                            Err(_) if interrupted.is_some() => Ok(turn.said),
                            Err(e) => {
                                // A session that failed once is not worth keeping.
                                self.stop();
                                Err(e)
                            }
                            Ok(()) => Ok(turn.said),
                        };
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    // Its output closed first; give the thread reading its errors a moment to
                    // catch the last of them.
                    let errors = run.errors.clone();
                    run.stop();
                    let deadline = Instant::now() + Duration::from_millis(300);
                    let mut why = String::new();
                    while Instant::now() < deadline {
                        why = errors.lock().map(|e| e.trim().to_owned()).unwrap_or_default();
                        if !why.is_empty() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    return if interrupted.is_some() { Ok(turn.said) } else { Err(died(&why)) };
                }
            }
        }
    }

    fn reset(&mut self, system: String) {
        self.stop();
        self.system = system;
    }

    fn shutdown(&mut self) {
        self.stop();
    }
}

fn died(why: &str) -> anyhow::Error {
    if signed_out(why) {
        return NotSignedIn.into();
    }
    let last = why.lines().last().unwrap_or("").trim();
    if last.is_empty() {
        anyhow!("Claude Code stopped without an answer")
    } else {
        anyhow!("Claude Code stopped: {last}")
    }
}

pub(crate) fn signed_out(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "authentication", "failed to authenticate", "not logged in", "not signed in", "/login", "invalid api key",
        "oauth", "session expired",
    ]
    .iter()
    .any(|s| t.contains(s))
}

/// What has come back for one request so far.
#[derive(Default)]
struct Turn {
    said: String,
    /// The message now arriving has come as pieces, so its complete copy is not repeated.
    streamed: bool,
    /// A new message has begun: put a space before its first words.
    gap: bool,
    /// The same, until the tools have been told.
    next_message: bool,
    text_blocks: HashSet<u64>,
    /// Claude Code said this request failed on its side, and how ("authentication_failed").
    failure: Option<String>,
}

impl Turn {
    fn emit(&mut self, text: &str, out: &mut dyn FnMut(&str)) {
        if text.is_empty() {
            return;
        }
        if std::mem::take(&mut self.gap) && !self.said.is_empty() && !self.said.ends_with(char::is_whitespace) {
            self.said.push(' ');
        }
        self.said.push_str(text);
        out(text);
    }

    /// A line that arrived outside a request.
    fn between(&mut self, line: &str) {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            hello(&v);
        }
    }

    /// Takes one line of Claude Code's output. `Some` when the request is over.
    fn on_line(&mut self, line: &str, out: &mut dyn FnMut(&str)) -> Option<Result<()>> {
        let v: Value = serde_json::from_str(line).ok()?;
        match v["type"].as_str().unwrap_or_default() {
            "stream_event" if v["parent_tool_use_id"].is_null() => {
                let event = &v["event"];
                let index = event["index"].as_u64().unwrap_or(0);
                match event["type"].as_str().unwrap_or_default() {
                    "message_start" => {
                        self.streamed = false;
                        self.gap = true;
                        self.next_message = true;
                        self.text_blocks.clear();
                    }
                    "content_block_start" if event["content_block"]["type"] == "text" => {
                        self.text_blocks.insert(index);
                    }
                    "content_block_delta" if event["delta"]["type"] == "text_delta" => {
                        self.streamed = true;
                        self.emit(event["delta"]["text"].as_str().unwrap_or_default(), out);
                    }
                    // The words before a tool are complete: they can be spoken while it runs.
                    "content_block_stop" if self.text_blocks.remove(&index) => out("\n"),
                    _ => {}
                }
                None
            }
            "assistant" if v["parent_tool_use_id"].is_null() => {
                // Claude Code reports its own failures (signed out, out of usage) as a made-up
                // message. That is not an answer: keep the kind for the result line.
                if v["error"].is_string() || v["is_api_error_message"] == true || v["message"]["model"] == "<synthetic>" {
                    self.failure = Some(v["error"].as_str().unwrap_or("unknown").to_owned());
                    return None;
                }
                for block in v["message"]["content"].as_array().map(Vec::as_slice).unwrap_or_default() {
                    match block["type"].as_str().unwrap_or_default() {
                        "text" if !self.streamed => {
                            self.gap = true;
                            self.emit(block["text"].as_str().unwrap_or_default(), out);
                            out("\n");
                        }
                        "tool_use" => log::debug!("Claude Code calls {}", block["name"].as_str().unwrap_or("?")),
                        _ => {}
                    }
                }
                None
            }
            "result" => {
                let text = v["result"].as_str().unwrap_or_default();
                if v["is_error"].as_bool().unwrap_or(false) {
                    let kind = self.failure.take().unwrap_or_default();
                    return Some(Err(if kind == "authentication_failed" || signed_out(text) {
                        NotSignedIn.into()
                    } else if kind == "rate_limit" || kind == "billing_error" {
                        anyhow!("Claude Code has no usage left right now ({})", shell::clip(text, 200))
                    } else if text.is_empty() {
                        anyhow!("Claude Code could not answer ({})", v["subtype"].as_str().unwrap_or("error"))
                    } else {
                        anyhow!("Claude Code: {}", shell::clip(text, 300))
                    }));
                }
                if self.said.trim().is_empty() {
                    self.emit(text, out);
                }
                Some(Ok(()))
            }
            "system" => {
                hello(&v);
                None
            }
            _ => None,
        }
    }
}

/// Claude Code's first line says whether it reached whisp's tools.
fn hello(v: &Value) {
    if v["type"] != "system" || v["subtype"] != "init" {
        return;
    }
    let servers = v["mcp_servers"].as_array().map(Vec::as_slice).unwrap_or_default();
    match servers.iter().find(|s| s["name"] == mcp::SERVER_NAME).and_then(|s| s["status"].as_str()) {
        Some("connected") | Some("pending") => log::debug!("Claude Code {} is ready with whisp's tools", v["claude_code_version"].as_str().unwrap_or("")),
        other => log::warn!("Claude Code did not connect to whisp's tools ({}): it can talk but not act", other.unwrap_or("not listed")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tools::testing::bench;
    use crate::agent::tools::NoScreen;

    /// A stand-in for `claude`: answers by what the request says.
    const FAKE: &str = r#"
echo '{"type":"system","subtype":"init","mcp_servers":[{"name":"whisp","status":"connected"}]}'
while IFS= read -r line; do
  case "$line" in
    *control_request*)
      echo '{"type":"result","subtype":"error_during_execution","is_error":true,"result":""}' ;;
    *"say hi"*)
      echo '{"type":"stream_event","event":{"type":"message_start"}}'
      echo '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text"}}}'
      echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Starting it."}}}'
      echo '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}'
      echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Starting it."},{"type":"tool_use","name":"mcp__whisp__run"}]}}'
      echo '{"type":"stream_event","event":{"type":"message_start"}}'
      echo '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text"}}}'
      echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"It is "}}}'
      echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"running."}}}'
      echo '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}'
      echo '{"type":"assistant","message":{"content":[{"type":"text","text":"It is running."}]}}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"It is running."}' ;;
    *"whole"*)
      echo '{"type":"assistant","message":{"content":[{"type":"text","text":"All at once."}]}}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"All at once."}' ;;
    *"hang"*)
      echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Working"}}}' ;;
    *"who"*)
      echo '{"type":"assistant","error":"authentication_failed","is_api_error_message":true,"parent_tool_use_id":null,"message":{"model":"<synthetic>","content":[{"type":"text","text":"Failed to authenticate: OAuth session expired and could not be refreshed"}]}}'
      echo '{"type":"result","subtype":"success","is_error":true,"result":"Failed to authenticate: OAuth session expired and could not be refreshed"}' ;;
    *"die"*)
      echo 'something broke badly' >&2
      exit 3 ;;
  esac
done
"#;

    fn fake(name: &str) -> (ClaudeCode, crate::agent::tools::testing::Bench) {
        let b = bench(&format!("cc-{name}"), true, Arc::new(NoScreen));
        let script = b.dir.join("fake-claude.sh");
        std::fs::write(&script, FAKE).unwrap();
        let mut cc = ClaudeCode::new(PathBuf::from("/bin/sh"), "haiku", false, "be brief".into(), b.tools.clone(), &b.dir.join("agent"));
        cc.lead = vec![script.to_string_lossy().into_owned()];
        (cc, b)
    }

    fn ask(cc: &mut ClaudeCode, text: &str) -> (Result<String>, String) {
        let mut heard = String::new();
        let result = cc.turn(text, &mut |t| heard.push_str(t), &AtomicBool::new(false));
        (result, heard)
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn words_stream_out_and_are_not_repeated() {
        let (mut cc, _b) = fake("stream");
        let (said, heard) = ask(&mut cc, "say hi");
        assert_eq!(said.unwrap(), "Starting it. It is running.");
        assert_eq!(heard, "Starting it.\nIt is running.\n", "a line ends each piece, so it is spoken while tools run");
        // The same process answers the next request.
        let (said, heard) = ask(&mut cc, "the whole thing");
        assert_eq!(said.unwrap(), "All at once.");
        assert_eq!(heard, "All at once.\n");
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn an_interruption_stops_it_and_keeps_what_was_said() {
        let (mut cc, _b) = fake("stop");
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let fired = Arc::new(std::sync::Mutex::new(None::<Instant>));
        let f = fired.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            *f.lock().unwrap() = Some(Instant::now());
            c.store(true, Ordering::Relaxed);
        });
        let said = cc.turn("hang", &mut |_| {}, &cancel).unwrap();
        assert_eq!(said, "Working");
        // Counted from the interruption, not from starting the process (slow on a busy CI box).
        let since = fired.lock().unwrap().expect("interrupted").elapsed();
        assert!(since < Duration::from_secs(2), "it stopped when asked ({since:?})");
        let (said, _) = ask(&mut cc, "the whole thing");
        assert_eq!(said.unwrap(), "All at once.", "and goes on afterwards");
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn not_signed_in_is_told_apart() {
        let (mut cc, _b) = fake("auth");
        let (said, heard) = ask(&mut cc, "who am I");
        let e = said.unwrap_err();
        assert!(e.downcast_ref::<NotSignedIn>().is_some(), "{e:#}");
        assert!(e.to_string().contains("sign in"));
        assert_eq!(heard, "", "Claude Code's own error text is not read out as an answer");
    }

    #[test]
    fn sign_in_errors_are_recognised_by_their_words() {
        for text in [
            "Failed to authenticate: OAuth session expired and could not be refreshed",
            "Authentication error: not logged in. Run /login",
            "Invalid API key · Please run /login",
        ] {
            assert!(signed_out(text), "{text}");
        }
        assert!(!signed_out("The server did not start: port 3000 is in use"));
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn a_crash_is_reported_and_the_next_request_starts_again() {
        let (mut cc, _b) = fake("crash");
        let (said, _) = ask(&mut cc, "die");
        assert!(said.unwrap_err().to_string().contains("something broke badly"));
        let (said, _) = ask(&mut cc, "the whole thing");
        assert_eq!(said.unwrap(), "All at once.");
    }

    #[test]
    #[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
    fn its_settings_offer_only_the_bridge() {
        let (mut cc, b) = fake("settings");
        cc.prepare();
        let settings: Value = serde_json::from_str(&std::fs::read_to_string(b.dir.join("agent/mcp.json")).unwrap()).unwrap();
        let server = &settings["mcpServers"]["whisp"];
        assert_eq!(server["args"][0], "agent-mcp");
        assert_eq!(server["args"][2], b.dir.join("agent/agent.sock").to_string_lossy().as_ref());
        assert!(b.dir.join("agent/agent.sock").exists(), "whisp is listening for the bridge");
    }
}
