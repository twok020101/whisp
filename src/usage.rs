//! Sharing how whisp is doing with its developer, for people who said yes (`[usage] share`).
//!
//! Once a day whisp adds up the day before from what it already keeps on this Mac (`stats.jsonl`
//! and the agent's activity) and sends the totals to PostHog, in the EU. What goes out is
//! numbers, and words from the fixed lists in this file: never what was said, corrected or asked,
//! nor the name of a person, file, app or model. docs/privacy.md lists every field; change both
//! together. `whisp usage` prints the report as it would be sent.
//!
//! Every report has a new random id, and nothing in it is there to link the days of one Mac. How
//! often people come back is counted here instead, in ranges ("6 to 15 of the last 28 days").
//!
//! Days before the yes are never sent, and nothing is once it is taken back.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, Days, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::agent::activity::{self, Kind, Request};
use crate::config::{self, Config};
use crate::platform;
use crate::stats::{self, Event, Level, Noted};

/// The PostHog project's write-only key: it can add events and read nothing, so it is no secret.
/// Anyone can send made-up numbers with it, so what arrives is a hint for a person to look into:
/// whisp reads nothing back, and no report may ever change what it does.
/// Empty: this build has nowhere to send, so whisp doesn't ask and sends nothing. The project must
/// have "Discard client IP data" on: docs/privacy.md says so.
const KEY: &str = "";
const URL: &str = "https://eu.i.posthog.com/batch/";
/// How often a running whisp looks whether a day is over.
const EVERY: Duration = Duration::from_secs(30 * 60);
/// A Mac that was off sends at most this many days late.
const LATE_DAYS: u64 = 7;
/// The days "how often do they come back" looks at.
const WINDOW: u64 = 28;
/// The same trouble is counted once in this long: a warning in a loop is one problem.
const TROUBLE_EVERY: Duration = Duration::from_secs(10 * 60);
/// Kinds of trouble one report carries, the most frequent first.
const MAX_TROUBLES: usize = 20;
/// Whisper less sure of itself than this is counted as an unsure dictation.
const UNSURE: f32 = 0.6;

pub fn available() -> bool {
    !KEY.is_empty()
}

/// Whether numbers may be sent under these settings. The one place that decides: counting fixes
/// and sending both ask it, and the question is only put while `share` is empty.
fn said_yes(cfg: &Config) -> bool {
    cfg.usage.share.trim() == "yes"
}

/// Whether the user said yes and this build can send.
pub fn sharing() -> bool {
    available() && config::live().is_some_and(|c| said_yes(&c))
}

// ── What is counted while whisp works ──────────────────────────────────────

/// Counts a warning, an error or a crash by where it is in the code. Kept on this Mac either way.
pub fn trouble(level: Level, file: &str, line: u32) {
    static LAST: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    let place = format!("{}:{line}", code_place(file));
    // Never waits: this runs inside the logger and the crash handler.
    let Ok(mut last) = LAST.try_lock() else { return };
    let last = last.get_or_insert_with(HashMap::new);
    if last.get(&place).is_some_and(|t| t.elapsed() < TROUBLE_EVERY) {
        return;
    }
    last.insert(place.clone(), Instant::now());
    stats::record(Event::Trouble { at: Local::now(), level, place });
}

/// A source file without the folders of the computer whisp was built on.
fn code_place(file: &str) -> String {
    let file = file.replace('\\', "/");
    if let Some((_, rest)) = file.split_once("/registry/src/") {
        return rest.split_once('/').map_or(rest, |(_, crate_file)| crate_file).to_owned();
    }
    if file.starts_with('/') {
        return match file.rfind("/src/") {
            Some(i) => file[i + 1..].to_owned(),
            None => file.rsplit('/').next().unwrap_or_default().to_owned(),
        };
    }
    file
}

/// Looks at the field a dictation went into for the next minute, to count the words changed in
/// it. What it reads stays in this thread's memory: only the two counts leave it, and nothing here
/// or in platform/mac/field.rs may log.
pub fn watch_fixes(text: String) {
    let run = move || {
        let Some(field) = platform::focused_field() else { return };
        if let Some(fixes) = count_fixes(&text, || field.text(), || std::thread::sleep(Duration::from_secs(2))) {
            stats::record(fixes);
        }
    };
    let _ = std::thread::Builder::new().name("whisp-fixes".into()).spawn(run);
}

/// The words changed in a dictation, told from the field it went into. Stops when the text is gone
/// (sent, or deleted) and keeps what was seen last.
fn count_fixes(text: &str, read: impl Fn() -> Option<String>, wait: impl Fn()) -> Option<Event> {
    const LOOKS: usize = 30;
    let said = stats::words(text);
    let place = Place::find(&stats::words(&read()?), &said)?;
    let mut changed = 0;
    for _ in 0..LOOKS {
        wait();
        let Some(now) = read().and_then(|t| place.changed(&stats::words(&t), &said)) else { break };
        changed = now;
    }
    Some(Event::Checked { at: Local::now(), words: said.len() as u32, changed: changed as u32 })
}

/// Where in a field a dictation went: how many words stood before and after it.
#[derive(Debug, PartialEq)]
struct Place {
    before: Vec<String>,
    after: Vec<String>,
}

impl Place {
    fn find(field: &[String], said: &[String]) -> Option<Self> {
        if said.is_empty() {
            return None;
        }
        let at = field.windows(said.len()).rposition(|w| w == said)?;
        Some(Self { before: field[..at].to_vec(), after: field[at + said.len()..].to_vec() })
    }

    /// How many of the dictated words are no longer there, or `None` when most of them are gone:
    /// that is a message sent or a text thrown away, not a correction.
    fn changed(&self, field: &[String], said: &[String]) -> Option<usize> {
        let front = self.before.iter().zip(field).take_while(|(a, b)| a == b).count();
        let rest = &field[front..];
        let back = self.after.iter().rev().zip(rest.iter().rev()).take_while(|(a, b)| a == b).count();
        let kept = stats::kept_words(said, &rest[..rest.len() - back]);
        (kept * 2 >= said.len()).then(|| said.len() - kept)
    }
}

// ── The report ─────────────────────────────────────────────────────────────

/// What a request to the agent was about, told from the apps and tools it used. The apps are
/// known ones; any other is "another app".
const APPS: &[(&str, &[&str])] = &[
    ("mail or calendar", &["outlook", "mail", "spark", "airmail", "calendar", "fantastical", "gmail"]),
    ("chat", &["teams", "slack", "messages", "whatsapp", "discord", "telegram", "signal", "zoom", "webex"]),
    ("browser", &["chrome", "safari", "arc", "firefox", "edge", "brave", "dia", "comet"]),
    ("music and video", &["music", "spotify", "youtube", "tv", "vlc"]),
    ("office documents", &["excel", "word", "powerpoint", "pages", "numbers", "keynote", "preview"]),
    ("notes and tasks", &["notes", "reminders", "notion", "obsidian", "things", "todoist"]),
    ("code editor or terminal", &["terminal", "iterm", "iterm2", "ghostty", "warp", "code", "cursor", "xcode", "zed"]),
    ("mac settings and files", &["finder", "settings", "preferences", "shortcuts"]),
];

/// How a request came in, as the activity file names it. Anything else is "other".
const SOURCES: &[&str] = &["key", "wake word", "follow-up", "whisp window", "talked over whisp", "typed", "background"];

/// The apps meetings are told apart by, as src/calls.rs names them. Any other is "other".
const CALL_APPS: &[&str] =
    &["Teams", "Teams (browser)", "Zoom", "Google Meet", "WhatsApp", "Slack", "Webex", "FaceTime", "Discord", "Telegram", "room"];

/// What the tools of one step were used for.
fn area(what: &str, detail: &str) -> &'static str {
    let tool = what.split(':').next().unwrap_or_default();
    match tool {
        "run" | "task" => return "command",
        "watch" => return "watching for something",
        "project" => return "coding project",
        "document" => return "office documents",
        "memory" => return "remembering",
        "screenshot" => return "looking at the screen",
        _ => {}
    }
    // The step's input is JSON, then what came back; a long one is cut and may not read.
    let input = detail.split("\n→ ").next().unwrap_or_default();
    let input: Value = serde_json::from_str(input).unwrap_or_default();
    let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or_default();
    let app = match tool {
        "open" if !text("with").is_empty() => text("with"),
        "open" => text("target"),
        "ui" | "look" => text("app"),
        "applescript" => text("script").split("application \"").nth(1).and_then(|s| s.split('"').next()).unwrap_or_default(),
        // A plain command done by rule, without a tool: its text is all there is.
        _ => return "quick command",
    };
    let words = stats::words(app);
    APPS.iter().find(|(_, names)| words.iter().any(|w| names.contains(&w.as_str()))).map_or("another app", |(a, _)| a)
}

/// What stays between reports, on this Mac.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
struct State {
    /// The first day not sent yet. Set to the day of the yes, so earlier days never go out.
    next: Option<NaiveDate>,
    /// Size of the dictionary at the last report, to count what was added since.
    #[serde(default)]
    dictionary: usize,
}

fn state_path() -> PathBuf {
    config::user_dir().join("usage.json")
}

fn dictionary_size(cfg: &Config) -> usize {
    cfg.dictation.words.len() + cfg.dictation.replacements.len()
}

/// Everything known about one day, before it is made into events.
struct Day<'a> {
    date: NaiveDate,
    events: &'a [Event],
    requests: &'a [Request],
    cfg: &'a Config,
    words_added: usize,
}

fn day_of(r: &Request) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(&r.at).ok().map(|t| t.with_timezone(&Local).date_naive())
}

/// One of a few known values, or "other": a setting typed by hand can hold anything.
fn known(value: &str, all: &[&'static str]) -> &'static str {
    all.iter().find(|k| **k == value.trim()).copied().unwrap_or("other")
}

fn two_decimals(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

impl Day<'_> {
    /// The report: one event for the day, one for each kind of task and each kind of trouble.
    /// `None` when whisp was not used that day.
    fn report(&self) -> Option<Vec<(&'static str, Map<String, Value>)>> {
        let today: Vec<&Event> = self.events.iter().filter(|e| e.at().date_naive() == self.date).collect();
        let asked: Vec<&Request> = self.requests.iter().filter(|r| r.source != "background" && day_of(r) == Some(self.date)).collect();
        if today.is_empty() && asked.is_empty() {
            return None;
        }
        let mut out = vec![("whisp day", self.totals(&today, &asked))];
        out.extend(calls(&today).into_iter().map(|c| ("whisp meetings", c)));
        out.extend(tasks(&asked).into_iter().map(|t| ("whisp task", t)));
        out.extend(troubles(&today).into_iter().map(|t| ("whisp trouble", t)));
        for (_, m) in &mut out {
            m.insert("version".into(), json!(env!("CARGO_PKG_VERSION")));
        }
        Some(out)
    }

    fn totals(&self, today: &[&Event], asked: &[&Request]) -> Map<String, Value> {
        let mut n: BTreeMap<&'static str, u64> = BTreeMap::new();
        let mut add = |k: &'static str, v: u64| *n.entry(k).or_default() += v;
        // Zeros are said too, so an average over days is right.
        for k in [
            "dictations", "dictated_words", "unsure_dictations", "checked_dictations", "checked_words", "changed_words", "fixed_dictations",
            "meetings", "meeting_minutes", "meetings_without_notes", "lines_english", "lines_hindi", "lines_other", "room_meetings",
            "speakers_named", "speakers_renamed", "agent_requests", "agent_failed", "agent_stopped", "agent_corrected", "notes_read_by_agents",
            "model_calls", "model_failures", "warnings", "errors", "crashes",
        ] {
            add(k, 0);
        }
        let (mut confidence, mut kept, mut wait_ms) = (0f64, 0f64, 0u64);
        for e in today {
            match e {
                Event::Dictation { words, confidence: c, kept: k, stt_ms, .. } => {
                    add("dictations", 1);
                    add("dictated_words", u64::from(*words));
                    add("unsure_dictations", u64::from(*c < UNSURE));
                    confidence += f64::from(*c);
                    kept += f64::from(*k);
                    wait_ms += u64::from(*stt_ms);
                }
                Event::Checked { words, changed, .. } => {
                    add("checked_dictations", 1);
                    add("checked_words", u64::from(*words));
                    add("changed_words", u64::from(*changed));
                    add("fixed_dictations", u64::from(*changed > 0));
                }
                Event::Meeting { minutes, langs, notes, .. } => {
                    add("meetings", 1);
                    add("meeting_minutes", u64::from(*minutes));
                    add("meetings_without_notes", u64::from(!notes));
                    for (lang, lines) in langs {
                        let k = match lang.as_str() {
                            "en" => "lines_english",
                            "hi" => "lines_hindi",
                            _ => "lines_other",
                        };
                        add(k, u64::from(*lines));
                    }
                }
                Event::Llm { ok, .. } => {
                    add("model_calls", 1);
                    add("model_failures", u64::from(!ok));
                }
                Event::Noted { what, .. } => add(
                    match what {
                        Noted::SpeakerNamed => "speakers_named",
                        Noted::SpeakerRenamed => "speakers_renamed",
                        Noted::AgentCorrected => "agent_corrected",
                        Noted::RoomMeeting => "room_meetings",
                        Noted::NotesRead => "notes_read_by_agents",
                    },
                    1,
                ),
                Event::Trouble { level, .. } => add(
                    match level {
                        Level::Warning => "warnings",
                        Level::Error => "errors",
                        Level::Crash => "crashes",
                    },
                    1,
                ),
            }
        }
        add("agent_requests", asked.len() as u64);
        add("agent_failed", asked.iter().filter(|r| r.failed()).count() as u64);
        add("agent_stopped", asked.iter().filter(|r| r.stopped()).count() as u64);
        add("dictionary_words_added", self.words_added as u64);
        let dictations = n["dictations"];

        let mut m: Map<String, Value> = n.into_iter().map(|(k, v)| (k.to_owned(), json!(v))).collect();
        let mut put = |k: &str, v: Value| {
            m.insert(k.to_owned(), v);
        };
        if dictations > 0 {
            let d = dictations as f64;
            put("mean_confidence", json!(two_decimals(confidence / d)));
            put("mean_kept_by_cleanup", json!(two_decimals(kept / d)));
            put("mean_transcribe_ms", json!(wait_ms / dictations));
        }
        self.comes_back(&mut put);
        let c = self.cfg;
        put("cleanup_on", json!(c.dictation.cleanup));
        put("agent_on", json!(c.agent.enabled));
        put("wake_word_on", json!(c.agent.enabled && c.agent.wake_word));
        put("sync_on", json!(!c.sync.folder.trim().is_empty()));
        put("team_dictionary_on", json!(!c.dictation.team_file.trim().is_empty()));
        put("text_model_from", json!(known(&c.llm.provider, &["auto", "bedrock", "claude-code", "openai", "none"])));
        put("agent_brain_from", json!(known(&c.agent.brain, &["auto", "bedrock", "claude-code"])));
        m
    }

    /// How often each part was used lately, counted here so that nothing has to follow one Mac.
    fn comes_back(&self, put: &mut impl FnMut(&str, Value)) {
        let since = self.date - Days::new(WINDOW - 1);
        let lately = |d: &NaiveDate| (since..=self.date).contains(d);
        let days = |of: &dyn Fn(&Event) -> bool| -> BTreeSet<NaiveDate> {
            self.events.iter().filter(|e| of(e)).map(|e| e.at().date_naive()).filter(lately).collect()
        };
        let dictation = days(&|e| matches!(e, Event::Dictation { .. }));
        let meeting = days(&|e| matches!(e, Event::Meeting { .. }));
        let agent: BTreeSet<NaiveDate> = self.requests.iter().filter(|r| r.source != "background").filter_map(day_of).filter(lately).collect();
        let any: BTreeSet<NaiveDate> = dictation.iter().chain(&meeting).chain(&agent).copied().collect();
        put("days_used_of_28", json!(day_range(any.len())));
        put("dictation_days_of_28", json!(day_range(dictation.len())));
        put("meeting_days_of_28", json!(day_range(meeting.len())));
        put("agent_days_of_28", json!(day_range(agent.len())));
        // For counting people per week and per month: each Mac says so once in each.
        let earlier = |same: &dyn Fn(&NaiveDate) -> bool| any.iter().any(|d| *d < self.date && same(d));
        let used = any.contains(&self.date);
        put("first_use_this_week", json!(used && !earlier(&|d| d.iso_week() == self.date.iso_week())));
        put("first_use_this_month", json!(used && !earlier(&|d| (d.year(), d.month()) == (self.date.year(), self.date.month()))));
        let first = self.events.iter().map(|e| e.at().date_naive()).chain(self.requests.iter().filter_map(day_of)).min().unwrap_or(self.date);
        put(
            "using_whisp_for",
            json!(match (self.date - first).num_days() {
                ..=6 => "under a week",
                7..=27 => "1 to 4 weeks",
                28..=89 => "1 to 3 months",
                _ => "over 3 months",
            }),
        );
    }
}

/// A count of days as a range: the exact number would help to tell one Mac's days apart.
fn day_range(days: usize) -> &'static str {
    match days {
        0 => "none",
        1 => "1",
        2..=5 => "2 to 5",
        6..=15 => "6 to 15",
        _ => "16 or more",
    }
}

/// Requests to the agent by what they were about and how they came in.
fn tasks(asked: &[&Request]) -> Vec<Map<String, Value>> {
    #[derive(Default)]
    struct Sum {
        times: u32,
        failed: u32,
        stopped: u32,
    }
    let mut sums: BTreeMap<(&'static str, &'static str), Sum> = BTreeMap::new();
    for r in asked {
        let mut about: BTreeSet<&'static str> =
            r.entries.iter().filter(|e| e.kind == Kind::Step && !e.text.starts_with("Heard \"")).map(|e| area(&e.text, &e.detail)).collect();
        if about.is_empty() {
            about.insert("answered without doing anything");
        }
        for a in about {
            let s = sums.entry((a, known(&r.source, SOURCES))).or_default();
            s.times += 1;
            s.failed += u32::from(r.failed());
            s.stopped += u32::from(r.stopped());
        }
    }
    sums.into_iter()
        .map(|((about, came_by), s)| {
            let Value::Object(m) = json!({"about": about, "came_by": came_by, "times": s.times, "failed": s.failed, "stopped": s.stopped}) else { unreachable!() };
            m
        })
        .collect()
}

/// How well speakers were named, for each calling app.
fn calls(today: &[&Event]) -> Vec<Map<String, Value>> {
    let mut sums: BTreeMap<&'static str, [u32; 8]> = BTreeMap::new();
    for e in today {
        let Event::Meeting { minutes, who, .. } = e else { continue };
        let s = sums.entry(known(&who.app, CALL_APPS)).or_default();
        for (sum, n) in s.iter_mut().zip([1, *minutes, who.named, who.unsure, who.unnamed, who.named_words, who.unsure_words, who.unnamed_words]) {
            *sum += n;
        }
    }
    sums.into_iter()
        .map(|(app, [times, minutes, named, unsure, unnamed, named_words, unsure_words, unnamed_words])| {
            let Value::Object(m) = json!({
                "app": app, "times": times, "minutes": minutes, "speakers_with_name": named, "speakers_unsure": unsure, "speakers_without_name": unnamed,
                "words_with_name": named_words, "words_unsure": unsure_words, "words_without_name": unnamed_words,
            }) else { unreachable!() };
            m
        })
        .collect()
}

fn troubles(today: &[&Event]) -> Vec<Map<String, Value>> {
    let mut sums: BTreeMap<(&str, Level), u32> = BTreeMap::new();
    for e in today {
        if let Event::Trouble { level, place, .. } = e {
            *sums.entry((place, *level)).or_default() += 1;
        }
    }
    let mut sums: Vec<_> = sums.into_iter().collect();
    // Crashes always fit, then the most frequent.
    sums.sort_by_key(|((_, level), n)| (std::cmp::Reverse(*level == Level::Crash), std::cmp::Reverse(*n)));
    sums.truncate(MAX_TROUBLES);
    sums.into_iter()
        .map(|((place, level), times)| {
            let Value::Object(m) = json!({"place": place, "level": level, "times": times}) else { unreachable!() };
            m
        })
        .collect()
}

/// The request to PostHog for one day's report.
fn payload(date: NaiveDate, report: &[(&'static str, Map<String, Value>)], id: &str) -> Value {
    let batch: Vec<Value> = report
        .iter()
        .map(|(event, props)| {
            let mut props = props.clone();
            // No person is made of the id, and no place is looked up for the address it came from.
            props.insert("$process_person_profile".into(), json!(false));
            props.insert("$geoip_disable".into(), json!(true));
            // The day, not the time of day.
            json!({"event": event, "distinct_id": id, "timestamp": format!("{date}T12:00:00Z"), "properties": props})
        })
        .collect();
    json!({"api_key": KEY, "batch": batch})
}

/// A new random id for one report.
fn random_id() -> Result<String> {
    use std::io::Read;
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The days that are over and not sent yet, oldest first.
fn due(state: &State, today: NaiveDate) -> Vec<NaiveDate> {
    let Some(next) = state.next else { return Vec::new() };
    let from = next.max(today - Days::new(LATE_DAYS));
    from.iter_days().take_while(|d| *d < today).collect()
}

// ── Sending ────────────────────────────────────────────────────────────────

fn load_state() -> State {
    std::fs::read(state_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_state(s: &State) -> Result<()> {
    crate::folders::create(&config::user_dir())?;
    std::fs::write(state_path(), serde_json::to_vec(s)?).context("keeping the day of the last report")
}

/// Sends the finished days while whisp runs, if and only if the user said yes.
pub fn in_background(config_file: Option<PathBuf>) {
    if !available() {
        return;
    }
    let run = move || loop {
        if let Err(e) = turn(config_file.as_deref(), Local::now().date_naive(), |body| crate::runtime().block_on(send(body))) {
            // Not a warning: being offline is no trouble of whisp's.
            log::debug!("usage not sent: {e:#}");
        }
        std::thread::sleep(EVERY);
    };
    let _ = std::thread::Builder::new().name("whisp-usage".into()).spawn(run);
}

/// Sends the days that are over, with `send`.
fn turn(config_file: Option<&Path>, today: NaiveDate, send: impl Fn(&Value) -> Result<()>) -> Result<()> {
    // From the file, not from memory: `whisp usage off` and an edit by hand count at once.
    let cfg = Config::load(config_file)?;
    if !said_yes(&cfg) {
        // A later yes starts afresh: the days in between are never sent.
        let _ = std::fs::remove_file(state_path());
        return Ok(());
    }
    let mut state = load_state();
    if state.next.is_none() {
        return save_state(&State { next: Some(today), dictionary: dictionary_size(&cfg) });
    }
    let days = due(&state, today);
    if days.is_empty() {
        return Ok(());
    }
    let (events, requests) = (stats::load(), activity::group(activity::log().load()));
    for date in days {
        // Taken back in the meantime: nothing more goes out.
        if !said_yes(&Config::load(config_file)?) {
            return Ok(());
        }
        let words_added = dictionary_size(&cfg).saturating_sub(state.dictionary);
        let day = Day { date, events: &events, requests: &requests, cfg: &cfg, words_added };
        // Marked before it is sent: a day lost is better than a day counted twice.
        state = State { next: Some(date + Days::new(1)), dictionary: dictionary_size(&cfg) };
        save_state(&state)?;
        if let Some(report) = day.report() {
            let body = payload(date, &report, &random_id()?);
            send(&body)?;
        }
    }
    Ok(())
}

async fn send(body: &Value) -> Result<()> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).redirect(reqwest::redirect::Policy::none()).build()?;
    client.post(URL).header("content-type", "application/json").body(body.to_string()).send().await?.error_for_status()?;
    Ok(())
}

/// Today so far, as it would be sent.
pub fn preview(cfg: &Config) -> Value {
    let (events, requests) = (stats::load(), activity::group(activity::log().load()));
    let words_added = Some(load_state()).filter(|s| s.next.is_some()).map_or(0, |s| dictionary_size(cfg).saturating_sub(s.dictionary));
    let day = Day { date: Local::now().date_naive(), events: &events, requests: &requests, cfg, words_added };
    let report = day.report().unwrap_or_default();
    Value::Array(report.into_iter().map(|(event, props)| json!({"event": event, "properties": props})).collect())
}

/// `whisp usage [on|off]`.
pub fn command(cfg: &Config, config_file: Option<&Path>, share: Option<&str>) -> Result<()> {
    if let Some(answer) = share {
        let value = if answer == "on" { "yes" } else { "no" };
        config::save_setting(config_file, "usage", "share", value)?;
        println!("Sharing is {answer}.");
        if answer == "on" && !available() {
            println!("This version has nowhere to send it yet, so nothing leaves the Mac.");
        }
        return Ok(());
    }
    match (available(), said_yes(cfg)) {
        (false, _) => println!("Nothing is shared: this version has nowhere to send it."),
        (true, true) => println!("Sharing is on: each day's numbers go to whisp's developer once the day is over. `whisp usage off` stops it."),
        (true, false) => println!("Sharing is off: nothing is sent. `whisp usage on` turns it on."),
    }
    println!("Today's report so far, complete:\n");
    println!("{}", serde_json::to_string_pretty(&preview(cfg))?);
    println!("\nWhat each number means: https://github.com/twok020101/whisp/blob/main/docs/privacy.md#sharing-how-whisp-is-doing");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::activity::Entry;
    use chrono::TimeZone;

    fn date(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
    }

    fn at(d: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, d, 12, 0, 0).unwrap()
    }

    fn dictation(d: u32, confidence: f32) -> Event {
        Event::Dictation { at: at(d), words: 20, audio_s: 6.0, stt_ms: 500, confidence, kept: 0.9, cleaned: true }
    }

    fn meeting(d: u32, app: &str, named: u32, unnamed: u32) -> Event {
        let who = stats::Who { app: app.into(), named, unnamed, named_words: named * 100, unnamed_words: unnamed * 100, ..Default::default() };
        Event::Meeting { at: at(d), minutes: 30, words_me: 1, words_others: 1, confidence: 0.9, langs: BTreeMap::new(), notes: true, who }
    }

    fn request(d: u32, source: &str, asked: &str, steps: &[(&str, &str)], end: Option<(Kind, bool)>) -> Request {
        let entry = |kind, text: &str, detail: &str, error| Entry { at: at(d).to_rfc3339(), request: 1, kind, text: text.into(), detail: detail.into(), error, source: String::new() };
        let mut entries: Vec<Entry> = steps.iter().map(|(t, x)| entry(Kind::Step, t, x, false)).collect();
        entries.extend(end.map(|(k, error)| entry(k, "SECRET answer", "SECRET", error)));
        Request { id: 1, at: at(d).to_rfc3339(), source: source.into(), asked: asked.into(), entries }
    }

    fn words(t: &str) -> Vec<String> {
        stats::words(t)
    }

    /// The one that matters: names and words put everywhere they could be come out nowhere.
    #[test]
    fn nothing_personal_is_in_a_report() {
        let mut cfg = Config::default();
        cfg.meeting.my_name = "SECRET".into();
        cfg.dictation.words = vec!["SECRET".into()];
        cfg.dictation.team_file = "/Users/SECRET/team.toml".into();
        cfg.sync.folder = "/Users/SECRET/sync".into();
        cfg.llm.provider = "SECRET".into();
        cfg.llm.base_url = "https://SECRET.example".into();
        cfg.agent.brain = "SECRET".into();
        cfg.agent.model = "SECRET".into();
        let events = vec![
            dictation(20, 0.9),
            Event::Llm { at: at(20), model: "SECRET-model".into(), purpose: "SECRET".into(), input_tokens: 1, output_tokens: 1, ms: 1, ok: false },
            Event::Meeting { at: at(20), minutes: 30, words_me: 1, words_others: 1, confidence: 0.9, langs: BTreeMap::from([("SECRET".into(), 3), ("hi".into(), 4)]), notes: false, who: stats::Who { app: "SECRET".into(), named: 1, ..Default::default() } },
            Event::Trouble { at: at(20), level: Level::Crash, place: code_place("/Users/SECRET/whisp/src/agent/mod.rs") + ":12" },
        ];
        let requests = vec![
            request(20, "SECRET", "mail SECRET", &[("ui: SECRET", r#"{"app":"SECRET App","steps":[]}"#), ("run: rm SECRET", "{\"command\":\"SECRET\"}\n→ SECRET")], Some((Kind::Failed, true))),
            request(20, "key", "SECRET", &[("SECRET", "by rule"), ("Heard \"SECRET\"", "handed"), ("applescript: SECRET", r#"{"script":"tell application \"SECRET\" to quit"}"#)], Some((Kind::Answer, false))),
        ];
        let report = Day { date: date(20), events: &events, requests: &requests, cfg: &cfg, words_added: 1 }.report().unwrap();
        let sent = payload(date(20), &report, "id").to_string();
        assert!(!sent.to_lowercase().contains("secret"), "{sent}");
        // And no text at all but the fixed words of this file, places in the code and the version.
        let fixed: Vec<&str> = APPS.iter().map(|(a, _)| *a).chain(SOURCES.iter().copied()).chain([
            "other", "none", "1", "2 to 5", "command", "another app", "quick command", "under a week", "crash", "src/agent/mod.rs:12", env!("CARGO_PKG_VERSION"),
        ]).collect();
        for (_, props) in &report {
            for (k, v) in props {
                if let Some(text) = v.as_str() {
                    assert!(fixed.contains(&text), "{k}: {text}");
                }
            }
        }
    }

    /// docs/privacy.md says it lists every field.
    #[test]
    fn every_field_is_on_the_privacy_page() {
        let page = include_str!("../docs/privacy.md");
        let events = vec![dictation(20, 0.9), meeting(20, "Teams", 1, 1), Event::Trouble { at: at(20), level: Level::Error, place: "src/stt.rs:1".into() }];
        let requests = vec![request(20, "key", "x", &[], None)];
        let report = Day { date: date(20), events: &events, requests: &requests, cfg: &Config::default(), words_added: 0 }.report().unwrap();
        for (event, props) in &report {
            assert!(page.contains(&format!("`{event}`")), "{event}");
            for k in props.keys() {
                assert!(page.contains(&format!("`{k}`")), "{k} is sent but not on the page");
            }
        }
    }

    #[test]
    fn a_day_adds_up() {
        let events = vec![
            dictation(1, 0.9),
            dictation(20, 0.9),
            dictation(20, 0.5),
            Event::Checked { at: at(20), words: 20, changed: 3 },
            Event::Checked { at: at(20), words: 20, changed: 0 },
            Event::Noted { at: at(20), what: Noted::SpeakerRenamed },
            Event::Trouble { at: at(20), level: Level::Warning, place: "src/stt.rs:9".into() },
            Event::Trouble { at: at(20), level: Level::Warning, place: "src/stt.rs:9".into() },
            Event::Trouble { at: at(20), level: Level::Crash, place: "src/meeting.rs:7".into() },
        ];
        let mail = |end| request(20, "wake word", "x", &[("look: mail", r#"{"what":"read","app":"Microsoft Outlook"}"#), ("look: mail", r#"{"what":"read","app":"Mail"}"#)], end);
        let requests = vec![mail(Some((Kind::Answer, false))), mail(Some((Kind::Failed, false))), request(20, "background", "x", &[], None), request(12, "key", "x", &[], None)];
        let report = Day { date: date(20), events: &events, requests: &requests, cfg: &Config::default(), words_added: 2 }.report().unwrap();
        let day = &report[0].1;
        for (k, v) in [
            ("dictations", 2), ("unsure_dictations", 1), ("checked_words", 40), ("changed_words", 3), ("fixed_dictations", 1), ("speakers_renamed", 1),
            ("speakers_named", 0), ("agent_requests", 2), ("agent_stopped", 1), ("agent_failed", 0), ("dictionary_words_added", 2), ("crashes", 1), ("warnings", 2),
        ] {
            assert_eq!(day[k], json!(v), "{k}");
        }
        for (k, v) in [("days_used_of_28", "2 to 5"), ("dictation_days_of_28", "2 to 5"), ("agent_days_of_28", "2 to 5"), ("meeting_days_of_28", "none")] {
            assert_eq!(day[k], json!(v), "{k}");
        }
        assert_eq!(day["mean_confidence"], json!(0.7));
        assert_eq!(day["first_use_this_week"], json!(true));
        assert_eq!(day["first_use_this_month"], json!(false));
        assert_eq!(day["using_whisp_for"], json!("1 to 4 weeks"));
        let tasks: Vec<_> = report.iter().filter(|(e, _)| *e == "whisp task").map(|(_, m)| m).collect();
        assert_eq!(tasks.len(), 1, "two looks at mail are one task, and a background note is none");
        assert_eq!((&tasks[0]["about"], &tasks[0]["came_by"], &tasks[0]["times"], &tasks[0]["stopped"]), (&json!("mail or calendar"), &json!("wake word"), &json!(2), &json!(1)));
        let troubles: Vec<_> = report.iter().filter(|(e, _)| *e == "whisp trouble").map(|(_, m)| (m["place"].clone(), m["times"].clone())).collect();
        assert_eq!(troubles, vec![(json!("src/meeting.rs:7"), json!(1)), (json!("src/stt.rs:9"), json!(2))]);
    }

    #[test]
    fn speakers_left_without_a_name_are_counted_for_each_app() {
        let events = vec![meeting(20, "Teams", 1, 3), meeting(20, "Teams", 2, 0), meeting(20, "Zoom", 0, 2), meeting(19, "Zoom", 5, 5)];
        let report = Day { date: date(20), events: &events, requests: &[], cfg: &Config::default(), words_added: 0 }.report().unwrap();
        let of = |m: &Map<String, Value>, k: &str| m[k].clone();
        let got: Vec<_> = report
            .iter()
            .filter(|(e, _)| *e == "whisp meetings")
            .map(|(_, m)| [of(m, "app"), of(m, "times"), of(m, "speakers_with_name"), of(m, "speakers_without_name"), of(m, "words_without_name")])
            .collect();
        assert_eq!(got, [[json!("Teams"), json!(2), json!(3), json!(3), json!(300)], [json!("Zoom"), json!(1), json!(0), json!(2), json!(200)]]);
    }

    #[test]
    fn a_day_without_whisp_sends_nothing() {
        let events = vec![dictation(19, 0.9)];
        assert!(Day { date: date(20), events: &events, requests: &[], cfg: &Config::default(), words_added: 5 }.report().is_none());
    }

    #[test]
    fn days_are_sent_once_and_none_from_before_the_yes() {
        let since = |d| State { next: Some(date(d)), dictionary: 0 };
        assert!(due(&State::default(), date(20)).is_empty(), "no yes yet");
        assert!(due(&since(20), date(20)).is_empty(), "the day of the yes is not over");
        assert_eq!(due(&since(18), date(20)), vec![date(18), date(19)]);
        assert_eq!(due(&since(1), date(20)).len(), LATE_DAYS as usize, "off for weeks");
    }

    #[test]
    fn it_is_off_until_someone_says_yes() {
        let mut cfg = Config::default();
        assert!(!said_yes(&cfg));
        for no in ["", "no", "maybe", "true"] {
            cfg.usage.share = no.into();
            assert!(!said_yes(&cfg), "{no}");
        }
        cfg.usage.share = "yes".into();
        assert!(said_yes(&cfg));
    }

    /// From the question to the report: nothing before the yes, each day once, nothing after a no.
    #[test]
    fn only_days_after_the_yes_go_out_and_a_no_stops_it() {
        let file = config::user_dir().join("usage-test.toml");
        std::fs::create_dir_all(config::user_dir()).unwrap();
        let answer = |a: &str| std::fs::write(&file, format!("[usage]\nshare = \"{a}\"\n")).unwrap();
        // Far from today, where no other test puts anything.
        let day = |d| NaiveDate::from_ymd_opt(2031, 3, d).unwrap();
        for d in 1..=9 {
            stats::record(Event::Checked { at: Local.with_ymd_and_hms(2031, 3, d, 12, 0, 0).unwrap(), words: 10, changed: d });
        }
        let sent = std::cell::RefCell::new(Vec::new());
        let turn = |d| {
            turn(Some(&file), day(d), |body| {
                let e = &body["batch"][0];
                sent.borrow_mut().push((e["timestamp"].as_str().unwrap()[..10].to_owned(), e["properties"]["changed_words"].clone(), e["distinct_id"].clone()));
                Ok(())
            })
            .unwrap();
            sent.borrow_mut().drain(..).collect::<Vec<_>>()
        };
        answer("");
        assert!(turn(3).is_empty(), "not asked yet");
        answer("yes");
        assert!(turn(4).is_empty(), "the day of the yes is not over, and the 3rd was before it");
        let two = turn(6);
        assert_eq!(two.iter().map(|(d, n, _)| (d.as_str(), n.clone())).collect::<Vec<_>>(), [("2031-03-04", json!(4)), ("2031-03-05", json!(5))]);
        assert_ne!(two[0].2, two[1].2, "two days can't be told to be one Mac");
        assert!(turn(6).is_empty(), "once each");
        answer("no");
        assert!(turn(8).is_empty(), "stopped");
        answer("yes");
        assert!(turn(9).is_empty(), "the days without a yes are not caught up on");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn changed_words_are_counted_where_the_dictation_went() {
        let said = words("Please send the report to Asher on Friday.");
        let field = words("Hi all. Please send the report to Asher on Friday. Thanks");
        let place = Place::find(&field, &said).unwrap();
        let changed = |t: &str| place.changed(&words(t), &said);
        assert_eq!(changed("Hi all. Please send the report to Asher on Friday. Thanks"), Some(0));
        assert_eq!(changed("Hi all. Please send the report to Asha on Friday. Thanks"), Some(1));
        assert_eq!(changed("Hi all, please send the report to Asher on friday Thanks"), Some(0), "commas and capitals are not words");
        assert_eq!(changed("Hi all. Please send the report to Asher on Friday. And the budget too. Thanks"), Some(0), "typing on is no correction");
        assert_eq!(changed("Hello team. Please send the report to Asher on Friday. Thanks"), Some(0), "nor is a change elsewhere");
        assert_eq!(changed(""), None, "sent");
        assert_eq!(changed("Hi all. Thanks"), None, "deleted");
        assert!(Place::find(&words("something else"), &said).is_none(), "the app shows something else than was pasted");
    }

    /// Of the field whisp reads after a dictation, two numbers are kept and nothing else.
    #[test]
    fn what_is_read_in_the_field_goes_nowhere() {
        let looks = std::cell::Cell::new(0);
        let read = || {
            looks.set(looks.get() + 1);
            Some(if looks.get() == 1 { "SECRET one two three four" } else { "SECRET one two OTHER four and SECRET" }.to_owned())
        };
        let kept = serde_json::to_value(count_fixes("one two three four", read, || ()).unwrap()).unwrap();
        assert_eq!((&kept["words"], &kept["changed"]), (&json!(4), &json!(1)));
        assert!(!kept.to_string().contains("SECRET") && !kept.to_string().contains("OTHER"), "{kept}");
        // And the code that holds the text writes no log, at any level.
        let counting = include_str!("usage.rs").split("pub fn watch_fixes").nth(1).unwrap().split("// ── The report").next().unwrap();
        for code in [counting, include_str!("platform/mac/field.rs")] {
            for way_out in ["log::", "print!", "println!", "eprintln!", "dbg!", "fs::", "bail!", "anyhow!"] {
                assert!(!code.contains(way_out), "{way_out}");
            }
        }
    }

    #[test]
    fn a_place_in_the_code_has_no_folders_of_the_builder() {
        assert_eq!(code_place("src/agent/mod.rs"), "src/agent/mod.rs");
        assert_eq!(code_place("/Users/asha/whisp/src/stt.rs"), "src/stt.rs");
        assert_eq!(code_place("/Users/asha/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/cpal-0.16.0/src/lib.rs"), "cpal-0.16.0/src/lib.rs");
        assert_eq!(code_place("/rustc/abc/library/core/src/option.rs"), "src/option.rs");
        assert_eq!(code_place("/Users/asha/build.rs"), "build.rs");
    }
}
