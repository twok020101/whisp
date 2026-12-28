//! Reading the saved meeting notes back, for `whisp notes` and the MCP server (`whisp mcp`)
//! that lets coding agents such as Claude Code and Codex look up meetings.
//!
//! Notes are the Markdown files whisp writes into `[meeting] notes_dir`: a title, a byline
//! with the date and length, the model's notes, then the full transcript. A recording still
//! running has a `<name>.live.txt` beside them with the lines heard so far (one that was cut off
//! leaves it behind, see `recover.rs`). Everything here
//! only reads those files: no model is loaded, nothing leaves the Mac, nothing is changed.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde::Serialize;

use crate::recover::{self, LIVE};

/// One saved meeting (or the recording running now, with `live`).
#[derive(Debug, Clone, Serialize)]
pub struct Meeting {
    /// The file name without `.md`, e.g. "2026-12-17 1030 Standup". Unique, and what the
    /// other commands and tools take.
    pub id: String,
    pub title: String,
    /// "2026-12-17 10:30" (from the byline, else from the file name).
    pub date: String,
    pub minutes: Option<u64>,
    pub speakers: Vec<String>,
    /// Whether the model wrote notes above the transcript.
    pub has_notes: bool,
    pub live: bool,
    #[serde(skip)]
    pub path: PathBuf,
}

/// A meeting's contents.
#[derive(Debug, Clone, Default)]
pub struct Contents {
    /// The model's notes (summary, decisions, action items), as Markdown.
    pub notes: String,
    /// Transcript lines, `[mm:ss] Speaker (lang): text`.
    pub transcript: Vec<String>,
}

/// What part of a meeting to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Part {
    #[default]
    All,
    Notes,
    Transcript,
}

impl Part {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s.trim().to_lowercase().as_str() {
            "" | "all" | "both" => Part::All,
            "notes" | "summary" => Part::Notes,
            "transcript" => Part::Transcript,
            other => bail!("unknown part \"{other}\" (use all, notes or transcript)"),
        })
    }
}

/// Filters for a transcript.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub speaker: Option<String>,
    /// Seconds from the start of the recording.
    pub from_s: Option<u64>,
    pub to_s: Option<u64>,
}

/// All meetings in `dir`, newest first. The live recording, if any, comes first.
pub fn list(dir: &Path) -> Vec<Meeting> {
    load(dir, |m, _| m)
}

/// Every meeting with its contents, in the same order. Each file is read once.
pub fn read_all(dir: &Path) -> Vec<(Meeting, Contents)> {
    load(dir, |m, c| (m, c))
}

/// Reads every meeting, keeping what `keep` makes of each, so a list never holds all transcripts.
fn load<T>(dir: &Path, keep: impl Fn(Meeting, Contents) -> T) -> Vec<T> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<((bool, String, std::time::SystemTime), T)> = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        let unfinished = name.ends_with(LIVE);
        if !unfinished && !name.ends_with(".md") {
            continue;
        }
        let live = unfinished && recover::being_recorded(&path);
        // A leftover beside its note would be the same meeting twice.
        if unfinished && !live && path.with_file_name(name.replace(LIVE, ".md")).exists() {
            continue;
        }
        let modified = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        if let Some((m, c)) = describe(&path, live) {
            out.push(((m.live, m.id.clone(), modified), keep(m, c)));
        }
    }
    // File names start with the date, so they sort by time; the file's age breaks ties.
    out.sort_by(|(a, _), (b, _)| b.cmp(a));
    out.into_iter().map(|(_, t)| t).collect()
}

/// The files of meetings from before `day`, for deleting them (`keep.rs`). Only files whisp wrote:
/// the folder may hold notes of your own.
pub fn before(dir: &Path, day: chrono::NaiveDate) -> Vec<PathBuf> {
    let old = |m: &Meeting| {
        let date = split_stem(&m.id).0.and_then(|d| d[..10].parse::<chrono::NaiveDate>().ok());
        date.is_some_and(|d| d < day) && !m.live
    };
    let ours = |m: &Meeting| m.path.to_string_lossy().ends_with(LIVE) || std::fs::read_to_string(&m.path).is_ok_and(|t| t.lines().take(5).any(|l| l.ends_with(BY_WHISP)));
    list(dir).into_iter().filter(|m| old(m) && ours(m)).map(|m| m.path).collect()
}

/// How the byline of a note whisp wrote ends.
const BY_WHISP: &str = "recorded by whisp_";

fn describe(path: &Path, live: bool) -> Option<(Meeting, Contents)> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let unfinished = name.ends_with(LIVE);
    let id = name.strip_suffix(if unfinished { LIVE } else { ".md" })?.to_owned();
    let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned();
    let (stem_date, stem_title) = split_stem(&id);
    if unfinished {
        let transcript = live_lines(&text);
        let m = Meeting {
            title: stem_title.unwrap_or(&id).to_owned(),
            date: stem_date.unwrap_or_default(),
            minutes: None,
            speakers: speakers(&transcript),
            has_notes: false,
            live,
            path: path.to_owned(),
            id,
        };
        return Some((m, Contents { notes: String::new(), transcript }));
    }
    let title = text
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("# "))
        .map(|t| t.trim().to_owned())
        .or_else(|| stem_title.map(str::to_owned))
        .unwrap_or_else(|| id.clone());
    let (date, minutes) = byline(&text).unwrap_or((stem_date.unwrap_or_default(), None));
    let c = parse(&text);
    let m = Meeting {
        title,
        date,
        minutes,
        speakers: speakers(&c.transcript),
        has_notes: !c.notes.trim().is_empty() && !c.notes.contains("No AI notes"),
        live: false,
        path: path.to_owned(),
        id,
    };
    Some((m, c))
}

/// "2026-12-17 1030 Standup" → ("2026-12-17 10:30", "Standup").
pub fn split_stem(id: &str) -> (Option<String>, Option<&str>) {
    let mut parts = id.splitn(3, ' ');
    let (Some(day), Some(hm)) = (parts.next(), parts.next()) else { return (None, None) };
    let day_ok = day.len() == 10 && day.as_bytes()[4] == b'-' && day.as_bytes()[7] == b'-';
    let hm_ok = hm.len() == 4 && hm.chars().all(|c| c.is_ascii_digit());
    if !day_ok || !hm_ok {
        return (None, None);
    }
    (Some(format!("{day} {}:{}", &hm[..2], &hm[2..])), parts.next())
}

/// The byline `_2026-12-17 10:30 · 42 min · recorded by whisp_`.
pub fn byline(md: &str) -> Option<(String, Option<u64>)> {
    let line = md.lines().take(5).find(|l| l.starts_with('_') && l.contains(" · "))?;
    let inner = line.trim().trim_matches('_');
    let mut parts = inner.split(" · ");
    let date = parts.next()?.trim().to_owned();
    let minutes = parts.next().and_then(|p| p.trim().strip_suffix(" min")).and_then(|n| n.trim().parse().ok());
    Some((date, minutes))
}

/// The notes and transcript of a saved note.
pub fn parse(md: &str) -> Contents {
    let transcript = crate::transcript::parse_note(md).map(|(_, t)| t).unwrap_or_default();
    let body_start = md.find("_\n\n").map(|i| i + 3).unwrap_or_else(|| md.find('\n').map(|i| i + 1).unwrap_or(0));
    let body_end = md.find("## Transcript").unwrap_or(md.len()).max(body_start);
    Contents {
        notes: md[body_start..body_end].trim().to_owned(),
        transcript: transcript.lines().filter(|l| !l.trim().is_empty()).map(str::to_owned).collect(),
    }
}

/// A live file's transcript lines (name alerts written into it are left out).
pub fn live_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_alert = false;
    for l in text.lines() {
        if l.starts_with("--- ") && l.ends_with(" ---") {
            in_alert = true;
        } else if l == "---" {
            in_alert = false;
        } else if !in_alert && l.starts_with('[') {
            out.push(l.to_owned());
        }
    }
    out
}

/// Reads a meeting's contents.
pub fn read(m: &Meeting) -> Result<Contents> {
    let text = String::from_utf8_lossy(&std::fs::read(&m.path)?).into_owned();
    Ok(if m.path.to_string_lossy().ends_with(LIVE) { Contents { notes: String::new(), transcript: live_lines(&text) } } else { parse(&text) })
}

fn speakers(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in lines {
        if let Some(who) = line_speaker(l) {
            if !out.iter().any(|s| s == who) {
                out.push(who.to_owned());
            }
        }
    }
    out
}

/// The speaker of a `[mm:ss] Speaker (lang): text` line.
pub fn line_speaker(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    let rest = &rest[rest.find("] ")? + 2..];
    let head = &rest[..rest.find(": ")?];
    Some(match head.rfind(" (") {
        Some(i) if head.ends_with(')') => &head[..i],
        _ => head,
    })
}

/// Seconds into the recording of a `[mm:ss]` or `[h:mm:ss]` line.
pub fn line_seconds(line: &str) -> Option<u64> {
    let stamp = line.strip_prefix('[')?.split(']').next()?;
    parse_clock(stamp)
}

/// "12:30" → 750, "1:02:03" → 3723, "90" → 90.
pub fn parse_clock(s: &str) -> Option<u64> {
    let mut total = 0u64;
    for part in s.trim().split(':') {
        total = total * 60 + part.trim().parse::<u64>().ok()?;
    }
    Some(total)
}

/// Finds a meeting by id, "latest", or words of its title or id.
pub fn find(dir: &Path, query: &str) -> Result<Meeting> {
    let all = list(dir);
    if all.is_empty() {
        bail!("no meeting notes in {} yet", dir.display());
    }
    let q = query.trim();
    if q.is_empty() || matches!(q.to_lowercase().as_str(), "latest" | "last" | "newest") {
        return all.into_iter().find(|m| !m.live).ok_or_else(|| anyhow::anyhow!("no finished meeting yet (one is being recorded)"));
    }
    if matches!(q.to_lowercase().as_str(), "live" | "now" | "current") {
        return all.into_iter().find(|m| m.live).ok_or_else(|| anyhow::anyhow!("no meeting is being recorded right now"));
    }
    if let Some(m) = all.iter().find(|m| m.id == q) {
        return Ok(m.clone());
    }
    let words: Vec<String> = q.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let hits: Vec<&Meeting> = all
        .iter()
        .filter(|m| {
            let hay = format!("{} {} {}", m.id, m.title, m.date).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect();
    match hits.as_slice() {
        [] => bail!("no meeting matches \"{q}\" (list them with `whisp notes list`)"),
        [one] => Ok((*one).clone()),
        many => {
            // A date or title shared by several: the newest is almost always the one meant,
            // unless it is the live one and a finished one also matches.
            let names: Vec<String> = many.iter().take(6).map(|m| format!("\"{}\"", m.id)).collect();
            bail!("{} meetings match \"{q}\": {}{}; give more of the name", many.len(), names.join(", "), if many.len() > 6 { ", …" } else { "" })
        }
    }
}

/// Keeps meetings from `since` (a "YYYY-MM-DD" date or a number of days back) and until a date.
pub fn in_range(m: &Meeting, since: Option<&str>, until: Option<&str>) -> bool {
    let day = m.date.get(..10).unwrap_or("");
    let since = since.map(resolve_day);
    let until = until.map(resolve_day);
    since.is_none_or(|s| day >= s.as_str()) && until.is_none_or(|u| day <= u.as_str())
}

/// "2026-12-01" stays; "7" (days back), "today", "yesterday" become dates.
fn resolve_day(s: &str) -> String {
    let s = s.trim();
    let today = chrono::Local::now().date_naive();
    let back = match s.to_lowercase().as_str() {
        "today" => Some(0),
        "yesterday" => Some(1),
        _ => s.trim_end_matches('d').parse::<i64>().ok(),
    };
    match back {
        Some(n) => (today - chrono::Duration::days(n)).format("%Y-%m-%d").to_string(),
        None => s.to_owned(),
    }
}

/// The transcript lines kept by a filter.
pub fn filter_lines<'a>(lines: &'a [String], f: &Filter) -> Vec<&'a str> {
    let speaker = f.speaker.as_deref().map(str::to_lowercase);
    lines
        .iter()
        .filter(|l| {
            let who_ok = speaker.as_deref().is_none_or(|s| line_speaker(l).is_some_and(|w| w.to_lowercase().contains(s)));
            let at = line_seconds(l);
            let from_ok = f.from_s.is_none_or(|from| at.is_none_or(|a| a >= from));
            let to_ok = f.to_s.is_none_or(|to| at.is_none_or(|a| a <= to));
            who_ok && from_ok && to_ok
        })
        .map(String::as_str)
        .collect()
}

/// A meeting rendered as text for a person or an agent: a header, then the parts asked for.
pub fn render(m: &Meeting, c: &Contents, part: Part, f: &Filter) -> String {
    let mut out = header(m);
    if part != Part::Transcript {
        out.push_str("\n## Notes\n\n");
        if m.live {
            out.push_str("(Still recording: notes are written when the meeting ends.)\n");
        } else if c.notes.is_empty() {
            out.push_str("(none)\n");
        } else {
            out.push_str(&c.notes);
            out.push('\n');
        }
    }
    if part != Part::Notes {
        let lines = filter_lines(&c.transcript, f);
        let filtered = f.speaker.is_some() || f.from_s.is_some() || f.to_s.is_some();
        out.push_str("\n## Transcript");
        if filtered {
            out.push_str(&format!(" ({} of {} lines)", lines.len(), c.transcript.len()));
        }
        out.push_str("\n\n");
        if lines.is_empty() {
            out.push_str("(no lines)\n");
        }
        for l in lines {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

/// A meeting's one-paragraph header.
pub fn header(m: &Meeting) -> String {
    let mut out = format!("# {}\n\nid: {}\ndate: {}\n", m.title, m.id, m.date);
    if let Some(n) = m.minutes {
        out.push_str(&format!("length: {n} min\n"));
    }
    if m.live {
        out.push_str("status: recording now\n");
    }
    if !m.speakers.is_empty() {
        out.push_str(&format!("speakers: {}\n", m.speakers.join(", ")));
    }
    out
}

/// One line found by [`search`].
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub id: String,
    pub title: String,
    pub date: String,
    /// "title", "notes" or "transcript".
    pub part: &'static str,
    pub line: String,
}

/// Lines that hold every word of `query` (case-insensitive), newest meetings first.
pub fn search(dir: &Path, query: &str, f: &Filter, since: Option<&str>, until: Option<&str>, limit: usize) -> Vec<Hit> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let has_all = |s: &str| {
        let s = s.to_lowercase();
        words.iter().all(|w| s.contains(w.as_str()))
    };
    let mut hits = Vec::new();
    for m in list(dir).into_iter().filter(|m| in_range(m, since, until)) {
        let Ok(c) = read(&m) else { continue };
        let mut push = |part: &'static str, line: &str| {
            hits.push(Hit { id: m.id.clone(), title: m.title.clone(), date: m.date.clone(), part, line: line.trim().to_owned() });
        };
        if f.speaker.is_none() {
            if has_all(&m.title) {
                push("title", &m.title);
            }
            for l in c.notes.lines().filter(|l| !l.trim().is_empty() && has_all(l)) {
                push("notes", l);
            }
        }
        for l in filter_lines(&c.transcript, f).into_iter().filter(|l| has_all(l)) {
            push("transcript", l);
        }
        if hits.len() >= limit {
            break;
        }
    }
    hits.truncate(limit);
    hits
}

/// Cuts text to `max` characters from `offset`, saying where to go on from.
pub fn page(text: &str, offset: usize, max: usize) -> String {
    let total = text.chars().count();
    if offset == 0 && total <= max {
        return text.to_owned();
    }
    let start = offset.min(total);
    // Cut at a line end where one is near, so lines stay whole.
    let chunk: String = text.chars().skip(start).take(max).collect();
    let mut end = start + chunk.chars().count();
    let mut chunk = chunk;
    if end < total {
        if let Some(i) = chunk.rfind('\n') {
            if i > chunk.len() / 2 {
                chunk.truncate(i + 1);
                end = start + chunk.chars().count();
            }
        }
    }
    let mut out = chunk;
    if end < total {
        out.push_str(&format!("\n[… {} more characters: ask again with offset {end}]\n", total - end));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("whisp-notes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn note(title: &str, date: &str, notes: Option<&str>, transcript: &str) -> String {
        crate::transcript::note_markdown(title, date, 30, notes, transcript)
    }

    /// The live recording lasts as long as the file returned.
    fn sample(d: &Path) -> std::fs::File {
        let t1 = "[00:05] Kshitij: Morning all\n[01:10] Asha Verma (en): The Wakanda release slips to Friday\n[02:00] Kshitij: I will tell the client\n";
        std::fs::write(d.join("2026-12-15 1000 Standup.md"), note("Standup", "2026-12-15 10:00", Some("## Summary\n\n- Release moves to Friday\n\n## Action items\n\n- Kshitij: tell the client"), t1)).unwrap();
        let t2 = "[00:10] Speaker 1 (hi): नमस्ते\n[1:00:02] Rohit: Budget is approved\n";
        std::fs::write(d.join("2026-12-16 1500 Budget review.md"), note("Budget review", "2026-12-16 15:00", None, t2)).unwrap();
        std::fs::write(d.join("2026-12-16 1500 Budget review.voices.json"), "{}").unwrap();
        let mut live = recover::create_live(&d.join("2026-12-17 0930 Design sync.live.txt")).unwrap();
        std::io::Write::write_all(&mut live, b"[00:01] Kshitij: Can you hear me\n--- Asha said your name ---\nShe asked about Wakanda\n---\n[00:20] Asha Verma: Yes\n").unwrap();
        live
    }

    #[test]
    fn lists_newest_first_with_the_live_recording_on_top() {
        let d = dir("list");
        let _live = sample(&d);
        let all = list(&d);
        let ids: Vec<&str> = all.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["2026-12-17 0930 Design sync", "2026-12-16 1500 Budget review", "2026-12-15 1000 Standup"]);
        assert!(all[0].live);
        assert_eq!(all[0].date, "2026-12-17 09:30");
        assert_eq!(all[0].speakers, ["Kshitij", "Asha Verma"]);
        assert_eq!(all[2].title, "Standup");
        assert_eq!(all[2].minutes, Some(30));
        assert_eq!(all[2].speakers, ["Kshitij", "Asha Verma"]);
        assert!(all[2].has_notes);
        assert!(!all[1].has_notes, "the 'no AI notes' placeholder isn't notes");
    }

    #[test]
    fn finds_by_id_words_latest_and_live() {
        let d = dir("find");
        let _live = sample(&d);
        assert_eq!(find(&d, "latest").unwrap().id, "2026-12-16 1500 Budget review");
        assert_eq!(find(&d, "live").unwrap().id, "2026-12-17 0930 Design sync");
        assert_eq!(find(&d, "standup").unwrap().id, "2026-12-15 1000 Standup");
        assert_eq!(find(&d, "2026-12-16 budget").unwrap().id, "2026-12-16 1500 Budget review");
        assert!(find(&d, "2026-12").unwrap_err().to_string().contains("3 meetings match"));
        assert!(find(&d, "retro").is_err());
    }

    #[test]
    fn reads_notes_and_transcript_and_filters_lines() {
        let d = dir("read");
        let _live = sample(&d);
        let m = find(&d, "standup").unwrap();
        let c = read(&m).unwrap();
        assert!(c.notes.starts_with("## Summary"));
        assert!(c.notes.contains("tell the client"));
        assert_eq!(c.transcript.len(), 3);
        let only_asha = filter_lines(&c.transcript, &Filter { speaker: Some("asha".into()), ..Default::default() });
        assert_eq!(only_asha, ["[01:10] Asha Verma (en): The Wakanda release slips to Friday"]);
        let window = filter_lines(&c.transcript, &Filter { from_s: Some(60), to_s: Some(120), ..Default::default() });
        assert_eq!(window.len(), 2);
        let text = render(&m, &c, Part::Transcript, &Filter::default());
        assert!(!text.contains("## Notes"));
        assert!(text.contains("speakers: Kshitij, Asha Verma"));
        let live = read(&find(&d, "live").unwrap()).unwrap();
        assert_eq!(live.transcript, ["[00:01] Kshitij: Can you hear me", "[00:20] Asha Verma: Yes"], "alerts are left out");
    }

    #[test]
    fn searches_titles_notes_and_transcripts() {
        let d = dir("search");
        let _live = sample(&d);
        let hits = search(&d, "wakanda", &Filter::default(), None, None, 20);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].part, "transcript");
        let hits = search(&d, "friday", &Filter::default(), None, None, 20);
        assert_eq!(hits.iter().map(|h| h.part).collect::<Vec<_>>(), ["notes", "transcript"]);
        assert!(search(&d, "friday", &Filter { speaker: Some("kshitij".into()), ..Default::default() }, None, None, 20).is_empty());
        assert_eq!(search(&d, "budget", &Filter::default(), Some("2026-12-16"), None, 20).len(), 2);
        assert!(search(&d, "friday", &Filter::default(), Some("2026-12-16"), None, 20).is_empty());
        assert_eq!(search(&d, "kshitij", &Filter::default(), None, None, 2).len(), 2, "limit holds");
    }

    #[test]
    fn clocks_and_pages() {
        assert_eq!(parse_clock("12:30"), Some(750));
        assert_eq!(parse_clock("1:02:03"), Some(3723));
        assert_eq!(line_seconds("[1:00:02] Rohit: Budget"), Some(3602));
        assert_eq!(line_speaker("[00:10] Speaker 1 (hi): नमस्ते"), Some("Speaker 1"));
        let text = "line one\nline two\nline three\n";
        assert_eq!(page(text, 0, 100), text);
        let first = page(text, 0, 14);
        assert!(first.starts_with("line one\n") && first.contains("offset 9"), "{first}");
        assert!(page(text, 9, 100).starts_with("line two"));
    }

    #[test]
    fn day_ranges() {
        let m = Meeting { id: String::new(), title: String::new(), date: "2026-12-16 15:00".into(), minutes: None, speakers: vec![], has_notes: false, live: false, path: PathBuf::new() };
        assert!(in_range(&m, Some("2026-12-16"), Some("2026-12-16")));
        assert!(!in_range(&m, Some("2026-12-17"), None));
        assert!(in_range(&m, None, Some("2026-12-31")));
    }
}
