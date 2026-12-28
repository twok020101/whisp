//! Usage log for long-term decisions: what was dictated, which calls were recorded, which
//! models were called, with tokens, latency and estimated cost. One JSON object per line in
//! `~/Library/Application Support/whisp/stats.jsonl`. Counts and timings only, never text.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use chrono::{DateTime, Duration, Local};
use serde::{Deserialize, Serialize};

use crate::config::{user_dir, Price};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Dictation {
        at: DateTime<Local>,
        words: u32,
        audio_s: f32,
        stt_ms: u32,
        /// Whisper's mean token probability, 0–1.
        confidence: f32,
        /// Share of spoken words the cleanup kept as they were, 0–1 (1 without cleanup).
        kept: f32,
        cleaned: bool,
    },
    Meeting {
        at: DateTime<Local>,
        minutes: u32,
        words_me: u32,
        words_others: u32,
        confidence: f32,
        /// Languages heard, e.g. {"en": 120, "hi": 40} in lines.
        langs: BTreeMap<String, u32>,
        notes: bool,
        /// How well the others were named (not in meetings saved before 2.10).
        #[serde(default)]
        who: Who,
    },
    Llm {
        at: DateTime<Local>,
        model: String,
        /// "cleanup", "notes", "test".
        purpose: String,
        input_tokens: u32,
        output_tokens: u32,
        ms: u32,
        ok: bool,
    },
    /// A dictation looked at again after it was pasted: how many of its words you changed.
    Checked { at: DateTime<Local>, words: u32, changed: u32 },
    /// Something you put right, or a part of whisp you used. Never what it was about.
    Noted { at: DateTime<Local>, what: Noted },
    /// A warning, an error or a crash: where in whisp's code, never the message.
    Trouble { at: DateTime<Local>, level: Level, place: String },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Noted {
    /// A voice whisp had only numbered was given its name.
    SpeakerNamed,
    /// A name whisp had given was changed to another.
    SpeakerRenamed,
    /// "No, the other file" while the agent worked.
    AgentCorrected,
    RoomMeeting,
    /// A coding agent read the meeting notes (`whisp mcp`).
    NotesRead,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Warning,
    Error,
    Crash,
}

impl Event {
    pub fn at(&self) -> DateTime<Local> {
        match self {
            Event::Dictation { at, .. }
            | Event::Meeting { at, .. }
            | Event::Llm { at, .. }
            | Event::Checked { at, .. }
            | Event::Noted { at, .. }
            | Event::Trouble { at, .. } => *at,
        }
    }
}

/// How the other people in a meeting came out: counts, no names.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Who {
    /// The calling app ("Teams", "Zoom"), "room", or empty when it is none whisp knows.
    pub app: String,
    /// Voices with a name, voices with a name whisp wasn't sure of ("Asha?"), and voices left as
    /// "Speaker 1" or "Others".
    pub named: u32,
    #[serde(default)]
    pub unsure: u32,
    pub unnamed: u32,
    /// Words said by each of the three.
    pub named_words: u32,
    #[serde(default)]
    pub unsure_words: u32,
    pub unnamed_words: u32,
}

static WRITE: Mutex<()> = Mutex::new(());

pub fn path() -> PathBuf {
    user_dir().join("stats.jsonl")
}

/// Appends one event. Failures are logged, never raised: stats must not break dictation.
pub fn record(event: Event) {
    let _guard = WRITE.lock();
    let p = path();
    let result = (|| -> std::io::Result<()> {
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p)?;
        writeln!(f, "{}", serde_json::to_string(&event).unwrap_or_default())
    })();
    if let Err(e) = result {
        log::debug!("stats not written: {e}");
    }
}

pub fn note(what: Noted) {
    record(Event::Noted { at: Local::now(), what });
}

pub fn load() -> Vec<Event> {
    std::fs::read_to_string(path())
        .map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
        .unwrap_or_default()
}

/// Put before the name of a model that runs on this Mac: it costs nothing.
pub const LOCAL: &str = "local/";

/// Price per million tokens for a model: your `[prices]` entry if any (the exact ID, else the
/// longest entry contained in it), else LiteLLM's price list as ccusage reads it (see prices.rs).
/// The flag says the price came from your settings.
pub fn price_for(model: &str, configured: &BTreeMap<String, Price>) -> Option<(Price, bool)> {
    if let Some(p) = configured.get(model) {
        return Some((p.clone(), true));
    }
    if let Some((_, p)) = configured.iter().filter(|(k, _)| model.contains(k.as_str())).max_by_key(|(k, _)| k.len()) {
        return Some((p.clone(), true));
    }
    if model.starts_with(LOCAL) {
        return Some((Price { input: 0.0, output: 0.0 }, false));
    }
    crate::prices::lookup(model, &crate::prices::table()).map(|(input, output)| (Price { input, output }, false))
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ModelUse {
    pub calls: u32,
    pub failures: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_ms: u64,
    /// None when no price is known.
    pub cost_usd: Option<f64>,
    pub price_from_config: bool,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Summary {
    pub dictations: u32,
    pub dictated_words: u64,
    pub dictated_audio_s: f64,
    pub mean_confidence: Option<f32>,
    pub mean_kept: Option<f32>,
    pub cleaned_share: Option<f32>,
    pub mean_stt_ms: Option<u32>,
    pub meetings: u32,
    pub meeting_minutes: u64,
    pub meeting_words: u64,
    pub meetings_with_notes: u32,
    pub langs: BTreeMap<String, u32>,
    pub models: BTreeMap<String, ModelUse>,
    pub cost_usd: f64,
    pub unpriced_calls: u32,
}

/// Aggregates the events since `since` (all when None).
pub fn summarize(events: &[Event], since: Option<DateTime<Local>>, prices: &BTreeMap<String, Price>) -> Summary {
    let mut s = Summary::default();
    let (mut conf, mut conf_n, mut kept, mut cleaned, mut stt_ms) = (0f64, 0u32, 0f64, 0u32, 0u64);
    for e in events.iter().filter(|e| since.is_none_or(|t| e.at() >= t)) {
        match e {
            Event::Dictation { words, audio_s, stt_ms: ms, confidence, kept: k, cleaned: c, .. } => {
                s.dictations += 1;
                s.dictated_words += u64::from(*words);
                s.dictated_audio_s += f64::from(*audio_s);
                conf += f64::from(*confidence);
                conf_n += 1;
                kept += f64::from(*k);
                cleaned += u32::from(*c);
                stt_ms += u64::from(*ms);
            }
            Event::Meeting { minutes, words_me, words_others, langs, notes, confidence, .. } => {
                s.meetings += 1;
                s.meeting_minutes += u64::from(*minutes);
                s.meeting_words += u64::from(*words_me) + u64::from(*words_others);
                s.meetings_with_notes += u32::from(*notes);
                if *confidence > 0.0 {
                    conf += f64::from(*confidence);
                    conf_n += 1;
                }
                for (l, n) in langs {
                    *s.langs.entry(l.clone()).or_default() += n;
                }
            }
            Event::Llm { model, input_tokens, output_tokens, ms, ok, .. } => {
                let m = s.models.entry(model.clone()).or_default();
                m.calls += 1;
                m.failures += u32::from(!ok);
                m.input_tokens += u64::from(*input_tokens);
                m.output_tokens += u64::from(*output_tokens);
                m.total_ms += u64::from(*ms);
            }
            Event::Checked { .. } | Event::Noted { .. } | Event::Trouble { .. } => {}
        }
    }
    if conf_n > 0 {
        s.mean_confidence = Some((conf / f64::from(conf_n)) as f32);
    }
    if s.dictations > 0 {
        let n = f64::from(s.dictations);
        s.mean_kept = Some((kept / n) as f32);
        s.cleaned_share = Some((f64::from(cleaned) / n) as f32);
        s.mean_stt_ms = Some((stt_ms as f64 / n) as u32);
    }
    for (model, m) in s.models.iter_mut() {
        match price_for(model, prices) {
            Some((p, from_config)) => {
                let cost = m.input_tokens as f64 / 1e6 * p.input + m.output_tokens as f64 / 1e6 * p.output;
                m.cost_usd = Some(cost);
                m.price_from_config = from_config;
                s.cost_usd += cost;
            }
            None => s.unpriced_calls += m.calls,
        }
    }
    s
}

/// Per day, oldest first, for the last `days` days ending today: (dictated words, meeting minutes).
pub fn daily(events: &[Event], days: usize, today: chrono::NaiveDate) -> Vec<(chrono::NaiveDate, u64, u64)> {
    let mut out: Vec<(chrono::NaiveDate, u64, u64)> =
        (0..days).rev().map(|i| (today - chrono::Days::new(i as u64), 0, 0)).collect();
    for e in events {
        let day = e.at().date_naive();
        let Some(slot) = out.iter_mut().find(|d| d.0 == day) else { continue };
        match e {
            Event::Dictation { words, .. } => slot.1 += u64::from(*words),
            Event::Meeting { minutes, .. } => slot.2 += u64::from(*minutes),
            _ => {}
        }
    }
    out
}

pub fn since_days(days: i64) -> DateTime<Local> {
    Local::now() - Duration::days(days)
}

/// The words of a text, lower-cased, without punctuation.
pub fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// How many of the words of `a` are still in `b`, in order (longest common subsequence).
pub fn kept_words(a: &[String], b: &[String]) -> usize {
    let mut prev = vec![0usize; b.len() + 1];
    for x in a {
        let mut cur = vec![0usize; b.len() + 1];
        for (j, y) in b.iter().enumerate() {
            cur[j + 1] = if x == y { prev[j] + 1 } else { cur[j].max(prev[j + 1]) };
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Share of the spoken words that the cleanup left in place.
pub fn kept_share(raw: &str, cleaned: &str) -> f32 {
    let a = words(raw);
    if a.is_empty() {
        return 1.0;
    }
    kept_words(&a, &words(cleaned)) as f32 / a.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn llm(model: &str, i: u32, o: u32, ok: bool) -> Event {
        Event::Llm { at: Local::now(), model: model.into(), purpose: "cleanup".into(), input_tokens: i, output_tokens: o, ms: 400, ok }
    }

    #[test]
    fn kept_share_counts_surviving_words() {
        assert_eq!(kept_share("um so we ship friday", "So we ship Friday."), 0.8);
        assert_eq!(kept_share("", "x"), 1.0);
        assert_eq!(kept_share("hello world", "hello world"), 1.0);
    }

    #[test]
    fn summary_adds_up_and_prices() {
        let ev = vec![
            Event::Dictation { at: Local::now(), words: 10, audio_s: 4.0, stt_ms: 600, confidence: 0.9, kept: 0.8, cleaned: true },
            Event::Dictation { at: Local::now(), words: 20, audio_s: 6.0, stt_ms: 800, confidence: 0.7, kept: 1.0, cleaned: false },
            Event::Meeting { at: Local::now(), minutes: 30, words_me: 100, words_others: 300, confidence: 0.0, langs: BTreeMap::from([("hi".into(), 5)]), notes: true, who: Who::default() },
            llm("global.anthropic.claude-haiku-5-5", 1_000_000, 0, true),
            llm("some.other-model", 10, 10, false),
        ];
        let s = summarize(&ev, None, &BTreeMap::new());
        assert_eq!(s.dictations, 2);
        assert_eq!(s.dictated_words, 30);
        assert!((s.mean_confidence.unwrap() - 0.8).abs() < 1e-6);
        assert_eq!(s.mean_kept, Some(0.9));
        assert_eq!(s.meetings, 1);
        assert_eq!(s.meeting_words, 400);
        assert!((s.cost_usd - 0.10).abs() < 1e-9);
        assert_eq!(s.unpriced_calls, 1);
        assert_eq!(s.models["some.other-model"].failures, 1);
    }

    #[test]
    fn configured_price_wins() {
        let prices = BTreeMap::from([("haiku".to_string(), Price { input: 1.0, output: 1.0 })]);
        let (p, cfg) = price_for("global.anthropic.claude-haiku-5-5", &prices).unwrap();
        assert!(cfg);
        assert_eq!(p.input, 1.0);
        assert!(price_for("unknown", &BTreeMap::new()).is_none());
    }

    #[test]
    fn events_round_trip_as_json() {
        let e = llm("m", 1, 2, true);
        let line = serde_json::to_string(&e).unwrap();
        assert!(line.contains("\"kind\":\"llm\""));
        assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), e);
    }

    #[test]
    fn daily_counts_land_on_their_day() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let at = |d: u32| chrono::NaiveDate::from_ymd_opt(2026, 12, d).unwrap().and_hms_opt(10, 0, 0).unwrap().and_local_timezone(Local).unwrap();
        let events = vec![
            Event::Dictation { at: at(15), words: 10, audio_s: 1.0, stt_ms: 1, confidence: 0.9, kept: 1.0, cleaned: false },
            Event::Dictation { at: at(14), words: 5, audio_s: 1.0, stt_ms: 1, confidence: 0.9, kept: 1.0, cleaned: false },
            Event::Meeting { at: at(15), minutes: 30, words_me: 1, words_others: 1, confidence: 0.9, langs: Default::default(), notes: true, who: Who::default() },
            Event::Dictation { at: at(1), words: 99, audio_s: 1.0, stt_ms: 1, confidence: 0.9, kept: 1.0, cleaned: false },
        ];
        let d = daily(&events, 3, today);
        assert_eq!(d.len(), 3);
        assert_eq!((d[2].1, d[2].2), (10, 30));
        assert_eq!(d[1].1, 5);
        assert_eq!(d[0].1, 0);
    }
}
