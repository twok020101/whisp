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

use crate::audio::{self, WHISPER_RATE};
use crate::whose::{self, Who};

/// Frames a second: everything here goes in steps of 10 ms.
const FPS: usize = 100;
/// Quieter than this (RMS) is not someone talking to the Mac.
const LEAST: f32 = 0.005;
/// Speech stands this many times above the room's quiet moments.
const ABOVE_ROOM: f32 = 2.5;
/// This many of the last `WINDOW` frames with sound is someone talking (about a sixth of a second).
const TALKING: usize = 14;
const WINDOW: usize = 30;
/// Until the canceller has heard whisp for this long it still lets some of it through, so only
/// a voice known to be the user's counts.
const LEARNING: usize = 5 * FPS;
/// The share of those frames with a pitch: a voice, not a keyboard or a door.
const VOICED: f32 = 0.3;
const VOICED_PEAK: f32 = 0.6;
/// Kept from before the talking was noticed, so its first sound is not lost.
const BEFORE: usize = 50;
/// Cleaned sound kept, in frames.
const KEEP: usize = 8 * FPS;

/// Once silent, this much speech is enough to tell whose it is.
const ENOUGH_S: f32 = 0.6;
/// A word like "stop" or "wait" is shorter; it counts once it is over.
const A_WORD_S: f32 = 0.2;
const OVER_S: f32 = 0.45;
/// Someone else, as far as can be told: after this long it is settled.
const SURE_S: f32 = 1.0;
/// The longest whisp stays silent to find out.
const LONGEST_S: f32 = 2.0;
/// After stopping for nothing, it must be the user's voice for this many frames before it stops
/// again.
const WARY: usize = 8 * FPS;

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
        }
    }

    /// Samples in 10 ms of microphone sound, and of played sound.
    pub fn frame(&self) -> (usize, usize) {
        (self.mic_rate / FPS, self.played_rate / FPS)
    }

    /// Takes 10 ms from the microphone and the 10 ms whisp played meanwhile.
    pub fn hear(&mut self, mic: &[f32], played: &[f32]) {
        let mut render = vec![0.0; played.len()];
        let mut out = vec![0.0; mic.len()];
        let done = self.apm.process_render_f32(&[played], &mut [&mut render]).and_then(|()| self.apm.process_capture_f32(&[mic], &mut [&mut out]));
        if let Err(e) = done {
            log::debug!("echo canceller: {e}");
            out.fill(0.0);
        }
        if audio::rms(played) > 0.003 {
            self.learnt += 1;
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

    /// Forgets what was heard but not what was learnt about the echo.
    pub fn fresh(&mut self) {
        self.clean.clear();
        self.levels.clear();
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

    /// Whether someone is talking now, over whisp: how many frames ago they started.
    pub fn talking(&self) -> Option<usize> {
        let bar = self.bar();
        let recent: Vec<bool> = self.levels.iter().rev().take(WINDOW).map(|l| *l > bar).collect();
        if recent.iter().filter(|s| **s).count() < TALKING {
            return None;
        }
        let voicing = whose::voicing(&crate::focus::high_passed(&self.last(WINDOW)));
        let voiced = voicing.iter().filter(|v| **v > VOICED_PEAK).count();
        if (voiced as f32) < VOICED * voicing.len() as f32 {
            return None;
        }
        let began = recent.iter().rposition(|s| *s).map_or(WINDOW, |i| i + 1);
        Some((began + BEFORE).min(self.levels.len()))
    }

    /// Seconds of speech in the last `frames`, and seconds of quiet at their end.
    fn speech(&self, frames: usize) -> (f32, f32) {
        let bar = self.bar();
        let recent = self.levels.iter().rev().take(frames);
        let quiet = recent.clone().take_while(|l| **l <= bar).count();
        (recent.filter(|l| **l > bar).count() as f32 / FPS as f32, quiet as f32 / FPS as f32)
    }
}

/// What to do about what was just heard.
#[derive(Debug, PartialEq)]
pub enum Act {
    /// Carry on as before.
    Nothing,
    /// Someone started talking: fall silent while finding out who.
    Hold,
    /// It is the user: keep quiet and listen. Holds what they have said so far (16 kHz).
    Listen(Vec<f32>),
    /// It was nothing, or someone else: go on talking.
    GoOn,
}

/// Decides, as sound comes in, when whisp falls silent and when it goes on.
#[derive(Default)]
pub struct Guard {
    /// While silent: frames since then, and frames since the talking began.
    held: Option<(usize, usize)>,
    /// Frames for which only the user's own voice makes it stop.
    wary: usize,
}

impl Guard {
    /// After `ears` took in `frames` more frames. `who` says whose voice some sound is; None
    /// when it can't tell (no voiceprint yet), which counts as the user.
    pub fn step(&mut self, ears: &Ears, frames: usize, who: &mut dyn FnMut(&[f32]) -> Option<Who>) -> Act {
        self.wary = self.wary.saturating_sub(frames);
        let Some((held, since)) = &mut self.held else {
            let Some(since) = ears.talking() else { return Act::Nothing };
            let sound = ears.last(since.max(FPS));
            let unsure = if ears.learnt < LEARNING && !ears.alone() { who(&sound) != Some(Who::You) } else { self.wary > 0 && !matches!(who(&sound), None | Some(Who::You)) };
            if unsure {
                return Act::Nothing;
            }
            self.held = Some((0, since));
            return Act::Hold;
        };
        *held += frames;
        *since += frames;
        let (held_s, since) = (*held as f32 / FPS as f32, *since);
        match verdict(ears, since, held_s, who) {
            None => Act::Nothing,
            Some(true) => {
                self.held = None;
                Act::Listen(ears.last(since))
            }
            Some(false) => {
                self.held = None;
                self.wary = WARY;
                Act::GoOn
            }
        }
    }
}

/// Whether the talking that began `since` frames ago is the user's, `held_s` seconds after whisp
/// fell silent. None: not enough heard yet.
fn verdict(ears: &Ears, since: usize, held_s: f32, who: &mut dyn FnMut(&[f32]) -> Option<Who>) -> Option<bool> {
    let (speech_s, quiet_s) = ears.speech(since);
    let over = quiet_s >= OVER_S;
    if over && speech_s < A_WORD_S {
        return Some(false);
    }
    if over || (speech_s >= ENOUGH_S && held_s >= 0.3) {
        // Without the quiet after a lone word, which says nothing about the voice.
        let sound = ears.last(since);
        let sound = &sound[..sound.len().saturating_sub((quiet_s * WHISPER_RATE as f32) as usize)];
        match who(sound) {
            None | Some(Who::You) => return Some(true),
            Some(_) if over || held_s >= SURE_S => return Some(false),
            Some(_) => {}
        }
    }
    (held_s >= LONGEST_S).then_some(false)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RATE: usize = WHISPER_RATE as usize;

    /// Something like speech: syllables of a buzz whose pitch and colour change from one to the
    /// next, so that two voices don't look like echoes of each other.
    fn speech(secs: f32, amp: f32, pitch: f32, mut seed: u32) -> Vec<f32> {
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
        pub listened: Option<(f32, Vec<f32>)>,
    }

    /// whisp says `far` on a laptop's speakers (`echo` times as loud in the microphone, through
    /// a room that rings and a small speaker that distorts) while `near` is heard from `at`
    /// seconds on. It stops and goes on as it really would.
    pub(crate) fn converse(far: &[f32], echo: f32, near: &[f32], at: f32, who: &mut dyn FnMut(&[f32]) -> Option<Who>) -> Outcome {
        const DELAY: usize = RATE * 6 / 100;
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
        let (mut ears, mut guard) = (Ears::new(RATE as u32, RATE as u32), Guard::default());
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
                    let back: f32 = paths.iter().filter_map(|(d, g)| Some(sent.get(i.checked_sub(d + DELAY)?)? * g)).sum();
                    back * echo + i.checked_sub(onset).and_then(|i| near.get(i)).unwrap_or(&0.0) + noise() * 0.0006
                })
                .collect();
            ears.hear(&mic, &played);
            if frame % 3 != 2 {
                continue;
            }
            let now = frame as f32 / FPS as f32;
            match guard.step(&ears, 3, who) {
                Act::Nothing => {}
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

    #[test]
    fn talking_over_it_stops_it_at_once() {
        // As loud from the speakers as the user is.
        let heard = converse(&whisp(), 0.2, &speech(4.0, 0.05, 120.0, 5), 6.0, &mut |_| None);
        let (held, _) = heard.pauses.last().copied().expect("it stopped");
        assert!((6.0..6.6).contains(&held), "stopped at {held}");
        let (at, said) = heard.listened.expect("it listens");
        assert!(at < 7.5, "settled at {at}");
        assert!(said.len() as f32 / RATE as f32 >= at - 6.0, "their first word is kept");
    }

    #[test]
    fn its_own_voice_does_not_stop_it() {
        let heard = converse(&whisp(), 0.2, &[], 0.0, &mut |_| None);
        assert!(heard.pauses.is_empty(), "{:?}", heard.pauses);
    }

    #[test]
    fn it_goes_on_after_a_colleague_or_a_knock() {
        let far = whisp();
        let heard = converse(&far, 0.2, &speech(4.0, 0.05, 120.0, 5), 6.0, &mut |_| Some(Who::Other));
        assert!(heard.listened.is_none());
        assert_eq!(heard.pauses.len(), 1, "stops once, not again and again: {:?}", heard.pauses);
        assert!(heard.pauses[0].1.is_some_and(|s| s < 2.1), "goes on: {:?}", heard.pauses);
        let knock: Vec<f32> = (0..800).map(|i| if i % 7 < 3 { 0.3 } else { -0.3 }).collect();
        assert!(converse(&far, 0.2, &knock, 6.0, &mut |_| None).listened.is_none());
    }

    #[test]
    fn one_word_is_enough() {
        // Headphones: none of whisp's voice in the microphone. "Stop."
        let heard = converse(&whisp(), 0.0, &speech(0.45, 0.05, 120.0, 5), 4.0, &mut |_| None);
        assert!(heard.listened.as_ref().is_some_and(|(at, _)| *at < 5.2), "{:?}", heard.pauses);
    }
}
