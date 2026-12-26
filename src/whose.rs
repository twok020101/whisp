//! Whose voice is it? Sorts what the microphone heard into you, a whisper, and other people, so
//! the agent acts on your words alone.
//!
//! Loudness can't do this (`focus.rs`): the Mac's own microphone hears a colleague two desks
//! away about as well as you, and a whisper is quieter than anyone's talk. So each second and
//! a half of sound is judged two ways:
//!
//! * **Voiced or not.** Ordinary speech has a pitch: the sound repeats itself every few
//!   milliseconds. A whisper has none. A whisper also doesn't carry across a room, so
//!   whispered speech at the microphone is taken as yours.
//! * **Like your voiceprint or not.** Voiced speech is compared with your voiceprint (the
//!   CAM++ model `myvoice.rs` already uses). On the test voices in `docs/hearing-you.md`,
//!   windows of one person's speech scored 0.45 to 0.85 against their own print and under
//!   0.34 against anyone else's 19 times in 20.
//!
//! Voiced speech that isn't yours is dropped; your speech and whispers are kept. Everything
//! here is plain arithmetic on samples: the voiceprint comes in as a function, so it is tested
//! without the model.

use std::ops::Range;

use crate::audio::WHISPER_RATE;
use crate::focus::{self, FRAME};

/// How much sound is judged at a time, and how far the window moves.
pub const WINDOW: usize = WHISPER_RATE as usize * 3 / 2;
const HOP: usize = WHISPER_RATE as usize / 2;
/// A window with a good second of speech that scores at least this against your voiceprint is you.
pub const YOU: f32 = 0.36;
/// The same for a window with less speech in it (a lone "yes"): such scores run lower for
/// everyone, so the bar is lower.
pub const YOU_SHORT: f32 = 0.22;
/// Frames (20 ms) of speech in a window from which the full bar applies.
const FULL_FRAMES: usize = 50;
/// Fewer frames of sound than this in a window is a click, not speech worth judging.
const MIN_FRAMES: usize = 10;
/// A frame whose sound repeats itself this well (0..1) within a voice's range of pitch is voiced.
pub const VOICED_PEAK: f32 = 0.6;
/// A window is voiced speech when this share of its frames with sound are voiced. Talk runs at
/// 60 to 80 %, a whisper under 10 %.
const VOICED_SHARE: f32 = 0.3;
/// Unsure windows in a row (half a second apart) from which they stand on their own: a whisper
/// of two seconds or more, rather than the edge of someone's sentence.
const UNSURE_RUN: usize = 4;
/// Sound this far above the room's quiet moments is someone speaking or whispering.
const CONTRAST_DB: f32 = 8.0;
/// Quieter than this is nothing at all, whatever the room.
const SILENT_DB: f32 = -70.0;
/// The range of a voice's pitch as lags at 16 kHz: 350 Hz down to 70 Hz.
const LAGS: Range<usize> = 46..229;

/// What a 20 ms frame is taken for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// Nothing above the room.
    Quiet,
    /// Voiced speech like your voiceprint, or too little of it to tell.
    You,
    /// Speech without a pitch: a whisper.
    Soft,
    /// Voiced speech that isn't like your voiceprint.
    Other,
}

/// A recording, sorted.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sorted {
    /// The stretches to keep: yours and whispered.
    pub keep: Vec<Range<usize>>,
    /// Seconds of each kind.
    pub you_s: f32,
    pub soft_s: f32,
    pub other_s: f32,
    /// The best likeness to your voiceprint any window had.
    pub best: Option<f32>,
}

impl Sorted {
    /// Whether there is enough of your voice, or of a whisper, to be a request from you.
    pub fn yours(&self) -> bool {
        self.you_s >= 0.3 || self.soft_s >= 0.3
    }

    /// Only a whisper (or a noise): nothing here was checked against your voiceprint.
    pub fn only_soft(&self) -> bool {
        self.you_s < 0.3 && self.soft_s >= 0.3
    }
}

/// How well each 20 ms frame repeats itself within a voice's range of pitch, 0..1: high for
/// voiced speech (and anything that hums), low for a whisper, a keyboard, a fan's hiss.
/// `clean` is high-passed sound (`focus::high_passed`).
pub fn voicing(clean: &[f32]) -> Vec<f32> {
    const SPAN: usize = FRAME * 2;
    let frames = clean.len() / FRAME;
    let mut out = vec![0.0f32; frames];
    for (i, slot) in out.iter_mut().enumerate() {
        let Some(w) = clean.get(i * FRAME..i * FRAME + SPAN) else {
            break;
        };
        let mean = w.iter().sum::<f32>() / SPAN as f32;
        let w: Vec<f32> = w.iter().map(|x| x - mean).collect();
        if w.iter().map(|x| x * x).sum::<f32>() < 1e-10 {
            continue;
        }
        let mut best = 0.0f32;
        for lag in LAGS.step_by(2) {
            let (a, b) = (&w[..SPAN - lag], &w[lag..]);
            let (mut ab, mut aa, mut bb) = (0.0f32, 0.0f32, 0.0f32);
            for (x, y) in a.iter().zip(b) {
                ab += x * y;
                aa += x * x;
                bb += y * y;
            }
            let d = (aa * bb).sqrt();
            if d > 0.0 {
                best = best.max(ab / d);
            }
        }
        *slot = best;
    }
    out
}

/// One window's verdict, from its frames with sound and how voiced they are, and whether the
/// verdict is a sure one (a good second of voiced speech was compared). `likeness` gives the
/// window's likeness to your voiceprint (None: it cannot tell).
fn judge(
    sound: &[bool],
    voiced: &[f32],
    samples: &[f32],
    likeness: &mut dyn FnMut(&[f32]) -> Option<f32>,
) -> (Who, Option<f32>, bool) {
    let n = sound.iter().filter(|s| **s).count();
    if n < MIN_FRAMES {
        return (Who::Soft, None, false);
    }
    let pitched = sound
        .iter()
        .zip(voiced)
        .filter(|(s, v)| **s && **v > VOICED_PEAK)
        .count();
    if (pitched as f32) < VOICED_SHARE * n as f32 {
        return (Who::Soft, None, false);
    }
    match likeness(samples) {
        Some(score) => {
            let full = n >= FULL_FRAMES;
            let bar = if full { YOU } else { YOU_SHORT };
            (
                if score >= bar { Who::You } else { Who::Other },
                Some(score),
                full || score < bar,
            )
        }
        None => (Who::You, None, false),
    }
}

/// Anyone's talk has moments without a pitch (an "s", a breath) and trails off into windows
/// with too little speech to compare well. Next to someone else's voice those moments are
/// theirs, not a whisper of yours: a short run of unsure verdicts that touches another
/// person's speech and none of your own goes to the other person.
fn settle(verdicts: &mut [(usize, Who, bool)]) {
    let mut i = 0;
    while i < verdicts.len() {
        if verdicts[i].2 {
            i += 1;
            continue;
        }
        let end = (i..verdicts.len())
            .find(|j| verdicts[*j].2)
            .unwrap_or(verdicts.len());
        let before = i.checked_sub(1).map(|j| verdicts[j].1);
        let after = verdicts.get(end).map(|v| v.1);
        let touches = |who| before == Some(who) || after == Some(who);
        if end - i < UNSURE_RUN && touches(Who::Other) && !touches(Who::You) {
            for v in &mut verdicts[i..end] {
                v.1 = Who::Other;
            }
        }
        i = end;
    }
}

/// Which frames have sound: well above the quietest moments of `levels`.
fn with_sound(levels: &[f32]) -> Vec<bool> {
    let floor = focus::percentile(levels, 0.10);
    let bar = (floor + CONTRAST_DB).max(SILENT_DB);
    levels.iter().map(|l| *l >= bar).collect()
}

/// Sorts a whole recording (16 kHz mono) frame by frame.
pub fn frames(
    samples: &[f32],
    likeness: &mut dyn FnMut(&[f32]) -> Option<f32>,
) -> (Vec<Who>, Option<f32>) {
    let clean = focus::high_passed(samples);
    let levels = focus::levels_of(&clean);
    let sound = with_sound(&levels);
    let voiced = voicing(&clean);
    let n = levels.len();
    // Window starts: every half second, and one that ends with the recording.
    let mut starts: Vec<usize> = (0..samples.len().saturating_sub(WINDOW) + 1)
        .step_by(HOP)
        .collect();
    if starts.last().is_some_and(|s| s + WINDOW < samples.len()) {
        starts.push(samples.len() - WINDOW);
    }
    let mut best: Option<f32> = None;
    let mut verdicts: Vec<(usize, Who, bool)> = starts
        .into_iter()
        .map(|s| {
            let end = (s + WINDOW).min(samples.len());
            let (a, b) = (s / FRAME, (end / FRAME).min(n));
            let (who, score, sure) = judge(&sound[a..b], &voiced[a..b], &samples[s..end], likeness);
            if let Some(score) = score {
                best = Some(best.map_or(score, |x: f32| x.max(score)));
            }
            (s + (end - s) / 2, who, sure)
        })
        .collect();
    settle(&mut verdicts);
    // Each frame with sound takes the verdict of the window centred nearest to it.
    let frames = (0..n)
        .map(|i| {
            if !sound[i] {
                return Who::Quiet;
            }
            let at = i * FRAME + FRAME / 2;
            verdicts
                .iter()
                .min_by_key(|(centre, ..)| centre.abs_diff(at))
                .map_or(Who::Soft, |(_, who, _)| *who)
        })
        .collect();
    (frames, best)
}

/// Sorts a recording and says what to keep: your speech and whispers, in order.
pub fn sort(samples: &[f32], likeness: &mut dyn FnMut(&[f32]) -> Option<f32>) -> Sorted {
    let (frames, best) = frames(samples, likeness);
    let secs = |who: Who| {
        frames.iter().filter(|f| **f == who).count() as f32 * FRAME as f32 / WHISPER_RATE as f32
    };
    let kept: Vec<bool> = frames
        .iter()
        .map(|f| matches!(f, Who::You | Who::Soft))
        .collect();
    Sorted {
        keep: focus::stretches(&kept, samples.len()),
        you_s: secs(Who::You),
        soft_s: secs(Who::Soft),
        other_s: secs(Who::Other),
        best,
    }
}

/// The last moments of a recording still running (up to one window of 16 kHz sound): who is
/// speaking now. There is no whole recording to find the room's level in, so sound is whatever
/// comes within 20 dB of the window's loudest moments.
pub fn now(samples: &[f32], likeness: &mut dyn FnMut(&[f32]) -> Option<f32>) -> (Who, Option<f32>) {
    let samples = &samples[samples.len().saturating_sub(WINDOW)..];
    let clean = focus::high_passed(samples);
    let levels = focus::levels_of(&clean);
    let loud = focus::percentile(&levels, 0.95);
    if loud < SILENT_DB {
        return (Who::Quiet, None);
    }
    let sound: Vec<bool> = levels.iter().map(|l| *l >= loud - 20.0).collect();
    let (who, score, _) = judge(&sound, &voicing(&clean), samples, likeness);
    (who, score)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RATE: usize = WHISPER_RATE as usize;

    fn noise(n: usize, amp: f32, seed: u32) -> Vec<f32> {
        let mut x = seed.wrapping_mul(2_654_435_761).max(1);
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * amp
            })
            .collect()
    }

    /// A voice with a pitch: a buzz of harmonics that rises and falls like syllables, with a
    /// pause every second and a half. `pitch` tells one person from another.
    pub(crate) fn talk(secs: f32, amp: f32, pitch: f32) -> Vec<f32> {
        (0..(secs * RATE as f32) as usize)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let syllable = (std::f32::consts::PI * t * 4.0).sin().abs();
                let pause = if t % 1.5 > 1.3 { 0.0 } else { 1.0 };
                let buzz: f32 = (1..=6)
                    .map(|h| (std::f32::consts::TAU * pitch * h as f32 * t).sin() / h as f32)
                    .sum();
                amp * syllable * pause * buzz * 0.5
            })
            .collect()
    }

    /// A whisper: hiss shaped like syllables, no pitch.
    pub(crate) fn whisper(secs: f32, amp: f32) -> Vec<f32> {
        noise((secs * RATE as f32) as usize, amp, 5)
            .into_iter()
            .enumerate()
            .map(|(i, x)| {
                let t = i as f32 / RATE as f32;
                x * (std::f32::consts::PI * t * 4.0).sin().abs()
                    * if t % 1.5 > 1.3 { 0.0 } else { 1.0 }
            })
            .collect()
    }

    fn room(secs: f32) -> Vec<f32> {
        noise((secs * RATE as f32) as usize, 0.0003, 9)
    }

    fn mixed(parts: &[Vec<f32>]) -> Vec<f32> {
        let mut out = room(parts.iter().map(|p| p.len()).sum::<usize>() as f32 / RATE as f32);
        let mut at = 0;
        for p in parts {
            for (o, x) in out[at..].iter_mut().zip(p) {
                *o += x;
            }
            at += p.len();
        }
        out
    }

    /// A stand-in voiceprint: a window is "you" by its pitch (you buzz at 120 Hz).
    fn pitch_of(w: &[f32]) -> f32 {
        let clean = focus::high_passed(w);
        let mut best = (0.0f32, 0usize);
        for lag in LAGS {
            let s: f32 = clean[..clean.len() - lag]
                .iter()
                .zip(&clean[lag..])
                .map(|(a, b)| a * b)
                .sum();
            if s > best.0 {
                best = (s, lag);
            }
        }
        RATE as f32 / best.1.max(1) as f32
    }

    fn like_120(w: &[f32]) -> Option<f32> {
        Some(if (pitch_of(w) - 120.0).abs() < 8.0 {
            0.7
        } else {
            0.05
        })
    }

    fn share(frames: &[Who], from_s: f32, to_s: f32, who: Who) -> f32 {
        let (a, b) = (
            (from_s * 50.0) as usize,
            ((to_s * 50.0) as usize).min(frames.len()),
        );
        let with_sound: Vec<&Who> = frames[a..b].iter().filter(|f| **f != Who::Quiet).collect();
        with_sound.iter().filter(|f| ***f == who).count() as f32 / with_sound.len().max(1) as f32
    }

    #[test]
    fn talk_is_voiced_and_a_whisper_is_not() {
        let voiced = |x: &[f32]| {
            let clean = focus::high_passed(x);
            let levels = focus::levels_of(&clean);
            let sound = with_sound(&levels);
            let v = voicing(&clean);
            let n = sound.iter().filter(|s| **s).count().max(1);
            sound
                .iter()
                .zip(&v)
                .filter(|(s, v)| **s && **v > VOICED_PEAK)
                .count() as f32
                / n as f32
        };
        assert!(voiced(&mixed(&[talk(4.0, 0.1, 120.0)])) > 0.6);
        assert!(voiced(&mixed(&[talk(4.0, 0.1, 210.0)])) > 0.6);
        assert!(voiced(&mixed(&[whisper(4.0, 0.004)])) < 0.1);
    }

    #[test]
    fn another_voice_is_dropped_and_yours_is_kept() {
        // A colleague, then you, then the colleague again, all equally loud.
        let audio = mixed(&[
            talk(4.0, 0.1, 210.0),
            room(0.5),
            talk(4.0, 0.1, 120.0),
            room(0.5),
            talk(4.0, 0.1, 210.0),
        ]);
        let (frames, best) = frames(&audio, &mut like_120);
        assert!(
            share(&frames, 0.0, 3.5, Who::Other) > 0.9,
            "the colleague before you"
        );
        assert!(share(&frames, 5.0, 8.0, Who::You) > 0.9, "you");
        assert!(
            share(&frames, 9.5, 13.0, Who::Other) > 0.9,
            "the colleague after you"
        );
        assert_eq!(best, Some(0.7));
        let sorted = sort(&audio, &mut like_120);
        assert!(sorted.yours() && !sorted.only_soft());
        assert!(
            (3.0..5.5).contains(&focus::seconds(&sorted.keep)),
            "about your four seconds are kept: {:?}",
            sorted.keep
        );
        assert!(
            sorted
                .keep
                .iter()
                .all(|r| r.start >= 3 * RATE && r.end <= 10 * RATE),
            "{:?}",
            sorted.keep
        );
    }

    #[test]
    fn someone_else_alone_is_nobody() {
        let sorted = sort(&mixed(&[talk(5.0, 0.1, 210.0)]), &mut like_120);
        assert!(!sorted.yours(), "{sorted:?}");
        assert!(sorted.keep.is_empty());
        assert!(sorted.other_s > 3.0);
    }

    #[test]
    fn a_whisper_is_kept_though_far_quieter_than_the_talk_behind_it() {
        // You whisper at a twentieth of the level of the colleague who talks afterwards.
        let audio = mixed(&[whisper(4.0, 0.004), room(0.5), talk(4.0, 0.08, 210.0)]);
        let mut asked = 0;
        let sorted = sort(&audio, &mut |w| {
            asked += 1;
            like_120(w)
        });
        assert!(sorted.only_soft(), "{sorted:?}");
        assert!(sorted.soft_s > 2.5 && sorted.other_s > 2.5, "{sorted:?}");
        assert!(
            sorted.keep.iter().all(|r| r.end <= 5 * RATE),
            "only the whisper is kept: {:?}",
            sorted.keep
        );
        assert!(asked > 0, "the talk was checked against the voiceprint");
    }

    #[test]
    fn a_short_answer_needs_less_likeness() {
        // "Yes." (0.4 s) in two seconds of quiet scores lower than a sentence would.
        let mut audio = room(2.0);
        for (o, x) in audio[RATE / 2..].iter_mut().zip(talk(0.4, 0.1, 120.0)) {
            *o += x;
        }
        assert!(
            sort(&audio, &mut |_| Some(0.25)).you_s > 0.2,
            "0.25 is enough for a word"
        );
        assert_eq!(
            sort(&audio, &mut |_| Some(0.1)).you_s,
            0.0,
            "0.1 is someone else"
        );
        let sentence = mixed(&[talk(3.0, 0.1, 120.0)]);
        assert_eq!(
            sort(&sentence, &mut |_| Some(0.25)).you_s,
            0.0,
            "a sentence must score higher"
        );
    }

    #[test]
    fn without_a_verdict_voiced_speech_is_kept() {
        let sorted = sort(&mixed(&[talk(3.0, 0.1, 210.0)]), &mut |_| None);
        assert!(sorted.yours() && sorted.other_s == 0.0, "{sorted:?}");
    }

    #[test]
    fn the_edges_of_someone_elses_sentence_are_theirs() {
        use Who::*;
        // A breath and a trailing word after a colleague's sentence: theirs.
        let mut v = vec![
            (0, Other, true),
            (1, Other, true),
            (2, Soft, false),
            (3, You, false),
        ];
        settle(&mut v);
        assert!(v.iter().all(|x| x.1 == Other), "{v:?}");
        // The same moments next to your own speech stay.
        let mut v = vec![(0, Other, true), (1, Soft, false), (2, You, true)];
        settle(&mut v);
        assert_eq!(v[1].1, Soft);
        // A whisper of two seconds or more stands on its own, whoever talks afterwards.
        let mut v = vec![
            (0, Soft, false),
            (1, Soft, false),
            (2, Soft, false),
            (3, Soft, false),
            (4, Other, true),
        ];
        settle(&mut v);
        assert!(v[..4].iter().all(|x| x.1 == Soft), "{v:?}");
        // And a short one with nobody else around.
        let mut v = vec![(0, Soft, false), (1, Soft, false)];
        settle(&mut v);
        assert!(v.iter().all(|x| x.1 == Soft));
    }

    #[test]
    fn a_silent_room_is_nobody() {
        let sorted = sort(&room(4.0), &mut like_120);
        assert!(!sorted.yours() && sorted.keep.is_empty(), "{sorted:?}");
        assert_eq!(now(&vec![0.0; RATE], &mut like_120).0, Who::Quiet);
    }

    #[test]
    fn who_is_speaking_now() {
        let you = mixed(&[talk(3.0, 0.1, 120.0)]);
        let them = mixed(&[talk(3.0, 0.1, 210.0)]);
        assert_eq!(now(&you, &mut like_120).0, Who::You);
        assert_eq!(now(&them, &mut like_120).0, Who::Other);
        assert_eq!(
            now(&mixed(&[whisper(3.0, 0.004)]), &mut like_120).0,
            Who::Soft
        );
    }
}
