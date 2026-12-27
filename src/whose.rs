//! Voiced or not: how well a moment of sound repeats itself. Ordinary speech has a pitch, so it does
//! every few milliseconds; a whisper, a keyboard and a fan don't. The wake word, the voiceprint and the
//! ears over whisp's own voice ask this before they compare anybody's voice.

use std::ops::Range;

use crate::audio::WHISPER_RATE;
use crate::focus::FRAME;

/// How much sound a voice is looked at in.
pub const WINDOW: usize = WHISPER_RATE as usize * 3 / 2;
/// A frame whose sound repeats itself this well (0..1) within a voice's range of pitch is voiced.
pub const VOICED_PEAK: f32 = 0.6;
/// The range of a voice's pitch as lags at 16 kHz: 350 Hz down to 70 Hz.
const LAGS: Range<usize> = 46..229;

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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::focus;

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
}
