//! `whisp run --serve`: the engine behind Whisp.app, the native Mac app.
//!
//! The app starts this process from its own bundle and talks to it over a Unix socket in whisp's
//! data folder (`engine.sock`, readable by you only), one JSON object per line each way:
//!
//! - The engine sends events: `hello` once, `status` when the state changes (dictating, the call
//!   being recorded, the agent switch, the last dictations, updates, new log lines), `overlay`
//!   for every change of what the pill, captions and agent panel show (the same states the old
//!   `whisp overlay` child drew), `progress` while models download, and `reply` for requests.
//! - The app sends requests `{"id": 1, "cmd": "...", ...}` and gets `{"event": "reply", "id": 1,
//!   "ok": true, "data": ...}` or `"ok": false, "error": "..."` back.
//!
//! The app draws everything; the engine keeps doing the work, unchanged. Nothing is polled while
//! no app is connected, and the state is only compared four times a second while one is.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::config::{self, Config};
use crate::platform::KeyEvent;
use crate::{agent, meeting, notes, overlay, permissions, stats, status, tasks};

pub fn socket_path() -> PathBuf {
    config::data_dir().join("engine.sock")
}

/// The pieces of a running engine that requests reach.
pub struct Engine {
    pub keys: Sender<KeyEvent>,
    pub manual: Arc<meeting::Manual>,
    pub agent: Arc<agent::Switch>,
    pub shortcuts: Arc<crate::shortcut::Shortcuts>,
    /// The text model behind cleanup and notes, so a model picked in the app applies at once.
    pub llm: Arc<dyn crate::llm::Provider>,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();
static SERVING: AtomicBool = AtomicBool::new(false);
static CLIENTS: Mutex<Vec<Arc<Client>>> = Mutex::new(Vec::new());
/// Log lines pushed so far (the status log is a ring, so new lines are counted here).
static LOG_SEQ: AtomicU64 = AtomicU64::new(0);

struct Client {
    out: Mutex<UnixStream>,
    alive: AtomicBool,
}

impl Client {
    fn send(&self, v: &Value) {
        let Ok(mut line) = serde_json::to_string(v) else { return };
        line.push('\n');
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        if out.write_all(line.as_bytes()).is_err() {
            self.alive.store(false, Ordering::Relaxed);
        }
    }
}

/// True while an app may be listening: the overlay states go to it instead of `whisp overlay`.
pub fn serving() -> bool {
    SERVING.load(Ordering::Relaxed)
}

fn broadcast(v: &Value) {
    let clients: Vec<_> = {
        let mut g = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|c| c.alive.load(Ordering::Relaxed));
        g.clone()
    };
    for c in clients {
        c.send(v);
    }
}

fn has_clients() -> bool {
    let mut g = CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|c| c.alive.load(Ordering::Relaxed));
    !g.is_empty()
}

/// The saved meetings changed: one started, ended or got its notes.
pub fn meetings_changed() {
    broadcast(&json!({"event": "meetings"}));
}

/// What the pill, captions and agent panel should show now.
pub fn overlay(state: &overlay::State) {
    broadcast(&state_event("overlay", state));
}

/// The captions' own window, while the pill shows something else.
pub fn captions(state: &overlay::State) {
    broadcast(&state_event("captions", state));
}

fn state_event(name: &str, state: &overlay::State) -> Value {
    let mut v = serde_json::to_value(state).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut v {
        m.insert("event".into(), json!(name));
    }
    v
}

/// Log lines go to the app. Warnings also go to stderr, which the app keeps in a file beside what
/// a crash leaves there; the day's log has the rest.
pub struct Logger {
    pub level: log::LevelFilter,
}

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= self.level && m.target().starts_with("whisp")
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            let t = chrono::Local::now().format("%H:%M:%S");
            let lvl = match r.level() {
                log::Level::Error => "ERR ",
                log::Level::Warn => "WARN ",
                _ => "",
            };
            if r.level() <= log::Level::Warn {
                crate::logfile::with_words(crate::logfile::keeps_words(), || eprintln!("{t} {lvl}{}", r.args()));
            }
            status::push_log(format!("{t} {lvl}{}", r.args()));
            LOG_SEQ.fetch_add(1, Ordering::Relaxed);
        }
    }
    fn flush(&self) {}
}

/// Binds the socket and starts answering. `start` brings the engine up (now, or once the
/// speech models are downloaded during setup).
pub fn listen(start: impl Fn() -> Result<Engine> + Send + Sync + 'static) -> Result<()> {
    let path = socket_path();
    std::fs::create_dir_all(config::data_dir())?;
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("listening on {}", path.display()))?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    SERVING.store(true, Ordering::Relaxed);
    crate::voice::on_progress(|step| {
        broadcast(&match step {
            crate::voice::Progress::Line(line) => json!({"event": "voice_progress", "line": line}),
            crate::voice::Progress::Finished => json!({"event": "voice_progress", "finished": true}),
            crate::voice::Progress::Failed(e) => json!({"event": "voice_progress", "error": e}),
        })
    });
    crate::signer::remember_ours();
    let start: Arc<dyn Fn() -> Result<Engine> + Send + Sync> = Arc::new(start);
    if config::live().is_some_and(|c| c.models.whisper_path().exists()) {
        bring_up(&start);
    }
    std::thread::Builder::new().name("whisp-serve-status".into()).spawn(push_status)?;
    std::thread::Builder::new().name("whisp-serve".into()).spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let Ok(out) = stream.try_clone() else { continue };
            let client = Arc::new(Client { out: Mutex::new(out), alive: AtomicBool::new(true) });
            if !crate::peer::may_command(&stream) {
                log::warn!("another program tried to give whisp orders and was turned away");
                client.send(&json!({"event": "refused"}));
                continue;
            }
            client.send(&json!({
                "event": "hello",
                "version": env!("CARGO_PKG_VERSION"),
                "pid": std::process::id(),
                "ready": ENGINE.get().is_some(),
            }));
            client.send(&status_event(&status::snapshot(), 0));
            // An app started again in the middle of something shows it too.
            client.send(&state_event("overlay", &overlay::now()));
            CLIENTS.lock().unwrap_or_else(|e| e.into_inner()).push(client.clone());
            let start = start.clone();
            let _ = std::thread::Builder::new().name("whisp-serve-client".into()).spawn(move || serve_client(stream, client, start));
        }
    })?;
    Ok(())
}

fn bring_up(start: &Arc<dyn Fn() -> Result<Engine> + Send + Sync>) {
    if ENGINE.get().is_some() {
        return;
    }
    match start() {
        Ok(e) => {
            let _ = ENGINE.set(e);
            broadcast(&json!({"event": "ready"}));
            // The natural voice comes down by itself once the speech models are there.
            if crate::voice::wanted(&cfg().agent) {
                crate::voice::fetch_in_background();
            }
        }
        Err(e) => log::error!("whisp could not start: {e:#}"),
    }
}

fn serve_client(stream: UnixStream, client: Arc<Client>, start: Arc<dyn Fn() -> Result<Engine> + Send + Sync>) {
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                client.send(&json!({"event": "reply", "id": null, "ok": false, "error": format!("not JSON: {e}")}));
                continue;
            }
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        // The model takes seconds over a question; the window's other requests don't wait for it.
        if req["cmd"] == "ask_meetings" {
            let client = client.clone();
            let work = move || client.send(&reply(&id, ask_meetings(&req)));
            if let Err(e) = std::thread::Builder::new().name("whisp-serve-ask".into()).spawn(work) {
                log::warn!("could not start on a question: {e}");
            }
            continue;
        }
        client.send(&reply(&id, handle(&req, &client, &start)));
    }
    client.alive.store(false, Ordering::Relaxed);
}

fn reply(id: &Value, result: Result<Value>) -> Value {
    match result {
        Ok(data) => json!({"event": "reply", "id": id, "ok": true, "data": data}),
        Err(e) => json!({"event": "reply", "id": id, "ok": false, "error": format!("{e:#}")}),
    }
}

/// A question about the saved meetings, with the ones asked before it.
fn ask_meetings(req: &Value) -> Result<Value> {
    let question = str_arg(req, "question")?.trim();
    if question.is_empty() {
        bail!("ask something about your meetings");
    }
    let earlier = match req.get("earlier") {
        Some(v) => serde_json::from_value(v.clone()).context("the earlier questions")?,
        None => Vec::new(),
    };
    let c = cfg();
    let answer = crate::ask::ask(&c.meeting.notes_dir, &*engine()?.llm, &c.meeting.my_name, question, &earlier)?;
    Ok(serde_json::to_value(answer)?)
}

/// Starts the agent again with the live settings, if it is on.
fn restart_agent() -> Result<()> {
    let Some(e) = ENGINE.get() else { return Ok(()) };
    if e.agent.on() {
        e.agent.stop();
        if let Some(problem) = e.agent.start(cfg())? {
            log::warn!("{problem}");
        }
    }
    Ok(())
}

fn engine() -> Result<&'static Engine> {
    ENGINE.get().ok_or_else(|| anyhow!("whisp is still setting up"))
}

fn str_arg<'a>(req: &'a Value, key: &str) -> Result<&'a str> {
    req.get(key).and_then(Value::as_str).ok_or_else(|| anyhow!("\"{key}\" missing"))
}

fn cfg() -> Arc<Config> {
    config::live().unwrap_or_else(|| Arc::new(Config::default()))
}

fn handle(req: &Value, client: &Arc<Client>, start: &Arc<dyn Fn() -> Result<Engine> + Send + Sync>) -> Result<Value> {
    let cmd = str_arg(req, "cmd")?;
    Ok(match cmd {
        "status" => status_event(&status::snapshot(), 0),
        "stats" => stats_summary(&stats::load()),
        "history" => {
            let s = status::snapshot();
            Value::Array(s.history.iter().map(|d| json!({"text": d.text, "raw": d.raw, "at": d.at, "speech_ms": d.speech_ms, "total_ms": d.total_ms})).collect())
        }
        "dictate" => {
            // A tap: starts hands-free dictation, or ends the one in progress.
            let e = engine()?;
            e.keys.send(KeyEvent::Down).map_err(|_| anyhow!("dictation is not running"))?;
            e.keys.send(KeyEvent::Up).map_err(|_| anyhow!("dictation is not running"))?;
            json!(true)
        }
        "meeting" => {
            let e = engine()?;
            let toggled = if req.get("room").and_then(Value::as_bool) == Some(true) {
                e.manual.room()?
            } else {
                e.manual.toggle(|r| {
                    if let Err(e) = r {
                        log::error!("meeting not saved: {e:#}");
                    }
                })?
            };
            match toggled {
                meeting::Toggled::Started(t) => json!({"recording": t}),
                meeting::Toggled::Stopping => json!({"stopping": true}),
                meeting::Toggled::Widened => json!({"widened": true}),
            }
        }
        "agent" => {
            let on = req.get("on").and_then(Value::as_bool).ok_or_else(|| anyhow!("\"on\" missing"))?;
            crate::managed::may_change("agent", "enabled")?;
            let e = engine()?;
            let problem = if on {
                let c = config::update_live(&cfg(), |c| c.agent.enabled = true);
                e.agent.start(c)?
            } else {
                e.agent.stop();
                config::update_live(&cfg(), |c| c.agent.enabled = false);
                None
            };
            config::save_setting_item(None, "agent", "enabled", toml_edit::value(on))?;
            json!({"on": e.agent.on(), "problem": problem})
        }
        // The terminal's whisp, drawing this engine's state (see attach.rs).
        "snapshot" => {
            let e = ENGINE.get();
            json!({
                "status": status::to_wire(&status::snapshot()),
                "agent_on": e.is_some_and(|e| e.agent.on()),
                "keyboard_blocked": e.is_some_and(|e| e.shortcuts.keyboard_blocked()),
            })
        }
        "shortcut" => {
            let section = str_arg(req, "action")?;
            let action = crate::shortcut::Action::ALL
                .into_iter()
                .find(|a| a.section() == section)
                .ok_or_else(|| anyhow!("no shortcut called {section:?}"))?;
            let shortcut = req.get("value").and_then(Value::as_str).filter(|s| !s.is_empty()).map(crate::shortcut::Shortcut::parse).transpose()?;
            engine()?.shortcuts.set(action, shortcut)?;
            json!(true)
        }
        "capture" => {
            // The next shortcut pressed, for the terminal's settings; this connection waits.
            let e = engine()?;
            if e.shortcuts.keyboard_blocked() {
                return Err(anyhow!(crate::shortcut::keyboard_blocked_help()));
            }
            let (tx, rx) = std::sync::mpsc::channel();
            e.shortcuts.start_capture(move |pressed| {
                let _ = tx.send(pressed);
            });
            match rx.recv_timeout(std::time::Duration::from_secs(60)) {
                Ok(pressed) => json!(pressed.map(|s| s.to_string())),
                Err(_) => {
                    e.shortcuts.cancel_capture();
                    Value::Null
                }
            }
        }
        "capture_cancel" => {
            if let Some(e) = ENGINE.get() {
                e.shortcuts.cancel_capture();
            }
            json!(true)
        }
        "reload_config" => {
            let fresh = Config::load(None).context("reading the config file")?;
            config::set_live(Arc::new(fresh));
            json!(true)
        }
        // The models the agent can think with: the organization's Bedrock models, and Claude
        // Code's when it is installed (the same list as the terminal's Models screen).
        "llm_models" => {
            let c = cfg();
            let llm = crate::llm::from_config(&c.llm, crate::runtime())?;
            Value::Array(
                llm.list_models()?
                    .into_iter()
                    .map(|m| {
                        // USD per million tokens, as the cost estimates count it (ccusage's method).
                        let id = if m.kind == "local" { format!("{}{}", crate::stats::LOCAL, m.id) } else { m.id.clone() };
                        let price = crate::stats::price_for(&id, &c.prices).map(|(p, _)| [p.input, p.output]);
                        json!({"id": m.id, "name": m.name, "provider": m.provider, "kind": m.kind, "price": price})
                    })
                    .collect(),
            )
        }
        "agent_model" => {
            // A Claude Code model switches the brain to Claude Code; any other goes through Bedrock.
            let id = str_arg(req, "model")?.to_owned();
            let kind = req.get("kind").and_then(Value::as_str).unwrap_or_default();
            if !crate::llm::agent_can_use(kind) {
                bail!("the agent works with Bedrock or Claude Code; this model can tidy dictation and write notes");
            }
            let claude = kind == "claude-code";
            let (key, brain) = if claude { ("claude_code_model", "claude-code") } else { ("model", "bedrock") };
            config::save_setting(None, "agent", key, &id)?;
            config::save_setting(None, "agent", "brain", brain)?;
            config::update_live(&cfg(), |c| {
                if claude {
                    c.agent.claude_code_model = id.clone();
                } else {
                    c.agent.model = id.clone();
                }
                c.agent.brain = brain.to_owned();
            });
            restart_agent()?;
            json!({"brain": brain, "id": id})
        }
        // The model that tidies dictation or writes the notes: saved, and used from the next
        // dictation on, without starting the engine again.
        "text_model" => {
            let key = str_arg(req, "key")?;
            let id = str_arg(req, "model")?.trim().to_owned();
            let role = match key {
                "cleanup_model" => crate::llm::Role::Cleanup,
                "notes_model" => crate::llm::Role::Notes,
                other => bail!("unknown text model \"{other}\""),
            };
            if id.is_empty() {
                bail!("no model given");
            }
            config::save_llm_setting(None, key, &id)?;
            config::update_live(&cfg(), |c| {
                if role == crate::llm::Role::Cleanup {
                    c.llm.cleanup_model = id.clone();
                } else {
                    c.llm.notes_model = id.clone();
                }
            });
            if let Some(e) = ENGINE.get() {
                e.llm.set_model(role, &id);
            }
            json!({"key": key, "id": id})
        }
        // After a setting the agent reads when it starts (thinking, the voice).
        "agent_restart" => {
            let fresh = Config::load(None).context("reading the config file")?;
            config::set_live(Arc::new(fresh));
            restart_agent()?;
            json!(true)
        }
        "voice" => json!({
            "supported": crate::voice::supported(),
            "ready": crate::voice::ready(),
            "downloading": crate::voice::downloading(),
        }),
        "voice_download" => {
            crate::voice::fetch_in_background();
            json!(true)
        }
        "logs_bundle" => json!(crate::logfile::bundle()?.display().to_string()),
        "agent_listen" => json!(engine()?.agent.listen()),
        "agent_stop" => {
            engine()?.agent.escape();
            json!(true)
        }
        // The pill's buttons while it listens.
        "agent_send" => {
            engine()?.agent.send();
            json!(true)
        }
        "agent_discard" => {
            engine()?.agent.discard();
            json!(true)
        }
        // The card's buttons: a yes/no question, and what was stopped.
        "agent_answer" => {
            let yes = req.get("yes").and_then(Value::as_bool).context("yes is true or false")?;
            engine()?.agent.answer(yes);
            json!(true)
        }
        "agent_carry_on" => {
            engine()?.agent.carry_on();
            json!(true)
        }
        "agent_activity" => {
            let limit = req.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            let words = req.get("q").and_then(Value::as_str).map(agent::activity::query_words).unwrap_or_default();
            let mut all = agent::activity::group(agent::activity::log().load());
            all.reverse();
            Value::Array(
                all.into_iter()
                    .filter(|r| words.is_empty() || r.matches(&words))
                    .take(limit)
                    .map(|r| {
                        json!({
                            "id": r.id, "at": r.at, "source": r.source, "asked": r.asked,
                            "answer": r.answer(), "failed": r.failed(), "stopped": r.stopped(),
                            "entries": r.entries,
                        })
                    })
                    .collect(),
            )
        }
        "agent_memory" => {
            let path = agent::dir().join("agent-memory.json");
            std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.get("entries").cloned()).unwrap_or(json!({}))
        }
        "agent_forget" => {
            let key = str_arg(req, "key")?;
            let m = agent::memory::Memory::open(&agent::dir().join("agent-memory.json"));
            json!(m.forget(key)?)
        }
        "usage" => json!({"available": crate::usage::available(), "share": cfg().usage.share, "today": crate::usage::preview(&cfg())}),
        "meetings" => {
            let limit = req.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
            let all = notes::list(&cfg().meeting.notes_dir);
            serde_json::to_value(all.into_iter().take(limit).collect::<Vec<_>>())?
        }
        "meeting_read" => {
            let m = notes::find(&cfg().meeting.notes_dir, str_arg(req, "meeting")?)?;
            let c = notes::read(&m)?;
            json!({"meeting": m, "notes": c.notes, "transcript": c.transcript, "path": m.path})
        }
        "tasks" => {
            let c = cfg();
            serde_json::to_value(tasks::list(&c.meeting.notes_dir, 200, &c.meeting.my_name))?
        }
        "task_set" => {
            let text = |key: &str| req.get(key).and_then(Value::as_str).map(str::to_owned);
            let change = tasks::Change {
                done: req.get("done").and_then(Value::as_bool),
                text: text("text"),
                owner: text("owner"),
                due: text("due"),
                drop: req.get("drop").and_then(Value::as_bool).unwrap_or(false),
            };
            let id = tasks::change(&cfg().meeting.notes_dir, str_arg(req, "task")?, &change)?;
            meetings_changed();
            json!({ "id": id })
        }
        "meeting_rename" => {
            let m = notes::find(&cfg().meeting.notes_dir, str_arg(req, "meeting")?)?;
            let now = crate::title::set(&m.path, str_arg(req, "title")?)?;
            meetings_changed();
            json!({"id": now.file_stem().unwrap_or_default().to_string_lossy()})
        }
        // Gives one of a meeting's voices its name, there and for the next calls.
        "meeting_name_speaker" => {
            let m = notes::find(&cfg().meeting.notes_dir, str_arg(req, "meeting")?)?;
            let kept = crate::voices::name_speaker(&m.path, str_arg(req, "from")?, str_arg(req, "to")?, cfg().meeting.remember_voices)?;
            meetings_changed();
            json!({"voice_kept": kept})
        }
        "search" => {
            let q = str_arg(req, "q")?;
            serde_json::to_value(notes::search(&cfg().meeting.notes_dir, q, &notes::Filter::default(), None, None, 60))?
        }
        "permissions" => Value::Array(
            permissions::current()
                .into_iter()
                .map(|p| json!({"name": p.name, "why": p.why, "pane": p.pane, "allowed": p.allowed}))
                .collect(),
        ),
        "ask_permissions" => {
            std::thread::spawn(permissions::ask_on_start);
            json!(true)
        }
        // With the names of the settings that are the company's, shown as locked.
        "config" => {
            let mut v = serde_json::to_value(&*cfg())?;
            v["managed"] = json!(crate::managed::now().names());
            v
        }
        "set" => {
            let section = str_arg(req, "section")?;
            let key = str_arg(req, "key")?;
            let value = req.get("value").ok_or_else(|| anyhow!("\"value\" missing"))?;
            let saved = config::save_setting_item(None, section, key, toml_item(value)?)?;
            // Read it back, so a bad value is refused here rather than at the next start.
            let fresh = Config::load(Some(&saved)).context("the setting was saved but the file no longer reads")?;
            config::set_live(Arc::new(fresh));
            json!({"saved": saved})
        }
        // Takes a setting out of the file, so its default applies again (or a price is dropped).
        "unset" => {
            let saved = config::remove_setting(None, str_arg(req, "section")?, str_arg(req, "key")?)?;
            let fresh = Config::load(Some(&saved)).context("the setting was removed but the file no longer reads")?;
            config::set_live(Arc::new(fresh));
            json!({"saved": saved})
        }
        "models" => {
            let c = cfg();
            Value::Array(
                crate::models::wanted(&c.models)
                    .into_iter()
                    .chain(agent::wanted_models(&c))
                    .map(|f| {
                        let path = c.models.dir.join(&f.name);
                        json!({"name": f.name, "present": path.exists(), "min_bytes": f.min_bytes})
                    })
                    .collect(),
            )
        }
        "models_pull" => {
            let start = start.clone();
            std::thread::Builder::new().name("whisp-serve-pull".into()).spawn(move || {
                let c = cfg();
                let files: Vec<_> = crate::models::wanted(&c.models).into_iter().chain(agent::wanted_models(&c)).filter(|f| !c.models.dir.join(&f.name).exists()).collect();
                let result = crate::runtime().block_on(async {
                    for f in &files {
                        crate::models::fetch_with_progress(&c.models, f, |done, total| {
                            broadcast(&json!({"event": "progress", "name": f.name, "done": done, "total": total}));
                        })
                        .await
                        .with_context(|| format!("downloading {}", f.name))?;
                    }
                    anyhow::Ok(())
                });
                match result {
                    Ok(()) => {
                        broadcast(&json!({"event": "progress", "finished": true}));
                        if crate::voice::wanted(&cfg().agent) {
                            crate::voice::fetch_in_background();
                        }
                        bring_up(&start);
                    }
                    Err(e) => broadcast(&json!({"event": "progress", "error": format!("{e:#}")})),
                }
            })?;
            json!(true)
        }
        "start" => {
            bring_up(start);
            json!(ENGINE.get().is_some())
        }
        "ping" => {
            let _ = client;
            json!("pong")
        }
        "quit" => {
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                QUIT.store(true, Ordering::Relaxed);
            });
            json!(true)
        }
        other => bail!("unknown request \"{other}\""),
    })
}

/// Set by the `quit` request; `whisp run --serve` checks it like Ctrl+C.
pub static QUIT: AtomicBool = AtomicBool::new(false);

/// A JSON value as the TOML the config file holds.
pub fn toml_item(v: &Value) -> Result<toml_edit::Item> {
    fn value(v: &Value) -> Result<toml_edit::Value> {
        Ok(match v {
            Value::Bool(b) => (*b).into(),
            Value::Number(n) => match n.as_i64() {
                Some(i) => i.into(),
                None => n.as_f64().ok_or_else(|| anyhow!("bad number"))?.into(),
            },
            Value::String(s) => s.as_str().into(),
            Value::Array(a) => {
                let mut arr = toml_edit::Array::new();
                for x in a {
                    arr.push(value(x)?);
                }
                toml_edit::Value::Array(arr)
            }
            Value::Object(o) => {
                let mut t = toml_edit::InlineTable::new();
                for (k, x) in o {
                    t.insert(k, value(x)?);
                }
                toml_edit::Value::InlineTable(t)
            }
            Value::Null => bail!("a setting can't be empty"),
        })
    }
    Ok(toml_edit::Item::Value(value(v)?))
}

/// The state the app shows, without the fast-changing levels (those come with `overlay`).
fn status_event(s: &status::Status, from_log: u64) -> Value {
    let seq = LOG_SEQ.load(Ordering::Relaxed);
    let new = seq.saturating_sub(from_log).min(s.log.len() as u64) as usize;
    let log: Vec<&String> = s.log.iter().skip(s.log.len() - new).collect();
    let agent_on = ENGINE.get().map(|e| e.agent.on()).unwrap_or(false);
    let c = cfg();
    json!({
        "event": "status",
        "ready": ENGINE.get().is_some(),
        "dictating": s.dictating,
        "phase": format!("{:?}", s.live.phase).to_lowercase(),
        "hands_free": s.live.hands_free,
        "meeting": s.meeting.as_ref().map(|(t, at)| json!({
            "title": t, "at": at, "room": s.meeting_room,
            "seconds": s.meeting_started.map(|i| i.elapsed().as_secs()).unwrap_or(0),
        })),
        "agent": {"on": agent_on, "wake_word": c.agent.wake_word && agent_on, "listening": agent::wake::listening()},
        "last": s.last.as_ref().map(|d| json!({"text": d.text, "at": d.at})),
        "history_len": s.history.len(),
        "alerts": s.alerts.iter().take(5).map(|a| json!({"title": a.title, "body": a.body, "ago": a.at.elapsed().as_secs()})).collect::<Vec<_>>(),
        "update": s.update.as_ref().map(|u| format!("{u:?}")),
        "log": log,
        "memory_mb": own_memory_mb(),
    })
}

/// The parts of the status that, when they change, are worth an event.
fn status_key(s: &status::Status) -> String {
    let agent_on = ENGINE.get().map(|e| e.agent.on()).unwrap_or(false);
    format!(
        "{}|{:?}|{}|{:?}|{}|{}|{}|{:?}|{}|{}|{}",
        s.dictating,
        s.live.phase,
        s.live.hands_free,
        s.meeting,
        s.meeting_room,
        s.history.len(),
        s.alerts.len(),
        s.update,
        agent_on,
        agent::wake::listening(),
        LOG_SEQ.load(Ordering::Relaxed),
    )
}

fn push_status() {
    let mut last_key = String::new();
    let mut last_log = LOG_SEQ.load(Ordering::Relaxed);
    let mut ticks: u32 = 0;
    loop {
        if !has_clients() {
            std::thread::sleep(Duration::from_secs(1));
            last_key.clear();
            continue;
        }
        std::thread::sleep(Duration::from_millis(250));
        ticks = ticks.wrapping_add(1);
        let s = status::snapshot();
        let key = status_key(&s);
        // Once a minute anyway, so the memory figure and meeting clock stay fresh.
        if key != last_key || ticks % 240 == 0 {
            broadcast(&status_event(&s, last_log));
            last_log = LOG_SEQ.load(Ordering::Relaxed);
            last_key = key;
        }
    }
}

/// This process's memory as Activity Monitor counts it (physical footprint), in MB.
fn own_memory_mb() -> Option<f64> {
    crate::platform::footprint_bytes().map(|b| (b as f64 / 1_048_576.0 * 10.0).round() / 10.0)
}

/// Totals for the Home screen: today and the last seven days.
fn stats_summary(events: &[stats::Event]) -> Value {
    let now = chrono::Local::now();
    let today = now.date_naive();
    let week = now - chrono::Duration::days(7);
    let (mut d_today, mut w_today, mut d_week, mut w_week, mut speech_week) = (0u32, 0u32, 0u32, 0u32, 0f32);
    let (mut m_week, mut min_week) = (0u32, 0u32);
    let mut by_day = std::collections::BTreeMap::<String, u32>::new();
    for e in events {
        match e {
            stats::Event::Dictation { at, words, audio_s, .. } => {
                if at.date_naive() == today {
                    d_today += 1;
                    w_today += words;
                }
                if *at >= week {
                    d_week += 1;
                    w_week += words;
                    speech_week += audio_s;
                    *by_day.entry(at.format("%Y-%m-%d").to_string()).or_default() += words;
                }
            }
            stats::Event::Meeting { at, minutes, .. } if *at >= week => {
                m_week += 1;
                min_week += minutes;
            }
            _ => {}
        }
    }
    // Typing at 40 words a minute, against the time spent speaking.
    let saved_min = ((w_week as f32 / 40.0) - speech_week / 60.0).max(0.0).round() as u32;
    json!({
        "today": {"dictations": d_today, "words": w_today},
        "week": {"dictations": d_week, "words": w_week, "minutes_saved": saved_min, "meetings": m_week, "meeting_minutes": min_week},
        "words_by_day": by_day,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_values() {
        assert_eq!(toml_item(&json!(true)).unwrap().to_string(), "true");
        assert_eq!(toml_item(&json!(3)).unwrap().to_string(), "3");
        assert_eq!(toml_item(&json!(["a", "b"])).unwrap().to_string(), "[\"a\", \"b\"]");
        assert!(toml_item(&json!(null)).is_err());
    }

    #[test]
    fn requests_answer_over_the_socket() {
        let dir = std::env::temp_dir().join(format!("whisp-serve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let client = Arc::new(Client { out: Mutex::new(stream.try_clone().unwrap()), alive: AtomicBool::new(true) });
            let start: Arc<dyn Fn() -> Result<Engine> + Send + Sync> = Arc::new(|| bail!("no engine in tests"));
            serve_client(stream, client, start);
        });
        let mut s = UnixStream::connect(&path).unwrap();
        writeln!(s, r#"{{"id":1,"cmd":"ping"}}"#).unwrap();
        writeln!(s, r#"{{"id":2,"cmd":"dictate"}}"#).unwrap();
        writeln!(s, r#"{{"id":3,"cmd":"nope"}}"#).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut read = || {
            let mut l = String::new();
            r.read_line(&mut l).unwrap();
            serde_json::from_str::<Value>(&l).unwrap()
        };
        let a = read();
        assert_eq!(a["id"], 1);
        assert_eq!(a["data"], "pong");
        let b = read();
        assert_eq!(b["ok"], false);
        assert!(b["error"].as_str().unwrap().contains("setting up"));
        let c = read();
        assert!(c["error"].as_str().unwrap().contains("unknown request"));
        // A question is answered from a thread of its own, under its own number.
        writeln!(s, r#"{{"id":4,"cmd":"ask_meetings","question":" "}}"#).unwrap();
        let d = read();
        assert_eq!((&d["id"], &d["ok"]), (&json!(4), &json!(false)));
        assert!(d["error"].as_str().unwrap().contains("ask something"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Every request carries its own number as "id", so an argument of that name never arrives.
    #[test]
    fn no_request_has_an_argument_called_id() {
        assert!(!include_str!("serve.rs").contains(concat!("str_arg(req, ", "\"id\")")));
        for source in [
            include_str!("../app/Sources/Model.swift"),
            include_str!("../app/Sources/Screens.swift"),
            include_str!("../app/Sources/Ask.swift"),
            include_str!("../app/Sources/Settings.swift"),
            include_str!("../app/Sources/SettingsControls.swift"),
            include_str!("../app/Sources/MainWindow.swift"),
        ] {
            assert!(!source.contains("[\"id\":") && !source.contains(", \"id\":"));
        }
    }

    #[test]
    fn week_totals() {
        let now = chrono::Local::now();
        let ev = vec![
            stats::Event::Dictation { at: now, words: 80, audio_s: 30.0, stt_ms: 0, confidence: 1.0, kept: 1.0, cleaned: false },
            stats::Event::Dictation { at: now - chrono::Duration::days(10), words: 500, audio_s: 1.0, stt_ms: 0, confidence: 1.0, kept: 1.0, cleaned: false },
        ];
        let v = stats_summary(&ev);
        assert_eq!(v["today"]["words"], 80);
        assert_eq!(v["week"]["words"], 80);
        // 80 words typed at 40 a minute = 2 min, minus 0.5 min spoken = 1.5, rounded.
        assert_eq!(v["week"]["minutes_saved"], 2);
    }
}
