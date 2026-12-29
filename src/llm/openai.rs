//! Dictation cleanup, meeting notes and catch-ups through any server that speaks OpenAI's chat
//! completions: Ollama or LM Studio on this Mac, a company gateway (LiteLLM, vLLM), Azure OpenAI,
//! Google Vertex, or OpenAI itself.
//!
//! Text goes to `[llm] base_url` and nowhere else: redirects are not followed, and nothing is sent
//! until that address is set. It is only used when `provider = "openai"` asks for it ("auto" never
//! picks it). The key is read from an environment variable or a command's output, never from the
//! config file, and is never logged.

use std::collections::HashMap;
use std::io::Read;
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use reqwest::Url;
use serde_json::{json, Value};
use tokio::runtime::Runtime;

use super::{accept_cleanup, cleanup_request, notes_request, ModelInfo, Provider, Role, CATCH_UP_SYSTEM, CLEANUP_SYSTEM, NOTES_SYSTEM};
use crate::agent::shell;
use crate::config::Llm as LlmConfig;
use crate::stats;

/// How long a key printed by `api_key_command` is reused (Vertex and Entra tokens last an hour).
const KEY_FOR: Duration = Duration::from_secs(30 * 60);
/// How long `api_key_command` may take.
const KEY_COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
/// A server on this Mac is asked to load the model when you start to speak, at most this often
/// (Ollama drops an unused model after five minutes).
const WARM_EVERY: Duration = Duration::from_secs(4 * 60);

/// Request fields a model turned out not to accept, learned from its first refusal.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Quirks {
    /// Wants `max_completion_tokens` (OpenAI's reasoning models) in place of `max_tokens`.
    completion_tokens: bool,
    /// How far down [`EFFORTS`] to go; past the end the field is left out.
    effort: usize,
}

/// Values tried for `reasoning_effort` when thinking should be off.
const EFFORTS: [&str; 2] = ["none", "low"];

#[derive(Clone)]
pub struct OpenAi {
    inner: Arc<Inner>,
}

struct Inner {
    cfg: LlmConfig,
    /// The address to call, or what is wrong with the setting. Kept rather than returned, so
    /// choosing the provider before typing its address does not stop whisp from starting.
    base: Result<Url, String>,
    /// (cleanup, notes) model names; the picker changes them while running.
    models: RwLock<(String, String)>,
    rt: &'static Runtime,
    http: reqwest::Client,
    key: Mutex<Option<(String, Instant)>>,
    quirks: Mutex<HashMap<String, Quirks>>,
    warmed: Mutex<Option<(String, Instant)>>,
}

/// One answer from the server.
struct Reply {
    status: u16,
    body: String,
}

impl OpenAi {
    pub fn new(cfg: &LlmConfig, rt: &'static Runtime) -> Self {
        let base = base_url(&cfg.base_url).map_err(|e| format!("{e:#}"));
        let mut http = reqwest::Client::builder()
            .user_agent(concat!("whisp/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            // A redirect would hand the text to an address that is not in the settings.
            .redirect(reqwest::redirect::Policy::none());
        if base.as_ref().is_ok_and(is_this_mac) {
            http = http.no_proxy();
        }
        Self {
            inner: Arc::new(Inner {
                cfg: cfg.clone(),
                base,
                models: RwLock::new((cfg.cleanup_model.clone(), cfg.notes_model.clone())),
                rt,
                http: http.build().unwrap_or_default(),
                key: Mutex::new(None),
                quirks: Mutex::new(HashMap::new()),
                warmed: Mutex::new(None),
            }),
        }
    }
}

impl Inner {
    fn base(&self) -> Result<&Url> {
        self.base.as_ref().map_err(|e| anyhow!("{e}"))
    }

    fn local(&self) -> bool {
        self.base.as_ref().is_ok_and(is_this_mac)
    }

    /// The key to send, if the settings name one.
    fn key(&self) -> Result<Option<String>> {
        let env = self.cfg.api_key_env.trim();
        let command = self.cfg.api_key_command.trim();
        if env.is_empty() && command.is_empty() {
            return Ok(None);
        }
        let mut cached = self.key.lock().expect("key lock");
        if let Some((k, at)) = &*cached {
            if at.elapsed() < KEY_FOR {
                return Ok(Some(k.clone()));
            }
        }
        let base = self.base()?;
        if base.scheme() != "https" && !is_this_mac(base) {
            bail!("[llm] base_url starts with http://, which would send your key unencrypted. Use https://");
        }
        let key = if command.is_empty() { key_from_env(env)? } else { key_from_command(command)? };
        *cached = Some((key.clone(), Instant::now()));
        Ok(Some(key))
    }

    fn forget_key(&self) {
        *self.key.lock().expect("key lock") = None;
    }

    fn quirks(&self, model: &str) -> Quirks {
        self.quirks.lock().expect("quirks lock").get(model).copied().unwrap_or_default()
    }

    async fn send(&self, req: reqwest::RequestBuilder, key: Option<&str>) -> Result<Reply> {
        let req = match key {
            Some(k) => req.bearer_auth(k),
            None => req,
        };
        let resp = req.send().await.map_err(|e| self.unreachable(e))?;
        let status = resp.status().as_u16();
        let body = resp.text().await.map_err(|e| self.unreachable(e))?;
        // Some servers quote the key they refused.
        let body = match key {
            Some(k) if k.len() >= 8 => body.replace(k, "…"),
            _ => body,
        };
        Ok(Reply { status, body })
    }

    fn unreachable(&self, e: reqwest::Error) -> anyhow::Error {
        let host = self.base.as_ref().map(host_label).unwrap_or_default();
        if e.is_connect() && self.local() {
            return anyhow!("nothing answers at {host}: is the model server (Ollama, LM Studio…) running?");
        }
        anyhow!(e.without_url()).context(format!("asking {host}"))
    }

    /// Sends one chat request and returns the answer with its (input, output) tokens.
    async fn chat(&self, model: &str, system: &str, user: &str, max_tokens: u32, no_thinking: bool, key: Option<&str>) -> Result<(String, (u32, u32))> {
        let url = endpoint(self.base()?, "chat/completions");
        loop {
            let quirks = self.quirks(model);
            let body = request(model, system, user, max_tokens, no_thinking, quirks);
            let req = self.http.post(url.clone()).header("content-type", "application/json").body(body.to_string());
            let reply = self.send(req, key).await?;
            if (200..300).contains(&reply.status) {
                return read_answer(&reply.body);
            }
            // A field this model does not take: change it, remember that, and ask again.
            if let Some(next) = learn(quirks, reply.status, &reply.body, no_thinking) {
                self.quirks.lock().expect("quirks lock").insert(model.to_owned(), next);
                continue;
            }
            return Err(refusal(reply.status, &reply.body, model));
        }
    }

    fn ask(&self, purpose: &str, model: &str, system: &str, user: &str, max_tokens: u32, timeout: Duration) -> Result<String> {
        self.base()?;
        if model.trim().is_empty() {
            bail!("no model set: put the name your server uses in [llm] cleanup_model and notes_model");
        }
        let started = Instant::now();
        let no_thinking = self.cfg.fast_cleanup && super::quick(purpose);
        let once = || -> Result<(String, (u32, u32))> {
            let key = self.key()?;
            self.rt.block_on(async {
                tokio::time::timeout(timeout, self.chat(model, system, user, max_tokens, no_thinking, key.as_deref()))
                    .await
                    .map_err(|_| anyhow!("the model did not answer within {}s", timeout.as_secs()))?
            })
        };
        let result = match once() {
            // A token from a command runs out: get a new one and ask once more.
            Err(e) if e.is::<KeyRefused>() && !self.cfg.api_key_command.trim().is_empty() => {
                self.forget_key();
                once()
            }
            other => other,
        };
        let (ok, (input_tokens, output_tokens)) = match &result {
            Ok((_, u)) => (true, *u),
            Err(_) => (false, (0, 0)),
        };
        stats::record(stats::Event::Llm {
            at: chrono::Local::now(),
            model: if self.local() { format!("{}{model}", stats::LOCAL) } else { model.to_owned() },
            purpose: purpose.to_owned(),
            input_tokens,
            output_tokens,
            ms: started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
            ok,
        });
        result.map(|(t, _)| t)
    }
}

/// The server said no to the key (401 or 403).
#[derive(Debug)]
struct KeyRefused(String);

impl std::fmt::Display for KeyRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the server refused the key (check [llm] api_key_env or api_key_command): {}", self.0)
    }
}

impl std::error::Error for KeyRefused {}

/// Checks `[llm] base_url` and brings it to one form: no trailing slash, no `/chat/completions`,
/// and `/v1` when only a host was given.
fn base_url(setting: &str) -> Result<Url> {
    let s = setting.trim().trim_end_matches('/');
    let s = s.strip_suffix("/chat/completions").unwrap_or(s).trim_end_matches('/');
    if s.is_empty() {
        bail!("llm.provider is \"openai\" but [llm] base_url is empty. Ollama on this computer is http://localhost:11434/v1");
    }
    let mut url = Url::parse(s).with_context(|| format!("[llm] base_url \"{s}\" is not a web address"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("[llm] base_url must start with https:// (or http:// for this computer)");
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("[llm] base_url holds a name or password. Use api_key_env or api_key_command for the key");
    }
    if url.path() == "/" {
        url.set_path("/v1");
    }
    Ok(url)
}

/// `path` under the base address, keeping a query the setting carries (`?api-version=…`).
fn endpoint(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_path(&format!("{}/{path}", base.path().trim_end_matches('/')));
    url
}

fn is_this_mac(url: &Url) -> bool {
    match url.host_str() {
        Some(h) => h.eq_ignore_ascii_case("localhost") || h.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()),
        None => false,
    }
}

fn host_label(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    }
}

fn key_from_env(name: &str) -> Result<String> {
    // A key pasted here by mistake must not end up in an error or a log.
    let is_name = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit());
    if !is_name {
        bail!("[llm] api_key_env takes the name of an environment variable (such as OPENAI_API_KEY), not the key");
    }
    // Whisp.app does not get the shell's variables, so the login shell is asked too.
    std::env::var(name)
        .ok()
        .or_else(|| shell::login_env().and_then(|e| e.get(name).cloned()))
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| anyhow!("[llm] api_key_env names {name}, which is not set in your shell"))
}

/// Runs the user's own command and returns what it prints. Its output never goes in an error.
fn key_from_command(command: &str) -> Result<String> {
    let mut cmd = crate::os::shell(command);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(env) = shell::login_env() {
        cmd.envs(env);
    }
    let mut child = cmd.spawn().context("running [llm] api_key_command")?;
    let mut out = child.stdout.take().context("[llm] api_key_command has no output")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        out.read_to_string(&mut s).map(|_| s)
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait()? {
            Some(s) => break s,
            None if started.elapsed() > KEY_COMMAND_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("[llm] api_key_command did not finish within {}s", KEY_COMMAND_TIMEOUT.as_secs());
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    if !status.success() {
        bail!("[llm] api_key_command failed ({status}). Run it in a terminal to see why");
    }
    let text = reader.join().map_err(|_| anyhow!("reading [llm] api_key_command"))?.context("reading [llm] api_key_command")?;
    let key = text.trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        bail!("[llm] api_key_command must print the key and nothing else");
    }
    Ok(key.to_owned())
}

fn request(model: &str, system: &str, user: &str, max_tokens: u32, no_thinking: bool, quirks: Quirks) -> Value {
    let mut body = json!({
        "model": model,
        "messages": [{ "role": "system", "content": system }, { "role": "user", "content": user }],
        "stream": false,
    });
    body[if quirks.completion_tokens { "max_completion_tokens" } else { "max_tokens" }] = json!(max_tokens);
    if let Some(effort) = EFFORTS.get(quirks.effort).filter(|_| no_thinking) {
        body["reasoning_effort"] = json!(effort);
    }
    body
}

/// What to change after a refusal, or `None` when it was about something else.
fn learn(now: Quirks, status: u16, body: &str, no_thinking: bool) -> Option<Quirks> {
    if !matches!(status, 400 | 422) {
        return None;
    }
    let body = body.to_lowercase();
    if no_thinking && now.effort < EFFORTS.len() && (body.contains("reasoning") || body.contains("thinking")) {
        return Some(Quirks { effort: now.effort + 1, ..now });
    }
    if !now.completion_tokens && body.contains("max_completion_tokens") {
        return Some(Quirks { completion_tokens: true, ..now });
    }
    None
}

/// The server's own words, short, with what to do about the common cases.
fn refusal(status: u16, body: &str, model: &str) -> anyhow::Error {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    // Vertex wraps its error in a list.
    let v = if v.is_array() { v[0].clone() } else { v };
    let said = [&v["error"]["message"], &v["error"], &v["message"], &v["detail"]].iter().find_map(|m| m.as_str()).unwrap_or(body).trim();
    let said = shell::clip(said, 300);
    match status {
        401 | 403 => KeyRefused(said).into(),
        300..=399 => anyhow!("the server answered with a redirect ({status}), which whisp does not follow. Put the final address in [llm] base_url"),
        404 => anyhow!("{model}: not found ({said}). `whisp models text` lists what this server has; check [llm] base_url and the model names"),
        429 => anyhow!("{model}: the server is over its limit ({said})"),
        _ => anyhow!("{model}: {status} {said}"),
    }
}

fn read_answer(body: &str) -> Result<(String, (u32, u32))> {
    let v: Value = serde_json::from_str(body).context("the server's answer is not a chat completion")?;
    let choice = &v["choices"][0];
    let content = &choice["message"]["content"];
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
        _ => String::new(),
    };
    let text = without_thinking(&text).trim().to_owned();
    if text.is_empty() && choice["finish_reason"] == "length" {
        bail!("the model spent its whole answer thinking; pick one that does not think, or that lets thinking be turned off");
    }
    if text.is_empty() && !choice.is_object() {
        bail!("the server's answer is not a chat completion");
    }
    let count = |k: &str| v["usage"][k].as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32;
    Ok((text, (count("prompt_tokens"), count("completion_tokens"))))
}

/// Drops the `<think>…</think>` some local models put before the answer.
fn without_thinking(text: &str) -> &str {
    let t = text.trim_start();
    match t.strip_prefix("<think>") {
        Some(rest) => rest.split_once("</think>").map_or("", |(_, answer)| answer),
        None => text,
    }
}

/// Models that can't clean text: a server lists them all together.
fn writes_text(id: &str) -> bool {
    let id = id.to_lowercase();
    !["embed", "whisper", "tts", "dall-e", "image", "moderation", "transcribe", "realtime", "rerank", "audio", "sora"].iter().any(|k| id.contains(k))
}

fn read_models(body: &str, kind: &'static str, host: &str) -> Result<Vec<ModelInfo>> {
    let v: Value = serde_json::from_str(body).context("the server's model list did not parse")?;
    let list = v["data"].as_array().or_else(|| v.as_array()).context("the server gave no model list")?;
    let mut out: Vec<ModelInfo> = list
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?.to_owned();
            let provider = m["owned_by"].as_str().filter(|o| !o.is_empty() && *o != "library").unwrap_or(host).to_owned();
            writes_text(&id).then(|| ModelInfo { name: id.clone(), id, provider, kind })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out.dedup_by(|a, b| a.id == b.id);
    Ok(out)
}

impl Provider for OpenAi {
    fn model(&self, role: Role) -> String {
        let m = self.inner.models.read().expect("model lock");
        match role {
            Role::Cleanup => m.0.clone(),
            Role::Notes => m.1.clone(),
        }
    }

    fn set_model(&self, role: Role, id: &str) {
        let mut m = self.inner.models.write().expect("model lock");
        match role {
            Role::Cleanup => m.0 = id.to_owned(),
            Role::Notes => m.1 = id.to_owned(),
        }
    }

    /// While you speak: fetches the key, and has a server on this Mac load the model.
    fn warm(&self) {
        let model = self.model(Role::Cleanup);
        if self.inner.base.is_err() || model.is_empty() {
            return;
        }
        {
            let mut warmed = self.inner.warmed.lock().expect("warm lock");
            if matches!(&*warmed, Some((m, at)) if *m == model && at.elapsed() < WARM_EVERY) {
                return;
            }
            *warmed = Some((model.clone(), Instant::now()));
        }
        let inner = self.inner.clone();
        let _ = std::thread::Builder::new().name("whisp-llm-warm".into()).spawn(move || {
            let result = inner.key().and_then(|key| {
                if !inner.local() {
                    return Ok(());
                }
                let request = inner.chat(&model, "Reply with the single word: ok", "ping", 1, true, key.as_deref());
                inner.rt.block_on(async { tokio::time::timeout(Duration::from_secs(60), request).await })?.map(|_| ())
            });
            if let Err(e) = result {
                log::debug!("could not get the text model ready: {e:#}");
            }
        });
    }

    fn clean_with(&self, model: &str, text: &str, words: &[String]) -> Result<String> {
        let user = cleanup_request(text, words);
        let timeout = Duration::from_secs(self.inner.cfg.cleanup_timeout_seconds.max(1));
        let out = self.inner.ask("cleanup", model, CLEANUP_SYSTEM, &user, 1024.max((text.len() / 2) as u32), timeout)?;
        accept_cleanup(text, &out)
    }

    fn notes_with(&self, model: &str, transcript: &str, title: &str, date: &str, my_name: &str) -> Result<String> {
        let user = notes_request(transcript, title, date, my_name);
        // Room for a model that thinks first, and time for one running on this Mac.
        let timeout = Duration::from_secs(if self.inner.local() { 600 } else { 240 });
        self.inner.ask("notes", model, NOTES_SYSTEM, &user, 8192, timeout).context("writing meeting notes")
    }

    fn catch_up_with(&self, model: &str, recent: &str, my_name: &str, said: &str) -> Result<String> {
        let user = format!(
            "The person away from the keyboard is \"{my_name}\". This line just mentioned them:\n{said}\n\n<transcript>\n{recent}\n</transcript>"
        );
        self.inner.ask("catchup", model, CATCH_UP_SYSTEM, &user, 1024, Duration::from_secs(25)).context("writing the catch-up")
    }

    fn ask_with(&self, purpose: &str, model: &str, system: &str, user: &str, max_tokens: u32, timeout: Duration) -> Result<String> {
        self.inner.ask(purpose, model, system, user, max_tokens, timeout)
    }

    fn runs(&self) -> super::Runs {
        if self.inner.local() { super::Runs::ThisMac } else { super::Runs::Away }
    }

    fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let inner = &self.inner;
        let base = inner.base()?;
        let key = inner.key()?;
        let reply = inner.rt.block_on(async {
            let req = inner.http.get(endpoint(base, "models"));
            tokio::time::timeout(Duration::from_secs(20), inner.send(req, key.as_deref())).await.map_err(|_| anyhow!("the server did not answer within 20s"))?
        })?;
        match reply.status {
            200..=299 => read_models(&reply.body, if inner.local() { "local" } else { "openai" }, &host_label(base)),
            // Vertex and some gateways have no list.
            404 | 405 | 501 => bail!("{} does not list its models: type the model's name instead", host_label(base)),
            s => Err(refusal(s, &reply.body, "model list")),
        }
    }

    fn ping(&self) -> Result<String> {
        let mut report = String::new();
        for (label, role) in [("cleanup", Role::Cleanup), ("notes", Role::Notes)] {
            let model = self.model(role);
            let started = Instant::now();
            // Long enough for a model on this Mac to load.
            let out = self.inner.ask("test", &model, "Reply with the single word: ok", "ping", 1024, Duration::from_secs(90)).with_context(|| format!("{label} model"))?;
            report.push_str(&format!("{label}: {model} answered \"{}\" in {:.1} s\n", shell::clip(&out, 60), started.elapsed().as_secs_f32()));
        }
        Ok(report)
    }

    fn describe(&self) -> String {
        match &self.inner.base {
            Ok(u) if is_this_mac(u) => format!("a model on {} ({})", crate::os::here("this Mac"), host_label(u)),
            Ok(u) => format!("OpenAI-compatible server at {}", host_label(u)),
            Err(e) => e.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{channel, Receiver};

    /// A request the test server got: its first line, its key and its body.
    struct Got {
        line: String,
        auth: Option<String>,
        body: Value,
    }

    /// A server that gives `answers` in order, one per request.
    fn server(answers: Vec<(u16, String)>) -> (String, Receiver<Got>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for (status, answer) in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut r = BufReader::new(stream);
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let (mut auth, mut len) = (None, 0);
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    let (k, v) = h.split_once(':').unwrap();
                    match k.to_lowercase().as_str() {
                        "authorization" => auth = Some(v.trim().to_owned()),
                        "content-length" => len = v.trim().parse().unwrap(),
                        _ => {}
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let _ = tx.send(Got { line: line.trim().to_owned(), auth, body: serde_json::from_slice(&body).unwrap_or_default() });
                let mut w = r.into_inner();
                write!(w, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\nlocation: http://127.0.0.1:1/\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).unwrap();
            }
        });
        (url, rx)
    }

    fn says(text: &str) -> (u16, String) {
        let v = json!({ "choices": [{ "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }], "usage": { "prompt_tokens": 9, "completion_tokens": 3 } });
        (200, v.to_string())
    }

    fn refuses(status: u16, message: &str) -> (u16, String) {
        (status, json!({ "error": { "message": message } }).to_string())
    }

    fn provider(url: &str, f: impl FnOnce(&mut LlmConfig)) -> OpenAi {
        let mut cfg = LlmConfig { provider: "openai".into(), base_url: url.into(), cleanup_model: "small".into(), notes_model: "big".into(), ..LlmConfig::default() };
        f(&mut cfg);
        OpenAi::new(&cfg, crate::runtime())
    }

    #[test]
    fn cleans_through_the_server_without_a_key() {
        let (url, got) = server(vec![says("<think>filler at the start</think>\nHello there.")]);
        let p = provider(&url, |_| {});
        assert_eq!(p.clean("um hello there", &["Kshitij".into()]).unwrap(), "Hello there.");
        let r = got.recv().unwrap();
        assert_eq!(r.line, "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(r.auth, None);
        assert_eq!(r.body["model"], "small");
        assert_eq!(r.body["reasoning_effort"], "none", "cleanup asks for no thinking");
        assert!(r.body["messages"][1]["content"].as_str().unwrap().contains("um hello there"));
    }

    #[test]
    fn refused_fields_are_changed_once_and_remembered() {
        let (url, got) = server(vec![
            refuses(400, "Unsupported parameter: 'max_tokens'. Use 'max_completion_tokens' instead."),
            refuses(400, "Unsupported value: 'reasoning_effort' does not support 'none'"),
            refuses(400, "Unrecognized request argument supplied: reasoning_effort"),
            says("Hello there."),
            says("Hello again."),
        ]);
        let p = provider(&url, |_| {});
        assert_eq!(p.clean("hello there", &[]).unwrap(), "Hello there.");
        assert_eq!(p.clean("hello again", &[]).unwrap(), "Hello again.");
        let last = got.iter().last().unwrap().body;
        assert_eq!(last["max_completion_tokens"], 1024);
        assert!(last.get("max_tokens").is_none() && last.get("reasoning_effort").is_none(), "{last}");
    }

    #[test]
    fn a_command_key_is_reused_and_renewed_when_refused() {
        let dir = std::env::temp_dir().join(format!("whisp-openai-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let count = dir.join("n");
        let (url, got) = server(vec![says("One."), refuses(401, "token expired"), says("Two.")]);
        // How many times it was asked, in each system's shell.
        let p = provider(&url, |c| {
            c.api_key_command = if cfg!(windows) {
                format!("(echo x)>>\"{0}\" & for /f %n in ('%SystemRoot%\\System32\\find.exe /c /v \"\" ^< \"{0}\"') do @echo token-%n", count.display())
            } else {
                format!("echo x >> '{0}'; echo token-$(wc -l < '{0}' | tr -d ' ')", count.display())
            }
        });
        assert_eq!(p.clean("one", &[]).unwrap(), "One.");
        assert_eq!(p.clean("two", &[]).unwrap(), "Two.");
        let keys: Vec<_> = got.iter().map(|g| g.auth.unwrap()).collect();
        assert_eq!(keys, ["Bearer token-1", "Bearer token-1", "Bearer token-2"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_redirect_is_not_followed() {
        let (url, _got) = server(vec![(307, String::new())]);
        let e = provider(&url, |_| {}).clean("hello", &[]).unwrap_err().to_string();
        assert!(e.contains("redirect"), "{e}");
    }

    #[test]
    fn lists_only_models_that_write_text() {
        let list = json!({ "data": [{ "id": "qwen3:8b", "owned_by": "library" }, { "id": "nomic-embed-text", "owned_by": "library" }, { "id": "gemma3:4b" }] });
        let (url, got) = server(vec![(200, list.to_string())]);
        let models = provider(&url, |_| {}).list_models().unwrap();
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gemma3:4b", "qwen3:8b"]);
        assert!(models.iter().all(|m| m.kind == "local" && m.provider.starts_with("127.0.0.1")));
        assert_eq!(got.recv().unwrap().line, "GET /v1/models HTTP/1.1");
    }

    #[test]
    fn addresses_come_to_one_form() {
        let u = |s: &str| base_url(s).map(|u| endpoint(&u, "chat/completions").to_string());
        assert_eq!(u("http://localhost:11434").unwrap(), "http://localhost:11434/v1/chat/completions");
        assert_eq!(u("https://api.openai.com/v1/").unwrap(), "https://api.openai.com/v1/chat/completions");
        assert_eq!(u("https://x.openai.azure.com/openai/v1/chat/completions").unwrap(), "https://x.openai.azure.com/openai/v1/chat/completions");
        assert_eq!(
            u("https://us-central1-aiplatform.googleapis.com/v1/projects/p/locations/us-central1/endpoints/openapi").unwrap(),
            "https://us-central1-aiplatform.googleapis.com/v1/projects/p/locations/us-central1/endpoints/openapi/chat/completions"
        );
        assert!(u("").is_err() && u("localhost:11434").is_err() && u("https://me:secret@host/v1").is_err());
    }

    #[test]
    fn a_missing_address_is_reported_when_used_not_at_start() {
        let p = provider("", |_| {});
        assert!(p.clean("hello", &[]).unwrap_err().to_string().contains("base_url is empty"));
        assert!(p.describe().contains("base_url is empty"));
    }

    #[test]
    fn keys_never_travel_or_show_by_mistake() {
        let e = provider("http://gateway.example/v1", |c| c.api_key_command = "echo secret".into()).clean("hello", &[]).unwrap_err().to_string();
        assert!(e.contains("https://"), "{e}");
        let e = key_from_env("sk-proj-abc123").unwrap_err().to_string();
        assert!(!e.contains("abc123"), "a pasted key is not repeated: {e}");
        assert!(is_this_mac(&Url::parse("http://[::1]:1234/v1").unwrap()));
        assert!(!is_this_mac(&Url::parse("http://localhost.example.com/v1").unwrap()));
    }

    #[test]
    fn a_model_on_this_mac_costs_nothing() {
        let (p, _) = stats::price_for("local/gpt-oss:20b", &Default::default()).unwrap();
        assert_eq!((p.input, p.output), (0.0, 0.0));
    }

    #[test]
    fn an_answer_lost_to_thinking_says_so() {
        let v = json!({ "choices": [{ "message": { "content": "<think>hmm" }, "finish_reason": "length" }] });
        assert!(read_answer(&v.to_string()).unwrap_err().to_string().contains("thinking"));
    }
}
