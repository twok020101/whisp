//! How Claude Code reaches whisp's tools.
//!
//! Claude Code starts `whisp agent-mcp --socket <path>` as an MCP server and talks to it in
//! JSON-RPC lines. That small process (the *bridge*) answers the handshake itself and passes
//! tool requests over a socket to the whisp that is running, where the same toolbox and the
//! same safety rules answer them as for the Bedrock brain. Claude Code's own shell and file
//! tools are off, so nothing it does goes around those rules.
//!
//! The socket is in whisp's data folder and only this user can open it. Only a bridge that this
//! whisp started, through its Claude Code, gets an answer.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use super::tools::Toolbox;

/// The name Claude Code knows the server by: tools arrive as `mcp__whisp__<tool>`.
pub const SERVER_NAME: &str = "whisp";

/// The listening end, inside the running whisp. Dropping it closes the socket.
pub struct Server {
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Server {
    #[cfg(test)]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the thread waiting for a connection so it can end.
        let _ = UnixStream::connect(&self.path);
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Starts answering tool requests on a socket at `path`.
pub fn serve(tools: Arc<Toolbox>, path: &Path) -> Result<Server> {
    // The system's limit on socket paths is about 104 bytes.
    if path.as_os_str().len() > 100 {
        bail!("the path for the agent's socket is too long: {}", path.display());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).with_context(|| format!("opening {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    let stop = Arc::new(AtomicBool::new(false));
    // One tool at a time: two plans acting on the screen at once would trip over each other.
    let serial = Arc::new(Mutex::new(()));
    {
        let stop = stop.clone();
        std::thread::Builder::new().name("whisp-agent-mcp".into()).spawn(move || {
            for conn in listener.incoming() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                if !crate::peer::started_by_us(&conn) {
                    log::warn!("another program tried to use the agent's tools and was turned away");
                    continue;
                }
                let (tools, serial) = (tools.clone(), serial.clone());
                std::thread::spawn(move || {
                    if let Err(e) = answer(conn, &tools, &serial) {
                        log::debug!("agent socket: {e:#}");
                    }
                });
            }
        })?;
    }
    Ok(Server { path: path.to_owned(), stop })
}

/// One request per connection: a line in, a line out.
fn answer(conn: UnixStream, tools: &Toolbox, serial: &Mutex<()>) -> Result<()> {
    let mut line = String::new();
    BufReader::new(&conn).read_line(&mut line)?;
    if line.trim().is_empty() {
        return Ok(());
    }
    let request: Value = serde_json::from_str(&line)?;
    let method = request["method"].as_str().unwrap_or_default();
    let reply = match result_for(tools, serial, method, &request["params"]) {
        Ok(result) => json!({ "result": result }),
        Err(e) => json!({ "error": e }),
    };
    let mut conn = conn;
    writeln!(conn, "{reply}")?;
    Ok(())
}

/// The MCP result for a tool request.
fn result_for(tools: &Toolbox, serial: &Mutex<()>, method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "tools/list" => {
            let list: Vec<Value> = tools
                .specs()
                .into_iter()
                .map(|s| json!({ "name": s.name, "description": s.description, "inputSchema": s.schema }))
                .collect();
            Ok(json!({ "tools": list }))
        }
        "tools/call" => {
            let name = params["name"].as_str().ok_or("the tool call has no name")?;
            let empty = json!({});
            let input = if params["arguments"].is_object() { &params["arguments"] } else { &empty };
            let _one = serial.lock().unwrap_or_else(|e| e.into_inner());
            let started = std::time::Instant::now();
            let out = tools.call(name, input);
            log::info!("agent tool {name}: {} in {} ms", if out.error { "failed" } else { "ok" }, started.elapsed().as_millis());
            log::debug!("agent tool {name} {} -> {}", crate::logfile::private(&input), crate::logfile::private(&out.text));
            let mut content = Vec::new();
            if !out.text.is_empty() || out.image.is_none() {
                content.push(json!({ "type": "text", "text": if out.text.is_empty() { "done" } else { out.text.as_str() } }));
            }
            if let Some(jpeg) = &out.image {
                content.push(json!({ "type": "image", "data": base64(jpeg), "mimeType": "image/jpeg" }));
            }
            Ok(json!({ "content": content, "isError": out.error }))
        }
        other => Err(format!("whisp does not answer {other}")),
    }
}

/// What the bridge does with a line from Claude Code.
#[derive(Debug, PartialEq)]
enum Handled {
    /// Answer with this, without asking whisp.
    Reply(Value),
    /// Nothing to send (a notification).
    Silent,
    /// A tool request: pass it to whisp.
    Forward,
}

fn handle(request: &Value) -> Handled {
    let id = &request["id"];
    let method = request["method"].as_str().unwrap_or_default();
    // No id: a notification, which is never answered. No method: an answer to something the
    // bridge never asked.
    if id.is_null() || method.is_empty() {
        return Handled::Silent;
    }
    match method {
        "initialize" => {
            let version = request["params"]["protocolVersion"].as_str().unwrap_or("2024-11-05");
            Handled::Reply(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
                },
            }))
        }
        "ping" => Handled::Reply(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        "tools/list" | "tools/call" => Handled::Forward,
        other => Handled::Reply(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("whisp does not answer {other}") },
        })),
    }
}

/// Asks the running whisp and wraps its answer as a JSON-RPC reply.
fn forward(socket: &Path, request: &Value) -> Value {
    let id = &request["id"];
    let asked = (|| -> Result<Value> {
        let mut conn = UnixStream::connect(socket).context("whisp is not running")?;
        writeln!(conn, "{}", json!({ "method": request["method"], "params": request["params"] }))?;
        let mut line = String::new();
        BufReader::new(&conn).read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    })();
    match asked {
        Ok(reply) if !reply["result"].is_null() => json!({ "jsonrpc": "2.0", "id": id, "result": reply["result"] }),
        Ok(reply) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32000, "message": reply["error"].as_str().unwrap_or("whisp gave no answer") },
        }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": format!("{e:#}") } }),
    }
}

/// The bridge process (`whisp agent-mcp`): runs until Claude Code closes its input.
pub fn bridge(socket: &Path) -> Result<()> {
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let write = |out: &Mutex<std::io::Stdout>, reply: &Value| {
        let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
    };
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let Ok(request) = serde_json::from_str::<Value>(&line) else { continue };
        match handle(&request) {
            Handled::Reply(reply) => write(&out, &reply),
            Handled::Silent => {}
            Handled::Forward => {
                // A tool can take a while (a question to the user): keep answering pings.
                let (out, socket) = (out.clone(), socket.to_owned());
                std::thread::spawn(move || write(&out, &forward(&socket, &request)));
            }
        }
    }
    Ok(())
}

/// The settings file that tells Claude Code about the bridge, and nothing else.
pub fn write_config(file: &Path, socket: &Path) -> Result<()> {
    let exe = std::env::current_exe().context("finding whisp's own program file")?;
    let config = json!({
        "mcpServers": {
            SERVER_NAME: {
                "command": exe,
                "args": ["agent-mcp", "--socket", socket],
            }
        }
    });
    std::fs::write(file, serde_json::to_string_pretty(&config)?)?;
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { ALPHABET[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tools::testing::bench;
    use crate::agent::tools::NoScreen;

    #[test]
    fn the_handshake_is_answered_without_whisp() {
        let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } });
        let Handled::Reply(reply) = handle(&hello) else { panic!("no reply") };
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
        assert!(reply["result"]["capabilities"]["tools"].is_object());
        assert_eq!(handle(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })), Handled::Silent);
        assert_eq!(handle(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })), Handled::Forward);
        let Handled::Reply(unknown) = handle(&json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" })) else { panic!() };
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[test]
    fn tools_are_listed_and_called_over_the_socket() {
        let b = bench("mcp", true, Arc::new(NoScreen));
        let socket = b.dir.join("agent.sock");
        let server = serve(b.tools.clone(), &socket).unwrap();
        let mode = std::fs::metadata(server.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "only this user may open the socket");

        let listed = forward(&socket, &json!({ "id": 7, "method": "tools/list" }));
        let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&"run") && names.contains(&"ui"), "{names:?}");
        assert!(listed["result"]["tools"][0]["inputSchema"].is_object());

        let call = json!({ "id": 8, "method": "tools/call", "params": { "name": "mcp__whisp__run", "arguments": { "command": "echo over the bridge" } } });
        let done = forward(&socket, &call);
        assert_eq!(done["id"], 8);
        assert_eq!(done["result"]["isError"], false);
        assert!(done["result"]["content"][0]["text"].as_str().unwrap().contains("over the bridge"));

        // The safety rules are the same on this road.
        let refused = forward(&socket, &json!({ "id": 9, "method": "tools/call", "params": { "name": "run", "arguments": { "command": "sudo rm -rf /" } } }));
        assert_eq!(refused["result"]["isError"], true);

        drop(server);
        assert!(!socket.exists());
        let gone = forward(&socket, &json!({ "id": 10, "method": "tools/list" }));
        assert!(gone["error"]["message"].as_str().unwrap().contains("not running"));
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }
}
