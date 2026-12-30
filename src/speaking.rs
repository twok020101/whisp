//! Who is speaking, from what every call app shows: a ring, a glow or small bars on the tile of
//! the person talking.
//!
//! The apps don't say "this is the speaking mark", they draw it differently, and an update may
//! change how. So whisp keeps everything about a tile that can change (its *marks*: style class
//! names, words of its label, whether it keeps changing) and finds out which of them follows the
//! call's sound. After the call the voices whisp told apart are laid beside each mark's on and off:
//! the mark that comes with one name for each voice is the speaking mark, and it then says whose
//! voice each one is. A few clear moments per person are enough, so it doesn't matter that marks
//! lag, linger after someone stops, or can't be seen while the window is covered.
//!
//! Marks known from earlier (built in, or found on an earlier call) name lines during the call.
//! Everything here is plain data, so it is the same on every system; only reading the windows
//! is not. Names and marks stay in memory for the call.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::callview::LAST;
use crate::voices::Turn;

pub mod watch;

/// The mark of a tile whose look keeps changing: Google Meet animates its bars by swapping style
/// classes whose names mean nothing and change with every release.
pub const MOVING: &str = "~moving";

/// One other person's tile, as seen at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub name: String,
    pub marks: BTreeSet<String>,
}

/// One reading of the call's window.
#[derive(Debug, Clone)]
struct Moment {
    at_ms: u64,
    /// Person and what their tile showed, as places in `people` and `looks`.
    tiles: Vec<(usize, usize)>,
}

/// Everything the tiles showed during a call.
#[derive(Debug, Clone, Default)]
pub struct Lights {
    people: Vec<String>,
    marks: Vec<String>,
    looks: Vec<BTreeSet<usize>>,
    /// Where a mark or a look is in the lists above.
    mark_at: HashMap<String, usize>,
    look_at: HashMap<BTreeSet<usize>, usize>,
    moments: Vec<Moment>,
}

/// A mark that shows who is speaking, and how well it did.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub mark: String,
    /// How long after a voice the mark comes (negative: the mark is first).
    pub late_ms: i64,
    /// 0 to 1: how far the mark and the voices agree.
    pub fit: f32,
}

/// For each voice, how long each person's tile said it was them.
pub type Evidence = BTreeMap<usize, BTreeMap<String, u64>>;

/// Time is looked at in steps of this length.
const STEP_MS: u64 = 200;
/// A reading holds until the next one, but no longer than this.
const HOLDS_MS: u64 = 1_500;
/// How far apart a voice and its mark are looked for.
const LAG_MS: i64 = 3_000;
const LAG_STEP_MS: i64 = 200;
/// A tile whose look changed this often within `MOVING_MS` is moving. One change is a mark going
/// on or off, two are a pointer passing over it.
const MOVES: usize = 3;
const MOVING_MS: u64 = 2_000;
/// Looks and marks past these are left out: a page that is redrawn all the time.
const MAX_LOOKS: usize = 20_000;
const MAX_MARKS: usize = 2_000;
/// How well a mark must fit to be believed: one known to show who speaks, and any other.
const FITS_KNOWN: f32 = 0.12;
const FITS: f32 = 0.35;
/// Voices must have been heard for this long beside a mark before it can be judged.
const ENOUGH_MS: u64 = 15_000;
/// While several people are marked, the one marked last is most likely speaking: marks linger.
const NEWEST: f32 = 0.7;

impl Lights {
    pub fn push(&mut self, at_ms: u64, tiles: &[Tile]) {
        if tiles.is_empty() || self.moments.last().is_some_and(|m| m.at_ms >= at_ms) {
            return;
        }
        let mut seen: Vec<(usize, BTreeSet<usize>)> = Vec::with_capacity(tiles.len());
        for t in tiles {
            let person = place(&mut self.people, &t.name);
            let marks: Vec<usize> = t.marks.iter().filter_map(|m| self.mark(m)).collect();
            // Someone shown twice (a tile and a row in the list of people): what either shows.
            match seen.iter_mut().find(|(p, _)| *p == person) {
                Some((_, look)) => look.extend(marks),
                None => seen.push((person, marks.into_iter().collect())),
            }
        }
        let seen = seen.into_iter().filter_map(|(p, look)| Some((p, self.look(look)?))).collect();
        self.moments.push(Moment { at_ms, tiles: seen });
    }

    fn mark(&mut self, mark: &str) -> Option<usize> {
        if let Some(i) = self.mark_at.get(mark) {
            return Some(*i);
        }
        (self.marks.len() < MAX_MARKS).then(|| {
            self.marks.push(mark.to_owned());
            self.mark_at.insert(mark.to_owned(), self.marks.len() - 1);
            self.marks.len() - 1
        })
    }

    fn look(&mut self, look: BTreeSet<usize>) -> Option<usize> {
        if let Some(i) = self.look_at.get(&look) {
            return Some(*i);
        }
        (self.looks.len() < MAX_LOOKS).then(|| {
            self.looks.push(look.clone());
            self.look_at.insert(look, self.looks.len() - 1);
            self.looks.len() - 1
        })
    }

    /// Who said what was heard in `[start, end)`, going by the marks known to show the speaker and
    /// how late each comes.
    pub fn who(&self, start_ms: u64, end_ms: u64, known: &[(String, i64)]) -> Option<&str> {
        // From a little before, to tell a new mark from one that lingers.
        let from = self.moments.partition_point(|m| m.at_ms + 8_000 < start_ms);
        let to = self.moments.partition_point(|m| m.at_ms <= end_ms + LAG_MS as u64);
        let part = &self.moments[from..to.max(from)];
        let steps = (end_ms.saturating_sub(start_ms) / STEP_MS).max(1);
        known.iter().filter(|(mark, _)| mark != LAST || self.has_moved(mark)).find_map(|(mark, late_ms)| {
            let on = self.on(mark, part);
            let first = start_ms.saturating_add_signed(*late_ms) / STEP_MS;
            let mut by: BTreeMap<usize, f32> = BTreeMap::new();
            for (p, w) in on.range(first..first + steps).flat_map(|(_, marked)| marked) {
                *by.entry(*p).or_default() += w;
            }
            let all: f32 = by.values().sum();
            let (person, most) = by.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
            (most >= 0.7 * all && most >= 0.4 * steps as f32).then(|| self.people[person].as_str())
        })
    }

    /// Whether `mark` was ever on someone else, or on nobody. There is always a last tile, so one
    /// that has stayed the same all along may only be how the window is laid out.
    fn has_moved(&self, mark: &str) -> bool {
        let Some(id) = self.mark_at.get(mark) else { return false };
        let mut on = self.moments.iter().map(|m| m.tiles.iter().find(|(_, l)| self.looks[*l].contains(id)).map(|(p, _)| *p));
        let first = on.next();
        on.any(|now| Some(now) != first)
    }

    /// For each step of time, who shows `mark` and how much that says (their weights add to 1).
    fn on(&self, mark: &str, moments: &[Moment]) -> BTreeMap<u64, Vec<(usize, f32)>> {
        let mut out = BTreeMap::new();
        let moving = (mark == MOVING).then(|| self.moving(moments));
        let Some(id) = self.mark_at.get(mark).copied().or(moving.as_ref().map(|_| 0)) else { return out };
        // When each marked person's mark came on.
        let mut since: BTreeMap<usize, u64> = BTreeMap::new();
        for (i, m) in moments.iter().enumerate() {
            let shows = |(p, l): &(usize, usize)| match &moving {
                Some(moving) => moving.contains(&(i, *p)),
                None => self.looks[*l].contains(&id),
            };
            let now: BTreeSet<usize> = m.tiles.iter().filter(|t| shows(t)).map(|(p, _)| *p).collect();
            since.retain(|p, _| now.contains(p));
            for p in &now {
                since.entry(*p).or_insert(m.at_ms);
            }
            if since.is_empty() {
                continue;
            }
            let newest = since.values().max().copied().unwrap_or(0);
            let n_new = since.values().filter(|t| **t == newest).count() as f32;
            let n_old = since.len() as f32 - n_new;
            let weights: Vec<(usize, f32)> = since
                .iter()
                .map(|(p, t)| {
                    let w = match (*t == newest, n_old > 0.0) {
                        (true, true) => NEWEST / n_new,
                        (true, false) => 1.0 / n_new,
                        (false, _) => (1.0 - NEWEST) / n_old,
                    };
                    (*p, w)
                })
                .collect();
            let until = moments.get(i + 1).map_or(m.at_ms + STEP_MS, |n| n.at_ms).min(m.at_ms + HOLDS_MS);
            for step in m.at_ms.div_ceil(STEP_MS)..until.div_ceil(STEP_MS) {
                out.insert(step, weights.clone());
            }
        }
        out
    }

    /// The moments (by place) at which a person's tile kept changing its look.
    fn moving(&self, moments: &[Moment]) -> BTreeSet<(usize, usize)> {
        let mut last: HashMap<usize, usize> = HashMap::new();
        let mut changes: HashMap<usize, Vec<u64>> = HashMap::new();
        for m in moments {
            for (p, l) in &m.tiles {
                if last.insert(*p, *l).is_some_and(|before| before != *l) {
                    changes.entry(*p).or_default().push(m.at_ms);
                }
            }
        }
        let mut out = BTreeSet::new();
        for (i, m) in moments.iter().enumerate() {
            for (p, _) in &m.tiles {
                let Some(c) = changes.get(p) else { continue };
                let from = c.partition_point(|t| *t + MOVING_MS / 2 < m.at_ms);
                let to = c.partition_point(|t| *t <= m.at_ms + MOVING_MS / 2);
                if to - from >= MOVES {
                    out.insert((i, *p));
                }
            }
        }
        out
    }

    /// Finds the mark that follows the call's voices. `known` marks are believed on less.
    pub fn find(&self, turns: &[Turn], known: impl Fn(&str) -> bool) -> Option<Found> {
        let voiced = Voiced::new(turns);
        let mut best: Option<(bool, Found)> = None;
        for mark in self.changing() {
            let is_known = known(&mark);
            let on = self.on(&mark, &self.moments);
            let Some((late_ms, fit)) = self.best_lag(&on, &voiced) else { continue };
            if fit < if is_known { FITS_KNOWN } else { FITS } {
                continue;
            }
            // A known mark wins unless another does far better.
            let ahead = |f: &Found, k: bool| f.fit + if k { 0.2 } else { 0.0 };
            let found = Found { mark, late_ms, fit };
            if best.as_ref().is_none_or(|(k, b)| ahead(&found, is_known) > ahead(b, *k)) {
                best = Some((is_known, found));
            }
        }
        best.map(|(_, f)| f)
    }

    /// Marks some tile had at one moment and not at another, and whether tiles were moving.
    fn changing(&self) -> Vec<String> {
        let mut with: HashMap<usize, usize> = HashMap::new();
        let mut looks: HashMap<usize, usize> = HashMap::new();
        for (_, l) in self.moments.iter().flat_map(|m| &m.tiles) {
            *looks.entry(*l).or_default() += 1;
        }
        let all: usize = looks.values().sum();
        for (l, n) in &looks {
            for m in &self.looks[*l] {
                *with.entry(*m).or_default() += n;
            }
        }
        let mut out: Vec<(usize, String)> = with.into_iter().filter(|(_, n)| *n < all && *n >= 5).map(|(m, _)| (m, self.marks[m].clone())).collect();
        out.sort();
        let mut out: Vec<String> = out.into_iter().map(|(_, m)| m).collect();
        out.push(MOVING.to_owned());
        out
    }

    /// The delay at which a mark and the voices agree best, and how well they do.
    fn best_lag(&self, on: &BTreeMap<u64, Vec<(usize, f32)>>, voiced: &Voiced) -> Option<(i64, f32)> {
        let watched = self.watched();
        let mut best: Option<(i64, f32)> = None;
        let mut lag = -LAG_MS;
        while lag <= LAG_MS {
            let shift = lag / STEP_MS as i64;
            // Per voice and person, and over all voices.
            let mut by: BTreeMap<usize, BTreeMap<usize, f32>> = BTreeMap::new();
            let (mut spoken, mut quiet, mut lit_quiet) = (0f32, 0f32, 0f32);
            for step in &watched {
                let Some(said) = step.checked_add_signed(-shift) else { continue };
                match voiced.at(said) {
                    [] => {
                        if voiced.quiet_around(said) {
                            quiet += 1.0;
                            lit_quiet += f32::from(u8::from(on.contains_key(step)));
                        }
                    }
                    voices => {
                        spoken += 1.0;
                        let share = 1.0 / voices.len() as f32;
                        for (p, w) in on.get(step).into_iter().flatten() {
                            for v in voices {
                                *by.entry(*v).or_default().entry(*p).or_default() += w * share;
                            }
                        }
                    }
                }
            }
            if spoken * STEP_MS as f32 >= ENOUGH_MS as f32 {
                let fit = agreement(&by, spoken, quiet, lit_quiet);
                // Of equal fits the shortest delay.
                if best.is_none_or(|(l, f)| fit > f + 0.005 || (fit > f - 0.005 && lag.abs() < l.abs())) {
                    best = Some((lag, fit.max(best.map_or(0.0, |(_, f)| f - 0.005))));
                }
            }
            lag += LAG_STEP_MS;
        }
        best
    }

    /// The steps of time the window was being read.
    fn watched(&self) -> Vec<u64> {
        let mut out = Vec::new();
        for (i, m) in self.moments.iter().enumerate() {
            let until = self.moments.get(i + 1).map_or(m.at_ms + STEP_MS, |n| n.at_ms).min(m.at_ms + HOLDS_MS);
            out.extend(m.at_ms.div_ceil(STEP_MS)..until.div_ceil(STEP_MS));
        }
        out.dedup();
        out
    }

    /// How long each voice spoke while each person was marked as speaking. Turns get their own
    /// row too, by their place in `turns`, for telling apart two people taken for one voice.
    pub fn evidence(&self, turns: &[Turn], found: &Found) -> (Evidence, Evidence) {
        let on = self.on(&found.mark, &self.moments);
        let shift = found.late_ms / STEP_MS as i64;
        let mut turn_by: BTreeMap<usize, BTreeMap<usize, f32>> = BTreeMap::new();
        for (i, t) in turns.iter().enumerate() {
            for said in t.start_ms / STEP_MS..t.end_ms.div_ceil(STEP_MS) {
                let Some(step) = said.checked_add_signed(shift) else { continue };
                for (p, w) in on.get(&step).into_iter().flatten() {
                    *turn_by.entry(i).or_default().entry(*p).or_default() += w;
                }
            }
        }
        let ms = |by: &BTreeMap<usize, f32>| -> BTreeMap<String, u64> {
            by.iter().map(|(p, w)| (self.people[*p].clone(), (w * STEP_MS as f32) as u64)).collect()
        };
        let mut voice_by: BTreeMap<usize, BTreeMap<usize, f32>> = BTreeMap::new();
        for (i, by) in &turn_by {
            for (p, w) in by {
                *voice_by.entry(turns[*i].speaker).or_default().entry(*p).or_default() += w;
            }
        }
        (voice_by.iter().map(|(v, by)| (*v, ms(by))).collect(), turn_by.iter().map(|(t, by)| (*t, ms(by))).collect())
    }
}

/// How well "this mark means this person speaks" explains the voices, 0 to 1. Two halves:
/// whether knowing the voice tells who is marked (better than always saying the person marked
/// most), and whether the mark is on while someone speaks and off in silence.
fn agreement(by: &BTreeMap<usize, BTreeMap<usize, f32>>, spoken: f32, quiet: f32, lit_quiet: f32) -> f32 {
    let lit: f32 = by.values().flat_map(|m| m.values()).sum();
    if lit == 0.0 {
        return 0.0;
    }
    let covered = (lit / spoken).min(1.0);
    let mut per_person: BTreeMap<usize, f32> = BTreeMap::new();
    for (p, w) in by.values().flatten() {
        *per_person.entry(*p).or_default() += w;
    }
    let usual = per_person.values().copied().fold(0.0, f32::max);
    let told: f32 = by.values().map(|m| m.values().copied().fold(0.0, f32::max)).sum();
    // With one person ever marked, or one voice, the first half says nothing.
    let voices = (lit - usual > 0.05 * lit).then(|| (told - usual) / (lit - usual));
    let sound = (quiet * STEP_MS as f32 >= 5_000.0).then(|| (covered - lit_quiet / quiet).max(0.0));
    match (voices, sound) {
        (Some(v), Some(s)) => covered.sqrt() * v * (0.7 + 0.3 * s),
        (Some(v), None) => covered.sqrt() * v * 0.8,
        (None, Some(s)) => 0.6 * s,
        (None, None) => 0.0,
    }
}

fn place(all: &mut Vec<String>, one: &str) -> usize {
    all.iter().position(|a| a == one).unwrap_or_else(|| {
        all.push(one.to_owned());
        all.len() - 1
    })
}

/// Which voices speak at each step of time.
struct Voiced {
    steps: Vec<Vec<usize>>,
    /// Steps since the last voice and until the next.
    calm: Vec<u32>,
}

/// A mark may linger this long after someone stops.
const LINGERS_MS: u64 = 3_000;

impl Voiced {
    fn new(turns: &[Turn]) -> Self {
        let len = turns.iter().map(|t| t.end_ms.div_ceil(STEP_MS)).max().unwrap_or(0) as usize;
        let mut steps = vec![Vec::new(); len];
        for t in turns {
            for s in &mut steps[(t.start_ms / STEP_MS) as usize..t.end_ms.div_ceil(STEP_MS) as usize] {
                if !s.contains(&t.speaker) {
                    s.push(t.speaker);
                }
            }
        }
        let mut calm = Vec::with_capacity(len);
        let mut since = 0u32;
        for s in &steps {
            since = if s.is_empty() { since + 1 } else { 0 };
            calm.push(since);
        }
        Self { steps, calm }
    }

    fn at(&self, step: u64) -> &[usize] {
        self.steps.get(step as usize).map_or(&[], Vec::as_slice)
    }

    /// Nobody has spoken for long enough that a mark should be gone.
    fn quiet_around(&self, step: u64) -> bool {
        self.calm.get(step as usize).is_some_and(|c| u64::from(*c) * STEP_MS > LINGERS_MS)
    }
}

// ── Whose voice ────────────────────────────────────────────────────────────

/// A name for a voice, and whether whisp is sure of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    pub name: String,
    pub ms: u64,
    pub sure: bool,
}

/// Evidence under this says nothing about a voice.
const SOME_MS: u64 = 1_500;
/// Evidence this long and this one-sided leaves no doubt.
const SURE_MS: u64 = 5_000;
const SURE_SHARE: f32 = 0.75;
const LIKELY_SHARE: f32 = 0.5;

/// The person most of the evidence is for.
pub fn decide(by: &BTreeMap<String, u64>) -> Option<Named> {
    let all: u64 = by.values().sum();
    let (name, ms) = by.iter().max_by_key(|(_, ms)| **ms)?;
    let second = by.iter().filter(|(n, _)| *n != name).map(|(_, ms)| *ms).max().unwrap_or(0);
    let share = *ms as f32 / all.max(1) as f32;
    if *ms < SOME_MS || share < LIKELY_SHARE || *ms < second * 3 / 2 {
        return None;
    }
    Some(Named { name: name.clone(), ms: *ms, sure: *ms >= SURE_MS && share >= SURE_SHARE })
}

/// How much a voice's own name counts against what the tiles said during one turn: as this much
/// evidence. The voice step sometimes takes two people for one voice; a turn in which someone
/// else was marked throughout is theirs.
const VOICE_COUNTS_MS: f32 = 4_000.0;
/// Stray marks fall on everyone alike. Two people in one voice show as one other name that has
/// this share of it, and clearly more than any third name.
const SECOND_SHARE: f32 = 0.2;
/// A turn this long under someone else's mark is theirs whatever the rest of the voice says.
const LONG_TURN_MS: u64 = 8_000;
/// The least that says anything about a single turn.
const ONE_TURN_MS: u64 = 1_000;

/// The turns that are someone else's than their voice: place in the list of turns, and whose.
/// A voice that is nobody's in particular (`decide` finds no name) has each turn judged alone.
pub fn other_hands(turns: &[Turn], voices: &Evidence, per_turn: &Evidence) -> BTreeMap<usize, String> {
    let mut out = BTreeMap::new();
    for (i, by) in per_turn {
        let Some(voice) = voices.get(&turns[*i].speaker) else { continue };
        let all: u64 = voice.values().sum();
        let share = |n: &str| voice.get(n).copied().unwrap_or(0) as f32 / all.max(1) as f32;
        let Some(usual) = voice.keys().max_by(|a, b| share(a).total_cmp(&share(b))) else { continue };
        let Some((name, ms)) = by.iter().max_by_key(|(_, ms)| **ms) else { continue };
        let here: u64 = by.values().sum();
        if (*ms as f32) < 0.7 * here as f32 {
            continue;
        }
        if name == usual {
            if *ms >= ONE_TURN_MS && decide(voice).is_none() {
                out.insert(*i, name.clone());
            }
            continue;
        }
        let third = voice.keys().filter(|n| *n != usual && *n != name).map(|n| share(n)).fold(0.0, f32::max);
        let two_people = share(name) >= SECOND_SHARE && share(name) >= 2.0 * third;
        let score = |n: &str| VOICE_COUNTS_MS * share(n) + by.get(n).copied().unwrap_or(0) as f32;
        if (two_people && *ms >= ONE_TURN_MS && score(name) > 1.2 * score(usual)) || *ms >= LONG_TURN_MS {
            out.insert(*i, name.clone());
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests;
