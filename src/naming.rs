//! Whose voice is whose, worked out when a call ends: the voices the voice step told apart, the
//! light on each person's tile while they spoke, the lines named during the call, who was muted,
//! and voices known from earlier calls. A name whisp is not sure of is written with a question
//! mark ("Asha Verma?"), to be confirmed or changed with one click.

use std::collections::{BTreeMap, BTreeSet};

use crate::callview::{self, App, Learnt};
use crate::roster::{self, Basis, Clues, TEAMS_SURE_MS};
use crate::speaking::watch::Seen;
use crate::speaking::{self, Evidence, Found};
use crate::transcript::Line;
use crate::voices::{self, Turn, Voices};

/// Heard this long while one person alone was unmuted, a voice is remembered as theirs.
const LEARN_ALONE_MS: u64 = 10_000;
/// Speech named by the app counts fully only from this share of what the voice said.
const NAMED_OF_SPEECH: f32 = 0.1;
/// The light on a tile is right a little less often than Teams' own captions.
const LIGHT_COUNTS: f32 = 0.8;
/// A voice with more than this share of speech that is someone else's is not remembered.
const MIXED: f32 = 0.2;

/// What is known when the call has ended.
pub struct Call<'a> {
    pub app: App,
    pub me: &'a str,
    pub turns: &'a [Turn],
    /// Each voice's print.
    pub voices: &'a [(usize, Vec<f32>)],
    /// The transcript, with the names lines got during the call other than by a light.
    pub lines: &'a [Line],
    pub seen: &'a Seen,
    pub known: &'a Voices,
    pub marks: &'a Learnt,
}

#[derive(Debug, Default)]
pub struct Named {
    /// The turns again, those that are someone else's than their voice under a number of their own.
    pub turns: Vec<Turn>,
    /// What each voice is called in the note: "Asha Verma", "Asha Verma?" or "Speaker 2".
    pub names: BTreeMap<usize, String>,
    /// Why, for the voices with a person's name.
    pub why: BTreeMap<usize, Basis>,
    /// The mark that showed who was speaking.
    pub mark: Option<Found>,
    /// Voices to remember, and whose they are.
    pub learn: Vec<(usize, String)>,
    /// How everyone with a name is written, for lines that had one already.
    pub written: BTreeMap<String, String>,
}

impl Call<'_> {
    pub fn name(&self) -> Named {
        let known_marks: BTreeSet<String> = self.marks.known(self.app).into_iter().map(|(m, _)| m).collect();
        let mark = self.seen.lights.find(self.turns, |m| known_marks.contains(m) || callview::telling(m));
        let (lit, lit_turns) = mark.as_ref().map(|m| self.seen.lights.evidence(self.turns, m)).unwrap_or_default();
        let said = self.evidence(&lit);

        let mut clues = Clues { voices: self.voices.to_vec(), ..Clues::default() };
        for (voice, by) in &said {
            let Some(n) = speaking::decide(by) else { continue };
            let enough = n.ms as f32 >= NAMED_OF_SPEECH * self.spoke(*voice) as f32;
            let to = if n.sure && enough { &mut clues.teams } else { &mut clues.likely };
            to.insert(*voice, (n.name, n.ms));
        }
        for (voice, name) in self.known.name_clusters(self.voices) {
            let like = |e: &Vec<f32>| self.known.voices.get(&name).map_or(0.0, |v| voices::cosine(&v.embedding, e));
            if let Some((_, e)) = self.voices.iter().find(|(v, _)| *v == voice).filter(|_| !voices::is_placeholder(&name)) {
                clues.known.insert(voice, (name.clone(), like(e)));
            }
        }
        let named = self.seen.people.name_voices(self.turns, &clues);

        // Turns that are someone else's than their voice.
        let mut turns = self.turns.to_vec();
        let mut names: BTreeMap<usize, String> = named.iter().map(|(v, (n, _))| (*v, n.clone())).collect();
        let mut next = turns.iter().map(|t| t.speaker + 1).max().unwrap_or(0);
        let mut as_id: BTreeMap<String, usize> = BTreeMap::new();
        let mut moved: BTreeMap<usize, u64> = BTreeMap::new();
        for (i, name) in speaking::other_hands(self.turns, &said, &lit_turns) {
            let t = &mut turns[i];
            if names.get(&t.speaker) == Some(&name) {
                continue;
            }
            *moved.entry(t.speaker).or_default() += t.end_ms - t.start_ms;
            t.speaker = *as_id.entry(name.clone()).or_insert_with(|| {
                names.insert(next, name);
                next += 1;
                next - 1
            });
        }

        let why: BTreeMap<usize, Basis> = named.iter().map(|(v, (_, b))| (*v, *b)).collect();
        let sure = self.sure(&turns, &names, &why);
        let written: BTreeMap<String, String> =
            sure.iter().map(|(n, sure)| (n.clone(), if *sure { n.clone() } else { voices::unsure(n) })).collect();
        let learn = why
            .iter()
            .filter(|(v, b)| {
                let much = matches!(b, Basis::Teams(ms) if *ms >= TEAMS_SURE_MS) || matches!(b, Basis::Alone(ms) if *ms >= LEARN_ALONE_MS);
                much && moved.get(v).copied().unwrap_or(0) as f32 <= MIXED * self.spoke(**v) as f32
            })
            .map(|(v, _)| (*v, names[v].clone()))
            .filter(|(_, n)| sure.get(n) == Some(&true))
            .collect();
        for n in names.values_mut() {
            if let Some(w) = written.get(n) {
                n.clone_from(w);
            }
        }
        // Voices every turn of which was someone else's need no number.
        let left: Vec<(usize, Vec<f32>)> = self.voices.iter().filter(|(v, _)| turns.iter().any(|t| t.speaker == *v)).cloned().collect();
        roster::number_the_rest(&mut names, &turns, &left);
        Named { turns, names, why, mark, learn, written }
    }

    pub fn spoke(&self, voice: usize) -> u64 {
        self.turns.iter().filter(|t| t.speaker == voice).map(|t| t.end_ms - t.start_ms).sum()
    }

    /// How long each voice spoke under each name: lines named during the call, and lights.
    fn evidence(&self, lit: &Evidence) -> Evidence {
        let mut out = named_lines(self.lines, self.turns, &[self.me]);
        for (voice, by) in lit {
            for (name, ms) in by {
                *out.entry(*voice).or_default().entry(name.clone()).or_default() += (*ms as f32 * LIGHT_COUNTS) as u64;
            }
        }
        out
    }

    /// For each person, whether most of the speech under their name is surely theirs. One person is
    /// written one way in a note.
    fn sure(&self, turns: &[Turn], names: &BTreeMap<usize, String>, why: &BTreeMap<usize, Basis>) -> BTreeMap<String, bool> {
        let certain: BTreeSet<&str> = why.iter().filter(|(_, b)| b.sure()).map(|(v, _)| names[v].as_str()).collect();
        let mut by: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
        for t in turns {
            let Some(name) = names.get(&t.speaker) else { continue };
            let sure = match why.get(&t.speaker) {
                // A voice like one of theirs, or single turns of someone heard surely elsewhere.
                Some(Basis::Alike) | None => certain.contains(name.as_str()),
                Some(b) => b.sure(),
            };
            let e = by.entry(name).or_default();
            let ms = t.end_ms - t.start_ms;
            e.0 += if sure { ms } else { 0 };
            e.1 += ms;
        }
        // Lines the app itself named are sure.
        for l in self.lines.iter().filter(|l| is_someone(&l.speaker, &[self.me])) {
            let ms = l.end_ms.saturating_sub(l.at_ms);
            let e = by.entry(&l.speaker).or_default();
            e.0 += ms;
            e.1 += ms;
        }
        by.into_iter().map(|(n, (sure, all))| (n.to_owned(), sure * 2 >= all)).collect()
    }
}

fn is_someone(name: &str, skip: &[&str]) -> bool {
    !(skip.iter().any(|s| s.eq_ignore_ascii_case(name)) || voices::is_unnamed(name) || voices::is_placeholder(name))
}

/// How long each voice spoke under each name lines got during the call. Lines under `skip`
/// (you), the sides of the meeting and numbered speakers count for nothing: in a room meeting the
/// room's lines run beside the call's, and named the call's voices "Room".
fn named_lines(lines: &[Line], turns: &[Turn], skip: &[&str]) -> Evidence {
    let mut heard = Evidence::new();
    for l in lines.iter().filter(|l| is_someone(&l.speaker, skip)) {
        if let Some(voice) = voices::speaker_at(turns, l.at_ms, l.end_ms) {
            *heard.entry(voice).or_default().entry(l.speaker.clone()).or_default() += l.end_ms.saturating_sub(l.at_ms);
        }
    }
    heard
}

#[cfg(test)]
mod tests;
