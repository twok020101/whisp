//! Made-up calls: people take turns, the app marks whoever speaks as real apps do (late, too
//! long, sometimes the wrong one), the voice step makes its usual mistakes, and the names whisp
//! gives are compared with who spoke. No recording of a real call is needed.

use super::*;
use crate::roster::{Person, Timeline};

/// A small random number generator, so every run is the same.
pub(crate) struct Dice(pub u64);

impl Dice {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.next()
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() * n as f64) as usize % n
    }

    fn chance(&mut self, p: f64) -> bool {
        self.next() < p
    }
}

/// How an app shows who speaks.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Style {
    /// A style class comes and goes, on several people at once when they overlap or it lingers.
    Class(&'static str),
    /// One person at a time, a word in the tile's label, over a second late.
    OneAtATime(&'static str),
    /// Classes with meaningless names keep changing.
    Bars,
    /// Whoever spoke for over a second last is shown large, until someone else does.
    Large,
    /// Nothing at all.
    Nothing,
}

pub(crate) struct Call {
    pub people: usize,
    pub minutes: f64,
    pub style: Style,
    /// Share of the call during which the window can't be read.
    pub hidden: f64,
    /// Share of speech during which the mark is missing or on someone else.
    pub wrong: f64,
    /// People whose voice the voice step counts as two.
    pub split: usize,
    /// Two people the voice step takes for one voice.
    pub merged: bool,
    /// How much of the talking the first person does.
    pub lead: f64,
    pub seed: u64,
}

impl Default for Call {
    fn default() -> Self {
        Self { people: 4, minutes: 10.0, style: TEAMS, hidden: 0.0, wrong: 0.1, split: 0, merged: false, lead: 0.4, seed: 7 }
    }
}

pub(crate) const TEAMS: Style = Style::Class("vdi-frame-occlusion");

pub(crate) struct Played {
    /// Who really spoke: start, end, person.
    pub truth: Vec<(u64, u64, usize)>,
    pub turns: Vec<Turn>,
    pub lights: Lights,
    /// Who was there and who was muted.
    pub people: Timeline,
}

pub(crate) fn person(i: usize) -> String {
    ["Asha Verma", "Rohan Das", "Mei Lin", "Omar Haddad", "Lena Vogt", "Tomas Ruiz", "Ngozi Obi", "Ivan Petrov", "Sara Holm", "Kenji Mori"][i].to_owned()
}

pub(crate) fn play(c: &Call) -> Played {
    let mut d = Dice(c.seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let end = (c.minutes * 60_000.0) as u64;
    let mut truth: Vec<(u64, u64, usize)> = Vec::new();
    let (mut at, mut who) = (2_000u64, 0usize);
    while at < end {
        // Mostly short turns, some long ones.
        let len = (1_000.0 + 9_000.0 * d.next().powi(2) + if d.chance(0.15) { d.between(5_000.0, 25_000.0) } else { 0.0 }) as u64;
        truth.push((at, at + len, who));
        if c.people > 1 && len > 6_000 && d.chance(0.4) {
            // "Yes", "right", from someone listening.
            let other = (who + 1 + d.below(c.people - 1)) % c.people;
            let t = at + d.between(1_000.0, len as f64 - 1_500.0) as u64;
            truth.push((t, t + 700, other));
        }
        at += len + d.between(100.0, 1_500.0) as u64 + if d.chance(0.05) { 6_000 } else { 0 };
        if c.people > 1 {
            let next = if who != 0 && d.chance(c.lead) { 0 } else { d.below(c.people) };
            who = if next == who { (who + 1) % c.people } else { next };
        }
    }
    truth.sort_unstable();

    // What the voice step makes of it.
    let mut turns = Vec::new();
    for (a, b, p) in &truth {
        if b - a < 800 && d.chance(0.7) {
            continue; // short words over someone else's go unnoticed
        }
        let mut voice = if c.merged && *p == 1 { 0 } else { *p };
        if *p < c.split && d.chance(0.35) {
            voice = 20 + p;
        }
        if d.chance(0.04) {
            voice = d.below(c.people);
        }
        let jitter = |d: &mut Dice, t: u64| t.saturating_add_signed(d.between(-250.0, 250.0) as i64);
        turns.push(Turn { start_ms: jitter(&mut d, *a), end_ms: jitter(&mut d, *b), speaker: voice });
    }

    // What the tiles show.
    let mut marked: Vec<(u64, u64, usize)> = Vec::new();
    for (a, b, p) in &truth {
        match c.style {
            Style::OneAtATime(_) => marked.push((a + 1_200, b + 1_200, *p)),
            _ => {
                // In pieces: now and then the mark is off, or on someone else, for a moment.
                let mut from = a + d.between(0.0, 600.0) as u64;
                while from < *b {
                    let to = (from + d.between(1_000.0, 3_000.0) as u64).min(*b);
                    let last = if to == *b { d.between(700.0, 2_800.0) as u64 } else { 0 };
                    if !d.chance(c.wrong) {
                        marked.push((from, to + last, *p));
                    } else if d.chance(0.6) {
                        marked.push((from, to + last, d.below(c.people)));
                    }
                    from = to;
                }
            }
        }
    }
    for _ in 0..(c.minutes * 2.0) as usize {
        // A cough or typing.
        let t = d.between(0.0, end as f64) as u64;
        marked.push((t, t + 900, d.below(c.people)));
    }
    let mut covered: Vec<(u64, u64)> = Vec::new();
    let mut hidden = 0.0;
    while hidden < c.hidden * end as f64 {
        let (t, len) = (d.between(0.0, end as f64) as u64, d.between(20_000.0, 90_000.0));
        covered.push((t, t + len as u64));
        hidden += len;
    }
    let open_mic: Vec<bool> = (0..c.people).map(|_| d.chance(0.6)).collect();
    let mut lights = Lights::default();
    let mut people = Timeline::default();
    let (mut t, mut hovered, mut raised, mut large) = (0u64, 0usize, 0usize, None);
    while t < end {
        t += d.between(330.0, 480.0) as u64;
        if covered.iter().any(|(a, b)| (*a..*b).contains(&t)) {
            continue;
        }
        if d.chance(0.02) {
            hovered = d.below(c.people * 4);
            raised = d.below(c.people * 8);
        }
        // Zoom moves its mark to whoever spoke last.
        let one = marked.iter().filter(|(a, b, _)| (*a..*b).contains(&t)).max_by_key(|(a, b, _)| b - a).map(|(.., p)| *p);
        if let Some((.., p)) = truth.iter().rfind(|(a, b, _)| a + 1_200 <= t && a + 1_200 < *b) {
            large = Some(*p);
        }
        let tiles: Vec<Tile> = (0..c.people)
            .map(|p| {
                let mut marks: BTreeSet<String> = ["tile", "tile-wide", "video-off"].map(str::to_owned).into();
                let on = marked.iter().any(|(a, b, q)| q == &p && (*a..*b).contains(&t));
                let talks_soon = truth.iter().any(|(a, b, q)| q == &p && t + 3_000 > *a && t < b + 5_000);
                if open_mic[p] || talks_soon {
                    marks.insert("unmuted".to_owned());
                }
                if hovered == p {
                    marks.insert("hovered".to_owned());
                }
                if raised == p {
                    marks.insert("hand-raised".to_owned());
                }
                if p == 0 {
                    marks.insert("pinned".to_owned());
                }
                match c.style {
                    Style::Class(name) if on => drop(marks.insert(name.to_owned())),
                    Style::OneAtATime(name) if one == Some(p) => drop(marks.insert(name.to_owned())),
                    Style::Large if large == Some(p) => drop(marks.insert(crate::callview::BIG.to_owned())),
                    Style::Bars if on => drop(marks.insert(format!("x{}", d.below(5)))),
                    _ => {}
                }
                Tile { name: person(p), marks }
            })
            .collect();
        lights.push(t, &tiles);
        people.push(t, tiles.iter().map(|t| Person { name: t.name.clone(), muted: !t.marks.contains("unmuted"), me: false }).collect());
    }
    Played { truth, turns, lights, people }
}

/// Shares of the speech: under the right name, under a wrong one whisp was sure of, under a wrong
/// one with a question mark.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Score {
    right: f64,
    wrong: f64,
    unsure_wrong: f64,
    /// Under the right name if every voice had the name of whoever it mostly is: what the voice
    /// step leaves to win.
    best: f64,
}

fn score(p: &Played, known: &[String]) -> (Option<Found>, Score) {
    let Some(found) = p.lights.find(&p.turns, |m| known.iter().any(|k| k == m)) else { return (None, Score::default()) };
    let (voices, per_turn) = p.lights.evidence(&p.turns, &found);
    let moved = other_hands(&p.turns, &voices, &per_turn);
    let (mut all, mut s) = (0f64, Score::default());
    let mut mostly: BTreeMap<usize, BTreeMap<usize, f64>> = BTreeMap::new();
    for t in &p.turns {
        for (a, b, who) in &p.truth {
            *mostly.entry(t.speaker).or_default().entry(*who).or_default() += (t.end_ms.min(*b)).saturating_sub(t.start_ms.max(*a)) as f64;
        }
    }
    s.best = mostly.values().map(|m| m.values().copied().fold(0.0, f64::max)).sum::<f64>();
    for (i, t) in p.turns.iter().enumerate() {
        let named = match moved.get(&i) {
            Some(n) => Some((n.clone(), true)),
            None => voices.get(&t.speaker).and_then(decide).map(|n| (n.name, n.sure)),
        };
        for (a, b, who) in &p.truth {
            let o = (t.end_ms.min(*b)).saturating_sub(t.start_ms.max(*a)) as f64;
            all += o;
            match &named {
                Some((n, _)) if *n == person(*who) => s.right += o,
                Some((_, true)) => s.wrong += o,
                Some((_, false)) => s.unsure_wrong += o,
                None => {}
            }
        }
    }
    (Some(found), Score { right: s.right / all, wrong: s.wrong / all, unsure_wrong: s.unsure_wrong / all, best: s.best / all })
}

/// The mean over several calls that differ only by chance.
fn over_calls(calls: u64, make: impl Fn(u64) -> Call, known: &[&str]) -> (Score, Vec<Option<Found>>) {
    let known: Vec<String> = known.iter().map(|k| (*k).to_owned()).collect();
    let mut sum = Score::default();
    let mut found = Vec::new();
    for seed in 1..=calls {
        let (f, s) = score(&play(&make(seed)), &known);
        sum.right += s.right / calls as f64;
        sum.wrong += s.wrong / calls as f64;
        sum.unsure_wrong += s.unsure_wrong / calls as f64;
        sum.best += s.best / calls as f64;
        found.push(f);
    }
    (sum, found)
}

const KNOWN: &[&str] = &["vdi-frame-occlusion", "active speaker"];

#[test]
fn most_of_a_teams_call_is_under_the_right_name() {
    let (s, _) = over_calls(4, |seed| Call { seed, ..Call::default() }, KNOWN);
    assert!(s.right > 0.93 && s.wrong < 0.05, "{s:?}");
}

#[test]
fn a_mark_teams_has_renamed_is_found_by_itself() {
    let (s, found) = over_calls(3, |seed| Call { seed, style: Style::Class("fui-xyz-9"), ..Call::default() }, KNOWN);
    assert!(found.iter().all(|f| f.as_ref().is_some_and(|f| f.mark == "fui-xyz-9")), "{found:?}");
    assert!(s.right > 0.93, "{s:?}");
}

#[test]
fn nobody_is_named_when_nothing_shows_who_speaks() {
    let (s, found) = over_calls(4, |seed| Call { seed, style: Style::Nothing, ..Call::default() }, KNOWN);
    assert!(found.iter().all(Option::is_none), "{found:?}");
    assert_eq!(s.wrong + s.unsure_wrong, 0.0);
}

#[test]
fn a_window_covered_most_of_the_time_is_enough() {
    let (s, _) = over_calls(3, |seed| Call { seed, hidden: 1.6, minutes: 20.0, ..Call::default() }, KNOWN);
    assert!(s.right > 0.85, "{s:?}");
}

#[test]
fn two_people_taken_for_one_voice_are_told_apart() {
    let (s, _) = over_calls(3, |seed| Call { seed, merged: true, ..Call::default() }, KNOWN);
    assert!(s.right > s.best + 0.05 && s.right > 0.85, "{s:?}");
}

#[test]
fn zoom_marks_one_person_at_a_time_and_late() {
    let (s, found) = over_calls(3, |seed| Call { seed, style: Style::OneAtATime("active speaker"), ..Call::default() }, KNOWN);
    assert!(s.right > 0.93, "{s:?}");
    assert!(found.iter().flatten().all(|f| (800..=1_600).contains(&f.late_ms)), "{found:?}");
}

#[test]
fn meets_moving_bars_need_no_name() {
    let (s, found) = over_calls(3, |seed| Call { seed, style: Style::Bars, ..Call::default() }, &[]);
    assert!(found.iter().flatten().all(|f| f.mark == MOVING), "{found:?}");
    assert!(s.right > 0.9, "{s:?}");
}

#[test]
fn the_large_tile_is_enough_when_nothing_lights_up() {
    let (s, found) = over_calls(3, |seed| Call { seed, style: Style::Large, ..Call::default() }, KNOWN);
    assert!(found.iter().all(|f| f.as_ref().is_some_and(|f| f.mark == crate::callview::BIG)), "{found:?}");
    assert!(s.right > 0.93, "{s:?}");
}

/// The large tile changes hands late, so a short turn can pass under the one before. These are the
/// amounts measured in Chrome with turns of three seconds: no line may leave its voice for them.
#[test]
fn a_tile_that_is_late_moves_no_line() {
    let by = |of: &[(&str, u64)]| of.iter().map(|(n, ms)| ((*n).to_owned(), *ms)).collect::<BTreeMap<_, _>>();
    let voices: Evidence = BTreeMap::from([
        (0, by(&[("Asha Verma", 4_000), ("Mei Lin", 1_400), ("Omar Haddad", 1_200), ("Rohan Das", 1_200)])),
        (1, by(&[("Mei Lin", 1_200), ("Omar Haddad", 1_000), ("Rohan Das", 3_400)])),
        (2, by(&[("Asha Verma", 200), ("Mei Lin", 8_400)])),
        (3, by(&[("Mei Lin", 1_200), ("Omar Haddad", 10_000)])),
    ]);
    let late = [(0, "Mei Lin", 1_400), (0, "Omar Haddad", 1_200), (0, "Rohan Das", 1_200), (1, "Mei Lin", 1_200), (1, "Omar Haddad", 1_000), (3, "Mei Lin", 1_200)];
    let turns: Vec<Turn> = (0..).zip(late).map(|(i, (speaker, _, _))| Turn { speaker, start_ms: i * 3_000, end_ms: i * 3_000 + 3_000 }).collect();
    let per_turn: Evidence = late.iter().enumerate().map(|(i, (_, n, ms))| (i, by(&[(n, *ms)]))).collect();
    assert_eq!(other_hands(&turns, &voices, &per_turn), BTreeMap::new());
    for (voice, name) in [(0, "Asha Verma"), (1, "Rohan Das"), (2, "Mei Lin"), (3, "Omar Haddad")] {
        assert_eq!(decide(&voices[&voice]).expect("a name").name, name);
    }
}

#[test]
fn a_known_mark_names_lines_during_the_call() {
    let known = [("vdi-frame-occlusion".to_owned(), 400)];
    let (mut right, mut wrong, mut all) = (0, 0, 0);
    for seed in 1..=3 {
        let p = play(&Call { seed, ..Call::default() });
        for (a, b, who) in p.truth.iter().filter(|(a, b, _)| b - a > 2_000) {
            all += 1;
            match p.lights.who(*a, *b, &known) {
                Some(n) if n == person(*who) => right += 1,
                Some(_) => wrong += 1,
                None => {}
            }
        }
    }
    assert!(right * 10 > all * 8 && wrong * 20 < all, "{right} right and {wrong} wrong of {all}");
}

#[test]
#[ignore = "prints how well made-up calls are named"]
fn table() {
    type Make = Box<dyn Fn(u64) -> Call>;
    let rows: Vec<(&str, Make)> = vec![
        ("Teams, 4 people", Box::new(|seed| Call { seed, ..Call::default() })),
        ("Teams, 2 others", Box::new(|seed| Call { seed, people: 2, ..Call::default() })),
        ("Teams, 1 other", Box::new(|seed| Call { seed, people: 1, ..Call::default() })),
        ("Teams, 10 people, 30 min", Box::new(|seed| Call { seed, people: 10, minutes: 30.0, ..Call::default() })),
        ("Teams, 3 minutes", Box::new(|seed| Call { seed, minutes: 3.0, ..Call::default() })),
        ("Teams, mark wrong 30 %", Box::new(|seed| Call { seed, wrong: 0.3, ..Call::default() })),
        ("Teams, hidden 80 %", Box::new(|seed| Call { seed, hidden: 1.6, minutes: 20.0, ..Call::default() })),
        ("Teams, voices split", Box::new(|seed| Call { seed, split: 2, ..Call::default() })),
        ("Teams, voices merged", Box::new(|seed| Call { seed, merged: true, ..Call::default() })),
        ("Teams, one talks 80 %", Box::new(|seed| Call { seed, lead: 0.9, ..Call::default() })),
        ("Zoom, 4 people", Box::new(|seed| Call { seed, style: Style::OneAtATime("active speaker"), ..Call::default() })),
        ("Meet, 4 people", Box::new(|seed| Call { seed, style: Style::Bars, ..Call::default() })),
        ("Meet, 2 others", Box::new(|seed| Call { seed, style: Style::Bars, people: 2, ..Call::default() })),
        ("Only the large tile", Box::new(|seed| Call { seed, style: Style::Large, ..Call::default() })),
        ("No mark", Box::new(|seed| Call { seed, style: Style::Nothing, ..Call::default() })),
        ("No mark, 2 others", Box::new(|seed| Call { seed, style: Style::Nothing, people: 2, ..Call::default() })),
    ];
    for known in [&["vdi-frame-occlusion", "active speaker"][..], &[]] {
        println!("known marks: {known:?}");
        for (what, make) in &rows {
            let (s, found) = over_calls(12, make, known);
            let mut marks: BTreeMap<String, (usize, f32, i64)> = BTreeMap::new();
            for f in &found {
                let e = marks.entry(f.as_ref().map_or("(none)".into(), |f| f.mark.clone())).or_default();
                e.0 += 1;
                e.1 += f.as_ref().map_or(0.0, |f| f.fit);
                e.2 += f.as_ref().map_or(0, |f| f.late_ms);
            }
            let marks: Vec<String> = marks.iter().map(|(m, (n, fit, late))| format!("{m} x{n} fit {:.2} late {}", fit / *n as f32, late / *n as i64)).collect();
            println!("  {what:26} right {:5.1} % of {:5.1} %  wrong {:4.1} %  wrong with ? {:4.1} %   {}", s.right * 100.0, s.best * 100.0, s.wrong * 100.0, s.unsure_wrong * 100.0, marks.join(", "));
        }
    }
}

#[test]
fn a_window_that_never_opens_is_told_and_one_that_did_is_not() {
    use super::watch::{how_to_open, Seen};
    use crate::callview::{App, Reading, Sight};
    let mut seen = Seen::default();
    for at in (5_000..200_000).step_by(5_000) {
        seen.add(at, Reading::nothing(Sight::Shut));
        assert_eq!(seen.shut_out(at), (at >= 95_000).then_some(Sight::Shut), "{at}");
    }
    seen.add(200_000, Reading::nothing(Sight::Nobody));
    seen.add(201_000, Reading::nothing(Sight::Shut));
    assert_eq!(seen.shut_out(900_000), None, "it was readable once: another desktop, or closed");
    assert_eq!(Seen::default().shut_out(900_000), None, "never looked");

    let teams = how_to_open(Sight::Shut, App::Teams, "Warp");
    assert!(teams.contains("WebView Helper") && teams.contains("Warp"), "{teams}");
    assert!(!how_to_open(Sight::Shut, App::Zoom, "Whisp").contains("WebView"));
    assert!(how_to_open(Sight::NotAllowed, App::Meet, "Whisp").contains("Turn Whisp on"));
}
