//! What each colleague tends to say, learnt from meetings where Teams named them, so Whisper
//! spells their names, projects and acronyms right the next time they are on a call.
//!
//! Kept on this Mac only (`people.json` in whisp's data folder), beside the voiceprints. Only
//! counts of terms are stored: words a person said that look like names or jargon ("Wakanda",
//! "QA", "S3"), never whole sentences.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::transcript::Line;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    /// Term -> how many meetings it was said in.
    pub terms: BTreeMap<String, u32>,
    /// Meetings this person was named in.
    pub meetings: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Profiles {
    pub people: BTreeMap<String, Profile>,
}

/// A term must come up in this many meetings before it becomes a hint.
const SEEN_IN: u32 = 2;
/// Terms kept per person (the least used go first).
const KEEP: usize = 200;
/// Hints given to Whisper for one call: its prompt holds about 220 tokens.
pub const MAX_HINTS: usize = 40;

/// Capitalised words that start sentences or fill speech: not names.
const COMMON: &[&str] = &[
    "i", "i'm", "i'll", "i've", "i'd", "ok", "okay", "hi", "hello", "hey", "yes", "yeah", "no", "so", "and", "the", "but",
    "or", "if", "then", "we", "you", "they", "he", "she", "it", "this", "that", "what", "why", "how", "when", "where",
    "who", "is", "are", "can", "could", "would", "should", "do", "did", "does", "let", "let's", "please", "thanks",
    "thank", "sorry", "right", "sure", "good", "great", "fine", "well", "also", "just", "now", "a", "an", "in", "on",
    "for", "to", "of", "my", "our", "your", "all", "one", "there", "here", "actually", "basically", "maybe", "uh", "um",
];

pub fn path() -> PathBuf {
    crate::config::data_dir().join("people.json")
}

/// Terms in a line: words in Latin script that look like a name or jargon. A capital at the
/// start of a sentence doesn't count; all-caps (QA, API) and letters with digits (S3) do.
pub fn terms_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut sentence_start = true;
    for raw in text.split_whitespace() {
        let word = raw.trim_matches(|c: char| !c.is_alphanumeric());
        let ends_sentence = raw.ends_with(['.', '?', '!', '।']);
        let latin = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '\'' || c == '-');
        if latin && word.len() >= 2 && !COMMON.contains(&word.to_lowercase().as_str()) {
            let letters = word.chars().filter(|c| c.is_ascii_alphabetic()).count();
            let upper = word.chars().filter(|c| c.is_ascii_uppercase()).count();
            let digits = word.chars().any(|c| c.is_ascii_digit());
            let acronym = letters >= 2 && upper == letters && word.len() <= 6;
            let named = !sentence_start && word.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            let code = digits && letters >= 1;
            if (acronym || named || code) && !out.contains(&word.to_owned()) {
                out.push(word.to_owned());
            }
        }
        if !word.is_empty() {
            sentence_start = ends_sentence;
        }
    }
    out
}

impl Profiles {
    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn load() -> Self {
        Self::load_from(&path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string(self)?).with_context(|| format!("writing {}", path.display()))
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&path())
    }

    /// Adds one meeting: the terms each named person said. Lines under `skip` names (you, the
    /// unnamed "Others", numbered speakers, names whisp isn't sure of) teach nothing.
    pub fn learn_meeting(&mut self, lines: &[Line], skip: &[&str]) -> usize {
        let mut said: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for l in lines {
            if skip.iter().any(|s| s.eq_ignore_ascii_case(&l.speaker)) || crate::voices::wants_a_name(&l.speaker) {
                continue;
            }
            let terms = said.entry(&l.speaker).or_default();
            for t in terms_in(&l.text) {
                if !terms.contains(&t) {
                    terms.push(t);
                }
            }
        }
        let people = said.len();
        for (name, terms) in said {
            let p = self.people.entry(name.to_owned()).or_default();
            p.meetings += 1;
            for t in terms {
                *p.terms.entry(t).or_default() += 1;
            }
            if p.terms.len() > KEEP {
                let mut by_use: Vec<(String, u32)> = std::mem::take(&mut p.terms).into_iter().collect();
                by_use.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                by_use.truncate(KEEP);
                p.terms = by_use.into_iter().collect();
            }
        }
        people
    }

    /// Hints for a call with these people: their names, then the terms they use most, up to
    /// `MAX_HINTS` in all with `base` first.
    pub fn hints(&self, base: &[String], people: &[String]) -> Vec<String> {
        let mut out: Vec<String> = base.to_vec();
        let push = |out: &mut Vec<String>, w: &str| {
            if out.len() < MAX_HINTS && !out.iter().any(|o| o.eq_ignore_ascii_case(w)) {
                out.push(w.to_owned());
            }
        };
        for name in people {
            push(&mut out, name);
        }
        let mut terms: Vec<(&str, u32)> = people
            .iter()
            .filter_map(|n| self.people.get(n))
            .flat_map(|p| p.terms.iter().filter(|(_, c)| **c >= SEEN_IN).map(|(t, c)| (t.as_str(), *c)))
            .collect();
        terms.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        for (t, _) in terms {
            push(&mut out, t);
        }
        out
    }

    pub fn forget(&mut self, name: &str) -> bool {
        self.people.remove(name).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(speaker: &str, text: &str) -> Line {
        Line { at_ms: 0, end_ms: 1000, speaker: speaker.into(), lang: "en".into(), text: text.into() }
    }

    #[test]
    fn terms_are_names_and_jargon() {
        assert_eq!(terms_in("So the Wakanda build failed on S3, can QA check it?"), vec!["Wakanda", "S3", "QA"]);
        assert_eq!(terms_in("Okay. Thanks everyone."), Vec::<String>::new(), "sentence starts are not names");
        assert_eq!(terms_in("कल की meeting में Rohan ने Jira update किया।"), vec!["Rohan", "Jira"]);
        assert_eq!(terms_in("I think I can do it"), Vec::<String>::new());
    }

    #[test]
    fn hints_come_from_terms_said_in_two_meetings() {
        let mut p = Profiles::default();
        let skip = ["Alex Lee", "Others"];
        p.learn_meeting(&[line("Asha Verma", "the Wakanda deploy needs QA"), line("Alex Lee", "and Zephyr too")], &skip);
        assert_eq!(p.hints(&[], &["Asha Verma".into()]), vec!["Asha Verma"], "seen once: not yet");
        p.learn_meeting(&[line("Asha Verma", "is Wakanda on staging?"), line("Speaker 2", "Orion")], &skip);
        assert_eq!(p.hints(&["Bedrock".into()], &["Asha Verma".into()]), vec!["Bedrock", "Asha Verma", "Wakanda"]);
        assert!(!p.people.contains_key("Alex Lee"), "you are skipped");
        assert!(!p.people.contains_key("Speaker 2"), "numbered voices are skipped");
        assert_eq!(p.people["Asha Verma"].meetings, 2);
        assert!(p.hints(&[], &["Rohan Das".into()]) == vec!["Rohan Das"], "nobody known: just the name");
    }

    #[test]
    fn hints_stay_within_the_prompt() {
        let base: Vec<String> = (0..MAX_HINTS + 5).map(|i| format!("w{i}")).collect();
        assert_eq!(Profiles::default().hints(&base, &["Asha Verma".into()]).len(), MAX_HINTS + 5, "base is kept whole");
        let mut p = Profiles::default();
        for _ in 0..2 {
            let text: String = (0..60).map(|i| format!("Term{i} ")).collect();
            p.learn_meeting(&[line("Asha Verma", &format!("about {text}"))], &[]);
        }
        assert_eq!(p.hints(&[], &["Asha Verma".into()]).len(), MAX_HINTS);
    }

    #[test]
    fn saved_and_loaded() {
        let dir = std::env::temp_dir().join(format!("whisp-profiles-{}", std::process::id()));
        let file = dir.join("people.json");
        let mut p = Profiles::default();
        p.learn_meeting(&[line("Asha Verma", "Wakanda")], &[]);
        p.save_to(&file).unwrap();
        assert_eq!(Profiles::load_from(&file), p);
        let _ = std::fs::remove_dir_all(dir);
    }
}
