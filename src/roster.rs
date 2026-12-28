//! Who is in a call and who is muted, read from the call's window every few seconds, and
//! what that says about who spoke. A muted person's voice never reaches the call, so:
//! - while you are muted in Teams, the microphone is not you on the call;
//! - when one other person is unmuted, every voice on the call is theirs;
//! - when two are unmuted and both talk, each voice is one of the two, and the voice step
//!   (which tells the voices apart) plus the moments each was alone decide who is who.
//!
//! Only names and mute states are kept, in memory, for the call.

use std::collections::{BTreeMap, BTreeSet};

use crate::voices::{cosine, Turn};

/// Why a voice got its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// Teams put this name on this much of the voice's speech during the call (its captions, or
    /// one person unmuted).
    Teams(u64),
    /// A voiceprint from an earlier call, and that person was unmuted while the voice spoke.
    Voiceprint,
    /// The same, but the voice is not that much like it, or that person was not seen on the call.
    PerhapsVoiceprint,
    /// The app put this name on some of the voice's speech, too little or not clearly.
    Perhaps(u64),
    /// Heard for this long while that person alone was unmuted.
    Alone(u64),
    /// The only person left who was unmuted whenever the voice spoke.
    Elimination,
    /// Sounds like a voice that has this name: one person the voice step counted twice.
    Alike,
}

impl Basis {
    /// Whether the name can stand without a question mark.
    pub fn sure(self) -> bool {
        match self {
            Self::Teams(_) | Self::Voiceprint => true,
            Self::Alone(ms) => ms >= ALONE_SURE_MS,
            Self::PerhapsVoiceprint | Self::Perhaps(_) | Self::Elimination | Self::Alike => false,
        }
    }
}

/// What is known about a call's voices besides who was unmuted.
#[derive(Debug, Clone, Default)]
pub struct Clues {
    /// Voices whose lines Teams named during the call, and for how long. Several voices may
    /// carry one name: the voice step often counts a person twice.
    pub teams: BTreeMap<usize, (String, u64)>,
    /// The same where it is little, or not all for one person.
    pub likely: BTreeMap<usize, (String, u64)>,
    /// Voices like a voiceprint from an earlier call, and how much.
    pub known: BTreeMap<usize, (String, f32)>,
    /// Each voice's embedding.
    pub voices: Vec<(usize, Vec<f32>)>,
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
/// `neha kapoor (Product, Acme), Has control of production tools, muted, Context menu is
/// available`, or for your own tile `Myself video, alex lee (Team, Acme), …, Muted,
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

/// "neha kapoor (Product, Acme)" → "Neha Kapoor": the team in brackets goes, and a name
/// written all in lower case gets capitals.
pub fn display_name(raw: &str) -> String {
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

    fn muted_others(&self) -> BTreeSet<&str> {
        self.people.iter().filter(|p| !p.me && p.muted).map(|p| p.name.as_str()).collect()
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
/// The same that leaves no doubt.
const ALONE_SURE_MS: u64 = 8_000;
/// How much a voice is like a voiceprint that leaves no doubt (`voices::SAME_VOICE` finds one).
const SURE_VOICE: f32 = 0.65;
/// Someone seen this shortly before or after is still on the call: an app shows only some of the
/// people, and the one tile in view doesn't mean they are the only one.
const STILL_THERE_MS: u64 = 60_000;
/// Readings further apart than this say nothing about the time between them: someone could
/// have unmuted and muted again unseen (the window was busy, or Teams was minimised).
const MAX_GAP_MS: u64 = 10_000;
/// Speech this long under one name from Teams names a voice ahead of an old voiceprint, and is
/// enough to remember the voice by.
pub const TEAMS_SURE_MS: u64 = 15_000;
/// Cosine similarity from which two voices of one call are one person. Stricter than matching a
/// voiceprint (`voices::SAME_VOICE`), since a wrong name is worse than none: in public test
/// recordings the halves of one person's speech scored 0.73 or more, two people up to 0.55.
const ALIKE: f32 = 0.7;
/// Two voices that talk at the same time for this long are two people, however alike.
const TOGETHER_MS: u64 = 1_500;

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
        self.places(start, end).map_or(&[], |(first, last)| &self.samples[first..=last])
    }

    /// Where those samples are.
    fn places(&self, start: u64, end: u64) -> Option<(usize, usize)> {
        let first = self.samples.partition_point(|s| s.at_ms <= start).checked_sub(1)?;
        let last = self.samples.partition_point(|s| s.at_ms < end).min(self.samples.len() - 1).max(first);
        let around = &self.samples[first..=last];
        let tail = around.last().map_or(0, |s| end.saturating_sub(s.at_ms));
        let head = start.saturating_sub(around[0].at_ms);
        if head > MAX_GAP_MS || tail > MAX_GAP_MS || around.windows(2).any(|w| w[1].at_ms - w[0].at_ms > MAX_GAP_MS) {
            return None;
        }
        Some((first, last))
    }

    /// Whether someone other than the people in samples `first` to `last` was on the call shortly
    /// before or after.
    fn others_near(&self, first: usize, last: usize) -> bool {
        let shown = |i: usize, name: &str| self.samples[i].people.iter().any(|p| p.name == name);
        let (from, to) = (self.samples[first].at_ms.saturating_sub(STILL_THERE_MS), self.samples[last].at_ms + STILL_THERE_MS);
        let near = self.samples.partition_point(|s| s.at_ms < from)..self.samples.partition_point(|s| s.at_ms <= to);
        self.samples[near].iter().flat_map(|s| &s.people).any(|p| !p.me && (first..=last).any(|i| !shown(i, &p.name)))
    }

    /// True when you were muted in Teams for the whole of `[start, end)`.
    pub fn me_muted(&self, start: u64, end: u64) -> bool {
        let around = self.around(start, end);
        !around.is_empty() && around.iter().all(|s| s.me_muted() == Some(true))
    }

    /// The one other person unmuted for the whole of `[start, end)`, if exactly one was.
    pub fn alone(&self, start: u64, end: u64) -> Option<&str> {
        let (from, to) = self.places(start, end)?;
        let around = &self.samples[from..=to];
        let first = around.first()?.unmuted_others();
        if first.len() != 1 || around.iter().any(|s| s.unmuted_others() != first) || self.others_near(from, to) {
            return None;
        }
        first.into_iter().next()
    }

    /// Names the voices the voice step found, from what Teams said during the call, voiceprints
    /// and who could have spoken when each voice did. Voices with nothing to go on are left out.
    pub fn name_voices(&self, turns: &[Turn], clues: &Clues) -> BTreeMap<usize, (String, Basis)> {
        let mut speech: BTreeMap<usize, u64> = BTreeMap::new();
        // Per voice: time each person was unmuted while it spoke, was shown muted all the while,
        // and was the only one unmuted. Someone whose tile is off screen is neither.
        let mut could: BTreeMap<usize, BTreeMap<&str, u64>> = BTreeMap::new();
        let mut muted: BTreeMap<usize, BTreeMap<&str, u64>> = BTreeMap::new();
        let mut alone: BTreeMap<usize, BTreeMap<&str, u64>> = BTreeMap::new();
        for (i, w) in self.samples.windows(2).enumerate().filter(|(_, w)| w[1].at_ms - w[0].at_ms <= MAX_GAP_MS) {
            let (a, b) = (w[0].unmuted_others(), w[1].unmuted_others());
            let (ma, mb) = (w[0].muted_others(), w[1].muted_others());
            let one = if a.len() == 1 && a == b && !self.others_near(i, i + 1) { a.iter().next().copied() } else { None };
            for t in turns {
                let o = t.end_ms.min(w[1].at_ms).saturating_sub(t.start_ms.max(w[0].at_ms));
                if o == 0 {
                    continue;
                }
                *speech.entry(t.speaker).or_default() += o;
                for name in a.union(&b) {
                    *could.entry(t.speaker).or_default().entry(name).or_default() += o;
                }
                for name in ma.intersection(&mb) {
                    *muted.entry(t.speaker).or_default().entry(name).or_default() += o;
                }
                if let Some(name) = one {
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
        // Teams showed this person muted while the voice spoke, so it is someone else's.
        let ruled_out = |voice: usize, name: &str| -> bool {
            let total = speech.get(&voice).copied().unwrap_or(0) as f32;
            let was_muted = |m: &BTreeMap<&str, u64>| m.iter().any(|(n, ms)| same_person(n, name) && *ms as f32 > (1.0 - MUST_BE_UNMUTED) * total);
            muted.get(&voice).is_some_and(was_muted)
        };
        let voices: BTreeSet<usize> = turns.iter().map(|t| t.speaker).collect();
        let mut out: BTreeMap<usize, (String, Basis)> = BTreeMap::new();
        let mut used: BTreeSet<String> = BTreeSet::new();

        // 1. The name Teams gave most of what the voice said. Teams knows who spoke, so neither
        // the mute states whisp read nor another voice of that name argue with it.
        let by_teams = |sure: bool| clues.teams.iter().filter(move |(_, (_, ms))| (*ms >= TEAMS_SURE_MS) == sure);
        for (voice, (name, ms)) in by_teams(true) {
            out.insert(*voice, (name.clone(), Basis::Teams(*ms)));
            used.insert(name.clone());
        }
        // 2. Voiceprints of people on the call, unless they were shown muted while the voice spoke.
        let by_print = |on_call: bool, out: &mut BTreeMap<usize, (String, Basis)>, used: &mut BTreeSet<String>| {
            for (voice, (name, like)) in &clues.known {
                let on_roster = roster.iter().find(|r| same_person(r, name));
                let taken = used.contains(name) || on_roster.is_some_and(|r| used.contains(r));
                if (on_roster.is_some() || roster.is_empty()) == on_call && !out.contains_key(voice) && !taken && !ruled_out(*voice, name) {
                    out.insert(*voice, (name.clone(), if on_call && *like >= SURE_VOICE { Basis::Voiceprint } else { Basis::PerhapsVoiceprint }));
                    used.insert(name.clone());
                    used.extend(on_roster.cloned());
                }
            }
        };
        by_print(true, &mut out, &mut used);
        // 3. Less from Teams still beats working it out.
        for (voice, (name, ms)) in by_teams(false) {
            if !out.contains_key(voice) {
                out.insert(*voice, (name.clone(), Basis::Teams(*ms)));
                used.insert(name.clone());
            }
        }
        // 4. A voice heard while one person alone was unmuted.
        for (voice, by) in &alone {
            let total: u64 = by.values().sum();
            if let Some((name, ms)) = by.iter().max_by_key(|(_, ms)| **ms) {
                if *ms >= ALONE_MS && *ms as f32 >= ALONE_SHARE * total as f32 && !out.contains_key(voice) {
                    out.insert(*voice, ((*name).to_owned(), Basis::Alone(*ms)));
                    used.insert((*name).to_owned());
                }
            }
        }
        // 5. A little from the app, or not all for one person.
        for (voice, (name, ms)) in &clues.likely {
            if !out.contains_key(voice) && !ruled_out(*voice, name) {
                out.insert(*voice, (name.clone(), Basis::Perhaps(*ms)));
                used.insert(name.clone());
            }
        }
        // 6. A voiceprint of someone whose tile was never seen: perhaps a phone, perhaps someone alike.
        by_print(false, &mut out, &mut used);
        // 7. A voice like a named one, then whoever is left: a voice that only one remaining
        // person could have been. In that order, or a person's second voice would take the name
        // of whoever is left.
        loop {
            let alike = voices.iter().filter(|v| !out.contains_key(v)).find_map(|v| {
                let (_, name) = out
                    .iter()
                    .filter(|(o, (name, _))| !ruled_out(*v, name) && !together(turns, *v, **o))
                    .filter_map(|(o, (name, _))| Some((likeness(&clues.voices, *v, *o)?, name)))
                    .filter(|(s, _)| *s >= ALIKE)
                    .max_by(|a, b| a.0.total_cmp(&b.0))?;
                Some((*v, name.clone()))
            });
            if let Some((voice, name)) = alike {
                out.insert(voice, (name, Basis::Alike));
                continue;
            }
            let last = voices.iter().filter(|v| !out.contains_key(v) && speech.get(v).copied().unwrap_or(0) > 0).find_map(|v| {
                let left: Vec<&str> = candidates(*v).into_iter().filter(|n| !used.contains(*n)).collect();
                if let [only] = left[..] { Some((*v, only.to_owned())) } else { None }
            });
            let Some((voice, name)) = last else { break };
            used.insert(name.clone());
            out.insert(voice, (name, Basis::Elimination));
        }
        out
    }

    /// How many others were unmuted while a voice spoke, at most: for saying in the log why it
    /// has no name.
    pub fn most_unmuted(&self, turns: &[Turn], voice: usize) -> usize {
        turns.iter().filter(|t| t.speaker == voice).flat_map(|t| self.around(t.start_ms, t.end_ms)).map(|s| s.unmuted_others().len()).max().unwrap_or(0)
    }
}

fn likeness(voices: &[(usize, Vec<f32>)], a: usize, b: usize) -> Option<f32> {
    let of = |id| voices.iter().find(|(v, _)| *v == id).map(|(_, e)| e);
    Some(cosine(of(a)?, of(b)?))
}

/// Whether two voices talked over each other, which one person can't.
pub fn together(turns: &[Turn], a: usize, b: usize) -> bool {
    let of = |id| turns.iter().filter(move |t| t.speaker == id);
    let both: u64 = of(a).flat_map(|x| of(b).map(move |y| x.end_ms.min(y.end_ms).saturating_sub(x.start_ms.max(y.start_ms)))).sum();
    both >= TOGETHER_MS
}

/// Numbers the voices that got no name, in the order given: "Speaker 1", "Speaker 2". Voices
/// alike enough to be one person share a number.
pub fn number_the_rest(names: &mut BTreeMap<usize, String>, turns: &[Turn], voices: &[(usize, Vec<f32>)]) {
    let mut numbered: Vec<(usize, String)> = Vec::new();
    for (id, _) in voices {
        if names.contains_key(id) {
            continue;
        }
        let same = numbered
            .iter()
            .filter(|(o, _)| !together(turns, *id, *o))
            .filter_map(|(o, n)| Some((likeness(voices, *id, *o)?, n.clone())))
            .filter(|(s, _)| *s >= ALIKE)
            .max_by(|a, b| a.0.total_cmp(&b.0));
        let name = same.map(|(_, n)| n).unwrap_or_else(|| {
            let n = numbered.iter().map(|(_, n)| n).collect::<BTreeSet<_>>().len() + 1;
            format!("Speaker {n}")
        });
        names.insert(*id, name.clone());
        numbered.push((*id, name));
    }
}

/// "Neha" from an earlier call and "Neha Kapoor" on the roster are the same person.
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
        Person { name: "Alex Lee".into(), muted, me: true }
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
            "neha kapoor (Product, Acme), Has control of production tools, muted, Context menu is available",
        )
        .unwrap();
        assert_eq!(other, p("Neha Kapoor", true));
        let open = parse_tile("vikram rao (Product, Acme), Has control of production tools, Context menu is available").unwrap();
        assert_eq!(open, p("Vikram Rao", false));
        let mine = parse_tile(
            "Myself video, alex lee (Team, Acme), Has control of production tools, Muted, Has context menu",
        )
        .unwrap();
        assert_eq!(mine, me(true));
        let guest = parse_tile("Sam O'Neil (Guest), Context menu is available").unwrap();
        assert_eq!(guest, p("Sam O'Neil", false));
        assert_eq!(parse_tile("Unmute mic"), None);
        assert_eq!(parse_tile("Transcription started by neha kapoor (Product, Acme)."), None);
    }

    #[test]
    fn your_mute_and_the_one_unmuted_person() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 10, &[me(true), p("Neha", false), p("Sam", true)]);
        fill(&mut t, 12, 20, &[me(false), p("Neha", false), p("Sam", false)]);
        assert!(t.me_muted(1_000, 9_000));
        assert!(!t.me_muted(9_000, 13_000), "you unmuted at 12 s");
        assert!(!t.me_muted(15_000, 18_000));
        assert_eq!(t.alone(1_000, 9_000), Some("Neha"));
        assert_eq!(t.alone(15_000, 18_000), None, "two unmuted: not told by mute state");
        assert_eq!(t.alone(9_000, 13_000), None, "Sam unmuted at 12 s");
        let late = Timeline::default();
        assert!(!late.me_muted(0, 1_000), "nothing read: not muted");
        assert_eq!(t.names(), vec!["Neha", "Sam"]);
    }

    #[test]
    fn a_voice_heard_while_one_person_was_unmuted_is_theirs() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 30, &[me(true), p("Neha", false), p("Sam", true)]);
        let named = t.name_voices(&[turn(2, 20, 0)], &Clues::default());
        assert_eq!(name(&named, 0), Some("Neha"));
        assert_eq!(named[&0].1, Basis::Alone(18_000));
    }

    #[test]
    fn two_unmuted_and_both_talking_are_told_apart() {
        let mut t = Timeline::default();
        // Neha alone for a while, then Vikram unmutes too and they talk over each other.
        fill(&mut t, 0, 10, &[me(true), p("Neha", false), p("Vikram", true), p("Sam", true)]);
        fill(&mut t, 12, 60, &[me(true), p("Neha", false), p("Vikram", false), p("Sam", true)]);
        let turns = [
            turn(1, 9, 0),   // Neha, alone
            turn(14, 20, 1), // the other voice
            turn(18, 26, 0), // overlapping
            turn(26, 40, 1),
            turn(40, 50, 0),
        ];
        let named = t.name_voices(&turns, &Clues::default());
        assert_eq!(name(&named, 0), Some("Neha"));
        assert_eq!(name(&named, 1), Some("Vikram"), "the only other person unmuted");
        assert_eq!(named[&1].1, Basis::Elimination);
    }

    #[test]
    fn two_unmuted_with_nothing_else_to_go_on_stay_unnamed() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 60, &[me(true), p("Neha", false), p("Vikram", false), p("Sam", true)]);
        let named = t.name_voices(&[turn(2, 20, 0), turn(20, 40, 1)], &Clues::default());
        assert!(named.is_empty(), "either could be either: {named:?}");
    }

    #[test]
    fn a_voiceprint_settles_who_is_who_when_two_are_unmuted() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 60, &[me(true), p("Neha Kapoor", false), p("Vikram Rao", false), p("Sam", true)]);
        let known = Clues { known: BTreeMap::from([(1, ("Vikram".to_owned(), 0.8))]), ..Default::default() };
        let named = t.name_voices(&[turn(2, 20, 0), turn(20, 40, 1)], &known);
        assert_eq!(name(&named, 1), Some("Vikram"));
        assert_eq!(name(&named, 0), Some("Neha Kapoor"));
    }

    #[test]
    fn a_voiceprint_of_someone_muted_at_the_time_is_not_used() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 60, &[me(true), p("Neha", false), p("Sam", true)]);
        let known = Clues { known: BTreeMap::from([(0, ("Sam".to_owned(), 0.8))]), ..Default::default() };
        let named = t.name_voices(&[turn(2, 30, 0)], &known);
        assert_eq!(name(&named, 0), Some("Neha"));
    }

    #[test]
    fn nothing_is_guessed_across_a_gap_in_the_readings() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 10, &[me(true), p("Asha", false), p("Vikram", true)]);
        // No readings for 30 s, then the same picture again.
        fill(&mut t, 40, 60, &[me(true), p("Asha", false), p("Vikram", true)]);
        assert!(t.me_muted(4_000, 8_000));
        assert!(!t.me_muted(20_000, 25_000), "you may have unmuted while nobody looked");
        assert_eq!(t.alone(20_000, 25_000), None);
        assert_eq!(t.alone(44_000, 50_000), Some("Asha"));
        assert!(!t.me_muted(75_000, 80_000), "nothing read after the call's last reading");
        let named = t.name_voices(&[turn(15, 35, 0)], &Clues::default());
        assert_eq!(name(&named, 0), None);
    }

    #[test]
    fn a_late_mute_icon_does_not_rule_someone_out() {
        let mut t = Timeline::default();
        // Vikram unmutes at 10 s, but starts talking at 9.5 s (Teams showed it late).
        fill(&mut t, 0, 8, &[me(true), p("Neha", true), p("Vikram", true)]);
        fill(&mut t, 10, 60, &[me(true), p("Neha", true), p("Vikram", false)]);
        let named = t.name_voices(&[Turn { start_ms: 9_500, end_ms: 40_000, speaker: 0 }], &Clues::default());
        assert_eq!(name(&named, 0), Some("Vikram"));
    }

    fn teams(list: &[(usize, &str, u64)]) -> BTreeMap<usize, (String, u64)> {
        list.iter().map(|(v, n, s)| (*v, (n.to_string(), s * 1000))).collect()
    }

    #[test]
    fn one_person_counted_as_two_voices_is_named_twice() {
        // Neha and Vikram unmuted throughout; the voice step splits Neha in two (0 and 2).
        let mut t = Timeline::default();
        fill(&mut t, 0, 100, &[me(true), p("Neha", false), p("Vikram", false)]);
        let turns = [turn(2, 30, 0), turn(30, 60, 1), turn(60, 80, 2)];
        let by_teams = Clues { teams: teams(&[(0, "Neha", 25), (1, "Vikram", 25), (2, "Neha", 16)]), ..Default::default() };
        let named = t.name_voices(&turns, &by_teams);
        assert_eq!((name(&named, 0), name(&named, 1), name(&named, 2)), (Some("Neha"), Some("Vikram"), Some("Neha")));

        // With no name from Teams for the second half, it sounds like Neha: not Vikram, though
        // he is the only one left.
        let by_sound = Clues {
            teams: teams(&[(0, "Neha", 25)]),
            voices: vec![(0, vec![1.0, 0.0]), (2, vec![0.9, 0.3])],
            ..Default::default()
        };
        let named = t.name_voices(&[turns[0], turns[2]], &by_sound);
        assert_eq!(named.get(&2), Some(&("Neha".to_owned(), Basis::Alike)));
    }

    #[test]
    fn alike_voices_that_talk_at_once_are_two_people() {
        let t = Timeline::default();
        let clues = Clues {
            teams: teams(&[(0, "Neha", 25)]),
            voices: vec![(0, vec![1.0, 0.0]), (1, vec![0.9, 0.3])],
            ..Default::default()
        };
        assert_eq!(name(&t.name_voices(&[turn(0, 30, 0), turn(20, 40, 1)], &clues), 1), None);
        assert_eq!(name(&t.name_voices(&[turn(0, 30, 0), turn(30, 40, 1)], &clues), 1), Some("Neha"));
    }

    #[test]
    fn a_voice_alike_is_not_someone_shown_muted() {
        let mut t = Timeline::default();
        fill(&mut t, 0, 30, &[me(true), p("Neha", false), p("Vikram", false), p("Sam", false)]);
        fill(&mut t, 32, 60, &[me(true), p("Neha", true), p("Vikram", false), p("Sam", false)]);
        let clues = Clues {
            teams: teams(&[(0, "Neha", 25)]),
            voices: vec![(0, vec![1.0, 0.0]), (1, vec![0.9, 0.3])],
            ..Default::default()
        };
        assert_eq!(name(&t.name_voices(&[turn(0, 30, 0), turn(34, 58, 1)], &clues), 1), None);
    }

    #[test]
    fn someone_off_screen_keeps_the_name_they_are_known_by() {
        // Teams shows only some tiles in a big meeting: Asha's is not among them while she talks.
        let mut t = Timeline::default();
        fill(&mut t, 0, 8, &[me(true), p("Asha", true), p("Neha", false), p("Vikram", false)]);
        fill(&mut t, 10, 60, &[me(true), p("Neha", false), p("Vikram", false)]);
        let turns = [turn(12, 40, 0)];
        let captioned = Clues { teams: teams(&[(0, "Asha", 20)]), ..Default::default() };
        assert_eq!(name(&t.name_voices(&turns, &captioned), 0), Some("Asha"));
        let known = Clues { known: BTreeMap::from([(0, ("Asha".to_owned(), 0.8))]), ..Default::default() };
        assert_eq!(name(&t.name_voices(&turns, &known), 0), Some("Asha"));
    }

    #[test]
    fn someone_who_said_little_is_named_by_teams_but_a_voiceprint_goes_first() {
        let t = Timeline::default(); // the tiles could not be read at all
        let clues = Clues {
            teams: teams(&[(0, "Neha", 5), (1, "Vikram", 5)]),
            known: BTreeMap::from([(1, ("Asha".to_owned(), 0.8))]),
            ..Default::default()
        };
        let named = t.name_voices(&[turn(0, 6, 0), turn(6, 12, 1)], &clues);
        assert_eq!(named[&0], ("Neha".to_owned(), Basis::Teams(5_000)));
        assert_eq!(named[&1], ("Asha".to_owned(), Basis::Voiceprint));
    }

    #[test]
    fn unnamed_voices_are_numbered_by_person() {
        let voices = vec![(3, vec![1.0, 0.0, 0.0]), (0, vec![0.0, 1.0, 0.0]), (1, vec![0.9, 0.2, 0.0]), (2, vec![0.0, 0.0, 1.0])];
        let mut names = BTreeMap::from([(0, "Neha".to_owned())]);
        number_the_rest(&mut names, &[], &voices);
        assert_eq!((names[&3].as_str(), names[&1].as_str(), names[&2].as_str()), ("Speaker 1", "Speaker 1", "Speaker 2"));
        assert_eq!(names[&0], "Neha");
    }
}
