//! What the microphone hears besides whisp, and whether that is the user talking over it.
//!
//! On the Mac's speakers the microphone hears whisp louder than the user. whisp knows exactly
//! what it is playing, so that sound is taken out first with WebRTC's echo canceller (AEC3, the
//! one browsers use for calls, here as the pure Rust `sonora`). What is left is the room.
//!
//! Plain arithmetic on samples, so it is tested without a microphone; `cutin.rs` feeds it.

use std::collections::VecDeque;

use sonora::config::{EchoCanceller, EchoCanceller3Config, HighPassFilter};
use sonora::{AudioProcessing, StreamConfig};

use super::overhear::{Look, Said};
use super::owner::Is;
use crate::audio::{self, WHISPER_RATE};
use crate::whose;

/// Frames a second: everything here goes in steps of 10 ms.
const FPS: usize = 100;
/// Quieter than this (RMS) is not someone talking to the Mac.
const LEAST: f32 = 0.005;
/// whisp is saying something, by the level of what it plays.
const AUDIBLE: f32 = 0.003;
/// Speech stands this many times above the room's quiet moments.
const ABOVE_ROOM: f32 = 2.5;
/// This many of the last `WINDOW` frames with sound is someone talking (about a sixth of a second).
const TALKING: usize = 14;
const WINDOW: usize = 30;
/// Fewer will do when there is a voice to compare it with: the canceller takes some of a short
/// word away with the echo.
const MAYBE_TALKING: usize = 10;
/// Until the canceller has heard whisp for this long it still lets some of it through, so only
/// a voice known to be the user's counts.
const LEARNING: usize = 5 * FPS;
/// The same for the first moments of each answer after that.
const SETTLING: usize = FPS;
/// The share of those frames with a pitch: a voice, not a keyboard or a door.
const VOICED: f32 = 0.3;
const VOICED_PEAK: f32 = 0.6;
/// Kept from before the talking was noticed, so its first sound is not lost.
const BEFORE: usize = 50;
/// Quiet for longer than this (frames) parts one voice's words from what came before them.
const GAP: usize = 15;
/// Cleaned sound kept, in frames.
const KEEP: usize = 8 * FPS;

/// The echo reaches the microphone this long after the sound it belongs to, by the time the
/// canceller gets both. The devices keep a different distance each time they open, and what was
/// learnt in one answer only fits the next at the same distance.
const LAG_MS: usize = 20;
/// The furthest apart they are looked for.
const FURTHEST_MS: usize = 400;
/// How much of whisp's voice it takes to find the distance.
const ALIGNING: usize = 40;
/// How alike the two must be there for it to be whisp in the microphone.
const ALIKE: f32 = 0.15;
/// The likeliest distances compared closely.
const PLACES: usize = 12;

/// How much of a voice is heard before each look at whose it is (seconds), and how much like the
/// owner's it must be then for whisp to fall silent, when it isn't as loud as theirs was. A voice
/// that is hushes it at the first look: half a second of a real voice often isn't much like
/// itself yet, so from `SURE_S` on a look counts. Never more than four looks a second.
const LOOKS: [(f32, f32); 6] = [(0.3, 0.45), (0.5, 0.3), (0.75, 0.35), (1.0, 0.4), (1.5, 0.4), (2.0, 0.4)];
const SURE_S: f32 = 1.0;
/// This much like the owner's, one look is enough to listen to it. Otherwise two must agree, or
/// all of it was heard: whisp is silent by then, so nothing they say is lost.
const PLAIN: f32 = 0.8;
/// A voice that goes on longer is looked at this often, by its last moments: the owner may start
/// talking while somebody else still does.
const AGAIN_S: f32 = 1.0;
const LAST_S: f32 = 1.5;
/// Somebody nearer starts over somebody else: this much louder for `JUST` frames than the second
/// before.
const RISE: f32 = 2.0;
const JUST: usize = 15;
/// A word like "stop" or "wait" counts once it is over.
const A_WORD_S: f32 = 0.2;
/// On speakers the canceller takes most of it away with the echo. So little counts only when it
/// is as loud as the owner was.
const A_SCRAP_S: f32 = 0.1;
const OVER_S: f32 = 0.45;
/// The longest whisp stays silent to find out.
const LONGEST_S: f32 = 2.0;
/// After stopping for nothing, it talks on over the next voices for this many frames: only the
/// owner's voice, or words meant for it, stop it again.
const WARY: usize = 8 * FPS;
/// Then, words are read at most this often (frames): each time costs the big model a pass.
const REST: usize = 3 * FPS;

/// What the microphone hears besides whisp.
pub struct Ears {
    apm: AudioProcessing,
    pub mic_rate: usize,
    pub played_rate: usize,
    /// The cleaned sound at the microphone's rate (the last `KEEP` frames), and each frame's level.
    clean: VecDeque<f32>,
    levels: VecDeque<f32>,
    /// Frames in which whisp could be heard so far.
    learnt: usize,
    /// How loud the microphone was in the last of them, before any cleaning.
    under: VecDeque<f32>,
    /// What whisp played before the next frame, for as far back as an echo is looked for.
    played: VecDeque<f32>,
    /// How many samples the played sound is held back to be `LAG_MS` ahead of its echo.
    shift: usize,
    /// Until the distance is known: frames waiting for the canceller, microphone and played.
    waiting: Option<(Vec<f32>, Vec<f32>)>,
    /// Frames in which whisp could be heard since then.
    settled: usize,
}

impl Ears {
    pub fn new(mic_rate: u32, played_rate: u32) -> Self {
        let config = sonora::Config {
            echo_canceller: Some(EchoCanceller::default()),
            high_pass_filter: Some(HighPassFilter::default()),
            ..Default::default()
        };
        // Tuned for calls, it would rather lose a word of the user's than let echo through. Here
        // a missed word matters more: a little echo only makes whisp check whose voice it is.
        let mut tuning = EchoCanceller3Config::default();
        for mask in [&mut tuning.suppressor.normal_tuning.mask_lf, &mut tuning.suppressor.normal_tuning.mask_hf] {
            mask.enr_transparent *= 2.0;
            mask.enr_suppress *= 2.0;
        }
        tuning.ep_strength.echo_can_saturate = false;
        let apm = AudioProcessing::builder()
            .config(config)
            .echo_canceller3_config(tuning)
            .capture_config(StreamConfig::new(mic_rate, 1))
            .render_config(StreamConfig::new(played_rate, 1))
            .build();
        Self {
            apm,
            mic_rate: mic_rate as usize,
            played_rate: played_rate as usize,
            clean: VecDeque::new(),
            levels: VecDeque::new(),
            learnt: 0,
            under: VecDeque::new(),
            played: VecDeque::new(),
            shift: 0,
            waiting: Some(Default::default()),
            settled: 0,
        }
    }

    /// Samples in 10 ms of microphone sound, and of played sound.
    pub fn frame(&self) -> (usize, usize) {
        (self.mic_rate / FPS, self.played_rate / FPS)
    }

    /// Takes 10 ms from the microphone and the 10 ms whisp played meanwhile.
    pub fn hear(&mut self, mic: &[f32], played: &[f32]) {
        let Some((mics, plays)) = &mut self.waiting else { return self.take(mic, played) };
        // Silence before it starts tells nothing, and has no echo to wait for.
        if plays.is_empty() && audio::rms(played) <= AUDIBLE {
            return self.take(mic, played);
        }
        mics.extend(mic);
        plays.extend(played);
        if plays.len() < ALIGNING * played.len() {
            return;
        }
        let Some((mics, plays)) = self.waiting.take() else { return };
        if let Some(lag) = lag(&mics, self.mic_rate, &plays, self.played_rate) {
            log::info!("agent: hears itself {} ms behind", lag * 1_000 / self.played_rate.max(1));
            self.shift = lag.saturating_sub(LAG_MS * self.played_rate / 1_000);
        }
        for (m, p) in mics.chunks(mic.len()).zip(plays.chunks(played.len())) {
            self.take(m, p);
        }
    }

    fn take(&mut self, mic: &[f32], played: &[f32]) {
        self.played.extend(played);
        let keep = self.played_rate * FURTHEST_MS / 1_000 + played.len();
        self.played.drain(..self.played.len().saturating_sub(keep));
        let end = self.played.len().saturating_sub(self.shift);
        let mut held: Vec<f32> = self.played.range(end.saturating_sub(played.len())..end).copied().collect();
        // Nothing was played that long ago.
        held.splice(0..0, std::iter::repeat_n(0.0, played.len() - held.len()));
        let played = &held[..];
        let mut render = vec![0.0; played.len()];
        let mut out = vec![0.0; mic.len()];
        let done = self.apm.process_render_f32(&[played], &mut [&mut render]).and_then(|()| self.apm.process_capture_f32(&[mic], &mut [&mut out]));
        if let Err(e) = done {
            log::debug!("echo canceller: {e}");
            out.fill(0.0);
        }
        if audio::rms(played) > AUDIBLE {
            self.learnt += 1;
            self.settled += 1;
            self.under.push_back(audio::rms(mic));
            if self.under.len() > 3 * FPS {
                self.under.pop_front();
            }
        }
        if self.alone() {
            out.copy_from_slice(mic);
        }
        self.levels.push_back(audio::rms(&out));
        self.clean.extend(out);
        if self.levels.len() > KEEP {
            self.levels.pop_front();
            self.clean.drain(..self.mic_rate / FPS);
        }
    }

    /// Whether whisp can't be heard in the microphone at all (headphones): then there is nothing
    /// to take out, and the canceller would only take away from the user's voice.
    fn alone(&self) -> bool {
        let mut l: Vec<f32> = self.under.iter().copied().collect();
        l.sort_by(f32::total_cmp);
        l.len() >= FPS / 2 && l[l.len() * 7 / 10] < LEAST
    }

    /// The canceller still lets some of whisp's own voice through.
    fn learning(&self) -> bool {
        self.learnt < LEARNING || self.settled < SETTLING
    }

    /// Forgets what was heard but not what was learnt about the echo.
    pub fn fresh(&mut self) {
        self.clean.clear();
        self.levels.clear();
        self.played.clear();
        self.realign();
    }

    /// The microphone and what is played may have moved apart: finds their distance again.
    pub fn realign(&mut self) {
        self.waiting.get_or_insert_default();
        self.settled = 0;
    }

    /// The last `frames` frames of cleaned sound (16 kHz).
    pub fn last(&self, frames: usize) -> Vec<f32> {
        let n = frames.min(self.levels.len()) * (self.mic_rate / FPS);
        let sound: Vec<f32> = self.clean.range(self.clean.len() - n..).copied().collect();
        audio::resample(&sound, self.mic_rate as u32, WHISPER_RATE)
    }

    /// The level that counts as speech in this room.
    fn bar(&self) -> f32 {
        let mut l: Vec<f32> = self.levels.iter().rev().take(3 * FPS).copied().collect();
        if l.is_empty() {
            return LEAST;
        }
        l.sort_by(f32::total_cmp);
        (l[l.len() / 10] * ABOVE_ROOM).clamp(LEAST, 0.03)
    }

    /// Whether someone is talking now, over whisp, by `enough` frames of it: how many frames ago
    /// they started.
    fn talking(&self, enough: usize) -> Option<usize> {
        let bar = self.bar();
        let recent: Vec<bool> = self.levels.iter().rev().take(WINDOW).map(|l| *l > bar).collect();
        if recent.iter().filter(|s| **s).count() < enough {
            return None;
        }
        let voicing = whose::voicing(&crate::focus::high_passed(&self.last(WINDOW)));
        let voiced = voicing.iter().filter(|v| **v > VOICED_PEAK).count();
        if (voiced as f32) < VOICED * voicing.len() as f32 {
            return None;
        }
        // Back to where it started: the last real gap before now.
        let (mut began, mut gap) = (1, 0);
        for (i, l) in self.levels.iter().rev().take(WINDOW + BEFORE).enumerate() {
            if *l > bar {
                (began, gap) = (i + 1, 0);
            } else {
                gap += 1;
                if gap > GAP {
                    break;
                }
            }
        }
        Some(began)
    }

    /// Whether it just got a good deal louder than it was over the last second.
    fn rises(&self) -> bool {
        let loud = |from: usize, n: usize| (self.levels.iter().rev().skip(from).take(n).map(|l| l * l).sum::<f32>() / n as f32).sqrt();
        self.levels.len() >= FPS + JUST && loud(0, JUST) > RISE * loud(JUST, FPS)
    }

    /// Seconds of speech in the last `frames`, and seconds of quiet at their end.
    fn speech(&self, frames: usize) -> (f32, f32) {
        let bar = self.bar();
        let recent = self.levels.iter().rev().take(frames);
        let quiet = recent.clone().take_while(|l| **l <= bar).count();
        (recent.filter(|l| **l > bar).count() as f32 / FPS as f32, quiet as f32 / FPS as f32)
    }
}

impl Ears {
    /// What was said since `began` frames ago, with the moment before it so its first sound is
    /// whole.
    fn said(&self, began: usize, voice: Is) -> Said {
        Said { sound: self.last(began + BEFORE), voice, over: self.speech(began).1 >= OVER_S }
    }

    /// The voice that began that long ago, by itself: its first two seconds, or its last moments
    /// when it goes on for longer, without the quiet after it (which says nothing about whose it
    /// is).
    fn voice(&self, began: usize, quiet_s: f32) -> Vec<f32> {
        let sound = self.last(began);
        let sound = &sound[..sound.len().saturating_sub((quiet_s * WHISPER_RATE as f32) as usize)];
        let whole = (LOOKS[LOOKS.len() - 1].0 + 0.25) * WHISPER_RATE as f32;
        if sound.len() as f32 <= whole { sound.to_vec() } else { sound[sound.len() - (LAST_S * WHISPER_RATE as f32) as usize..].to_vec() }
    }
}

/// How many samples of `played` the microphone is behind it: where the two are most alike. None
/// when whisp can't be made out in the microphone.
fn lag(mic: &[f32], mic_rate: usize, played: &[f32], rate: usize) -> Option<usize> {
    let mic = audio::resample(mic, mic_rate as u32, rate as u32);
    let alike = |mic: &[f32], played: &[f32], lag: usize| -> f32 {
        let (dot, m, p) = mic[lag..].iter().zip(played).fold((0.0f32, 1e-9f32, 1e-9f32), |(d, a, b), (m, p)| (d + m * p, a + m * m, b + p * p));
        dot.abs() / (m * p).sqrt()
    };
    // Roughly first, at 8 kHz, then the best few places to the sample. In both, what the voice
    // makes predictable is taken out: it is much like itself a pitch period on.
    let step = (rate / 8_000).max(1);
    let coarse = |x: &[f32]| -> Vec<f32> { x.chunks_exact(step).map(|c| c.iter().sum::<f32>() / step as f32).collect() };
    let (rough_mic, rough_played) = surprises(&coarse(&mic), &coarse(played));
    let furthest = (rate * FURTHEST_MS / 1_000 / step).min(rough_mic.len() * 3 / 4);
    let rough: Vec<f32> = (0..furthest).map(|l| alike(&rough_mic, &rough_played, l)).collect();
    let mut peaks: Vec<usize> = (0..furthest).filter(|&l| rough[l] >= ALIKE && rough[l.saturating_sub(1)..(l + 2).min(furthest)].iter().all(|v| *v <= rough[l])).collect();
    peaks.sort_by(|a, b| rough[*b].total_cmp(&rough[*a]));
    peaks.truncate(PLACES);
    let (mic, played) = surprises(&mic, played);
    peaks
        .into_iter()
        .flat_map(|l| (l * step).saturating_sub(2 * step)..=(l * step + 2 * step).min(mic.len() - 1))
        .map(|l| (l, alike(&mic, &played, l)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(l, _)| l)
}

/// What is left of both sounds without what `played`'s last few samples foretell of the next
/// (linear prediction).
fn surprises(mic: &[f32], played: &[f32]) -> (Vec<f32>, Vec<f32>) {
    const ORDER: usize = 20;
    let r: Vec<f64> = (0..=ORDER).map(|k| played.iter().zip(&played[k.min(played.len())..]).map(|(a, b)| f64::from(a * b)).sum()).collect();
    let (mut a, mut left) = (vec![1.0f64], r[0] * 1.0001 + 1e-9);
    for k in 1..=ORDER {
        let mirror = -a.iter().enumerate().map(|(i, c)| c * r[k - i]).sum::<f64>() / left;
        a.push(0.0);
        a = (0..=k).map(|i| a[i] + mirror * a[k - i]).collect();
        left *= 1.0 - mirror * mirror;
    }
    let rest = |x: &[f32]| (0..x.len()).map(|i| a.iter().enumerate().take(i + 1).map(|(k, c)| *c as f32 * x[i - k]).sum()).collect();
    (rest(mic), rest(played))
}

/// What to do about what was just heard.
#[derive(Debug, PartialEq)]
pub enum Act {
    /// Carry on as before.
    Nothing,
    /// Someone started talking, and it may be the owner: fall silent while finding out.
    Hold,
    /// It is the owner, or the words are for whisp: keep quiet and listen.
    Listen(Said),
    /// The voice doesn't tell whose it is, so the words must. `Guard::answer` takes what came of
    /// it; until then things go on as they are.
    Read(Said),
    /// It was nothing, or someone else: go on talking.
    GoOn,
}

/// Compares some sound (16 kHz) with the owner's voice. None when it can't.
pub type Whose<'a> = &'a mut dyn FnMut(&[f32]) -> Option<Look>;

/// Decides, as sound comes in, when whisp falls silent and when it goes on.
///
/// Sound alone may hush it for `LONGEST_S` at most. Only the owner's voice, or words meant for
/// whisp, get more than that.
#[derive(Default)]
pub struct Guard {
    voice: Option<Voice>,
    /// Frames for which an unknown voice no longer hushes it.
    wary: usize,
    /// Frames since words were last read.
    rested: usize,
    /// What came of reading them.
    answer: Option<bool>,
}

/// A voice heard over whisp's.
struct Voice {
    /// Frames since it began.
    began: usize,
    /// Frames whisp has been silent for it.
    held: Option<usize>,
    looks: usize,
    is: Is,
    /// How many looks said it is the owner, once enough was heard to say.
    agreed: usize,
    /// All of it was looked at, now that it is over.
    whole: bool,
    /// Somebody else's: left alone until it ends.
    left: bool,
    /// It began while whisp's own voice still came through, so it may be that.
    own: bool,
    read: bool,
}

impl Guard {
    /// The words given out with `Act::Read` are for whisp, or not.
    pub fn answer(&mut self, for_whisp: bool) {
        self.answer = Some(for_whisp);
    }

    /// The next answer: nobody is being listened to, but what made it wary still counts.
    pub fn fresh(&mut self) {
        (self.voice, self.answer) = (None, None);
    }

    /// After `ears` took in `frames` more frames. `who` is None when nobody knows the owner's
    /// voice (or the voice model is missing).
    pub fn step(&mut self, ears: &Ears, frames: usize, who: Option<Whose>) -> Act {
        self.wary = self.wary.saturating_sub(frames);
        self.rested = self.rested.saturating_add(frames);
        let answer = self.answer.take();
        if answer == Some(true) {
            let (began, is) = self.voice.take().map_or((KEEP, Is::Unsure), |v| (v.began + frames, v.is));
            return Act::Listen(ears.said(began, is));
        }
        // whisp's own voice still comes through a little: that is no reason to stop.
        let own = ears.learning() && !ears.alone();
        // Somebody nearer starts talking over the one who is not the owner, or it was whisp
        // itself so far: that is a new voice.
        if self.voice.as_ref().is_some_and(|v| (v.own && !own) || (v.left && ears.rises())) {
            self.voice = None;
        }
        let Some(v) = &mut self.voice else {
            let Some(began) = ears.talking(if who.is_some() { MAYBE_TALKING } else { TALKING }) else { return Act::Nothing };
            // With a voice to compare with, the first look comes in a moment and says more.
            let hush = who.is_none() && !own && self.wary == 0;
            self.voice = Some(Voice { began, held: hush.then_some(0), looks: 0, is: Is::Unsure, agreed: 0, whole: false, left: false, own, read: false });
            return if hush { Act::Hold } else { Act::Nothing };
        };
        v.began += frames;
        if let Some(held) = &mut v.held {
            *held += frames;
        }
        let act = v.step(ears, who, answer, self.wary > 0, self.rested >= REST);
        match act {
            Act::Read(_) => self.rested = 0,
            Act::GoOn => self.wary = WARY,
            _ => {}
        }
        if matches!(act, Act::Listen(_)) || self.voice.as_ref().is_some_and(|v| v.over(ears) && v.held.is_none()) {
            self.voice = None;
        }
        act
    }
}

impl Voice {
    fn over(&self, ears: &Ears) -> bool {
        ears.speech(self.began).1 >= OVER_S
    }

    fn step(&mut self, ears: &Ears, who: Option<Whose>, answer: Option<bool>, wary: bool, rested: bool) -> Act {
        let (speech_s, quiet_s) = ears.speech(self.began);
        let over = quiet_s >= OVER_S;
        let heard_s = self.began as f32 / FPS as f32 - quiet_s;
        let own = self.own;
        if over && speech_s < if who.is_some() { A_SCRAP_S } else { A_WORD_S } {
            return self.leave();
        }
        // Whose is it?
        let (due, enough) = LOOKS.get(self.looks).copied().unwrap_or_else(|| (LOOKS[LOOKS.len() - 1].0 + AGAIN_S * (self.looks + 1 - LOOKS.len()) as f32, 1.0));
        if (heard_s >= due && !over) || (over && !self.whole) {
            self.looks += 1;
            self.whole = over;
            let sound = ears.voice(self.began, quiet_s);
            if let Some(look) = who.and_then(|who| who(&sound)) {
                // A short word from close by may be the owner's all the same: the words will say.
                self.is = if look.is == Is::Another && look.near && heard_s < SURE_S { Is::Unsure } else { look.is };
                let settled = heard_s >= SURE_S || over;
                if settled && look.is == Is::Them {
                    self.agreed += 1;
                    if over || look.like >= PLAIN || self.agreed > 1 {
                        return Act::Listen(ears.said(self.began, look.is));
                    }
                }
                self.left = settled && (self.is == Is::Another || (over && speech_s < A_WORD_S && !look.near));
                if self.left {
                    return self.leave();
                }
                // It may be the owner. While finding out nobody needs to talk over it.
                let may_be = look.is == Is::Them || ((look.near || look.like >= enough) && !own);
                if may_be && !wary && !over && self.held.is_none() {
                    self.held = Some(0);
                    return Act::Hold;
                }
            }
        }
        if answer == Some(false) {
            return self.leave();
        }
        // The voice doesn't say, so the words must.
        let may_read = !self.read && !self.left && !own && (self.held.is_some() || rested);
        if may_read && (over || heard_s >= SURE_S) {
            self.read = true;
            return Act::Read(ears.said(self.began, self.is));
        }
        if self.held.is_some_and(|held| held as f32 >= LONGEST_S * FPS as f32) {
            return self.leave();
        }
        Act::Nothing
    }

    /// whisp goes on talking, if it was silent for this voice.
    fn leave(&mut self) -> Act {
        if self.held.take().is_some() { Act::GoOn } else { Act::Nothing }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RATE: usize = WHISPER_RATE as usize;
    /// Whisper takes this long to read a few words on a small Mac.
    const READING_S: f32 = 0.6;

    /// Something like speech: syllables of a buzz whose pitch and colour change from one to the
    /// next, so that two voices don't look like echoes of each other.
    pub(crate) fn speech(secs: f32, amp: f32, pitch: f32, mut seed: u32) -> Vec<f32> {
        let mut dice = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let (mut out, mut phase) = (Vec::new(), 0.0f32);
        while out.len() < (secs * RATE as f32) as usize {
            let n = (RATE as f32 * (0.12 + 0.12 * dice())) as usize;
            let (from, to) = (pitch * (0.85 + 0.3 * dice()), pitch * (0.85 + 0.3 * dice()));
            let colour: Vec<f32> = (1..=18).map(|h| dice() / (h as f32).sqrt()).collect();
            let (loud, breath) = (0.6 + 0.8 * dice(), 0.6 * dice());
            for i in 0..n {
                let t = i as f32 / n as f32;
                phase += (from + (to - from) * t) / RATE as f32;
                let buzz: f32 = colour.iter().enumerate().map(|(h, c)| c * (std::f32::consts::TAU * phase * (h + 1) as f32).sin()).sum::<f32>() + breath * 3.0 * (dice() * 2.0 - 1.0);
                out.push(loud * (std::f32::consts::PI * t).sin().sqrt() * buzz);
            }
            // Words end, and people breathe.
            if dice() < 0.4 {
                out.extend(std::iter::repeat_n(0.0, (RATE as f32 * (0.05 + 0.25 * dice())) as usize));
            }
        }
        out.truncate((secs * RATE as f32) as usize);
        let level = audio::rms(&out);
        out.iter().map(|x| x * amp / level).collect()
    }

    fn whisp() -> Vec<f32> {
        speech(11.0, 0.1, 210.0, 3)
    }

    /// What came of a conversation in the simulated room, in seconds.
    #[derive(Debug, Default)]
    pub(crate) struct Outcome {
        /// When whisp fell silent, and how long for when it went on.
        pub pauses: Vec<(f32, Option<f32>)>,
        /// When it was settled that the user is talking, and what they had said.
        pub listened: Option<(f32, Said)>,
        /// How often the voice model was asked, and the words were read.
        pub looks: usize,
        pub read: usize,
    }

    /// whisp says `far` on a laptop's speakers (`echo` times as loud in the microphone, through
    /// a room that rings and a small speaker that distorts) while `near` is heard from `at`
    /// seconds on. It stops and goes on as it really would.
    fn converse(far: &[f32], echo: f32, near: &[f32], at: f32, tell: Tell) -> Outcome {
        answer(&mut Ears::new(RATE as u32, RATE as u32), &mut Guard::default(), 60, far, echo, near, at, tell)
    }

    fn answer(ears: &mut Ears, guard: &mut Guard, delay: usize, far: &[f32], echo: f32, near: &[f32], at: f32, tell: Tell) -> Outcome {
        let mut look = |_: &[f32]| tell.look();
        let who: Option<Whose> = if matches!(tell, Tell::Voice(..)) { Some(&mut look) } else { None };
        in_a_room(ears, guard, delay, far, echo, near, at, who, &mut |_| tell.for_whisp())
    }

    /// What there is to tell people apart by: the owner's voice, if it is known, and the words.
    #[derive(Clone, Copy)]
    enum Tell {
        /// Nobody's voice is known; `true`: the words are for whisp.
        Words(bool),
        /// Every look at the voice says this; and the words.
        Voice(Is, bool),
    }

    impl Tell {
        fn look(self) -> Option<Look> {
            match self {
                Tell::Words(_) => None,
                Tell::Voice(Is::Them, _) => Some(Look { is: Is::Them, like: 0.9, near: false }),
                Tell::Voice(Is::Unsure, _) => Some(Look { is: Is::Unsure, like: 0.5, near: false }),
                Tell::Voice(Is::Another, _) => Some(Look { is: Is::Another, like: 0.1, near: false }),
            }
        }
        fn for_whisp(self) -> bool {
            matches!(self, Tell::Words(true) | Tell::Voice(_, true))
        }
    }

    /// The same with ears that may have heard an answer before, and the echo `delay` ms behind.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn in_a_room(ears: &mut Ears, guard: &mut Guard, delay: usize, far: &[f32], echo: f32, near: &[f32], at: f32, mut who: Option<Whose>, for_whisp: &mut dyn FnMut(&Said) -> bool) -> Outcome {
        let delay = RATE * delay / 1_000;
        const RING: usize = 3_200;
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
        };
        let mut paths: Vec<(usize, f32)> = vec![(0, 1.0), (23, 0.5), (61, -0.4)];
        paths.extend((0..150).map(|i| {
            let j = 80 + i * (RING - 80) / 150;
            (j, noise() * (-(j as f32) / 640.0).exp())
        }));
        guard.fresh();
        let mut read_by: Option<(f32, bool)> = None;
        let mut out = Outcome::default();
        let mut sent: Vec<f32> = Vec::new();
        let (mut far, mut silent) = (far.iter().copied(), false);
        let onset = (at * RATE as f32) as usize;
        for frame in 0.. {
            let mut played = vec![0.0; RATE / FPS];
            if !silent {
                for p in &mut played {
                    let Some(x) = far.next() else { return out };
                    *p = x;
                }
            }
            let start = sent.len();
            sent.extend(played.iter().map(|x| (x * 1.5).tanh() / 1.5 + 0.05 * x * x));
            let mic: Vec<f32> = (start..sent.len())
                .map(|i| {
                    let back: f32 = paths.iter().filter_map(|(d, g)| Some(sent.get(i.checked_sub(d + delay)?)? * g)).sum();
                    back * echo + i.checked_sub(onset).and_then(|i| near.get(i)).unwrap_or(&0.0) + noise() * 0.0006
                })
                .collect();
            ears.hear(&mic, &played);
            if frame % 3 != 2 {
                continue;
            }
            let now = frame as f32 / FPS as f32;
            if let Some((_, yes)) = read_by.take_if(|(by, _)| now >= *by) {
                guard.answer(yes);
            }
            let looks = &mut out.looks;
            let mut look = who.as_mut().map(|who| {
                move |sound: &[f32]| {
                    *looks += 1;
                    who(sound)
                }
            });
            match guard.step(ears, 3, look.as_mut().map(|l| l as Whose)) {
                Act::Nothing => {}
                Act::Read(said) => {
                    out.read += 1;
                    read_by = Some((now + READING_S, for_whisp(&said)));
                }
                Act::Hold => {
                    silent = true;
                    out.pauses.push((now, None));
                }
                Act::GoOn => {
                    silent = false;
                    if let Some(p) = out.pauses.last_mut() {
                        p.1 = Some(now - p.0);
                    }
                }
                Act::Listen(said) => {
                    out.listened = Some((now, said));
                    return out;
                }
            }
        }
        out
    }

    /// Someone talks over it, as loud from the speakers as the user is.
    fn talked_over(secs: f32, tell: Tell) -> Outcome {
        converse(&whisp(), 0.2, &speech(secs, 0.05, 120.0, 5), 6.0, tell)
    }

    #[test]
    fn the_owner_stops_it_at_once() {
        for tell in [Tell::Voice(Is::Them, true), Tell::Words(true)] {
            let heard = talked_over(4.0, tell);
            let (at, said) = heard.listened.expect("it listens");
            let silent = heard.pauses.last().map_or(at, |p| p.0);
            assert!((6.0..6.7).contains(&silent), "stopped at {silent}");
            assert!(at < 8.1, "settled at {at}");
            assert!(said.sound.len() as f32 / RATE as f32 >= at - 6.0, "their first word is kept");
        }
    }

    #[test]
    fn a_known_voice_needs_no_reading() {
        let heard = talked_over(4.0, Tell::Voice(Is::Them, true));
        assert!(heard.listened.as_ref().is_some_and(|(at, said)| *at < 7.5 && said.voice == Is::Them), "{:?} {:?}", heard.pauses, heard.listened.map(|l| l.0));
        assert_eq!(heard.read, 0);
    }

    #[test]
    fn its_own_voice_does_not_stop_it() {
        let heard = converse(&whisp(), 0.2, &[], 0.0, Tell::Words(true));
        assert!(heard.pauses.is_empty() && heard.listened.is_none(), "{:?}", heard.pauses);
    }

    #[test]
    fn the_next_answer_does_not_stop_it_either() {
        // The devices open afresh for each answer, a different distance apart.
        let (mut ears, mut guard) = (Ears::new(RATE as u32, RATE as u32), Guard::default());
        for (delay, pitch, seed) in [(60, 210.0, 3), (150, 190.0, 11), (40, 220.0, 17), (230, 200.0, 23)] {
            let heard = answer(&mut ears, &mut guard, delay, &speech(8.0, 0.1, pitch, seed), 0.2, &[], 0.0, Tell::Words(true));
            assert!(heard.pauses.is_empty(), "{delay} ms: {:?}", heard.pauses);
            ears.fresh();
        }
    }

    #[test]
    fn the_distance_is_found_across_rates() {
        let played = speech(0.4, 0.1, 210.0, 3);
        let mut mic = vec![0.0; RATE * 90 / 1_000];
        mic.extend(played.iter().map(|x| x * 0.2));
        mic.truncate(played.len());
        let at_48k = audio::resample(&mic, RATE as u32, 48_000);
        let found = lag(&at_48k, 48_000, &played, RATE).expect("found");
        assert!(found.abs_diff(RATE * 90 / 1_000) <= 16, "{found}");
        let other = speech(0.4, 0.05, 120.0, 5);
        assert_eq!(lag(&other, RATE, &played, RATE), None, "whisp isn't in there");
    }

    #[test]
    fn a_colleague_never_gets_in() {
        // Another voice for sure: it doesn't even fall silent, however long they talk.
        let heard = talked_over(4.0, Tell::Voice(Is::Another, true));
        assert!(heard.listened.is_none() && heard.pauses.is_empty(), "{:?}", heard.pauses);
        assert_eq!(heard.read, 0, "and their words are never read");
    }

    #[test]
    fn a_first_likeness_only_hushes_it() {
        // Half a second of a colleague can sound like the owner. A second of them doesn't.
        let mut who = |sound: &[f32]| Some(if sound.len() < RATE { Look { is: Is::Them, like: 0.7, near: true } } else { Look { is: Is::Another, like: 0.1, near: true } });
        let (mut ears, mut guard) = (Ears::new(RATE as u32, RATE as u32), Guard::default());
        let heard = in_a_room(&mut ears, &mut guard, 60, &whisp(), 0.2, &speech(4.0, 0.05, 160.0, 9), 6.0, Some(&mut who), &mut |_| true);
        assert!(heard.listened.is_none() && heard.read == 0);
        assert!(heard.pauses.len() == 1 && heard.pauses[0].1.is_some_and(|s| s < 1.0), "{:?}", heard.pauses);
    }

    #[test]
    fn when_nobody_can_tell_the_words_decide() {
        for tell in [Tell::Words(false), Tell::Voice(Is::Unsure, false)] {
            let heard = talked_over(4.0, tell);
            assert!(heard.listened.is_none());
            assert_eq!(heard.pauses.len(), 1, "stops once, not again and again: {:?}", heard.pauses);
            assert!(heard.pauses[0].1.is_some_and(|s| s < 2.1), "goes on: {:?}", heard.pauses);
        }
    }

    #[test]
    fn it_goes_on_after_a_knock() {
        let knock: Vec<f32> = (0..800).map(|i| if i % 7 < 3 { 0.3 } else { -0.3 }).collect();
        let heard = converse(&whisp(), 0.2, &knock, 6.0, Tell::Words(true));
        assert!(heard.listened.is_none() && heard.read == 0);
    }

    #[test]
    fn one_word_is_enough() {
        // Headphones: none of whisp's voice in the microphone. "Stop."
        for (tell, by) in [(Tell::Voice(Is::Them, true), 5.1), (Tell::Voice(Is::Unsure, true), 5.8), (Tell::Words(true), 5.8)] {
            let heard = converse(&whisp(), 0.0, &speech(0.45, 0.05, 120.0, 5), 4.0, tell);
            assert!(heard.listened.as_ref().is_some_and(|(at, _)| *at < by), "{:?} {:?}", heard.pauses, heard.listened.map(|l| l.0));
        }
    }

    #[test]
    fn after_a_false_alarm_words_still_get_in() {
        // Someone's talk hushes it for nothing; a moment later the user, whom nobody can tell
        // from the voice, says "stop".
        let mut near = speech(1.2, 0.05, 160.0, 9);
        near.extend(vec![0.0; 3 * RATE]);
        let (mut ears, mut guard) = (Ears::new(RATE as u32, RATE as u32), Guard::default());
        let first = answer(&mut ears, &mut guard, 60, &whisp(), 0.0, &near, 2.0, Tell::Voice(Is::Unsure, false));
        assert_eq!(first.pauses.len(), 1);
        ears.fresh();
        let mut stop = vec![0.0; RATE];
        stop.extend(speech(0.45, 0.05, 120.0, 5));
        guard.wary = WARY;
        let then = answer(&mut ears, &mut guard, 60, &whisp(), 0.0, &stop, 0.0, Tell::Voice(Is::Unsure, true));
        assert!(then.pauses.is_empty(), "talks on meanwhile: {:?}", then.pauses);
        assert!(then.listened.is_some_and(|(at, _)| at < 2.9));
    }

    #[test]
    fn the_voice_model_is_asked_four_times_a_second_at_most() {
        let heard = talked_over(5.0, Tell::Voice(Is::Another, false));
        assert!(heard.looks <= 20, "{} looks in 5 s", heard.looks);
    }
}
