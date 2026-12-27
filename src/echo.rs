//! Drops the call's own sound from the microphone when the call plays on the Mac's speakers.
//!
//! On speakers the microphone hears the other people a moment after the call track plays them,
//! quieter, and every line from the microphone is labelled as you. Matching the words afterwards
//! misses most of it (Whisper hears the echo differently, short lines can't be judged), so this
//! works on the sound itself, before Whisper:
//!
//! 1. Where the call is talking, the microphone's loudness rises and falls with the call's, a
//!    fixed delay later. Windows where the two follow each other closely are echo only; they tell
//!    how much later (`lag`) and how much quieter (`gain`) the echo arrives.
//! 2. Every moment where the call is talking is then judged on its own: if the microphone is no
//!    louder than the echo of what the call just played, it is echo and is dropped. You talking
//!    over someone is louder than their echo, so your words stay.
//! 3. The room rings on for a moment after a loud syllable, when the call itself is quiet again.
//!    What is left has to be louder than that too, for a tenth of a second, or it is the ringing.
//!
//! The delay and level are remembered between chunks, like `Focus` remembers your voice. Until
//! some clear echo has been heard nothing is dropped: headphones never produce any.

use std::ops::Range;

use crate::focus::{self, Focus, FRAME};

/// Frames (20 ms) per correlation window, and how far apart windows start.
const WINDOW: usize = 50;
const STEP: usize = 25;
/// Delays searched, in frames: the call track can reach whisp a little after the microphone
/// does, and speakers plus the room add up to a few hundred milliseconds.
const MIN_LAG: isize = -10;
const MAX_LAG: isize = 40;
/// How closely the microphone has to follow the call for a window to count as echo only.
const ECHO_CORRELATION: f32 = 0.8;
/// A window needs the call talking for this share of it to be judged.
const CALL_SHARE: f32 = 0.5;
/// The microphone must vary this much (dB, standard deviation) to say anything.
const MIN_SPREAD_DB: f32 = 2.0;
/// Louder than the expected echo by this much is someone in the room (you).
const MARGIN_DB: f32 = 6.0;
/// How fast a room falls quiet, in dB per frame: 60 dB in 0.6 s, an ordinary room.
const RINGING_DB: f32 = 2.0;
/// A piece that is someone speaking is louder than the ringing for at least this many frames.
const CLEAR_FRAMES: usize = 5;
/// Pieces left shorter than this (frames) are dropped, and echo gaps up to `BRIDGE` frames
/// inside your speech are kept with it.
const MIN_PIECE: usize = 15;
const BRIDGE: usize = 5;

#[derive(Debug, Clone, Default)]
pub struct Echo {
    /// Frames the microphone hears the call after the call track has it.
    lag: Option<isize>,
    /// Microphone level minus call level for echo, in dB (negative: the echo is quieter).
    gain_db: Option<f32>,
}

impl Echo {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether clear echo has been heard so far (the call is on speakers).
    #[cfg(test)]
    pub fn heard(&self) -> bool {
        self.gain_db.is_some()
    }

    /// Your speech on the microphone during a call, for `only_my_voice`. The call's echo is taken
    /// out before `focus` judges how loud you are: on laptop speakers the echo can be louder
    /// than you, and `focus` would then treat your own voice as someone behind you.
    pub fn yours(&mut self, focus: &mut Focus, mic: &[f32], call: &[f32]) -> Vec<Range<usize>> {
        if mic.is_empty() {
            return Vec::new();
        }
        let not_echo = self.strip(mic, call, std::iter::once(0..mic.len()).collect());
        let mut masked = vec![0.0; mic.len()];
        for r in &not_echo {
            masked[r.clone()].copy_from_slice(&mic[r.clone()]);
        }
        intersect(&focus.find(&masked), &not_echo)
    }

    /// `keep` (sample ranges of `mic` meant for Whisper) without the stretches that are only the
    /// call's echo. `mic` and `call` are 16 kHz and on one clock.
    pub fn strip(&mut self, mic: &[f32], call: &[f32], keep: Vec<Range<usize>>) -> Vec<Range<usize>> {
        if keep.is_empty() || call.is_empty() {
            return keep;
        }
        let m = focus::frame_levels(mic);
        let c = focus::frame_levels(call);
        let n = m.len().min(c.len());
        if n == 0 {
            return keep;
        }
        let mut on = vec![false; n];
        for r in focus::audible(call) {
            for f in on.iter_mut().take((r.end.div_ceil(FRAME)).min(n)).skip(r.start / FRAME) {
                *f = true;
            }
        }
        if !on.iter().any(|x| *x) {
            return keep;
        }
        self.learn(&m[..n], &c[..n], &on);
        let (Some(lag), Some(gain)) = (self.lag, self.gain_db) else { return keep };

        // Frame by frame: is this no more than the echo of what plays now, and is it clearly more
        // than the room ringing on from what played before?
        let (mut echo, mut clear) = (vec![false; n], vec![false; n]);
        let mut ringing = f32::NEG_INFINITY;
        for i in 0..n {
            let j = usize::try_from(i as isize - lag).ok().filter(|j| *j < n && on[*j]);
            let plays = j.map_or(f32::NEG_INFINITY, |j| c[j]);
            ringing = plays.max(ringing - RINGING_DB);
            echo[i] = m[i] < plays + gain + MARGIN_DB;
            clear[i] = m[i] >= ringing + gain + MARGIN_DB;
        }
        let dropped = keep.iter().map(|r| r.len()).sum::<usize>();
        let mut kept = cut(&keep, &echo, mic.len());
        kept.retain(|r| {
            let frames = (r.start / FRAME)..r.end.div_ceil(FRAME).min(n);
            r.end > n * FRAME || clear[frames].iter().filter(|c| **c).count() >= CLEAR_FRAMES
        });
        let dropped = dropped.saturating_sub(kept.iter().map(|r| r.len()).sum());
        if dropped > 0 {
            log::debug!("left out {:.1} s of microphone audio that was the call's echo", dropped as f32 / crate::audio::WHISPER_RATE as f32);
        }
        kept
    }

    /// Finds windows where the microphone is only the call's echo and updates the delay and level.
    fn learn(&mut self, m: &[f32], c: &[f32], on: &[bool]) {
        let n = m.len();
        let mut lags = Vec::new();
        let mut diffs = Vec::new();
        let mut start = 0;
        while start + WINDOW <= n {
            let w = start..start + WINDOW;
            start += STEP;
            if (on[w.clone()].iter().filter(|x| **x).count() as f32) < CALL_SHARE * WINDOW as f32 {
                continue;
            }
            let mut best: Option<(f32, isize)> = None;
            for lag in MIN_LAG..=MAX_LAG {
                if let Some(r) = correlation(m, c, w.clone(), lag) {
                    if best.is_none_or(|(b, _)| r > b) {
                        best = Some((r, lag));
                    }
                }
            }
            let Some((r, lag)) = best else { continue };
            if r < ECHO_CORRELATION {
                continue;
            }
            lags.push(lag);
            for i in w {
                let j = i as isize - lag;
                if j >= 0 && (j as usize) < n && on[j as usize] {
                    diffs.push(m[i] - c[j as usize]);
                }
            }
        }
        if lags.is_empty() {
            return;
        }
        lags.sort_unstable();
        let lag = lags[lags.len() / 2];
        // Echo is the quietest the microphone gets next to the call; your voice only adds to it.
        diffs.sort_by(f32::total_cmp);
        let gain = diffs[diffs.len() * 3 / 10];
        self.lag = Some(lag);
        self.gain_db = Some(self.gain_db.map_or(gain, |g| 0.7 * g + 0.3 * gain));
    }
}

/// Pearson correlation of the microphone's levels in `w` with the call's `lag` frames earlier.
fn correlation(m: &[f32], c: &[f32], w: Range<usize>, lag: isize) -> Option<f32> {
    let pairs: Vec<(f32, f32)> = w
        .filter_map(|i| {
            let j = i as isize - lag;
            (j >= 0 && (j as usize) < c.len()).then(|| (m[i], c[j as usize]))
        })
        .collect();
    if pairs.len() < WINDOW / 2 {
        return None;
    }
    let len = pairs.len() as f32;
    let (mx, cx) = pairs.iter().fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
    let (mx, cx) = (mx / len, cx / len);
    let (mut sxy, mut sxx, mut syy) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in &pairs {
        sxy += (x - mx) * (y - cx);
        sxx += (x - mx) * (x - mx);
        syy += (y - cx) * (y - cx);
    }
    let spread = |s: f32| (s / len).sqrt();
    if spread(sxx) < MIN_SPREAD_DB || spread(syy) < MIN_SPREAD_DB {
        return None;
    }
    Some(sxy / (sxx.sqrt() * syy.sqrt()))
}

/// `keep` minus the frames marked in `echo`, short echo gaps bridged and short leftovers dropped.
fn cut(keep: &[Range<usize>], echo: &[bool], len: usize) -> Vec<Range<usize>> {
    let is_echo = |f: usize| echo.get(f).copied().unwrap_or(false);
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in keep {
        let (first, last) = (r.start / FRAME, r.end.div_ceil(FRAME));
        let mut pieces: Vec<Range<usize>> = Vec::new();
        let mut f = first;
        while f < last {
            if is_echo(f) {
                f += 1;
                continue;
            }
            let s = f;
            while f < last && !is_echo(f) {
                f += 1;
            }
            match pieces.last_mut() {
                Some(p) if s - p.end <= BRIDGE => p.end = f,
                _ => pieces.push(s..f),
            }
        }
        for p in pieces.into_iter().filter(|p| p.len() >= MIN_PIECE) {
            let start = (p.start * FRAME).max(r.start);
            let end = (p.end * FRAME).min(r.end).min(len);
            if start < end {
                out.push(start..end);
            }
        }
    }
    out
}

/// The parts of `a` that are also in `b`; both sorted and not overlapping.
fn intersect(a: &[Range<usize>], b: &[Range<usize>]) -> Vec<Range<usize>> {
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() && j < b.len() {
        let (start, end) = (a[i].start.max(b[j].start), a[i].end.min(b[j].end));
        if start < end {
            out.push(start..end);
        }
        if a[i].end < b[j].end {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;
    use crate::audio::WHISPER_RATE;
    use crate::focus::tests::{hiss, mix, voice};

    const RATE: usize = WHISPER_RATE as usize;

    fn s(secs: f32) -> usize {
        (secs * RATE as f32) as usize
    }

    /// What the microphone hears of `call` played on speakers: later and quieter.
    fn speaker_echo(call: &[f32], delay_s: f32, gain: f32) -> Vec<f32> {
        let d = s(delay_s);
        (0..call.len()).map(|i| if i >= d { call[i - d] * gain } else { 0.0 }).collect()
    }

    fn seconds(keep: &[Range<usize>]) -> f32 {
        keep.iter().map(|r| r.len()).sum::<usize>() as f32 / RATE as f32
    }

    fn all(x: &[f32]) -> Vec<Range<usize>> {
        vec![0..x.len()]
    }

    #[test]
    fn the_call_heard_through_the_speakers_is_dropped() {
        let call = [voice(6.0, 0.3, 2), vec![0.0; s(1.0)]].concat();
        let mic = mix(&speaker_echo(&call, 0.08, 0.1), &hiss(7.0, 0.001));
        let mut e = Echo::new();
        let kept = e.strip(&mic, &call, focus::audible(&mic));
        assert!(e.heard());
        assert!(seconds(&kept) < 0.3, "{kept:?}");
    }

    /// `sound` in a room that takes 0.5 s to fall quiet.
    fn in_a_room(sound: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; sound.len()];
        // A few hundred reflections, each later and quieter, some of them upside down.
        for k in 0..300 {
            let delay = k * k % 7919;
            let gain = if k == 0 { 1.0 } else { 0.35 * 10f32.powf(-3.0 * delay as f32 / (0.5 * RATE as f32)) };
            let gain = if k % 2 == 0 { gain } else { -gain };
            for i in delay..sound.len() {
                out[i] += gain * sound[i - delay];
            }
        }
        out
    }

    #[test]
    fn a_room_that_rings_on_after_the_call_says_nothing() {
        let words = |k: u32| [voice(0.3 + 0.05 * (k * k % 7) as f32, 0.3, k % 3), vec![0.0; s(0.2 + 0.04 * (k * k % 5) as f32)]].concat();
        let call: Vec<f32> = (0..16).flat_map(words).collect();
        let echo = in_a_room(&speaker_echo(&call, 0.08, 0.1));
        let mic = mix(&echo, &hiss(call.len() as f32 / RATE as f32, 0.0005));
        let kept = Echo::new().strip(&mic, &call, focus::audible(&mic));
        assert!(seconds(&kept) < 0.4, "only the room is left: {kept:?}");
        // Someone in the room answers between two words of the call, as loud as its echo.
        let mut mic = mic;
        let at = s(6.0);
        for (i, v) in voice(1.5, 0.12, 1).into_iter().enumerate() {
            mic[at + i] += v;
        }
        let kept = Echo::new().strip(&mic, &call, focus::audible(&mic));
        let theirs = kept.iter().map(|r| r.end.min(at + s(1.5)).saturating_sub(r.start.max(at))).sum::<usize>();
        assert!(theirs as f32 > 0.7 * s(1.5) as f32, "their answer stays: {kept:?}");
    }

    #[test]
    fn nothing_is_dropped_without_echo() {
        // Headphones: the call talks, the microphone hears only you, later.
        let call = [voice(3.0, 0.3, 2), vec![0.0; s(3.0)]].concat();
        let mic = mix(&[vec![0.0; s(3.0)], voice(3.0, 0.3, 0)].concat(), &hiss(6.0, 0.001));
        let mut e = Echo::new();
        let keep = vec![s(3.0)..s(6.0)];
        assert_eq!(e.strip(&mic, &call, keep.clone()), keep);
        assert!(!e.heard());
    }

    #[test]
    fn you_alone_after_the_echo_is_kept() {
        let call = [voice(4.0, 0.3, 2), vec![0.0; s(4.0)]].concat();
        let you = [vec![0.0; s(4.5)], voice(3.0, 0.2, 0), vec![0.0; s(0.5)]].concat();
        let mic = mix(&mix(&speaker_echo(&call, 0.1, 0.1), &you), &hiss(8.0, 0.001));
        let kept = Echo::new().strip(&mic, &call, all(&mic));
        let echo_part = kept.iter().filter(|r| r.start < s(4.0)).map(|r| r.end.min(s(4.0)) - r.start).sum::<usize>();
        assert!(echo_part < s(0.3), "the echo is gone: {kept:?}");
        let yours = kept.iter().map(|r| r.end.min(s(7.5)).saturating_sub(r.start.max(s(4.5)))).sum::<usize>();
        assert!(yours as f32 > 0.9 * s(3.0) as f32, "your 3 s stay: {kept:?}");
    }

    #[test]
    fn you_talking_over_someone_is_kept() {
        // They talk for 8 s on speakers; you cut in at 3.1 s for 2.5 s, much louder than their echo.
        let call = voice(8.0, 0.3, 2);
        let you = [vec![0.0; s(3.1)], voice(2.5, 0.25, 0), vec![0.0; s(2.4)]].concat();
        let mic = mix(&mix(&speaker_echo(&call, 0.06, 0.08), &you), &hiss(8.0, 0.001));
        let kept = Echo::new().strip(&mic, &call, all(&mic));
        let yours = kept.iter().map(|r| r.end.min(s(5.6)).saturating_sub(r.start.max(s(3.1)))).sum::<usize>();
        assert!(yours as f32 > 0.8 * s(2.5) as f32, "most of your words stay: {kept:?}");
        let before = kept.iter().map(|r| r.end.min(s(3.0)).saturating_sub(r.start)).sum::<usize>();
        assert!(before < s(0.5), "their echo before you is gone: {kept:?}");
    }

    #[test]
    fn a_long_delay_is_found() {
        let call = voice(6.0, 0.3, 1);
        let mic = mix(&speaker_echo(&call, 0.4, 0.15), &hiss(6.0, 0.001));
        let mut e = Echo::new();
        let kept = e.strip(&mic, &call, focus::audible(&mic));
        assert_eq!(e.lag, Some(20), "400 ms");
        assert!(seconds(&kept) < 0.5, "{kept:?}");
    }

    #[test]
    fn the_echo_is_remembered_into_the_next_chunk() {
        let mut e = Echo::new();
        let call = voice(6.0, 0.3, 2);
        let mic = mix(&speaker_echo(&call, 0.08, 0.1), &hiss(6.0, 0.001));
        e.strip(&mic, &call, all(&mic));
        // Next chunk: the call says a word or two, too little to learn from, still echo.
        let call = [vec![0.0; s(2.0)], voice(0.8, 0.3, 2), vec![0.0; s(2.0)]].concat();
        let mic = mix(&speaker_echo(&call, 0.08, 0.1), &hiss(4.8, 0.001));
        let kept = e.strip(&mic, &call, focus::audible(&mic));
        assert!(seconds(&kept) < 0.3, "{kept:?}");
    }
    #[test]
    fn you_are_kept_when_the_speakers_are_louder_than_you() {
        // Laptop speakers next to the microphone: the echo is about 14 dB louder than you.
        let call = [voice(4.0, 0.3, 2), vec![0.0; s(4.0)]].concat();
        let you = [vec![0.0; s(4.5)], voice(3.0, 0.05, 0), vec![0.0; s(0.5)]].concat();
        let mic = mix(&mix(&speaker_echo(&call, 0.1, 0.8), &you), &hiss(8.0, 0.0005));
        // Before: the voice filter took the echo for your level and dropped you as background.
        let mut old_focus = Focus::new(12.0);
        let old = Echo::new().strip(&mic, &call, old_focus.find(&mic));
        assert!(seconds(&old) < 1.0, "{old:?}");
        let mut f = Focus::new(12.0);
        let kept = Echo::new().yours(&mut f, &mic, &call);
        let yours = kept.iter().filter(|r| r.start >= s(4.3)).map(|r| r.len()).sum::<usize>() as f32 / RATE as f32;
        assert!(yours > 2.5, "{kept:?}");
        assert!(seconds(&kept) - yours < 0.3, "echo kept: {kept:?}");
    }

    #[test]
    fn intersect_keeps_only_the_overlap() {
        assert_eq!(intersect(&[0..10, 20..30], &[5..25]), vec![5..10, 20..25]);
        assert_eq!(intersect(&[0..10], &[]), Vec::<Range<usize>>::new());
    }

}
