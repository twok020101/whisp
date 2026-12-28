//! Tasks and deadlines from meetings: who took what on, by when, and where it was said.
//!
//! The saved note is the only copy. Its "Action items" lines hold everything:
//!
//! `- [ ] Send the price list — Asha, by Friday (2026-03-06) [12:40]`
//!
//! Ticking a task writes `[x]` there, and giving it an owner or a day changes that line, so an
//! edit made in any text editor counts too. Notes from before whisp wrote the day and the time
//! are read as far as they go. A day is only given when the words name one: anything else stays
//! as it was said. `tidy` checks what the model wrote, before the note is saved.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use anyhow::{bail, Context, Result};
use chrono::{Datelike, Duration, NaiveDate, Weekday};
use serde::Serialize;

use crate::notes::{self, Contents, Meeting};
use crate::room::ROOM;
use crate::transcript::OTHERS;

/// A task someone took, or a deadline that came up and nobody took (`owner` is then `None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Task {
    /// Names the task until its line changes.
    pub id: String,
    pub meeting: String,
    pub meeting_title: String,
    /// "2026-12-28 10:30".
    pub meeting_date: String,
    pub text: String,
    pub owner: Option<String>,
    /// False for a guessed name ("Asha?", given here without the "?"), a voice with no name, and
    /// no owner.
    pub owner_sure: bool,
    /// Whether it is the note taker's.
    pub mine: bool,
    /// "2026-12-30", when the words name a day.
    pub due: Option<String>,
    /// The deadline as it was said: "by Wednesday", "after the release".
    pub due_said: Option<String>,
    /// "12:40" into the recording.
    pub at: Option<String>,
    /// The transcript line it was said in, after the one before it.
    pub said: Vec<String>,
    pub done: bool,
    /// Who was in the meeting, by name, to pick an owner from.
    pub people: Vec<String>,
}

/// What to change about a task. What is `None` stays.
#[derive(Debug, Clone, Default)]
pub struct Change {
    pub done: Option<bool>,
    pub text: Option<String>,
    /// An empty name: nobody.
    pub owner: Option<String>,
    /// "2026-12-30". Empty: no deadline.
    pub due: Option<String>,
    /// It is no task: its line goes.
    pub drop: bool,
}

/// How long before a task's line the line before it still belongs to the same exchange.
const SAME_EXCHANGE_S: u64 = 60;

/// The tasks of the `limit` newest meetings in `dir`, newest meeting first.
pub fn list(dir: &Path, limit: usize, my_name: &str) -> Vec<Task> {
    notes::list(dir)
        .iter()
        .filter(|m| m.has_notes)
        .take(limit)
        .filter_map(|m| Some(in_meeting(m, &notes::read(m).ok()?, my_name)))
        .flatten()
        .collect()
}

/// The tasks of one meeting, in the order of its note.
pub fn in_meeting(m: &Meeting, c: &Contents, my_name: &str) -> Vec<Task> {
    let people: Vec<String> = m.speakers.iter().map(|s| s.trim_end_matches('?')).filter(|s| known(s)).map(str::to_owned).collect();
    let met = day(&m.date);
    let mut seen: Vec<u64> = Vec::new();
    task_lines(&c.notes)
        .map(|(_, line)| {
            let l = Line::parse(line, &m.speakers, met);
            let id = id_of(&m.id, line, &mut seen);
            let owners: Vec<&str> = l.owner.iter().flat_map(|o| o.split(", ")).collect();
            let mine = owners.iter().any(|o| same(o, my_name));
            // Named by hand since the notes were written: the transcript has the name without "?".
            let sure = |o: &str| !o.ends_with('?') || m.speakers.iter().any(|s| s == o.trim_end_matches('?'));
            let owner_sure = !owners.is_empty() && owners.iter().all(|o| known(o) && sure(o));
            Task {
                id,
                meeting: m.id.clone(),
                meeting_title: m.title.clone(),
                meeting_date: m.date.clone(),
                text: l.text,
                owner_sure,
                mine,
                owner: l.owner.map(|o| o.replace('?', "")),
                due: l.due.map(|d| d.to_string()),
                due_said: l.said,
                said: l.at.as_deref().map(|at| words_at(&c.transcript, at)).unwrap_or_default(),
                at: l.at,
                done: l.done,
                people: people.clone(),
            }
        })
        .collect()
}

/// Changes a task in its note. Gives its new id, or nothing when it was dropped.
pub fn change(dir: &Path, id: &str, change: &Change) -> Result<Option<String>> {
    let (meeting, _) = id.rsplit_once('#').context("not a task")?;
    let m = notes::list(dir).into_iter().find(|m| m.id == meeting && !m.live).context("the task's meeting is gone")?;
    let md = std::fs::read_to_string(&m.path).with_context(|| format!("reading {}", m.path.display()))?;
    let end = md.find("## Transcript").unwrap_or(md.len());
    let (head, transcript) = md.split_at(end);
    let mut seen: Vec<u64> = Vec::new();
    let found = task_lines(head).map(|(i, line)| (i, line, id_of(meeting, line, &mut seen))).enumerate().find(|(_, (_, _, i))| i == id);
    let Some((nth, (at, line, _))) = found else { bail!("this task changed in its note meanwhile") };
    let new = if change.drop {
        String::new()
    } else {
        let mut l = Line::parse(line, &m.speakers, day(&m.date));
        l.apply(change)?;
        l.write(line)
    };
    // The whole line goes with a dropped task.
    let after = at + line.len();
    let after = if change.drop && head[after..].starts_with('\n') { after + 1 } else { after };
    let new_head = format!("{}{new}{}", &head[..at], &head[after..]);
    // Beside it and then over it, so a full disk can't cost the note.
    let tmp = m.path.with_extension("md.tmp");
    // (A copy first: the note keeps the rights it has.)
    let write = || std::fs::copy(&m.path, &tmp).and_then(|_| std::fs::write(&tmp, format!("{new_head}{transcript}"))).and_then(|()| std::fs::rename(&tmp, &m.path));
    write().with_context(|| format!("writing {}", m.path.display()))?;
    let mut seen: Vec<u64> = Vec::new();
    let now = task_lines(&new_head).map(|(_, line)| id_of(meeting, line, &mut seen)).nth(nth);
    Ok(now.filter(|_| !change.drop))
}

/// The model's notes with their tasks put right: plain words get the day they name, whatever the
/// model counted; words that name no single day get none; and a guessed speaker ("Asha?" in the
/// transcript) stays a guess.
pub fn tidy(md: &str, transcript: &str, date: &str) -> String {
    let mut speakers: Vec<String> = Vec::new();
    for s in transcript.lines().filter_map(notes::line_speaker) {
        if !speakers.iter().any(|x| x == s) {
            speakers.push(s.to_owned());
        }
    }
    let met = day(date);
    let mut out = md.to_owned();
    // From the end, so the places of the lines before stay right.
    for (at, line) in task_lines(md).collect::<Vec<_>>().into_iter().rev() {
        let was = Line::parse(line, &speakers, met);
        let mut l = was.clone();
        l.due = met.and_then(|met| {
            let said = l.said.as_deref().unwrap_or("");
            day_said(said, met).or(written_day(line).filter(|d| !vague(&words(said)) && *d >= met && *d <= met + Duration::days(800)))
        });
        l.owner = l.owner.map(|owners| {
            let mark = |o: &str| {
                let guess = format!("{o}?");
                if speakers.contains(&guess) && !speakers.iter().any(|s| s == o) { guess } else { o.to_owned() }
            };
            owners.split(", ").map(mark).collect::<Vec<_>>().join(", ")
        });
        if l != was || l.due != written_day(line) {
            out.replace_range(at..at + line.len(), &l.write(line));
        }
    }
    out
}

/// The day of "2026-12-28 10:30".
pub fn day(date: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(date.get(..10)?, "%Y-%m-%d").ok()
}

/// The lines under "Action items", with where each starts in `md`.
fn task_lines(md: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    let mut inside = false;
    md.split_inclusive('\n').filter_map(move |raw| {
        let at = start;
        start += raw.len();
        let line = raw.trim_end_matches(['\n', '\r']);
        if line.starts_with('#') {
            inside = line.to_lowercase().contains("action item");
            return None;
        }
        let (_, body) = bullet(line)?;
        let empty = matches!(body.trim().trim_end_matches('.').to_lowercase().as_str(), "" | "none" | "none stated" | "n/a");
        (inside && !empty).then_some((at, line))
    })
}

/// Whether a bullet is ticked, and its words.
fn bullet(line: &str) -> Option<(bool, &str)> {
    let l = line.trim_start();
    let l = l.strip_prefix("- ").or_else(|| l.strip_prefix("* "))?.trim_start();
    Some(match l.get(..3) {
        Some("[ ]") => (false, l[3..].trim()),
        Some("[x]" | "[X]") => (true, l[3..].trim()),
        _ => (false, l.trim()),
    })
}

/// A task's name: its meeting and its words, whether ticked or not. The second of two equal lines
/// gets another.
fn id_of(meeting: &str, line: &str, seen: &mut Vec<u64>) -> String {
    let mut h = DefaultHasher::new();
    bullet(line).map(|(_, words)| words).hash(&mut h);
    let words = h.finish();
    let before = seen.iter().filter(|s| **s == words).count();
    seen.push(words);
    if before == 0 { format!("{meeting}#{words:016x}") } else { format!("{meeting}#{words:016x}-{before}") }
}

fn same(a: &str, b: &str) -> bool {
    a.trim_end_matches('?').trim().to_lowercase() == b.trim_end_matches('?').trim().to_lowercase()
}

/// Whether a label is somebody's name.
fn known(label: &str) -> bool {
    let l = label.trim_end_matches('?').trim();
    let voice = l.strip_prefix("Speaker").is_some_and(|n| n.trim().chars().all(|c| c.is_ascii_digit()));
    !l.is_empty() && !voice && !l.eq_ignore_ascii_case(OTHERS) && !l.eq_ignore_ascii_case(ROOM)
}

/// A task line taken apart.
#[derive(Debug, Clone, Default, PartialEq)]
struct Line {
    done: bool,
    text: String,
    owner: Option<String>,
    said: Option<String>,
    due: Option<NaiveDate>,
    at: Option<String>,
}

impl Line {
    fn parse(line: &str, speakers: &[String], met: Option<NaiveDate>) -> Line {
        let (done, mut rest) = bullet(line).unwrap_or((false, line));
        let mut out = Line { done, ..Line::default() };
        // From the end: the time, then the owner and the deadline, and what is left is the task.
        if let Some((before, stamp)) = rest.strip_suffix(']').and_then(|r| r.rsplit_once('[')) {
            if stamp.contains(':') && notes::parse_clock(stamp).is_some() {
                out.at = Some(stamp.trim().to_owned());
                rest = before.trim_end();
            }
        }
        let Some((text, tail)) = [" — ", " – "].iter().filter_map(|dash| rest.rsplit_once(dash)).max_by_key(|(text, _)| text.len()) else {
            out.text = rest.to_owned();
            return out;
        };
        out.text = text.trim().to_owned();
        let tail = tail.trim().trim_end_matches('.');
        let (tail, written) = split_day(tail).map_or((tail, None), |(before, d)| (before, Some(d)));
        let mut parts: Vec<&str> = tail.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
        let mut owners: Vec<&str> = Vec::new();
        while let Some(p) = parts.first().copied() {
            let name = p.trim_matches('*');
            let speaker = speakers.iter().any(|s| same(s, name));
            // The first part is the owner, unless it can only be a deadline. More names may follow.
            let another = name.split_whitespace().all(|w| w.chars().all(char::is_alphabetic) && w.starts_with(char::is_uppercase));
            if !speaker && (is_deadline(name, met) || (!owners.is_empty() && !another)) {
                break;
            }
            owners.push(name);
            parts.remove(0);
        }
        let nobody = |o: &str| matches!(o.to_lowercase().as_str(), "no owner" | "nobody" | "unassigned" | "none" | "no one" | "owner not stated" | "not stated" | "unknown");
        out.owner = Some(owners.join(", ")).filter(|o| !o.is_empty() && !nobody(o));
        out.said = Some(parts.join(", ")).filter(|s| !matches!(s.to_lowercase().as_str(), "" | "no deadline" | "no date" | "not stated"));
        // The day in the note counts, since a person may have put it there.
        out.due = written.or_else(|| day_said(out.said.as_deref()?, met?));
        out
    }

    fn apply(&mut self, c: &Change) -> Result<()> {
        if let Some(done) = c.done {
            self.done = done;
        }
        if let Some(text) = &c.text {
            let text = one_line(text);
            anyhow::ensure!(!text.is_empty(), "the task is empty");
            self.text = text;
        }
        if let Some(owner) = &c.owner {
            self.owner = Some(one_line(owner)).filter(|o| !o.is_empty());
        }
        if let Some(due) = &c.due {
            self.due = match due.trim() {
                "" => None,
                d => Some(NaiveDate::parse_from_str(d, "%Y-%m-%d").context("the day must look like 2026-12-30")?),
            };
            // The words said no longer hold; the day in words nobody can misread takes their place.
            self.said = self.due.map(|d| format!("by {}", d.format("%-d %B %Y")));
        }
        Ok(())
    }

    /// The line again, as far in as `old` was.
    fn write(&self, old: &str) -> String {
        let indent = &old[..old.len() - old.trim_start().len()];
        let mut s = format!("{indent}- [{}] {}", if self.done { 'x' } else { ' ' }, self.text);
        // A dash in the task itself would otherwise read as the one before an owner.
        let dash = self.text.contains(" — ") || self.text.contains(" – ");
        if dash || self.owner.is_some() || self.said.is_some() || self.due.is_some() {
            s.push_str(" — ");
            s.push_str(self.owner.as_deref().unwrap_or("no owner"));
            if let Some(said) = &self.said {
                s.push_str(&format!(", {said}"));
            }
            if let Some(due) = self.due {
                s.push_str(&format!(" ({due})"));
            }
        }
        if let Some(at) = &self.at {
            s.push_str(&format!(" [{at}]"));
        }
        s
    }
}

/// "by Friday (2026-03-06)" → "by Friday" and that day.
fn split_day(s: &str) -> Option<(&str, NaiveDate)> {
    let (before, date) = s.strip_suffix(')')?.rsplit_once('(')?;
    Some((before.trim_end(), NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok()?))
}

/// The day a line has in brackets, before its time.
fn written_day(line: &str) -> Option<NaiveDate> {
    let line = line.trim_end();
    let line = line.strip_suffix(']').and_then(|l| l.rsplit_once('[')).map_or(line, |(before, _)| before.trim_end());
    split_day(line.trim_end_matches('.')).map(|(_, d)| d)
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The transcript line at `at`, after the one before it when that was just before.
fn words_at(transcript: &[String], at: &str) -> Vec<String> {
    let Some(at) = notes::parse_clock(at) else { return Vec::new() };
    // A model may name a time inside a line, which starts earlier.
    let Some(i) = transcript.iter().rposition(|l| notes::line_seconds(l).is_some_and(|s| s <= at)) else { return Vec::new() };
    let start = |i: usize| notes::line_seconds(&transcript[i]).unwrap_or(0);
    let from = if i > 0 && start(i) - start(i - 1).min(start(i)) <= SAME_EXCHANGE_S { i - 1 } else { i };
    transcript[from..=i].to_vec()
}

const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];

fn month(word: &str) -> Option<u32> {
    MONTHS.iter().position(|m| *m == word || (word.len() >= 3 && word.len() <= 4 && m.starts_with(word))).map(|i| i as u32 + 1)
}

/// Whether these words, where an owner would stand, are a deadline.
fn is_deadline(words: &str, met: Option<NaiveDate>) -> bool {
    let w = words.to_lowercase();
    let first = w.split_whitespace().next().unwrap_or("");
    let weekday = first.len() >= 3 && first.parse::<Weekday>().is_ok();
    matches!(first, "by" | "before" | "after" | "until" | "till" | "within" | "in" | "on" | "next" | "this" | "end" | "eod" | "asap" | "due" | "today" | "tomorrow" | "tonight" | "immediately")
        || weekday
        || day_said(words, met.unwrap_or_default()).is_some()
}

fn words(said: &str) -> Vec<String> {
    said.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// Whether words leave the day open: "next week", "after the release", "Tuesday or Wednesday".
fn vague(words: &[String]) -> bool {
    let after = words.iter().any(|w| w == "after") && !words.iter().any(|w| w == "tomorrow");
    after || words.iter().any(|w| matches!(w.as_str(), "next" | "last" | "every" | "or" | "following" | "soon"))
}

/// The day that plain words name, counted from the meeting's. Nothing for words that could mean
/// several days ("next week", "next Friday", "Friday" said on a Friday).
fn day_said(said: &str, met: NaiveDate) -> Option<NaiveDate> {
    let all = words(said);
    let words: Vec<&str> = all.iter().map(String::as_str).collect();
    let has = |w: &str| words.contains(&w);
    let run = |ws: &[&str]| words.windows(ws.len()).any(|x| x == ws);
    if run(&["day", "after", "tomorrow"]) {
        return Some(met + Duration::days(2));
    }
    if vague(&all) || has("after") {
        return None;
    }
    if has("tomorrow") {
        return Some(met + Duration::days(1));
    }
    if has("today") || has("tonight") || has("eod") || run(&["end", "of", "day"]) || run(&["end", "of", "the", "day"]) {
        return Some(met);
    }
    // "before the year closes", "by the end of the month", "end of January".
    let last_of = |y: i32, m: u32| NaiveDate::from_ymd_opt(if m == 12 { y + 1 } else { y }, m % 12 + 1, 1).and_then(|d| d.pred_opt());
    if words.iter().any(|w| matches!(*w, "end" | "ends" | "close" | "closes")) {
        if has("year") {
            return last_of(met.year(), 12);
        }
        if has("month") {
            return last_of(met.year(), met.month());
        }
        if let (Some(m), false) = (words.iter().find_map(|w| month(w)), words.iter().any(|w| w.starts_with(|c: char| c.is_ascii_digit()))) {
            return last_of(met.year() + i32::from(m < met.month()), m);
        }
    }
    // "15 January", "January 15th", with or without a year.
    for (i, w) in words.iter().enumerate() {
        let Some(m) = month(w) else { continue };
        let number = |w: Option<&&str>| w.and_then(|w| w.trim_end_matches(|c: char| c.is_alphabetic()).parse::<u32>().ok()).filter(|d| (1..=31).contains(d));
        let before = i.checked_sub(1).and_then(|j| number(words.get(j))).or_else(|| (i >= 2 && words[i - 1] == "of").then(|| number(words.get(i - 2))).flatten());
        let Some(d) = before.or_else(|| number(words.get(i + 1))) else { continue };
        if let Some(year) = words.iter().filter(|w| w.len() == 4).find_map(|w| w.parse::<i32>().ok()) {
            return NaiveDate::from_ymd_opt(year, m, d);
        }
        // The one still to come.
        return [met.year(), met.year() + 1].into_iter().filter_map(|y| NaiveDate::from_ymd_opt(y, m, d)).find(|x| *x >= met);
    }
    let weekdays: Vec<Weekday> = words.iter().filter(|w| w.len() >= 3).filter_map(|w| w.parse().ok()).collect();
    if let ([w], false) = (&weekdays[..], has("week")) {
        let ahead = (7 + w.num_days_from_monday() as i64 - met.weekday().num_days_from_monday() as i64) % 7;
        return (ahead > 0).then(|| met + Duration::days(ahead));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATE: &str = "2026-12-28 10:30"; // a Monday

    fn d(s: &str) -> NaiveDate {
        day(s).unwrap()
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("whisp-tasks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const SAID: &str = "[00:10] Asha (en): Who has the rollback steps?\n[00:18] Me (en): I'll share them today.\n[05:00] Speaker 2 (en): I'll check with the bank by Wednesday.\n[09:00] Ravi? (en): Load test by tomorrow.\n";

    fn save(dir: &Path, notes: &str) -> std::path::PathBuf {
        let p = dir.join("2026-12-28 1030 Release plan.md");
        std::fs::write(&p, crate::transcript::note_markdown("Release plan", DATE, 42, Some(notes), SAID)).unwrap();
        p
    }

    #[test]
    fn a_task_is_read_with_its_owner_day_and_words() {
        let dir = folder("read");
        save(&dir, "## Summary\n- [ ] not a task\n\n## Action items\n- [ ] Share the rollback steps — Me, today (2026-12-28) [00:18]\n- [x] Check with the bank — Speaker 2, by Wednesday (2026-12-30) [05:02]\n- [ ] Run the load test — Ravi?, by tomorrow (2026-12-29) [09:00]\n- [ ] Contracts reach finance — no owner, before the year closes (2026-12-31)\n- [ ] Move the settings page — Me, after the release\n\n## Open questions\n- [ ] neither is this");
        let t = list(&dir, 200, "Me");
        assert_eq!(t.len(), 5);
        assert_eq!((t[0].text.as_str(), t[0].mine, t[0].owner_sure, t[0].due.as_deref()), ("Share the rollback steps", true, true, Some("2026-12-28")));
        assert_eq!(t[0].said, ["[00:10] Asha (en): Who has the rollback steps?", "[00:18] Me (en): I'll share them today."]);
        assert_eq!((t[1].owner.as_deref(), t[1].owner_sure, t[1].done, t[1].due.as_deref()), (Some("Speaker 2"), false, true, Some("2026-12-30")));
        assert_eq!(t[1].said.len(), 1, "the line before was minutes earlier");
        assert_eq!((t[2].owner.as_deref(), t[2].owner_sure), (Some("Ravi"), false), "a guessed name stays a guess");
        assert_eq!((t[3].owner.as_deref(), t[3].owner_sure, t[3].due.as_deref()), (None, false, Some("2026-12-31")));
        assert_eq!((t[4].due.as_deref(), t[4].due_said.as_deref()), (None, Some("after the release")));
        assert_eq!(t[0].people, ["Asha", "Me", "Ravi"]);
    }

    #[test]
    fn what_the_model_wrote_is_put_right() {
        let t = |line: &str| tidy(&format!("## Action items\n{line}\n\n## Open questions\n- Who? — Ravi"), SAID, DATE).lines().nth(1).unwrap().to_owned();
        // It miscounted, forgot the day, made one up, and dropped the mark of a guessed name.
        assert_eq!(t("- [ ] Ask the bank — Asha, by Wednesday (2026-12-31) [05:00]"), "- [ ] Ask the bank — Asha, by Wednesday (2026-12-30) [05:00]");
        assert_eq!(t("- [ ] Ask the bank — Asha, tomorrow"), "- [ ] Ask the bank — Asha, tomorrow (2026-12-29)");
        assert_eq!(t("- [ ] Move the page — Me, after the release (2027-01-08) [00:18]"), "- [ ] Move the page — Me, after the release [00:18]");
        assert_eq!(t("- [ ] Run the load test — Ravi [09:00]"), "- [ ] Run the load test — Ravi? [09:00]");
        for fine in ["- [ ] Close the books — no owner, before the year closes (2026-12-31) [00:18]", "- [ ] Tell Priya", "- [ ] Send it — Asha, Priya, in two weeks (2027-01-11)"] {
            assert_eq!(t(fine), fine);
        }
        // A person's choices stay: the note is not put right again when it is read.
        let dir = folder("mark");
        save(&dir, "## Action items\n- [ ] Run it — Ravi, by Friday (2027-01-08)");
        let t = &list(&dir, 200, "Me")[0];
        assert_eq!((t.owner_sure, t.due.as_deref()), (true, Some("2027-01-08")));
    }

    #[test]
    fn older_notes_are_read_too() {
        let who = ["Asha".to_owned(), "Kshitij".to_owned()];
        let p = |l: &str| Line::parse(l, &who, Some(d(DATE)));
        let l = p("- [ ] Send the plan — Asha, Friday");
        assert_eq!((l.owner.as_deref(), l.due), (Some("Asha"), Some(d("2027-01-01"))));
        let l = p("- [ ] Send the plan — by 15 January");
        assert_eq!((l.owner, l.due), (None, Some(d("2027-01-15"))));
        let l = p("- [ ] Book the room — Asha, Kshitij, next week");
        assert_eq!((l.owner.as_deref(), l.said.as_deref(), l.due), (Some("Asha, Kshitij"), Some("next week"), None));
        let l = p("- Tell the client");
        assert_eq!((l.text.as_str(), l.owner), ("Tell the client", None));
        let l = p("- [ ] Fix login — the web one — Asha");
        assert_eq!((l.text.as_str(), l.owner.as_deref()), ("Fix login — the web one", Some("Asha")));
    }

    #[test]
    fn only_plain_words_name_a_day() {
        let day = |s: &str| day_said(s, d(DATE)).map(|x| x.to_string());
        for (said, want) in [
            ("by Friday", "2027-01-01"),
            ("this Thursday evening", "2026-12-31"),
            ("today", "2026-12-28"),
            ("by end of day", "2026-12-28"),
            ("the day after tomorrow", "2026-12-30"),
            ("by tomorrow evening", "2026-12-29"),
            ("before Jan 5th", "2027-01-05"),
            ("on the 3rd of January", "2027-01-03"),
            ("by 10 March 2027", "2027-03-10"),
            ("before the year closes", "2026-12-31"),
            ("by the end of this month", "2026-12-31"),
            ("end of February", "2027-02-28"),
        ] {
            assert_eq!(day(said).as_deref(), Some(want), "{said}");
        }
        for said in ["next week", "next Friday", "by Monday", "after Wednesday", "Tuesday or Wednesday", "in January", "soon", "every Friday", "it may slip", "end of the week", "the end of next month", "this year"] {
            assert_eq!(day(said), None, "{said}");
        }
    }

    #[test]
    fn changes_go_into_the_note_and_nowhere_else() {
        let dir = folder("change");
        let p = save(&dir, "## Action items\n- [ ] Check with the bank — Speaker 2, by Wednesday (2026-12-30) [05:00]\n- [ ] Same\n- [ ] Same\n\n## Open questions\n- Who?");
        let before = std::fs::read_to_string(&p).unwrap();
        let id = |i: usize| list(&dir, 200, "Me")[i].id.clone();
        change(&dir, &id(0), &Change { done: Some(true), ..Change::default() }).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), before.replace("- [ ] Check", "- [x] Check"));
        change(&dir, &id(0), &Change { done: Some(false), ..Change::default() }).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), before);
        let new = change(&dir, &id(0), &Change { owner: Some("Asha".into()), due: Some("2027-01-04".into()), ..Change::default() }).unwrap();
        let t = &list(&dir, 200, "Me")[0];
        assert_eq!(new.as_ref(), Some(&t.id));
        assert_eq!((t.owner.as_deref(), t.owner_sure, t.due.as_deref(), t.at.as_deref()), (Some("Asha"), true, Some("2027-01-04"), Some("05:00")));
        // A dash typed into a task is no owner.
        change(&dir, &id(0), &Change { text: Some("Ask — again".into()), owner: Some(String::new()), due: Some(String::new()), ..Change::default() }).unwrap();
        let t = &list(&dir, 200, "Me")[0];
        assert_eq!((t.text.as_str(), t.owner.as_deref(), t.due.as_deref(), t.due_said.as_deref()), ("Ask — again", None, None, None));
        // The second of two equal lines.
        change(&dir, &id(2), &Change { drop: true, ..Change::default() }).unwrap();
        let now = std::fs::read_to_string(&p).unwrap();
        assert_eq!(now.matches("- [ ] Same\n").count(), 1);
        assert!(now.contains("\n\n## Open questions\n- Who?\n\n## Transcript") && now.ends_with("```\n"), "{now}");
        assert!(change(&dir, "2026-12-28 1030 Release plan#0000000000000000", &Change::default()).is_err());
    }
}
