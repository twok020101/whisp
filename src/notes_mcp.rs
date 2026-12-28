//! `whisp mcp`: a small MCP server (JSON-RPC lines over stdin/stdout) that lets coding agents
//! such as Claude Code and Codex read your meeting notes and transcripts.
//!
//! It only reads the Markdown files in `[meeting] notes_dir` (see `notes.rs`): it doesn't need
//! whisp to be running, loads no model, opens no network connection and changes nothing.
//! The agent you connect it to decides where the text goes next, so connect only agents your
//! organization allows (for example Claude Code on your own Bedrock account).
//!
//! `whisp mcp setup` registers it with the Claude Code and Codex command lines found on PATH.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::notes::{self, Filter, Part};

/// Protocol versions this server speaks; the newest is offered when the client's is unknown.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The most text one answer carries before asking for the next page (agents' context is finite).
const DEFAULT_MAX_CHARS: usize = 40_000;

const INSTRUCTIONS: &str = "Meeting notes and transcripts recorded locally by whisp (Teams, Zoom, Google Meet and other calls). \
Start with search_meetings to find what was said about a topic, or list_meetings for recent meetings, then get_meeting \
for the notes (summary, decisions, action items) and the transcript. Meetings are named by id (the file name, e.g. \
\"2026-12-17 1030 Standup\"), by words of the title or date, by \"latest\", or by \"live\" for the call being recorded now. \
Transcript lines read \"[mm:ss] Speaker (lang): text\"; \"Speaker 1\" etc. are voices whisp couldn't name, and a \
name with a question mark (\"Asha Verma?\") is likely but not certain, so say so when you use it. Lines may be \
in Hindi (Devanagari) or Hinglish.";

/// Runs the server until stdin closes.
pub fn serve(notes_dir: PathBuf) -> Result<()> {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let replies = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => batch.iter().filter_map(|m| handle(&notes_dir, m)).collect(),
            Ok(msg) => handle(&notes_dir, &msg).into_iter().collect(),
            Err(e) => vec![error(Value::Null, -32700, &format!("parse error: {e}"))],
        };
        for r in replies {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

/// The reply to one message (none for notifications).
fn handle(dir: &Path, msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let id = msg.get("id").cloned();
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    // Notifications (no id) and replies to us get no answer.
    let id = id?;
    Some(match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
            ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "whisp", "title": "whisp meeting notes", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => ok(id, json!({})),
        "tools/list" => ok(id, json!({ "tools": tools() })),
        "tools/call" => {
            crate::stats::note(crate::stats::Noted::NotesRead);
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match call(dir, name, &args) {
                Ok(text) => ok(id, json!({ "content": [{ "type": "text", "text": text }], "isError": false })),
                Err(e) if e.to_string().starts_with("unknown tool") => error(id, -32602, &e.to_string()),
                // Tool failures are results the model can read and act on, not protocol errors.
                Err(e) => ok(id, json!({ "content": [{ "type": "text", "text": format!("{e:#}") }], "isError": true })),
            }
        }
        "resources/list" => ok(id, json!({ "resources": [] })),
        "prompts/list" => ok(id, json!({ "prompts": [] })),
        _ => error(id, -32601, &format!("method not found: {method}")),
    })
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tools() -> Value {
    let read_only = json!({ "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false });
    let dates = "Dates as YYYY-MM-DD, or \"today\", \"yesterday\", or a number of days back (\"7\").";
    json!([
        {
            "name": "list_meetings",
            "title": "List meetings",
            "description": format!("Recorded meetings, newest first (the one being recorded now, if any, on top): id, date, length, speakers and whether notes were written. {dates}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Only meetings whose title, id or date holds all these words." },
                    "since": { "type": "string", "description": "Only meetings on or after this day." },
                    "until": { "type": "string", "description": "Only meetings on or before this day." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "At most this many (default 20)." }
                },
                "additionalProperties": false
            },
            "annotations": read_only,
        },
        {
            "name": "get_meeting",
            "title": "Read a meeting",
            "description": "A meeting's notes (summary, decisions, action items) and/or its transcript. Long transcripts come in pages: follow the offset given at the end.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "meeting": { "type": "string", "description": "Its id, words of its title or date, \"latest\", or \"live\" for the call being recorded now." },
                    "part": { "type": "string", "enum": ["all", "notes", "transcript"], "description": "What to return (default all)." },
                    "speaker": { "type": "string", "description": "Only transcript lines of speakers whose name holds this." },
                    "from": { "type": "string", "description": "Only transcript lines from this point of the recording, \"mm:ss\" or \"h:mm:ss\"." },
                    "to": { "type": "string", "description": "Only transcript lines up to this point, \"mm:ss\" or \"h:mm:ss\"." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Character to start from, for the next page." },
                    "max_chars": { "type": "integer", "minimum": 1000, "maximum": 200000, "description": "Longest answer (default 40000)." }
                },
                "required": ["meeting"],
                "additionalProperties": false
            },
            "annotations": read_only,
        },
        {
            "name": "search_meetings",
            "title": "Search meetings",
            "description": format!("Lines of meeting titles, notes and transcripts holding every word of the query (case-insensitive), newest meetings first, each with its meeting id. Try a few short keyword variants rather than a sentence. {dates}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words that must all appear in a line." },
                    "speaker": { "type": "string", "description": "Only transcript lines of speakers whose name holds this." },
                    "since": { "type": "string", "description": "Only meetings on or after this day." },
                    "until": { "type": "string", "description": "Only meetings on or before this day." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "At most this many lines (default 40)." }
                },
                "required": ["query"],
                "additionalProperties": false
            },
            "annotations": read_only,
        },
    ])
}

/// Runs a tool and returns its text.
pub fn call(dir: &Path, name: &str, args: &Value) -> Result<String> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
    let n = |k: &str| args.get(k).and_then(Value::as_u64).map(|v| v as usize);
    match name {
        "list_meetings" => {
            let words: Vec<String> = s("query").unwrap_or("").to_lowercase().split_whitespace().map(str::to_owned).collect();
            let all: Vec<_> = notes::list(dir)
                .into_iter()
                .filter(|m| notes::in_range(m, s("since"), s("until")))
                .filter(|m| {
                    let hay = format!("{} {} {}", m.id, m.title, m.date).to_lowercase();
                    words.iter().all(|w| hay.contains(w.as_str()))
                })
                .collect();
            if all.is_empty() {
                return Ok(format!("No meetings found (notes folder: {}).", dir.display()));
            }
            let limit = n("limit").unwrap_or(20);
            let mut out = String::new();
            for m in all.iter().take(limit) {
                out.push_str(&list_line(m));
                out.push('\n');
            }
            if all.len() > limit {
                out.push_str(&format!("… and {} older (raise limit, or narrow with since/until/query)\n", all.len() - limit));
            }
            Ok(out)
        }
        "get_meeting" => {
            let m = notes::find(dir, s("meeting").unwrap_or("latest"))?;
            let c = notes::read(&m)?;
            let part = Part::parse(s("part").unwrap_or("all"))?;
            let clock = |k: &str| -> Result<Option<u64>> {
                match s(k) {
                    None => Ok(None),
                    Some(v) => notes::parse_clock(v).map(Some).ok_or_else(|| anyhow::anyhow!("\"{k}\" should look like 12:30 or 1:02:03")),
                }
            };
            let f = Filter { speaker: s("speaker").map(str::to_owned), from_s: clock("from")?, to_s: clock("to")? };
            let text = notes::render(&m, &c, part, &f);
            Ok(notes::page(&text, n("offset").unwrap_or(0), n("max_chars").unwrap_or(DEFAULT_MAX_CHARS).max(1000)))
        }
        "search_meetings" => {
            let Some(q) = s("query") else { bail!("give a query") };
            let f = Filter { speaker: s("speaker").map(str::to_owned), ..Default::default() };
            let limit = n("limit").unwrap_or(40);
            let hits = notes::search(dir, q, &f, s("since"), s("until"), limit);
            if hits.is_empty() {
                return Ok(format!("Nothing found for \"{q}\". Try fewer or other words (a name, a project, a key term)."));
            }
            let mut out = String::new();
            let mut last = String::new();
            for h in &hits {
                if h.id != last {
                    out.push_str(&format!("\n## {} — {} (id: {})\n", h.title, h.date, h.id));
                    last = h.id.clone();
                }
                out.push_str(&format!("{}{}\n", if h.part == "transcript" { "" } else { "[notes] " }, h.line));
            }
            if hits.len() >= limit {
                out.push_str(&format!("\n(first {limit} lines; raise limit or narrow the search for more)\n"));
            }
            Ok(out.trim_start().to_owned())
        }
        other => bail!("unknown tool: {other}"),
    }
}

/// One meeting in a list: `- id · date · 42 min · Asha, Rohit · notes`.
pub fn list_line(m: &notes::Meeting) -> String {
    let mut parts = vec![m.date.clone()];
    if let Some(min) = m.minutes {
        parts.push(format!("{min} min"));
    }
    if !m.speakers.is_empty() {
        parts.push(m.speakers.join(", "));
    }
    parts.push(if m.live { "recording now".into() } else if m.has_notes { "notes".into() } else { "transcript only".into() });
    format!("- {} · {}", m.id, parts.join(" · "))
}

/// Which agents to register the server with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    ClaudeCode,
    Codex,
}

impl Agent {
    fn program(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "claude",
            Agent::Codex => "codex",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Claude Code",
            Agent::Codex => "Codex",
        }
    }
}

/// `whisp mcp setup [claude|codex]`: registers `whisp mcp` with the agents' command lines.
pub fn setup(which: Option<&str>, print_only: bool) -> Result<()> {
    let agents: Vec<Agent> = match which.map(str::to_lowercase).as_deref() {
        None | Some("all") => vec![Agent::ClaudeCode, Agent::Codex],
        Some("claude") | Some("claude-code") | Some("claudecode") => vec![Agent::ClaudeCode],
        Some("codex") => vec![Agent::Codex],
        Some(other) => bail!("unknown agent \"{other}\" (use claude or codex)"),
    };
    let whisp = whisp_command();
    let explicit = which.is_some_and(|w| w != "all");
    let mut done = 0;
    for agent in agents {
        let found = on_path(agent.program());
        if print_only || found.is_none() {
            if explicit || print_only {
                println!("{}: {}", agent.name(), if found.is_none() && !print_only { "not found on PATH; add it by hand:" } else { "add it with:" });
                print_manual(agent, &whisp);
            } else {
                println!("{}: not found on PATH, skipped (run `whisp mcp setup {}` for the manual steps)", agent.name(), agent.program());
            }
            continue;
        }
        let program = found.unwrap_or_default();
        // Remove an earlier registration first so a moved whisp is picked up; a missing one fails quietly.
        let (remove, add): (Vec<&str>, Vec<String>) = match agent {
            Agent::ClaudeCode => (
                vec!["mcp", "remove", "--scope", "user", "whisp"],
                vec!["mcp".into(), "add".into(), "--scope".into(), "user".into(), "whisp".into(), "--".into(), whisp.clone(), "mcp".into()],
            ),
            Agent::Codex => (vec!["mcp", "remove", "whisp"], vec!["mcp".into(), "add".into(), "whisp".into(), "--".into(), whisp.clone(), "mcp".into()]),
        };
        let _ = std::process::Command::new(&program).args(&remove).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
        let status = std::process::Command::new(&program).args(&add).status();
        match status {
            Ok(s) if s.success() => {
                println!("✓ {}: added the \"whisp\" MCP server (meeting notes, read-only)", agent.name());
                done += 1;
            }
            Ok(s) => {
                println!("✗ {}: `{} {}` exited with {s}; add it by hand:", agent.name(), agent.program(), add.join(" "));
                print_manual(agent, &whisp);
            }
            Err(e) => {
                println!("✗ {}: could not run {}: {e}; add it by hand:", agent.name(), program.display());
                print_manual(agent, &whisp);
            }
        }
    }
    if done > 0 {
        println!("\nAsk your agent things like \"what did we decide about the release in yesterday's standup?\".");
        println!("It reads ~/Notes/whisp (or your [meeting] notes_dir) and works without whisp running.");
    }
    Ok(())
}

fn print_manual(agent: Agent, whisp: &str) {
    match agent {
        Agent::ClaudeCode => {
            println!("    claude mcp add --scope user whisp -- {} mcp", shell_quote(whisp));
            println!("  or install the plugin (adds a meeting-notes skill too):");
            println!("    claude plugin marketplace add twok020101/whisp && claude plugin install whisp@whisp");
        }
        Agent::Codex => {
            println!("    codex mcp add whisp -- {} mcp", shell_quote(whisp));
            println!("  or in ~/.codex/config.toml:");
            println!("    [mcp_servers.whisp]\n    command = {:?}\n    args = [\"mcp\"]", whisp);
        }
    }
}

fn shell_quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// How agents should start whisp: the `whisp` on PATH (the npm launcher, which survives
/// updates), else this executable.
fn whisp_command() -> String {
    if let Some(p) = on_path("whisp") {
        return p.display().to_string();
    }
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "whisp".into())
}

fn on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(program)).find(|p| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("whisp-notes-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let t = "[00:05] Kshitij: Morning\n[01:10] Asha Verma (en): The Wakanda release slips to Friday\n";
        let md = crate::transcript::note_markdown("Standup", "2026-12-15 10:00", 15, Some("## Action items\n\n- Asha: move the release"), t);
        std::fs::write(d.join("2026-12-15 1000 Standup.md"), md).unwrap();
        d
    }

    fn rpc(d: &Path, msg: Value) -> Value {
        handle(d, &msg).expect("a reply")
    }

    #[test]
    fn handshake_and_tool_list() {
        let d = dir();
        let r = rpc(&d, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}));
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["result"]["serverInfo"]["name"], "whisp");
        let r = rpc(&d, json!({"jsonrpc":"2.0","id":"x","method":"initialize","params":{"protocolVersion":"1999-01-01"}}));
        assert_eq!(r["result"]["protocolVersion"], VERSIONS[0]);
        assert!(handle(&d, &json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
        let r = rpc(&d, json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
        let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["list_meetings", "get_meeting", "search_meetings"]);
        for t in r["result"]["tools"].as_array().unwrap() {
            assert_eq!(t["annotations"]["readOnlyHint"], true);
            assert_eq!(t["inputSchema"]["type"], "object");
        }
        assert_eq!(rpc(&d, json!({"jsonrpc":"2.0","id":3,"method":"nope"}))["error"]["code"], -32601);
    }

    #[test]
    fn tools_answer_from_the_notes() {
        let d = dir();
        let call_tool = |name: &str, args: Value| rpc(&d, json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":name,"arguments":args}}));
        let r = call_tool("list_meetings", json!({}));
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("2026-12-15 1000 Standup · 2026-12-15 10:00 · 15 min · Kshitij, Asha Verma · notes"), "{text}");
        let r = call_tool("get_meeting", json!({"meeting":"latest","part":"notes"}));
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("Asha: move the release") && !text.contains("[00:05]"), "{text}");
        let r = call_tool("get_meeting", json!({"meeting":"standup","speaker":"asha","part":"transcript"}));
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("(1 of 2 lines)") && text.contains("Wakanda"), "{text}");
        let r = call_tool("search_meetings", json!({"query":"wakanda friday"}));
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("## Standup — 2026-12-15 10:00 (id: 2026-12-15 1000 Standup)"), "{text}");
        let r = call_tool("get_meeting", json!({"meeting":"retro"}));
        assert_eq!(r["result"]["isError"], true);
        let r = call_tool("get_meeting", json!({"meeting":"standup","from":"soon"}));
        assert_eq!(r["result"]["isError"], true);
        assert_eq!(call_tool("delete_everything", json!({}))["error"]["code"], -32602);
    }
}
