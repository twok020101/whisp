//! A meeting with people sitting around the laptop, some of them perhaps on a call as well. The
//! microphone is then everyone in the room rather than you alone, so nobody's voice is filtered
//! out of it, and its voices are told apart when the meeting ends, as the call's are.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use crate::voices::{self, cosine, Turn, Voices, SAME_VOICE};

/// Whoever speaks in the room, until the voices are told apart.
pub const ROOM: &str = "Room";
/// A voice at least this like your voiceprint is you. Lower than for colleagues: your print is
/// learnt close to a microphone, and a room sounds different.
const YOU_IN_A_ROOM: f32 = 0.45;
/// People further from the laptop are brought up by at most this much before Whisper hears them.
const MAX_GAIN: f32 = 8.0;

/// The microphone for a room: the system's own choice (a conference microphone, the Mac), unless
/// that is a headset, which hears only the person wearing it. Then the Mac's.
pub fn microphone(default_input: Option<&str>) -> Option<&'static str> {
    default_input.filter(|n| crate::audio::is_headset(n)).map(|_| "built-in")
}

/// `samples` with only the stretches in `keep`, and silence elsewhere.
pub fn only(samples: &[f32], keep: &[Range<usize>]) -> Vec<f32> {
    let mut out = vec![0.0; samples.len()];
    for r in keep {
        out[r.clone()].copy_from_slice(&samples[r.clone()]);
    }
    out
}

/// `samples` with each stretch in `keep` brought to an ordinary level by itself, so a person
/// across the table is read as well as the one next to the laptop.
pub fn evened(samples: &[f32], keep: &[Range<usize>]) -> Vec<f32> {
    let mut out = samples.to_vec();
    for r in keep {
        out[r.clone()].copy_from_slice(&crate::audio::leveled_by(&samples[r.clone()], MAX_GAIN));
    }
    out
}

/// Joins voices alike enough to be one person. The room's reflections change how someone sounds
/// as they turn or move, and the diarizer then counts them twice. `clusters` is in order of
/// first appearance; the earlier voice stands for both.
pub fn join_alike(turns: &mut [Turn], clusters: Vec<(usize, Vec<f32>)>) -> Vec<(usize, Vec<f32>)> {
    let mut out: Vec<(usize, Vec<f32>)> = Vec::new();
    for (id, voice) in clusters {
        let same = out.iter().map(|(o, v)| (cosine(v, &voice), *o)).filter(|(s, _)| *s >= SAME_VOICE).max_by(|a, b| a.0.total_cmp(&b.0));
        match same {
            Some((_, first)) => turns.iter_mut().filter(|t| t.speaker == id).for_each(|t| t.speaker = first),
            None => out.push((id, voice)),
        }
    }
    out
}

/// Names the voices heard in the room: you by your voiceprints, colleagues by voices whisp
/// knows, and a voice that is also on the call (`call`, its names and voices) by its name there,
/// since that is the call heard through the speakers. Each name is used once, best match first.
/// The rest are numbered on from the call's own numbered voices, so "Speaker 2" is one person.
pub fn name_voices(
    clusters: &[(usize, Vec<f32>)],
    me: &str,
    my_prints: &[Vec<f32>],
    known: &Voices,
    call: &BTreeMap<String, Vec<f32>>,
) -> BTreeMap<usize, String> {
    // One voice in the room, and no voiceprint to check it against: the person who pressed record.
    if let ([(only, _)], true) = (clusters, my_prints.is_empty()) {
        let known = known.identify(&clusters[0].1).map(|(n, _)| n);
        return BTreeMap::from([(*only, known.unwrap_or_else(|| me.to_owned()))]);
    }
    let mut pairs: Vec<(f32, usize, &str)> = Vec::new();
    for (id, voice) in clusters {
        if let Some(s) = my_prints.iter().map(|p| cosine(p, voice)).max_by(f32::total_cmp).filter(|s| *s >= YOU_IN_A_ROOM) {
            pairs.push((s, *id, me));
        }
        let named = known.voices.iter().filter(|(n, _)| *n != me).map(|(n, v)| (n, &v.embedding));
        for (name, print) in named.chain(call.iter()) {
            let s = cosine(print, voice);
            if s >= SAME_VOICE {
                pairs.push((s, *id, name));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out = BTreeMap::new();
    let mut used = BTreeSet::new();
    for (_, id, name) in pairs {
        if !out.contains_key(&id) && used.insert(name) {
            out.insert(id, name.to_owned());
        }
    }
    let mut n = call.keys().filter_map(|k| voices::placeholder_number(k)).max().unwrap_or(0);
    for (id, _) in clusters {
        out.entry(*id).or_insert_with(|| {
            n += 1;
            format!("Speaker {n}")
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(name: &str, print: &[f32]) -> Voices {
        let mut v = Voices::default();
        v.learn(name, print);
        v
    }

    #[test]
    fn a_headset_gives_way_to_the_macs_microphone() {
        assert_eq!(microphone(Some("Kshitij's AirPods Pro")), Some("built-in"));
        assert_eq!(microphone(Some("Jabra Speak 750")), None, "a conference microphone is what a room needs");
        assert_eq!(microphone(Some("MacBook Pro Microphone")), None);
        assert_eq!(microphone(None), None);
    }

    #[test]
    fn everyone_in_the_room_gets_a_name_or_a_number() {
        let voices = known("Asha", &[0.0, 1.0, 0.0, 0.0]);
        let clusters = [
            (0, vec![0.0, 0.0, 1.0, 0.0]),
            (1, vec![0.9, 0.0, 0.0, 0.1]),
            (2, vec![0.1, 0.9, 0.0, 0.0]),
            (3, vec![0.0, 0.0, 0.0, 1.0]),
        ];
        let names = name_voices(&clusters, "Kshitij", &[vec![1.0, 0.0, 0.0, 0.0]], &voices, &BTreeMap::new());
        assert_eq!(names[&0], "Speaker 1");
        assert_eq!(names[&1], "Kshitij");
        assert_eq!(names[&2], "Asha");
        assert_eq!(names[&3], "Speaker 2");
    }

    #[test]
    fn numbers_go_on_from_the_calls_and_the_calls_own_voices_keep_their_names() {
        let call = BTreeMap::from([
            ("Rohan Das".to_owned(), vec![1.0, 0.0, 0.0]),
            ("Speaker 1".to_owned(), vec![0.0, 1.0, 0.0]),
        ]);
        // Voice 0 is the call's unnamed person through the speakers; voice 1 sits in the room.
        let clusters = [(0, vec![0.1, 0.9, 0.0]), (1, vec![0.0, 0.0, 1.0])];
        let names = name_voices(&clusters, "Me", &[vec![-1.0, 0.0, 0.0]], &Voices::default(), &call);
        assert_eq!(names[&0], "Speaker 1");
        assert_eq!(names[&1], "Speaker 2");
    }

    #[test]
    fn a_lone_voice_is_you_unless_your_voiceprint_says_otherwise() {
        let one = [(4, vec![0.0, 1.0])];
        assert_eq!(name_voices(&one, "Me", &[], &Voices::default(), &BTreeMap::new())[&4], "Me");
        assert_eq!(name_voices(&one, "Me", &[], &known("Asha", &[0.0, 1.0]), &BTreeMap::new())[&4], "Asha");
        assert_eq!(name_voices(&one, "Me", &[vec![1.0, 0.0]], &Voices::default(), &BTreeMap::new())[&4], "Speaker 1");
    }

    #[test]
    fn one_person_counted_twice_is_joined() {
        let turn = |speaker, at: u64| Turn { start_ms: at, end_ms: at + 1_000, speaker };
        let mut turns = vec![turn(2, 0), turn(0, 2_000), turn(1, 4_000)];
        let clusters = vec![(2, vec![1.0, 0.0]), (0, vec![0.0, 1.0]), (1, vec![0.9, 0.3])];
        let joined = join_alike(&mut turns, clusters);
        assert_eq!(joined.iter().map(|c| c.0).collect::<Vec<_>>(), vec![2, 0]);
        assert_eq!(turns.iter().map(|t| t.speaker).collect::<Vec<_>>(), vec![2, 0, 2]);
    }

    #[test]
    fn only_silences_the_rest() {
        let keep = [1..3];
        assert_eq!(only(&[1.0, 2.0, 3.0, 4.0], &keep), vec![0.0, 2.0, 3.0, 0.0]);
    }

    #[test]
    fn a_quiet_person_is_brought_up_and_a_near_one_left_alone() {
        let near = vec![0.2; 3200];
        let far = vec![0.01; 3200];
        let all = [near.clone(), far].concat();
        let out = evened(&all, &[0..3200, 3200..6400]);
        assert_eq!(&out[..3200], &near[..]);
        assert!((out[4000] - 0.08).abs() < 1e-3, "8 times at most: {}", out[4000]);
    }
}
