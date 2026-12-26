//! Is that you speaking, someone else, or a whisper? A quick look at the last second and a half
//! of sound, for the wake word: whose voice said it, before Whisper reads it.
//!
//! Loudness can't tell (`focus.rs`): the Mac's own microphone hears a colleague two desks away
//! about as well as you, and a whisper is quieter than anyone's talk. Two things can:
//!
//! * **Voiced or not.** Ordinary speech has a pitch: the sound repeats itself every few
//!   milliseconds. A whisper has none, and it doesn't carry across a room either, so
//!   whispered speech at the microphone is taken as yours.
//! * **Like your voiceprint or not.** Voiced speech is compared with your voiceprint (the
//!   CAM++ model `myvoice.rs` already uses).
//!
//! Plain arithmetic on samples: the voiceprint comes in as a function, so it is tested without
//! the model.

use std::ops::Range;

use crate::audio::WHISPER_RATE;
use crate::focus::{self, FRAME};

/// How much sound is judged at a time.
pub const WINDOW: usize = WHISPER_RATE as usize * 3 / 2;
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

/// A window's verdict, from its frames with sound and how voiced they are. `likeness` gives the
/// window's likeness to your voiceprint (None: it cannot tell).
fn judge(
    sound: &[bool],
    voiced: &[f32],
    samples: &[f32],
    likeness: &mut dyn FnMut(&[f32]) -> Option<f32>,
) -> (Who, Option<f32>) {
    let n = sound.iter().filter(|s| **s).count();
    if n < MIN_FRAMES {
        return (Who::Soft, None);
    }
    let pitched = sound
        .iter()
        .zip(voiced)
        .filter(|(s, v)| **s && **v > VOICED_PEAK)
        .count();
    if (pitched as f32) < VOICED_SHARE * n as f32 {
        return (Who::Soft, None);
    }
    match likeness(samples) {
        Some(score) => {
            let bar = if n >= FULL_FRAMES { YOU } else { YOU_SHORT };
            (if score >= bar { Who::You } else { Who::Other }, Some(score))
        }
        None => (Who::You, None),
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
    judge(&sound, &voicing(&clean), samples, likeness)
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

    #[test]
    fn talk_is_voiced_and_a_whisper_is_not() {
        let voiced = |x: &[f32]| {
            let clean = focus::high_passed(x);
            let levels = focus::levels_of(&clean);
            let loud = focus::percentile(&levels, 0.95);
            let sound: Vec<bool> = levels.iter().map(|l| *l >= loud - 20.0).collect();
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
    fn a_short_answer_needs_less_likeness() {
        // "Yes." (0.4 s) scores lower than a sentence would, for everyone.
        let mut word = room(1.5);
        for (o, x) in word[RATE / 2..].iter_mut().zip(talk(0.4, 0.1, 120.0)) {
            *o += x;
        }
        let sentence = mixed(&[talk(3.0, 0.1, 120.0)]);
        assert_eq!(now(&word, &mut |_| Some(0.25)).0, Who::You, "0.25 is enough for a word");
        assert_eq!(now(&word, &mut |_| Some(0.1)).0, Who::Other, "0.1 is someone else");
        assert_eq!(now(&sentence, &mut |_| Some(0.25)).0, Who::Other, "a sentence must score higher");
        assert_eq!(now(&sentence, &mut |_| None).0, Who::You, "nothing to compare: not dropped");
    }

    #[test]
    fn who_is_speaking_now() {
        assert_eq!(now(&vec![0.0; RATE], &mut like_120).0, Who::Quiet);
        assert_eq!(now(&mixed(&[talk(3.0, 0.1, 120.0)]), &mut like_120).0, Who::You);
        assert_eq!(now(&mixed(&[talk(3.0, 0.1, 210.0)]), &mut like_120).0, Who::Other);
        assert_eq!(now(&mixed(&[whisper(3.0, 0.004)]), &mut like_120).0, Who::Soft);
    }
}
