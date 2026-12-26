//! Where in talk that never pauses the name may just have been said, and how often to look.
//!
//! In an office there is no quiet before "Hey Wisp", so the sentence gate in `wake.rs` never
//! opens. But the name has a shape of its own: a vowel, the hiss of its "s", and the stop of its
//! "p". `Hiss` finds that shape in the levels (about twelve times a minute in an office's talk,
//! twenty in a small room with a loud neighbour), and each find is one look by the small Whisper
//! model at the second that ends there: it writes the name when the sound ends with it, and
//! leaves it out when more words follow. `Budget` keeps the looks to one in two seconds on
//! average, whatever the room does.
//!
//! Plain arithmetic on samples and levels, so it is tested without a model or a microphone.

use std::collections::VecDeque;
use std::f32::consts::PI;

/// Levels are taken every 10 ms.
pub const PER_S: usize = 100;

/// 10 ms of sound: how loud the voice in it is, and how loud its hiss (4 to 8 kHz), in dB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    pub voice: f32,
    pub hiss: f32,
}

/// One second-order filter (the "cookbook" low-pass and high-pass).
#[derive(Debug, Clone, Copy)]
struct Pass {
    b: [f32; 3],
    a: [f32; 2],
    x: [f32; 2],
    y: [f32; 2],
}

impl Pass {
    fn new(high: bool, hz: f32, q: f32, rate: f32) -> Self {
        let (sin, cos) = (2.0 * PI * hz / rate).sin_cos();
        let alpha = sin / (2.0 * q);
        let b = if high { [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0] } else { [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0] };
        let a0 = 1.0 + alpha;
        Self { b: b.map(|v| v / a0), a: [-2.0 * cos / a0, (1.0 - alpha) / a0], x: [0.0; 2], y: [0.0; 2] }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1] - self.a[0] * self.y[0] - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// The two halves of a fourth-order filter with a flat pass band.
const FLAT: [f32; 2] = [0.541_196, 1.306_563];
/// A hiss is what a voice has above this, and what a microphone at 16 kHz still hears of it.
const HISS_FROM_HZ: f32 = 4_000.0;
const HISS_TO_HZ: f32 = 7_600.0;
/// Below this is rumble (as in `focus::high_passed`).
const RUMBLE_HZ: f32 = 120.0;

/// Turns the microphone's sound into levels, at any rate.
pub struct Levels {
    frame: usize,
    rumble: f32,
    low: [f32; 3],
    band: Vec<Pass>,
    sums: [f64; 2],
    filled: usize,
}

impl Levels {
    pub fn new(rate: u32) -> Self {
        let r = rate.max(8_000) as f32;
        let mut band: Vec<Pass> = FLAT.iter().map(|q| Pass::new(true, HISS_FROM_HZ.min(r * 0.4), *q, r)).collect();
        if r > 20_000.0 {
            band.extend(FLAT.iter().map(|q| Pass::new(false, HISS_TO_HZ, *q, r)));
        }
        Self { frame: (rate as usize / PER_S).max(1), rumble: 1.0 / (1.0 + 2.0 * PI * RUMBLE_HZ / r), low: [0.0; 3], band, sums: [0.0; 2], filled: 0 }
    }

    /// Samples in 10 ms.
    pub fn frame(&self) -> usize {
        self.frame
    }

    /// Takes the next sound; `each` gets every 10 ms that is complete.
    pub fn push(&mut self, sound: &[f32], each: &mut dyn FnMut(Level)) {
        let db = |sum: f64, n: usize| 10.0 * ((sum / n as f64).max(1e-10) as f32).log10();
        for &x in sound {
            let [px, py, qy] = self.low;
            let y = self.rumble * (py + x - px);
            let z = self.rumble * (qy + y - py);
            self.low = [x, y, z];
            let h = self.band.iter_mut().fold(x, |v, p| p.run(v));
            self.sums[0] += f64::from(z * z);
            self.sums[1] += f64::from(h * h);
            self.filled += 1;
            if self.filled == self.frame {
                each(Level { voice: db(self.sums[0], self.frame), hiss: db(self.sums[1], self.frame) });
                self.sums = [0.0; 2];
                self.filled = 0;
            }
        }
    }
}

/// The vowel before a hiss: the 0.3 s before it.
const VOWEL: usize = 30;
/// A hiss stands this much further above the voice's level than the vowel's own hiss did…
const RISE_DB: f32 = 10.0;
/// …is at most this far under the voice's level…
const TILT_DB: f32 = -17.0;
/// …and is about as loud as any hiss of the last two seconds, so it is the nearest speaker's.
const NEAR_DB: f32 = 12.0;
const NEAR_FRAMES: usize = 2 * PER_S;
/// Quieter than this is the microphone's own noise.
const HISS_FLOOR_DB: f32 = -68.0;
/// An "s" lasts 50 to 260 ms, with gaps of 20 ms in it at most.
const SHORTEST: usize = 5;
const LONGEST: usize = 26;
const GAP: usize = 2;
/// The stop after it ("p"): within 90 ms the voice falls this far under the vowel.
const STOP: usize = 9;
const DIP_DB: f32 = 9.0;
/// The vowel is about as loud as the loudest talk of the last five seconds. A colleague further
/// away than whoever is talking costs no look.
const RECENT: usize = 5 * PER_S;
const AS_LOUD_DB: f32 = -4.0;
/// The look is taken this long after the hiss, so the stop is in it…
const AFTER: usize = 15;
/// …and starts this long before the hiss: "hey wi" takes 0.3 to 0.4 s. With more of a
/// colleague's words in it Whisper writes theirs and leaves the name out.
const BEFORE: usize = 75;
/// The name's first sound is about this long before its hiss; quieter frames at its front
/// (this far under the vowel) are not part of it.
const NAME_BEFORE: usize = 42;
const NAME_AT_LEAST: usize = 25;
const NAME_UNDER_DB: f32 = 15.0;

/// Where the name may be. Frames of 10 ms, counted from the first one pushed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    /// What the model should look at.
    pub look: (usize, usize),
    /// The name itself, if the look finds it there: from its first sound to the stop at its end.
    pub name: (usize, usize),
}

/// Finds a hiss after a vowel that ends in a stop.
pub struct Hiss {
    levels: VecDeque<Level>,
    /// Which frame `levels` starts with.
    first: usize,
    /// The next frame to look at.
    next: usize,
}

impl Default for Hiss {
    fn default() -> Self {
        Self::new()
    }
}

impl Hiss {
    pub fn new() -> Self {
        Self { levels: VecDeque::new(), first: 0, next: 0 }
    }

    fn at(&self, i: usize) -> Level {
        self.levels[i - self.first]
    }

    fn voice(&self, from: usize, to: usize) -> Vec<f32> {
        (from.max(self.first)..to).map(|i| self.at(i).voice).collect()
    }

    /// How far a hiss must stand above the voice at frame `i`, by the vowel before it: the
    /// vowel's louder half tells how much hiss this voice and this microphone have anyway.
    fn bar(&self, i: usize) -> f32 {
        let from = i.saturating_sub(VOWEL).max(self.first);
        let middle = median(self.voice(from, i));
        let tilts: Vec<f32> = (from..i).map(|k| self.at(k)).filter(|l| l.voice >= middle).map(|l| l.hiss - l.voice).collect();
        TILT_DB.max(median(tilts) + RISE_DB)
    }

    fn hissy(&self, i: usize, bar: f32) -> bool {
        let l = self.at(i);
        let top = (i.saturating_sub(NEAR_FRAMES).max(self.first)..=i).map(|k| self.at(k).hiss).fold(f32::MIN, f32::max);
        l.hiss - l.voice >= bar && l.hiss >= top - NEAR_DB && l.hiss > HISS_FLOOR_DB
    }

    /// Takes the next 10 ms. A place worth a look, 150 ms after its hiss ended.
    pub fn push(&mut self, level: Level) -> Option<Found> {
        self.levels.push_back(level);
        if self.levels.len() > RECENT + LONGEST + AFTER + 2 * VOWEL {
            self.levels.pop_front();
            self.first += 1;
        }
        let end = self.first + self.levels.len();
        self.next = self.next.max(self.first + VOWEL / 2);
        while self.next < end {
            let from = self.next;
            let bar = self.bar(from);
            if !self.hissy(from, bar) {
                self.next += 1;
                continue;
            }
            // How far the hiss goes.
            let (mut to, mut gap, mut k) = (from + 1, 0, from + 1);
            while k < end && gap <= GAP {
                if self.hissy(k, bar) {
                    to = k + 1;
                    gap = 0;
                } else {
                    gap += 1;
                }
                k += 1;
            }
            if to - from > LONGEST + VOWEL {
                // A fan or a kettle: no need to see its end.
                self.next = to;
                continue;
            }
            if gap <= GAP {
                return None; // it goes on
            }
            if !(SHORTEST..=LONGEST).contains(&(to - from)) {
                self.next = k;
                continue;
            }
            if end < to + AFTER {
                return None; // the stop after it isn't all here yet
            }
            self.next = k;
            if let Some(found) = self.shape(from, to) {
                return Some(found);
            }
        }
        None
    }

    /// Whether the hiss `from..to` has a vowel before it and a stop after it.
    fn shape(&self, from: usize, to: usize) -> Option<Found> {
        let vowel = percentile(self.voice(from.saturating_sub(VOWEL), from), 0.90);
        let stop = self.voice(to, to + STOP);
        let deepest = stop.iter().copied().fold(f32::MAX, f32::min);
        let recent = percentile(self.voice(from.saturating_sub(RECENT), from), 0.95);
        if vowel - deepest < DIP_DB || vowel < recent + AS_LOUD_DB {
            return None;
        }
        let mut start = from.saturating_sub(NAME_BEFORE).max(self.first);
        while start + NAME_AT_LEAST < from && self.at(start).voice < vowel - NAME_UNDER_DB {
            start += 1;
        }
        let closed = stop.iter().position(|l| *l == deepest).unwrap_or(0);
        Some(Found { look: (from.saturating_sub(BEFORE), to + AFTER), name: (start, to + closed) })
    }
}

fn median(values: Vec<f32>) -> f32 {
    percentile(values, 0.5)
}

/// The value below which `p` (0..1) of `values` fall, between two of them if need be.
fn percentile(mut values: Vec<f32>, p: f32) -> f32 {
    if values.is_empty() {
        return f32::MIN;
    }
    values.sort_by(f32::total_cmp);
    let at = p * (values.len() - 1) as f32;
    let (lo, hi) = (at.floor() as usize, at.ceil() as usize);
    values[lo] + (values[hi] - values[lo]) * (at - lo as f32)
}

/// A look is a run of the model: one in this many seconds on average…
pub const EVERY_S: f32 = 2.0;
/// …and at most this many in a row, after a quiet while.
const IN_A_ROW: f32 = 5.0;

/// How many looks the wake word may still take. What it cannot pay for is dropped, not kept
/// for later: a name said ten seconds ago is no call any more.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    left: f32,
}

impl Default for Budget {
    fn default() -> Self {
        Self { left: IN_A_ROW }
    }
}

impl Budget {
    /// Time passes.
    pub fn earn(&mut self, secs: f32) {
        self.left = (self.left + secs / EVERY_S).min(IN_A_ROW);
    }

    /// Whether there is a look to spend, with `keep` more left over; it is then spent. A
    /// sentence start keeps one back: a look in running talk is the only way to a name said
    /// there, and the quicker way to one said after a pause, so it goes first when both ask.
    pub fn spend(&mut self, keep: f32) -> bool {
        let can = self.left >= 1.0 + keep;
        if can {
            self.left -= 1.0;
        }
        can
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TALK: Level = Level { voice: -25.0, hiss: -50.0 };
    const S: Level = Level { voice: -34.0, hiss: -33.0 };
    const QUIET: Level = Level { voice: -60.0, hiss: -75.0 };

    /// What is found in some levels, with the frame it was found at.
    fn finds(levels: &[(Level, usize)]) -> Vec<(usize, Found)> {
        let mut h = Hiss::new();
        let all = levels.iter().flat_map(|(l, n)| std::iter::repeat(*l).take(*n));
        all.enumerate().filter_map(|(i, l)| h.push(l).map(|f| (i + 1, f))).collect()
    }

    #[test]
    fn the_name_after_a_colleagues_words_is_looked_at_once_and_soon() {
        // Two seconds of talk without a pause, then "hey wi", "s", the stop of "p", and more talk.
        let found = finds(&[(TALK, 200), (S, 12), (QUIET, 6), (TALK, 100)]);
        assert_eq!(found.len(), 1, "{found:?}");
        let (at, f) = found[0];
        assert_eq!(at, 212 + AFTER, "150 ms after the hiss");
        assert_eq!(f.look, (200 - BEFORE, 212 + AFTER));
        assert_eq!(f.name, (200 - NAME_BEFORE, 212), "from its first sound to the stop");
    }

    #[test]
    fn the_name_after_quiet_starts_where_its_sound_does() {
        let found = finds(&[(QUIET, 300), (TALK, 30), (S, 10), (QUIET, 40)]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].1.name, (300, 340), "the quiet before it is not the name");
    }

    #[test]
    fn talk_that_goes_on_through_its_hisses_costs_nothing() {
        // "…the system is…": an s between two vowels, no stop.
        assert!(finds(&[(TALK, 200), (S, 12), (TALK, 100), (S, 8), (TALK, 100)]).is_empty());
        // No hiss at all, and a quiet room.
        assert!(finds(&[(TALK, 300), (QUIET, 50), (TALK, 300)]).is_empty());
        assert!(finds(&[(QUIET, 1_000)]).is_empty());
    }

    #[test]
    fn a_fan_and_a_click_are_no_hiss() {
        let fan = Level { voice: -45.0, hiss: -40.0 };
        assert!(finds(&[(QUIET, 100), (fan, 600), (QUIET, 100)]).is_empty(), "too long");
        assert!(finds(&[(TALK, 200), (S, 2), (QUIET, 30), (TALK, 100)]).is_empty(), "too short");
    }

    #[test]
    fn a_colleague_further_away_than_whoever_talks_costs_no_look() {
        let far = Level { voice: -37.0, hiss: -62.0 };
        let far_s = Level { voice: -46.0, hiss: -45.0 };
        // Somebody near said something loud a moment ago; the far one's "s" then ends in a stop.
        assert!(finds(&[(TALK, 150), (far, 150), (far_s, 12), (QUIET, 20), (far, 100)]).is_empty());
        // The same far voice alone in the room is the loudest there is: it is looked at.
        assert_eq!(finds(&[(QUIET, 100), (far, 300), (far_s, 12), (QUIET, 20), (far, 100)]).len(), 1);
    }

    #[test]
    fn levels_tell_a_voice_from_a_hiss_at_any_rate() {
        for rate in [16_000u32, 44_100, 48_000] {
            let tone = |hz: f32| -> Vec<f32> { (0..rate).map(|i| 0.1 * (2.0 * PI * hz * i as f32 / rate as f32).sin()).collect() };
            let last = |sound: &[f32]| {
                let (mut l, mut out) = (Levels::new(rate), Vec::new());
                l.push(sound, &mut |level| out.push(level));
                assert_eq!(out.len(), PER_S, "a level every 10 ms at {rate}");
                out[PER_S - 1]
            };
            let (vowel, s, hum) = (last(&tone(1_000.0)), last(&tone(6_000.0)), last(&tone(50.0)));
            assert!((vowel.voice + 23.0).abs() < 1.0 && vowel.hiss < vowel.voice - 40.0, "{rate}: {vowel:?}");
            assert!((s.hiss + 23.0).abs() < 1.5 && (s.voice + 23.0).abs() < 1.0, "{rate}: {s:?}");
            assert!(hum.voice < -35.0, "{rate}: rumble counts for little: {hum:?}");
        }
    }

    #[test]
    fn an_office_that_talks_all_day_costs_a_look_in_two_seconds_at_most() {
        let mut b = Budget::default();
        // Something worth a look every 100 ms for an hour.
        let looks = (0..36_000).filter(|_| {
            b.earn(0.1);
            b.spend(0.0)
        });
        assert!(looks.count() <= 1_800 + 5);
        // After a quiet while five come through at once, then it is one in two seconds again.
        let mut b = Budget::default();
        assert!((0..5).all(|_| b.spend(0.0)) && !b.spend(0.0));
        b.earn(1.9);
        assert!(!b.spend(0.0));
        b.earn(0.2);
        assert!(b.spend(0.0) && !b.spend(0.0));
        b.earn(3_600.0);
        assert!((0..5).all(|_| b.spend(0.0)) && !b.spend(0.0), "nothing is saved up over an idle night");
        // A sentence start leaves the last one to a look in running talk.
        b.earn(4.0);
        assert!(b.spend(1.0) && !b.spend(1.0) && b.spend(0.0));
    }
}
