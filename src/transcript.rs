//! Meeting transcript: merges the microphone and Teams tracks, drops echo, writes Markdown.

use std::collections::HashSet;
use std::fmt::Write as _;

/// The remote side of a call, until names can be read from Teams.
pub const OTHERS: &str = "Others";

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Milliseconds since the recording started.
    pub at_ms: u64,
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

/// A file name safe on macOS: no slashes or colons, at most 80 characters.
pub fn safe_file_name(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| if matches!(c, '/' | ':' | '\\' | '\0') || c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = trimmed.chars().take(80).collect();
    if short.is_empty() { "Meeting".into() } else { short }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(at: u64, who: &str, text: &str) -> Line {
        Line { at_ms: at, speaker: who.into(), lang: "en".into(), text: text.into() }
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
