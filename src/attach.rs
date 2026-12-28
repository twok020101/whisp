//! The terminal's whisp, when Whisp.app is installed: it hands everything that needs a macOS
//! permission (the keyboard, the microphone, call audio, pasting, the agent) to the app's
//! engine over its socket, so one set of permissions, given to Whisp.app, serves both. macOS
//! credits a permission to the app that started a process, and whisp run from Warp would
//! otherwise need Warp allowed for each one again.
//!
//! `WHISP_STANDALONE=1` keeps the old way (everything in the terminal's own process).

use crate::config;
use crate::serve::socket_path;
use crate::shortcut::{Action, Shortcut, Shortcuts};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// A connection to Whisp.app's engine.
pub struct Remote {
    conn: Mutex<Option<Conn>>,
    next: AtomicU64,
    agent_on: AtomicBool,
}

struct Conn {
    out: UnixStream,
    lines: BufReader<UnixStream>,
}

/// The engine turned this whisp away: it isn't signed as the app is.
#[derive(Debug)]
struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "Whisp.app takes orders only from the whisp it was released with. Update both (`whisp update`), or \
             run this one by itself with WHISP_STANDALONE=1",
        )
    }
}

impl std::error::Error for Refused {}

impl Conn {
    fn open(timeout: Duration) -> Result<Self> {
        let out = UnixStream::connect(socket_path())?;
        out.set_read_timeout(Some(timeout))?;
        let mut lines = BufReader::new(out.try_clone()?);
        // It greets whoever may give it orders (src/peer.rs).
        let mut greeting = String::new();
        lines.read_line(&mut greeting)?;
        if serde_json::from_str::<Value>(&greeting).is_ok_and(|v| v["event"] == "refused") {
            return Err(Refused.into());
        }
        Ok(Conn { out, lines })
    }

    /// Sends one request and reads until its reply, passing over the events in between.
    fn call(&mut self, id: u64, cmd: &str, args: &Value) -> Result<Value> {
        let mut req = args.as_object().cloned().unwrap_or_default();
        req.insert("id".into(), json!(id));
        req.insert("cmd".into(), json!(cmd));
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');
        self.out.write_all(line.as_bytes())?;
        let mut buf = String::new();
        loop {
            buf.clear();
            if self.lines.read_line(&mut buf)? == 0 {
                bail!("Whisp.app closed the connection");
            }
            let Ok(v) = serde_json::from_str::<Value>(&buf) else { continue };
            if v.get("event").and_then(Value::as_str) != Some("reply") || v.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if v.get("ok").and_then(Value::as_bool) == Some(true) {
                return Ok(v.get("data").cloned().unwrap_or(Value::Null));
            }
            bail!("{}", v.get("error").and_then(Value::as_str).unwrap_or("Whisp.app refused"));
        }
    }
}

/// Whether this whisp should hand its work to Whisp.app.
pub fn wanted() -> bool {
    cfg!(target_os = "macos")
        && std::env::var_os("WHISP_APP").is_none()
        && std::env::var_os("WHISP_STANDALONE").is_none_or(|v| v.is_empty() || v == "0")
        && crate::app::installed().is_some()
}

/// Connects to Whisp.app's engine, opening the app (in the background) if it isn't running.
pub fn connect() -> Result<Arc<Remote>> {
    let app = crate::app::installed().ok_or_else(|| anyhow!("Whisp.app is not installed"))?;
    let refused = |e: &anyhow::Error| e.is::<Refused>();
    if let Err(e) = Conn::open(Duration::from_secs(5)) {
        if refused(&e) {
            return Err(e);
        }
        std::process::Command::new("open")
            .arg("-g")
            .arg(&app)
            .status()
            .with_context(|| format!("opening {}", app.display()))?;
        let start = Instant::now();
        while let Err(e) = Conn::open(Duration::from_secs(5)) {
            if refused(&e) {
                return Err(e);
            }
            if start.elapsed() > Duration::from_secs(20) {
                bail!("Whisp.app did not answer. Open it once from Applications, or run with WHISP_STANDALONE=1");
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    Ok(Arc::new(Remote { conn: Mutex::new(None), next: AtomicU64::new(1), agent_on: AtomicBool::new(false) }))
}

impl Remote {
    pub fn request(&self, cmd: &str, args: Value) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut g = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            *g = Some(Conn::open(Duration::from_secs(10))?);
        }
        let r = g.as_mut().expect("just opened").call(id, cmd, &args);
        if r.is_err() {
            // A broken connection is opened again on the next request (the app may have restarted it).
            *g = None;
        }
        r
    }

    pub fn agent_on(&self) -> bool {
        self.agent_on.load(Ordering::Relaxed)
    }

    /// Waits on its own connection for the next shortcut pressed (None: Escape or nothing).
    pub fn capture(&self) -> Result<Option<Shortcut>> {
        let mut c = Conn::open(Duration::from_secs(70))?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let v = c.call(id, "capture", &json!({}))?;
        v.as_str().map(Shortcut::parse).transpose()
    }

    /// Tells the engine about a shortcut set here.
    pub fn set_shortcut(&self, action: Action, shortcut: Option<Shortcut>) -> Result<()> {
        self.request("shortcut", json!({"action": action.section(), "value": shortcut.map(|s| s.to_string())}))?;
        Ok(())
    }

    /// Keeps this process's status (what the terminal UI draws) in step with the app's engine,
    /// and passes config changes made here on to it.
    pub fn mirror(self: &Arc<Self>, shortcuts: Arc<Shortcuts>, quit: Arc<AtomicBool>) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("whisp-mirror".into()).spawn(move || {
            let modified = || std::fs::metadata(config::config_path()).and_then(|m| m.modified()).ok();
            let mut seen: Option<SystemTime> = modified();
            while !quit.load(Ordering::Relaxed) {
                if let Ok(v) = me.request("snapshot", json!({})) {
                    if let Some(s) = v.get("status").cloned().and_then(crate::status::from_wire) {
                        crate::status::replace(s);
                    }
                    me.agent_on.store(v.get("agent_on").and_then(Value::as_bool).unwrap_or(false), Ordering::Relaxed);
                    shortcuts.set_keyboard_blocked(v.get("keyboard_blocked").and_then(Value::as_bool).unwrap_or(false));
                }
                let now = modified();
                if now != seen {
                    seen = now;
                    if let Err(e) = me.request("reload_config", json!({})) {
                        log::warn!("Whisp.app did not take the new settings: {e:#}");
                    }
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }
}
