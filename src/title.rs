//! What a meeting is called. A recording starts with a placeholder ("Teams call 15:00"); when it
//! ends its note gets a proper title: the meeting's own name from the Teams window, else what the
//! notes model says it was about, else who was on it. A title someone typed is never replaced.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::roster::display_name;
use crate::transcript::{safe_file_name, OTHERS};
use crate::{notes, recover, room, voices};

/// Longest title taken from Teams or the model, in characters.
const LONGEST: usize = 80;

/// Parts of a Teams window's title that say what the window is, not what the meeting is.
const WINDOW_PARTS: &[&str] = &["chat", "calendar", "activity", "calls", "teams", "meeting compact view", "sharing control bar", "microsoft teams"];

/// Titles that say nothing: what Teams calls a meeting nobody named, and what a model writes when
/// it has nothing to say.
const EMPTY: &[&str] = &[
    "meeting", "meetings", "meeting now", "meeting notes", "meeting title", "meeting summary", "microsoft teams meeting", "teams meeting", "teams call",
    "call", "video call", "phone call", "untitled", "untitled meeting", "no title", "(no title)", "title", "general", "new meeting", "none", "n/a", "unknown",
    "nothing to summarize", "calling", "summary", "notes",
];

/// Whether whisp made this title up when the recording started: "Teams call 15:00", "Meeting
/// 15:00", "Room meeting 15:00", also as file names have them ("Teams call 1500 (2)").
pub fn is_placeholder(title: &str) -> bool {
    let t = title.trim();
    let t = match t.rsplit_once(" (") {
        Some((rest, n)) if n.strip_suffix(')').is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) => rest,
        _ => t,
    };
    let Some((what, time)) = t.rsplit_once(' ') else { return false };
    let digits = time.chars().filter(char::is_ascii_digit).count();
    let clock = digits == 4 && (time.len() == 4 || (time.len() == 5 && time.as_bytes()[2] == b':'));
    clock && (matches!(what.trim_end(), "Meeting" | "Room meeting") || what.trim_end().ends_with(" call"))
}

/// One line, without the quotes and Markdown a model may put around it, cut at a word.
fn tidy(raw: &str) -> String {
    let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = line.trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '“' | '”' | '*' | '_' | '`' | '#')).trim_end_matches('.').trim();
    if line.chars().count() <= LONGEST {
        return line.to_owned();
    }
    let cut: String = line.chars().take(LONGEST).collect();
    cut.rsplit_once(' ').map_or(cut.as_str(), |(whole, _)| whole).trim_end_matches([',', '-', '–', '|', ' ']).to_owned()
}

/// A title worth having, tidied.
fn worth(raw: &str) -> Option<String> {
    let t = tidy(raw);
    (t.chars().any(char::is_alphanumeric) && !EMPTY.contains(&t.to_lowercase().as_str()) && !is_placeholder(&t)).then_some(t)
}

/// The meeting's name in the title of the Teams window that shows it. Nothing for a call with one
/// person (the window then has their name) or a meeting nobody named. `people`: who is on it.
pub fn from_teams(window: &str, people: &[String]) -> Option<String> {
    let mut parts: Vec<&str> = window.split(" | ").map(str::trim).collect();
    let says_nothing = |p: &str| WINDOW_PARTS.contains(&p.to_lowercase().as_str());
    while parts.first().is_some_and(|p| says_nothing(p)) {
        parts.remove(0);
    }
    while parts.last().is_some_and(|p| says_nothing(p)) {
        parts.pop();
    }
    // The rest may hold bars of its own: "Daily Stand-Up | Team Grape".
    let name = worth(&parts.join(" | "))?;
    let lower = name.to_lowercase();
    if ["meeting with ", "meeting in ", "call with "].iter().any(|p| lower.starts_with(p)) {
        return None;
    }
    // "neha kapoor (Product, Acme)", as Teams writes a person.
    let person = display_name(&name);
    let as_person = name.ends_with(')') && name.rsplit_once(" (").is_some_and(|(_, team)| team.contains(','));
    let on_it = people.iter().any(|p| p.eq_ignore_ascii_case(&person));
    (!on_it && !(as_person && people.is_empty())).then_some(name)
}

/// The Teams meeting's name, from the titles its window had and how often each was seen: the one
/// seen most, so a glance at another call doesn't count.
pub fn from_teams_windows(seen: &BTreeMap<String, u32>, people: &[String]) -> Option<String> {
    let mut names: BTreeMap<String, u32> = BTreeMap::new();
    for (window, times) in seen {
        if let Some(n) = from_teams(window, people) {
            *names.entry(n).or_default() += times;
        }
    }
    names.into_iter().max_by_key(|(_, times)| *times).map(|(n, _)| n)
}

/// "Call with Asha, Rohan and 2 others", from the names in the transcript.
fn from_speakers<'a>(placeholder: &str, speakers: impl Iterator<Item = &'a str>, me: &str) -> Option<String> {
    let mut names: Vec<&str> = Vec::new();
    for s in speakers {
        let unnamed = s == me || s == OTHERS || s == room::ROOM || s.strip_prefix("Speaker ").is_some_and(|n| n.parse::<u32>().is_ok());
        if !unnamed && !names.contains(&s) {
            names.push(s);
        }
    }
    let who = match names.as_slice() {
        [] => return None,
        [a] => (*a).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others", rest.len()),
    };
    let what = if placeholder.contains(" call ") { "Call" } else { "Meeting" };
    Some(format!("{what} with {who}"))
}

/// The title a finished recording gets.
pub fn choose<'a>(current: &str, teams: Option<String>, model: Option<&str>, speakers: impl Iterator<Item = &'a str>, me: &str) -> String {
    if !is_placeholder(current) {
        return current.to_owned();
    }
    teams.or_else(|| model.and_then(worth)).or_else(|| from_speakers(current, speakers, me)).unwrap_or_else(|| current.to_owned())
}

/// The title a saved note gets from the model: only in place of a placeholder.
pub fn better(current: &str, model: Option<&str>) -> Option<String> {
    model.filter(|_| is_placeholder(current)).and_then(worth)
}

/// Splits the "Title: …" line a model starts its notes with from the notes.
pub fn split(reply: &str) -> (Option<String>, String) {
    let reply = reply.trim();
    let (first, rest) = reply.split_once('\n').unwrap_or((reply, ""));
    let bare = first.trim_start_matches(['#', '*', '_', ' ']);
    match bare.get(..6) {
        Some(label) if label.eq_ignore_ascii_case("title:") => (worth(&bare[6..]), rest.trim().to_owned()),
        _ => (None, reply.to_owned()),
    }
}

/// Gives a saved note this title, in its heading and its file name, and returns where it is now.
/// The voices saved beside it move along.
pub fn set(note: &Path, title: &str) -> Result<PathBuf> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    // An underscore at its end would pass for the end of the byline under it.
    let title = title.trim_start_matches('#').trim_end_matches('_').trim();
    anyhow::ensure!(!title.is_empty(), "the title is empty");
    anyhow::ensure!(note.extension().is_some_and(|e| e == "md"), "a meeting can be renamed once its note is saved");
    let md = std::fs::read_to_string(note).with_context(|| format!("reading {}", note.display()))?;
    let body = match md.strip_prefix("# ") {
        Some(old) => old.find('\n').map_or("\n", |i| &old[i..]).to_owned(),
        None => format!("\n\n{md}"),
    };
    let new = format!("# {title}{body}");
    if new != md {
        std::fs::write(note, new).with_context(|| format!("writing {}", note.display()))?;
    }
    let stem = note.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    // A file whisp didn't name keeps its name.
    if notes::split_stem(&stem).0.is_none() {
        return Ok(note.to_owned());
    }
    let when: String = stem.chars().take("2026-12-17 1500".len()).collect();
    let base = format!("{when} {}", safe_file_name(title));
    if base == stem {
        return Ok(note.to_owned());
    }
    let dir = note.parent().unwrap_or(Path::new("."));
    // Only the capitals differ: the Mac takes both for the same file.
    let base = if base.to_lowercase() == stem.to_lowercase() { base } else { recover::free_name(dir, &base) };
    let to = dir.join(format!("{base}.md"));
    std::fs::rename(note, &to).with_context(|| format!("renaming {}", note.display()))?;
    let side = voices::sidecar_path(note);
    if side.exists() {
        if let Err(e) = std::fs::rename(&side, voices::sidecar_path(&to)) {
            log::warn!("the meeting's voices stay under its old name: {e}");
        }
    }
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{note_markdown, parse_note, replace_notes};

    fn people(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn placeholders_are_told_from_real_titles() {
        for t in ["Teams call 15:00", "Teams call 1500", "Google Meet call 09:05", "Teams (browser) call 10:00", "Meeting 14:30", "Room meeting 14:30", "Teams call 1500 (2)"] {
            assert!(is_placeholder(t), "{t}");
        }
        for t in ["Standup", "Standup 10:30", "Budget 2027", "Call with Asha", "Meeting", "Sales call", "Sync (2)", "", "Meeting 15:00 plan"] {
            assert!(!is_placeholder(t), "{t}");
        }
    }

    #[test]
    fn the_teams_window_names_the_meeting() {
        let on = people(&["Neha Kapoor", "Vikram Shah"]);
        let name = |w: &str| from_teams(w, &on);
        assert_eq!(name("Capital Budget Feature").as_deref(), Some("Capital Budget Feature"));
        assert_eq!(name("Daily Stand-Up | Team Mango & Grape").as_deref(), Some("Daily Stand-Up | Team Mango & Grape"));
        assert_eq!(name("Chat | Daily Stand-Up | Team Mango & Grape").as_deref(), Some("Daily Stand-Up | Team Mango & Grape"));
        assert_eq!(name("Meeting compact view | Roadmap (Q3, Q4) | Microsoft Teams").as_deref(), Some("Roadmap (Q3, Q4)"));
        for w in ["", "Microsoft Teams", "Chat | Microsoft Teams", "Meeting now", "Meeting with Neha Kapoor", "neha kapoor (Product, Acme)", "Chat | Neha Kapoor (Product, Acme)", "Vikram Shah"] {
            assert_eq!(name(w), None, "{w}");
        }
        assert_eq!(from_teams("Asha Verma (IT Apps, Acme)", &[]), None, "a person, though the tiles weren't read");
    }

    #[test]
    fn the_window_seen_most_wins() {
        let seen = BTreeMap::from([("Standup".to_owned(), 3), ("Chat | Budget review".to_owned(), 4), ("Budget review".to_owned(), 30), ("Microsoft Teams".to_owned(), 90)]);
        assert_eq!(from_teams_windows(&seen, &[]).as_deref(), Some("Budget review"));
        assert_eq!(from_teams_windows(&BTreeMap::new(), &[]), None);
    }

    #[test]
    fn teams_then_the_model_then_the_people() {
        let who = ["Alex", "Asha", "Others", "Speaker 2", "Asha", "Rohan"];
        let go = |current: &str, teams: Option<&str>, model: Option<&str>| choose(current, teams.map(str::to_owned), model, who.into_iter(), "Alex");
        assert_eq!(go("Teams call 15:00", Some("Standup"), Some("Release moved to Friday")), "Standup");
        assert_eq!(go("Teams call 15:00", None, Some("Release moved to Friday")), "Release moved to Friday");
        assert_eq!(go("Teams call 15:00", None, Some("Untitled")), "Call with Asha and Rohan");
        assert_eq!(go("Room meeting 15:00", None, None), "Meeting with Asha and Rohan");
        assert_eq!(go("Client kickoff", Some("Standup"), Some("Release")), "Client kickoff", "typed by hand");
        assert_eq!(choose("Zoom call 15:00", None, None, ["Alex", "Others"].into_iter(), "Alex"), "Zoom call 15:00", "nothing known");
        assert_eq!(from_speakers("Zoom call 15:00", ["A", "B", "C", "D"].into_iter(), "Me").as_deref(), Some("Call with A, B and 2 others"));
    }

    #[test]
    fn the_models_title_line_is_taken_off_the_notes() {
        assert_eq!(split("Title: Release moved to Friday\n\n## Summary\n- a"), (Some("Release moved to Friday".into()), "## Summary\n- a".into()));
        assert_eq!(split("**Title:** \"Pricing for Acme.\"\n## Summary").0.as_deref(), Some("Pricing for Acme"));
        assert_eq!(split("# title: Hiring plan\nx").0.as_deref(), Some("Hiring plan"));
        assert_eq!(split("## Summary\n- Title: no"), (None, "## Summary\n- Title: no".into()));
        assert_eq!(split("Nothing to summarize."), (None, "Nothing to summarize.".into()));
        assert_eq!(split("Title: Meeting\n## Summary"), (None, "## Summary".into()), "says nothing, and is no part of the notes");
        assert_eq!(split("नमस्ते"), (None, "नमस्ते".into()));
        let long = split(&format!("Title: {}", "word ".repeat(40))).0.unwrap();
        assert!(long.chars().count() <= LONGEST && long.ends_with("word"), "{long}");
    }

    #[test]
    fn a_note_takes_its_title_in_the_heading_and_the_file_name() {
        let d = std::env::temp_dir().join(format!("whisp-title-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let note = d.join("2026-12-17 1500 Teams call 15 00.md");
        let md = note_markdown("Teams call 15:00", "2026-12-17 15:00", 30, Some("## Summary\n- # Teams call"), "[00:01] Asha: hi\n");
        std::fs::write(&note, md).unwrap();
        std::fs::write(voices::sidecar_path(&note), "{}").unwrap();
        // Another meeting of that minute has the name already.
        std::fs::write(d.join("2026-12-17 1500 Pricing v2.0 Acme Zen.md"), "# other").unwrap();

        let now = set(&note, " Pricing v2.0:  Acme/Zen_\n").unwrap();
        assert_eq!(now, d.join("2026-12-17 1500 Pricing v2.0 Acme Zen (2).md"));
        assert!(!note.exists() && !voices::sidecar_path(&note).exists());
        assert!(d.join("2026-12-17 1500 Pricing v2.0 Acme Zen (2).voices.json").exists());
        let text = std::fs::read_to_string(&now).unwrap();
        assert_eq!(parse_note(&text).unwrap(), ("Pricing v2.0: Acme/Zen".into(), "[00:01] Asha: hi\n".into()));
        assert!(text.contains("- # Teams call"), "only the heading changes");
        assert!(replace_notes(&text, "x").unwrap().contains("_2026-12-17 15:00 · 30 min"));
        let m = &notes::list(&d)[0];
        assert_eq!((m.title.as_str(), m.date.as_str(), m.minutes), ("Pricing v2.0: Acme/Zen", "2026-12-17 15:00", Some(30)));

        let now = set(&now, "standup").unwrap();
        assert_eq!(set(&now, "Standup").unwrap(), d.join("2026-12-17 1500 Standup.md"), "capitals only");
        assert!(set(&d.join("2026-12-17 1500 Standup.md"), " # ").is_err());
        let hindi = set(&d.join("2026-12-17 1500 Standup.md"), &"बैठक ".repeat(60)).unwrap();
        assert!(hindi.exists(), "a long title still fits a file name");

        let own = d.join("ideas.md");
        std::fs::write(&own, "no heading\n").unwrap();
        assert_eq!(set(&own, "Ideas").unwrap(), own);
        assert_eq!(std::fs::read_to_string(&own).unwrap(), "# Ideas\n\nno heading\n");
    }
}
