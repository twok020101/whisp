//! Made-up calls (`speaking::tests`) named from beginning to end.

use super::*;
use crate::roster::{Person, Timeline};
use crate::speaking::tests::{person, play, Call as Sim, Played, Style, TEAMS};
use crate::speaking::MOVING;

fn line(speaker: &str, at: u64, end: u64) -> Line {
    Line { at_ms: at, end_ms: end, speaker: speaker.into(), lang: "en".into(), text: "x".into() }
}

fn turn(speaker: usize, start: u64, end: u64) -> Turn {
    Turn { start_ms: start, end_ms: end, speaker }
}

/// Voice prints as different as people's; voices 20 and up are the second voice of someone.
fn prints(turns: &[Turn]) -> Vec<(usize, Vec<f32>)> {
    let ids: BTreeSet<usize> = turns.iter().map(|t| t.speaker).collect();
    ids.into_iter()
        .map(|id| {
            let mut e = vec![0.0; 24];
            e[id % 20] = 1.0;
            if id >= 20 {
                e[20] = 0.8;
            }
            (id, e)
        })
        .collect()
}

fn seen(p: &mut Played) -> Seen {
    Seen { lights: std::mem::take(&mut p.lights), people: std::mem::take(&mut p.people), ever: true, ..Seen::default() }
}

/// Shares of the speech under the right name, a wrong name written without a question mark, and
/// one with.
fn play_and_name(sim: Sim, app: App, known: &Voices) -> (f64, f64, f64) {
    let mut p = play(&sim);
    let seen = seen(&mut p);
    let voices = prints(&p.turns);
    let call = Call { app, me: "Alex Lee", turns: &p.turns, voices: &voices, lines: &[], seen: &seen, known, marks: &Learnt::default() };
    let named = call.name();
    let (mut all, mut right, mut wrong, mut unsure) = (0.0, 0.0, 0.0, 0.0);
    for t in &named.turns {
        let name = &named.names[&t.speaker];
        for (a, b, who) in &p.truth {
            let o = (t.end_ms.min(*b)).saturating_sub(t.start_ms.max(*a)) as f64;
            all += o;
            if voices::plain(name) == person(*who) {
                right += o;
            } else if voices::is_unsure(name) {
                unsure += o;
            } else if !voices::is_placeholder(name) {
                wrong += o;
            }
        }
    }
    (right / all, wrong / all, unsure / all)
}

fn mean(calls: u64, sim: impl Fn(u64) -> Sim, app: App) -> (f64, f64, f64) {
    let all: Vec<_> = (1..=calls).map(|seed| play_and_name(sim(seed), app, &Voices::default())).collect();
    let n = all.len() as f64;
    (all.iter().map(|a| a.0).sum::<f64>() / n, all.iter().map(|a| a.1).sum::<f64>() / n, all.iter().map(|a| a.2).sum::<f64>() / n)
}

#[test]
fn a_teams_call_with_people_unmuted_is_named() {
    let (right, wrong, _) = mean(3, |seed| Sim { seed, ..Sim::default() }, App::Teams);
    assert!(right > 0.93 && wrong < 0.05, "{right} {wrong}");
}

#[test]
fn someone_with_two_voices_is_one_person() {
    let (right, wrong, _) = mean(3, |seed| Sim { seed, split: 2, ..Sim::default() }, App::Teams);
    assert!(right > 0.93 && wrong < 0.05, "{right} {wrong}");
}

#[test]
fn without_a_light_few_names_are_wrong_and_none_without_a_question_mark() {
    let (_, wrong, _) = mean(4, |seed| Sim { seed, style: Style::Nothing, ..Sim::default() }, App::Teams);
    assert!(wrong < 0.02, "{wrong}");
}

/// `cargo test --release naming_table -- --ignored --nocapture`
#[test]
#[ignore = "prints how well made-up calls are named from beginning to end"]
fn naming_table() {
    type Make = Box<dyn Fn(u64) -> Sim>;
    let rows: Vec<(&str, App, Make)> = vec![
        ("Teams, 4 people", App::Teams, Box::new(|seed| Sim { seed, ..Sim::default() })),
        ("Teams, 2 others", App::Teams, Box::new(|seed| Sim { seed, people: 2, ..Sim::default() })),
        ("Teams, 1 other", App::Teams, Box::new(|seed| Sim { seed, people: 1, ..Sim::default() })),
        ("Teams, 10 people", App::Teams, Box::new(|seed| Sim { seed, people: 10, minutes: 30.0, ..Sim::default() })),
        ("Teams, hidden 80 %", App::Teams, Box::new(|seed| Sim { seed, hidden: 1.6, minutes: 20.0, ..Sim::default() })),
        ("Teams, 3 minutes", App::Teams, Box::new(|seed| Sim { seed, minutes: 3.0, ..Sim::default() })),
        ("Teams, voices split", App::Teams, Box::new(|seed| Sim { seed, split: 2, ..Sim::default() })),
        ("Teams, voices merged", App::Teams, Box::new(|seed| Sim { seed, merged: true, style: TEAMS, ..Sim::default() })),
        ("Zoom, 4 people", App::Zoom, Box::new(|seed| Sim { seed, style: Style::OneAtATime("says:active speaker"), ..Sim::default() })),
        ("Meet, 4 people", App::Meet, Box::new(|seed| Sim { seed, style: Style::Bars, ..Sim::default() })),
        ("No light", App::Teams, Box::new(|seed| Sim { seed, style: Style::Nothing, ..Sim::default() })),
        ("No light, 2 others", App::Teams, Box::new(|seed| Sim { seed, style: Style::Nothing, people: 2, ..Sim::default() })),
    ];
    for (what, app, make) in rows {
        let (right, wrong, unsure) = mean(12, make, app);
        println!("{what:24} right {:5.1} %  wrong {:4.1} %  wrong with ? {:4.1} %", right * 100.0, wrong * 100.0, unsure * 100.0);
    }
}

/// Names from lines only, without a light.
fn from_lines(lines: &[Line], turns: &[Turn]) -> Named {
    let (seen, known, marks) = (Seen::default(), Voices::default(), Learnt::default());
    let voices = prints(turns);
    Call { app: App::Teams, me: "Alex Lee", turns, voices: &voices, lines, seen: &seen, known: &known, marks: &marks }.name()
}

#[test]
fn voices_take_the_names_teams_gave_their_lines() {
    let turns = vec![turn(0, 0, 20_000), turn(1, 20_000, 40_000), turn(2, 40_000, 44_000)];
    let lines = vec![
        line("Asha Verma", 0, 9_000),
        line("Asha Verma", 9_000, 18_000),
        line("Others", 18_000, 20_000),
        line("Rohan Das", 20_000, 30_000),
        line("Asha Verma", 30_000, 40_000), // half each: not sure
        line("Neha Kapoor", 40_000, 44_000), // little, but all hers
        line("Alex Lee", 0, 20_000),         // you, on the mic
    ];
    let named = from_lines(&lines, &turns);
    assert_eq!(named.names[&0], "Asha Verma");
    assert_eq!(named.names[&1], "Speaker 1", "split between two names");
    assert_eq!(named.names[&2], "Neha Kapoor", "her lines say so");
    assert_eq!(named.learn, vec![(0, "Asha Verma".to_owned())], "4 s are too little to know a voice by");
    let brief = from_lines(&[line("Neha Kapoor", 40_000, 41_000)], &turns);
    assert_eq!(brief.names[&2], "Speaker 3", "1 s is not enough");
}

#[test]
fn the_rooms_lines_name_nobody_on_the_call() {
    // The microphone hears the call as well, so the room's lines run beside the call's.
    let turns = vec![turn(0, 0, 20_000), turn(1, 20_000, 40_000)];
    let (o, r) = (crate::transcript::OTHERS, crate::room::ROOM);
    let lines = vec![line(o, 0, 20_000), line(r, 0, 20_000), line(o, 20_000, 40_000), line(r, 20_000, 40_000)];
    assert!(from_lines(&lines, &turns).why.is_empty());
}

#[test]
fn a_person_counted_as_two_voices_has_both() {
    let turns = vec![turn(0, 0, 20_000), turn(1, 20_000, 36_000)];
    let lines = vec![line("Asha Verma", 0, 20_000), line("Asha Verma", 20_000, 36_000)];
    assert_eq!(from_lines(&lines, &turns).names.into_values().collect::<Vec<_>>(), vec!["Asha Verma", "Asha Verma"]);
}

#[test]
fn a_voice_from_an_earlier_call_is_named_surely_only_when_they_are_there() {
    let turns = vec![turn(0, 0, 20_000)];
    let mut known = Voices::default();
    known.learn("Asha Verma", &prints(&turns)[0].1);
    let on_call = |names: &[&str]| {
        let mut people = Timeline::default();
        for s in 0..12 {
            people.push(s * 2_000, names.iter().map(|n| Person { name: (*n).into(), muted: false, me: false }).collect());
        }
        let seen = Seen { people, ever: true, ..Seen::default() };
        let marks = Learnt::default();
        Call { app: App::Zoom, me: "Alex Lee", turns: &turns, voices: &prints(&turns), lines: &[], seen: &seen, known: &known, marks: &marks }.name()
    };
    assert_eq!(on_call(&["Asha Verma", "Rohan Das"]).names[&0], "Asha Verma");
    assert_eq!(on_call(&["Mei Lin", "Rohan Das"]).names[&0], "Asha Verma?", "she was not seen on this call");
    assert!(on_call(&["Asha Verma", "Rohan Das"]).learn.is_empty(), "a guess by sound teaches nothing new");
}

#[test]
fn the_mark_is_told_apart_from_others() {
    let mut p = play(&Sim { style: Style::Class("class:is-speaking"), ..Sim::default() });
    let seen = seen(&mut p);
    let voices = prints(&p.turns);
    let mut marks = Learnt::default();
    let named = Call { app: App::Slack, me: "", turns: &p.turns, voices: &voices, lines: &[], seen: &seen, known: &Voices::default(), marks: &marks }.name();
    let mark = named.mark.expect("found");
    assert_eq!(mark.mark, "class:is-speaking");
    assert_ne!(mark.mark, MOVING);
    // The next call has names while it runs.
    assert!(marks.known(App::Slack).is_empty());
    assert!(marks.found(App::Slack, &mark));
    assert_eq!(marks.known(App::Slack), vec![("class:is-speaking".to_owned(), mark.late_ms)]);
}
