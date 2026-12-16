//! Who is in a Teams call and who is muted, read from the Teams window every few seconds, and
//! what that says about who spoke. A muted person's voice never reaches the call, so:
//! - while you are muted in Teams, the microphone is not you on the call;
//! - when one other person is unmuted, every voice on the call is theirs;
//! - when two are unmuted and both talk, each voice is one of the two, and the voice step
//!   (which tells the voices apart) plus the moments each was alone decide who is who.
//!
//! Only names and mute states are kept, in memory, for the call.

use std::collections::{BTreeMap, BTreeSet};

use crate::voices::Turn;

/// Why a voice got its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// A voiceprint from an earlier call, and that person was unmuted while the voice spoke.
    Voiceprint,
    /// Heard for this long while that person alone was unmuted.
    Alone(u64),
    /// The only person left who was unmuted whenever the voice spoke.
    Elimination,
}

/// One person's tile in the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub muted: bool,
    /// Your own tile.
    pub me: bool,
}

/// Reads a participant tile's accessible title, as new Teams writes it:
/// `diwakar mishra (Product, KSL), Has control of production tools, muted, Context menu is
/// available`, or for your own tile `Myself video, kshitij kurandwad (IT Apps, KSL), …, Muted,
/// Has context menu`. Anything else is not a tile.
pub fn parse_tile(title: &str) -> Option<Person> {
    let lower = title.to_ascii_lowercase();
    if !(lower.contains("context menu is available") || lower.contains("has context menu")) {
        return None;
    }
    let (me, rest) = match title.strip_prefix("Myself video, ") {
        Some(r) => (true, r),
        None => (false, title),
    };
    // The name runs to the first comma outside parentheses.
    let mut depth = 0i32;
    let mut cut = rest.len();
    for (i, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth <= 0 => {
                cut = i;
                break;
            }
            _ => {}
        }
    }
    let name = display_name(&rest[..cut]);
    if name.is_empty() {
        return None;
    }
    let muted = rest[cut..].split(',').any(|f| f.trim().eq_ignore_ascii_case("muted"));
    Some(Person { name, muted, me })
}

/// "diwakar mishra (Product, KSL)" → "Diwakar Mishra": the team in brackets goes, and a name
/// written all in lower case gets capitals.
fn display_name(raw: &str) -> String {
    let base = match raw.find(" (") {
        Some(i) if raw.trim_end().ends_with(')') => &raw[..i],
        _ => raw,
    };
    let base = base.split_whitespace().collect::<Vec<_>>().join(" ");
    if base.chars().any(|c| c.is_uppercase()) {
        return base;
    }
    base.split(' ')
        .map(|w| {
            let mut cs = w.chars();
            cs.next().map(|f| f.to_uppercase().chain(cs).collect::<String>()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The tiles seen at one moment of the recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    pub at_ms: u64,
    pub people: Vec<Person>,
}

impl Sample {
    fn unmuted_others(&self) -> BTreeSet<&str> {
        self.people.iter().filter(|p| !p.me && !p.muted).map(|p| p.name.as_str()).collect()
    }

    fn me_muted(&self) -> Option<bool> {
        self.people.iter().find(|p| p.me).map(|p| p.muted)
    }
}

/// Every sample of a call, in time order.
#[derive(Debug, Clone, Default)]
pub struct Timeline {
    samples: Vec<Sample>,
}

/// How much of a voice's speech must fall while someone is unmuted for it to be theirs; the
/// rest allows for Teams showing a change a moment late.
const MUST_BE_UNMUTED: f32 = 0.9;
/// Speech heard while one person alone was unmuted that names a voice.
const ALONE_MS: u64 = 3_000;
const ALONE_SHARE: f32 = 0.7;
/// Readings further apart than this say nothing about the time between them: someone could
/// have unmuted and muted again unseen (the window was busy, or Teams was minimised).
const MAX_GAP_MS: u64 = 10_000;

impl Timeline {
    pub fn push(&mut self, at_ms: u64, people: Vec<Person>) {
        if people.is_empty() {
            return;
        }
        if self.samples.last().is_some_and(|s| s.at_ms > at_ms) {
            return;
        }
        self.samples.push(Sample { at_ms, people });
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Everyone else seen in the call, in the order they first appeared.
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for p in self.samples.iter().flat_map(|s| &s.people).filter(|p| !p.me) {
            if !out.contains(&p.name) {
                out.push(p.name.clone());
            }
        }
        out
    }

    /// The samples around `[start, end)`: the last one at or before the start through the
    /// first one at or after the end. Empty when the timeline does not reach back to `start`.
    fn around(&self, start: u64, end: u64) -> &[Sample] {
        let Some(first) = self.samples.iter().rposition(|s| s.at_ms <= start) else { return &[] };
        let last = self.samples.iter().position(|s| s.at_ms >= end).unwrap_or(self.samples.len() - 1);
        let around = &self.samples[first..=last.max(first)];
        let tail = around.last().map_or(0, |s| end.saturating_sub(s.at_ms));
        let head = start.saturating_sub(around[0].at_ms);
        if head > MAX_GAP_MS || tail > MAX_GAP_MS || around.windows(2).any(|w| w[1].at_ms - w[0].at_ms > MAX_GAP_MS) {
            return &[];
        }
        around
    }

    /// True when you were muted in Teams for the whole of `[start, end)`.
    pub fn me_muted(&self, start: u64, end: u64) -> bool {
        let around = self.around(start, end);
        !around.is_empty() && around.iter().all(|s| s.me_muted() == Some(true))
    }

    /// The one other person unmuted for the whole of `[start, end)`, if exactly one was.
    pub fn alone(&self, start: u64, end: u64) -> Option<&str> {
        let around = self.around(start, end);
        let first = around.first()?.unmuted_others();
        if first.len() != 1 || around.iter().any(|s| s.unmuted_others() != first) {
            return None;
        }
        first.into_iter().next()
    }

    /// Spans between consecutive samples: who was unmuted at both ends (sure), and at either.
    fn spans(&self) -> impl Iterator<Item = (u64, u64, BTreeSet<&str>, BTreeSet<&str>)> + '_ {
        self.samples.windows(2).filter(|w| w[1].at_ms - w[0].at_ms <= MAX_GAP_MS).map(|w| {
            let (a, b) = (w[0].unmuted_others(), w[1].unmuted_others());
            let both = a.intersection(&b).copied().collect();
            let either = a.union(&b).copied().collect();
            (w[0].at_ms, w[1].at_ms, both, either)
        })
    }

    /// Names the voices the voice step found, from who could have spoken when each voice
    /// did. `named` holds names already given (from voiceprints), which are kept unless the
    /// person was muted while that voice spoke. Voices with nothing to go on are left out.
    pub fn name_voices(&self, turns: &[Turn], named: &BTreeMap<usize, String>) -> BTreeMap<usize, (String, Basis)> {
        let mut speech: BTreeMap<usize, u64> = BTreeMap::new();
        // Per voice: time each person was unmuted while it spoke, and time each was alone.
        let mut could: BTreeMap<usize, BTreeMap<&str, u64>> = BTreeMap::new();
        let mut alone: BTreeMap<usize, BTreeMap<&str, u64>> = BTreeMap::new();
        for t in turns {
            for (a, b, both, either) in self.spans() {
                let o = t.end_ms.min(b).saturating_sub(t.start_ms.max(a));
                if o == 0 {
                    continue;
                }
                *speech.entry(t.speaker).or_default() += o;
                for name in &either {
                    *could.entry(t.speaker).or_default().entry(name).or_default() += o;
                }
                if both.len() == 1 && either.len() == 1 {
                    let name = *both.iter().next().expect("one");
                    *alone.entry(t.speaker).or_default().entry(name).or_default() += o;
                }
            }
        }
        let roster = self.names();
        let candidates = |voice: usize| -> Vec<&str> {
            let total = speech.get(&voice).copied().unwrap_or(0);
            if total == 0 {
                return roster.iter().map(String::as_str).collect();
            }
            could
                .get(&voice)
                .map(|m| m.iter().filter(|(_, ms)| **ms as f32 >= MUST_BE_UNMUTED * total as f32).map(|(n, _)| *n).collect())
                .unwrap_or_default()
        };
        let voices: BTreeSet<usize> = turns.iter().map(|t| t.speaker).collect();
        let mut out: BTreeMap<usize, (String, Basis)> = BTreeMap::new();
        let mut used: BTreeSet<String> = BTreeSet::new();

        // 1. Voiceprints, unless Teams shows that person was muted while the voice spoke.
        for (voice, name) in named {
            let on_roster = roster.iter().find(|r| same_person(r, name));
            let fits = match on_roster {
                Some(r) => speech.get(voice).copied().unwrap_or(0) == 0 || candidates(*voice).contains(&r.as_str()),
                None => true,
            };
            if fits && !used.contains(name) {
                out.insert(*voice, (name.clone(), Basis::Voiceprint));
                used.insert(name.clone());
                if let Some(r) = on_roster {
                    used.insert(r.clone());
                }
            }
        }
        // 2. A voice heard while one person alone was unmuted, strongest first.
        let mut sure: Vec<(u64, usize, &str)> = Vec::new();
        for (voice, by) in &alone {
            let total: u64 = by.values().sum();
            if let Some((name, ms)) = by.iter().max_by_key(|(_, ms)| **ms) {
                if *ms >= ALONE_MS && *ms as f32 >= ALONE_SHARE * total as f32 {
                    sure.push((*ms, *voice, name));
                }
            }
        }
        sure.sort_by_key(|s| std::cmp::Reverse(s.0));
        for (ms, voice, name) in sure {
            if !out.contains_key(&voice) && !used.contains(name) {
                out.insert(voice, (name.to_owned(), Basis::Alone(ms)));
                used.insert(name.to_owned());
            }
        }
        // 3. Whoever is left: a voice that only one remaining person could have been.
        loop {
            let mut progress = false;
            for voice in &voices {
                if out.contains_key(voice) || speech.get(voice).copied().unwrap_or(0) == 0 {
                    continue;
                }
                let left: Vec<&str> = candidates(*voice).into_iter().filter(|n| !used.contains(*n)).collect();
                if let [only] = left[..] {
                    out.insert(*voice, (only.to_owned(), Basis::Elimination));
                    used.insert(only.to_owned());
                    progress = true;
                }
            }
            if !progress {
                break;
            }
        }
        out
    }
}

/// "Diwakar" from an earlier call and "Diwakar Mishra" on the roster are the same person.
fn same_person(roster: &str, known: &str) -> bool {
    let (r, k) = (roster.to_lowercase(), known.to_lowercase());
    r == k || (r.split_whitespace().next() == k.split_whitespace().next() && !k.contains(' '))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, muted: bool) -> Person {
        Person { name: name.into(), muted, me: false }
    }

    fn me(muted: bool) -> Person {
        Person { name: "Kshitij Kurandwad".into(), muted, me: true }
    }

    fn name(named: &BTreeMap<usize, (String, Basis)>, voice: usize) -> Option<&str> {
        named.get(&voice).map(|(n, _)| n.as_str())
    }

    fn turn(start_s: u64, end_s: u64, speaker: usize) -> Turn {
        Turn { start_ms: start_s * 1000, end_ms: end_s * 1000, speaker }
    }

    /// A sample every 2 s from `from` to `to` seconds with these people.
    fn fill(t: &mut Timeline, from: u64, to: u64, people: &[Person]) {
        let mut s = from;
        while s <= to {
            t.push(s * 1000, people.to_vec());
            s += 2;
        }
    }

    #[test]
    fn tiles_read_as_teams_writes_them() {
        let other = parse_tile(
            "diwakar mishra (Product, KSL), Has control of production tools, muted, Context menu is available",
        )
        .unwrap();
        assert_eq!(other, p("Diwakar Mishra", true));
        let open = parse_tile("prasad subramanian (Product, KSL), Has control of production tools, Context menu is available").unwrap();
        assert_eq!(open, p("Prasad Subramanian", false));
        let mine = parse_tile(
            "Myself video, kshitij kurandwad (IT Apps, KSL), Has control of production tools, Muted, Has context menu",
        )
        .unwrap();
        assert_eq!(mine, me(true));
        let guest = parse_tile("Sam O'Neil (Guest), Context menu is available").unwrap();
        assert_eq!(guest, p("Sam O'Neil", false));
        assert_eq!(parse_tile("Unmute mic"), None);
        assert_eq!(parse_tile("Transcription started by diwakar mishra (Product, KSL)."), None);
    }

    #[test]
    fn your_mute_and_the_one_unmuted_person() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 10, &[me(true), p("Diwakar", false), p("Amit", true)]);
        fill(&mut t, 12, 20, &[me(false), p("Diwakar", false), p("Amit", false)]);
        assert!(t.me_muted(1_000, 9_000));
        assert!(!t.me_muted(9_000, 13_000), "you unmuted at 12 s");
        assert!(!t.me_muted(15_000, 18_000));
        assert_eq!(t.alone(1_000, 9_000), Some("Diwakar"));
        assert_eq!(t.alone(15_000, 18_000), None, "two unmuted: not told by mute state");
        assert_eq!(t.alone(9_000, 13_000), None, "Amit unmuted at 12 s");
        let late = Timeline::default();
        assert!(!late.me_muted(0, 1_000), "nothing read: not muted");
        assert_eq!(t.names(), vec!["Diwakar", "Amit"]);
    }

    #[test]
    fn a_voice_heard_while_one_person_was_unmuted_is_theirs() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 30, &[me(true), p("Diwakar", false), p("Amit", true)]);
        let named = t.name_voices(&[turn(2, 20, 0)], &BTreeMap::new());
        assert_eq!(name(&named, 0), Some("Diwakar"));
        assert_eq!(named[&0].1, Basis::Alone(18_000));
    }

    #[test]
    fn two_unmuted_and_both_talking_are_told_apart() {
        let mut t = Timeline::default();
        // Diwakar alone for a while, then Prasad unmutes too and they talk over each other.
        fill(&mut t, 0, 10, &[me(true), p("Diwakar", false), p("Prasad", true), p("Amit", true)]);
        fill(&mut t, 12, 60, &[me(true), p("Diwakar", false), p("Prasad", false), p("Amit", true)]);
        let turns = [
            turn(1, 9, 0),   // Diwakar, alone
            turn(14, 20, 1), // the other voice
            turn(18, 26, 0), // overlapping
            turn(26, 40, 1),
            turn(40, 50, 0),
        ];
        let named = t.name_voices(&turns, &BTreeMap::new());
        assert_eq!(name(&named, 0), Some("Diwakar"));
        assert_eq!(name(&named, 1), Some("Prasad"), "the only other person unmuted");
        assert_eq!(named[&1].1, Basis::Elimination);
    }

    #[test]
    fn two_unmuted_with_nothing_else_to_go_on_stay_unnamed() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 60, &[me(true), p("Diwakar", false), p("Prasad", false), p("Amit", true)]);
        let named = t.name_voices(&[turn(2, 20, 0), turn(20, 40, 1)], &BTreeMap::new());
        assert!(named.is_empty(), "either could be either: {named:?}");
    }

    #[test]
    fn a_voiceprint_settles_who_is_who_when_two_are_unmuted() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 60, &[me(true), p("Diwakar Mishra", false), p("Prasad Subramanian", false), p("Amit", true)]);
        let known = BTreeMap::from([(1, "Prasad".to_owned())]);
        let named = t.name_voices(&[turn(2, 20, 0), turn(20, 40, 1)], &known);
        assert_eq!(name(&named, 1), Some("Prasad"));
        assert_eq!(name(&named, 0), Some("Diwakar Mishra"));
    }

    #[test]
    fn a_voiceprint_of_someone_muted_at_the_time_is_not_used() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 60, &[me(true), p("Diwakar", false), p("Amit", true)]);
        let known = BTreeMap::from([(0, "Amit".to_owned())]);
        let named = t.name_voices(&[turn(2, 30, 0)], &known);
        assert_eq!(name(&named, 0), Some("Diwakar"));
    }

    #[test]
    fn nothing_is_guessed_across_a_gap_in_the_readings() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 10, &[me(true), p("Asha", false), p("Prasad", true)]);
        // No readings for 30 s, then the same picture again.
        fill(&mut t, 40, 60, &[me(true), p("Asha", false), p("Prasad", true)]);
        assert!(t.me_muted(4_000, 8_000));
        assert!(!t.me_muted(20_000, 25_000), "you may have unmuted while nobody looked");
        assert_eq!(t.alone(20_000, 25_000), None);
        assert_eq!(t.alone(44_000, 50_000), Some("Asha"));
        assert!(!t.me_muted(75_000, 80_000), "nothing read after the call's last reading");
        let named = t.name_voices(&[turn(15, 35, 0)], &BTreeMap::new());
        assert_eq!(name(&named, 0), None);
    }

    #[test]
    fn a_late_mute_icon_does_not_rule_someone_out() {
        let mut t = Timeline::default();
        // Prasad unmutes at 10 s, but starts talking at 9.5 s (Teams showed it late).
        fill(&mut t, 0, 8, &[me(true), p("Diwakar", true), p("Prasad", true)]);
        fill(&mut t, 10, 60, &[me(true), p("Diwakar", true), p("Prasad", false)]);
        let named = t.name_voices(&[Turn { start_ms: 9_500, end_ms: 40_000, speaker: 0 }], &BTreeMap::new());
        assert_eq!(name(&named, 0), Some("Prasad"));
    }
}
