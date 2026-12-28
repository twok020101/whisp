//! Meeting transcript: merges the microphone and Teams tracks, drops echo, writes Markdown.

use std::collections::HashSet;
use std::fmt::Write as _;

/// The remote side of a call, until names can be read from Teams.
pub const OTHERS: &str = "Others";

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Milliseconds since the recording started.
    pub at_ms: u64,
    /// When the line's speech ends, on the same clock.
    pub end_ms: u64,
    pub speaker: String,
    pub lang: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Transcript {
    lines: Vec<Line>,
}

/// How far apart (ms) a mic line and a Teams line can be and still be the same words.
const ECHO_WINDOW_MS: u64 = 8_000;
/// Share of a mic line's words found in nearby Teams text for it to count as echo.
const ECHO_OVERLAP: f32 = 0.6;

impl Transcript {
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    pub fn lines_mut(&mut self) -> &mut [Line] {
        &mut self.lines
    }

    /// Lines that started within the last `ms` of the newest line.
    pub fn recent(&self, ms: u64) -> Transcript {
        let end = self.lines.last().map(|l| l.at_ms).unwrap_or(0);
        Transcript { lines: self.lines.iter().filter(|l| l.at_ms + ms >= end).cloned().collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Adds one chunk's lines from both tracks. Microphone lines that repeat what Teams played
    /// (speaker echo picked up by the mic) are dropped; the Teams track is always kept.
    /// Returns the lines actually added, in time order.
    pub fn add_chunk(&mut self, mic: Vec<Line>, others: Vec<Line>) -> Vec<Line> {
        let recent_others: Vec<&Line> = self
            .lines
            .iter()
            .filter(|l| l.speaker == OTHERS)
            .chain(others.iter())
            .collect();
        let kept_mic: Vec<Line> =
            mic.into_iter().filter(|m| !is_echo(m, &recent_others)).collect();
        let mut added: Vec<Line> = kept_mic.into_iter().chain(others).collect();
        added.sort_by_key(|l| l.at_ms);
        self.lines.extend(added.iter().cloned());
        self.lines.sort_by_key(|l| l.at_ms);
        added
    }

    /// `[mm:ss] Speaker (lang): text`, one line each, consecutive lines of a speaker joined.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let mut prev: Option<&Line> = None;
        for line in &self.lines {
            let same = prev.is_some_and(|p| {
                p.speaker == line.speaker && line.at_ms.saturating_sub(p.at_ms) < 30_000
            });
            if same {
                out.pop(); // newline
                out.push(' ');
                out.push_str(&line.text);
                out.push('\n');
            } else {
                out.push_str(&format_line(line));
                out.push('\n');
            }
            prev = Some(line);
        }
        out
    }
}

pub fn format_line(line: &Line) -> String {
    let secs = line.at_ms / 1000;
    let stamp = if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    };
    let lang = if line.lang.is_empty() || line.lang == "auto" { String::new() } else { format!(" ({})", line.lang) };
    format!("[{stamp}] {}{lang}: {}", line.speaker, line.text)
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn is_echo(mic: &Line, others: &[&Line]) -> bool {
    let mic_words = words(&mic.text);
    if mic_words.is_empty() {
        return true;
    }
    let nearby: HashSet<String> = others
        .iter()
        .filter(|o| o.at_ms.abs_diff(mic.at_ms) <= ECHO_WINDOW_MS)
        .flat_map(|o| words(&o.text))
        .collect();
    if nearby.is_empty() {
        return false;
    }
    let found = mic_words.iter().filter(|w| nearby.contains(*w)).count();
    // Short replies ("yes", "okay sure") often share words with the other side by chance.
    mic_words.len() >= 3 && found as f32 / mic_words.len() as f32 >= ECHO_OVERLAP
}

/// The saved note: notes from the model (if any) above the full transcript.
pub fn note_markdown(title: &str, date: &str, duration_min: u64, notes: Option<&str>, transcript: &str) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# {title}\n");
    let _ = writeln!(md, "_{date} · {duration_min} min · recorded by whisp_\n");
    match notes {
        Some(n) => {
            let _ = writeln!(md, "{}\n", n.trim());
        }
        None => {
            let _ = writeln!(md, "_No AI notes: the model was unavailable. The transcript is below._\n");
        }
    }
    let _ = writeln!(md, "## Transcript\n");
    let _ = writeln!(md, "```text\n{}```", transcript);
    md
}

/// The title and transcript of a note written by [`note_markdown`].
pub fn parse_note(md: &str) -> Option<(String, String)> {
    let title = md.lines().next()?.strip_prefix("# ")?.trim().to_owned();
    let start = md.find("## Transcript\n\n```text\n")? + "## Transcript\n\n```text\n".len();
    let end = md.rfind("```")?;
    (end >= start).then(|| (title, md[start..end].to_owned()))
}

/// Replaces the notes between the byline and the transcript, keeping both.
pub fn replace_notes(md: &str, notes: &str) -> Option<String> {
    let byline_end = md.find("_\n\n")? + 3;
    let transcript = md.find("## Transcript")?;
    (transcript >= byline_end).then(|| format!("{}{}\n\n{}", &md[..byline_end], notes.trim(), &md[transcript..]))
}

/// Speaker labels in a note's transcript, in order of first appearance.
pub fn speakers_in(md: &str) -> Vec<String> {
    let Some((_, transcript)) = parse_note(md) else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for line in transcript.lines() {
        if let Some(who) = line_speaker(line) {
            if !out.iter().any(|s| s == who) {
                out.push(who.to_owned());
            }
        }
    }
    out
}

/// The speaker of a `[mm:ss] Speaker (lang): text` line.
fn line_speaker(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    let rest = &rest[rest.find("] ")? + 2..];
    let head = &rest[..rest.find(": ")?];
    Some(match head.rfind(" (") {
        Some(i) if head.ends_with(')') => &head[..i],
        _ => head,
    })
}

/// Renames a speaker everywhere in a note: transcript lines and the notes above them.
pub fn rename_speaker(md: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(md.len());
    for (i, line) in md.split_inclusive('\n').enumerate() {
        if i == 0 {
            out.push_str(line); // the title
            continue;
        }
        if line_speaker(line) == Some(from) {
            let start = line.find("] ").map(|i| i + 2).unwrap_or(0);
            out.push_str(&line[..start]);
            out.push_str(to);
            out.push_str(&line[start + from.len()..]);
        } else if crate::voices::is_unsure(from) && line_speaker(line).is_some() {
            out.push_str(line); // "Shall we ask Asha?" is a question somebody asked
        } else {
            out.push_str(&replace_word(line, from, to));
        }
    }
    out
}

/// Replaces `from` where it stands as a whole label (not inside "Speaker 10" for "Speaker 1").
fn replace_word(text: &str, from: &str, to: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(from) {
        let after = &rest[i + from.len()..];
        let before_ok = rest[..i].chars().last().is_none_or(|c| !c.is_alphanumeric());
        let after_ok = after.chars().next().is_none_or(|c| !c.is_alphanumeric());
        out.push_str(&rest[..i]);
        out.push_str(if before_ok && after_ok { to } else { from });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A file name safe on macOS: no slashes or colons, at most 80 characters and, for scripts that
/// take three bytes a letter, 200 bytes (a name may have 255, with its date and ending).
pub fn safe_file_name(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| if matches!(c, '/' | ':' | '\\' | '\0') || c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut short: String = trimmed.chars().take(80).collect();
    while short.len() > 200 {
        short.pop();
    }
    let short = short.trim_end();
    if short.is_empty() { "Meeting".into() } else { short.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(at: u64, who: &str, text: &str) -> Line {
        Line { at_ms: at, end_ms: at + 2_000, speaker: who.into(), lang: "en".into(), text: text.into() }
    }

    #[test]
    fn echo_of_teams_audio_is_dropped_from_the_mic() {
        let mut t = Transcript::default();
        let added = t.add_chunk(
            vec![line(1_500, "Me", "we should ship the release on Friday"), line(9_000, "Me", "Sounds good, I will update the doc")],
            vec![line(1_000, OTHERS, "We should ship the release on Friday.")],
        );
        assert_eq!(added.len(), 2);
        assert_eq!(added[0].speaker, OTHERS);
        assert_eq!(added[1].text, "Sounds good, I will update the doc");
    }

    #[test]
    fn short_replies_are_kept() {
        let mut t = Transcript::default();
        t.add_chunk(vec![line(2_000, "Me", "Yes, Friday")], vec![line(1_000, OTHERS, "Is Friday okay? Yes?")]);
        assert_eq!(t.lines().len(), 2);
    }

    #[test]
    fn echo_check_reaches_back_into_earlier_chunks() {
        let mut t = Transcript::default();
        t.add_chunk(vec![], vec![line(29_000, OTHERS, "the budget review moves to next week")]);
        let added = t.add_chunk(vec![line(30_500, "Me", "the budget review moves to next week")], vec![]);
        assert!(added.is_empty());
    }

    #[test]
    fn render_joins_a_speakers_consecutive_lines() {
        let mut t = Transcript::default();
        t.add_chunk(vec![line(0, "Me", "Hello."), line(4_000, "Me", "Can you hear me?")], vec![line(65_000, OTHERS, "Yes.")]);
        assert_eq!(t.render(), "[00:00] Me (en): Hello. Can you hear me?\n[01:05] Others (en): Yes.\n");
    }

    #[test]
    fn hours_and_languages_format() {
        let mut l = line(3_725_000, OTHERS, "ठीक है");
        l.lang = "hi".into();
        assert_eq!(format_line(&l), "[1:02:05] Others (hi): ठीक है");
    }

    #[test]
    fn notes_can_be_regenerated_in_place() {
        let md = note_markdown("Standup", "2026-12-15 10:00", 15, None, "[00:00] Me: hi\n");
        let (title, transcript) = parse_note(&md).unwrap();
        assert_eq!(title, "Standup");
        assert_eq!(transcript, "[00:00] Me: hi\n");
        let again = replace_notes(&md, "## Summary\n- said hi").unwrap();
        assert!(again.contains("_2026-12-15 10:00 · 15 min · recorded by whisp_\n\n## Summary\n- said hi\n\n## Transcript"));
        assert!(!again.contains("No AI notes"));
        assert_eq!(parse_note(&again).unwrap().1, transcript);
    }

    #[test]
    fn speakers_can_be_renamed_in_a_note() {
        let md = note_markdown(
            "Sync",
            "2026-12-15 10:00",
            5,
            Some("## Summary\n- Speaker 1 will send the plan; Speaker 10 agreed"),
            "[00:00] Me (en): hi\n[00:03] Speaker 1 (hi): namaste\n[00:09] Speaker 10: ok\n",
        );
        assert_eq!(speakers_in(&md), vec!["Me", "Speaker 1", "Speaker 10"]);
        let renamed = rename_speaker(&md, "Speaker 1", "Rahul");
        assert!(renamed.contains("[00:03] Rahul (hi): namaste"));
        assert!(renamed.contains("- Rahul will send the plan; Speaker 10 agreed"));
        assert!(renamed.contains("[00:09] Speaker 10: ok"));
        assert!(renamed.starts_with("# Sync\n"));

        // Confirming a name whisp wasn't sure of takes the question mark off the name only.
        let md = note_markdown("Sync", "d", 5, Some("- Asha? sends the plan"), "[00:03] Asha?: hi\n[00:09] Me: shall we ask Asha?\n");
        assert_eq!(speakers_in(&md), ["Asha?", "Me"]);
        let sure = rename_speaker(&md, "Asha?", "Asha");
        assert!(sure.contains("- Asha sends") && sure.contains("] Asha: hi") && sure.contains("Me: shall we ask Asha?"), "{sure}");
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(safe_file_name("Q4 / plan: draft"), "Q4 plan draft");
        assert_eq!(safe_file_name("  "), "Meeting");
    }

    #[test]
    fn note_without_model_still_has_the_transcript() {
        let md = note_markdown("Standup", "2026-12-15 10:00", 15, None, "[00:00] Me: hi\n");
        assert!(md.contains("No AI notes"));
        assert!(md.contains("[00:00] Me: hi"));
    }
}
