//! Plays the voice's 24 kHz samples on the default output, as they are made.
//!
//! The queue is shared, so `stop` can empty it from any thread and the voice is cut off
//! within one audio buffer. The stream itself lives on the voice thread and is closed when
//! nothing has played for a while, so whisp holds no audio device while quiet.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub const RATE: u32 = chatterbox_turbo_mlx::SAMPLE_RATE;

/// Played sound kept for the echo canceller, in seconds.
const KEEP_PLAYED_S: usize = 3;
/// After a hold the voice picks up this many seconds before where it stopped, so the word it
/// broke off in is heard whole.
const REWIND_S: f32 = 0.5;

/// Samples waiting to be played, at the device's rate, and what has just been played.
#[derive(Clone, Default)]
pub struct Queue(Arc<Mutex<Sound>>);

#[derive(Default)]
struct Sound {
    waiting: VecDeque<f32>,
    /// Nothing comes out while true, and nothing is lost.
    held: bool,
    /// Volume, 0..1: moves over a few milliseconds when held and let go, so there is no click.
    gain: f32,
    /// Speech samples taken from `waiting` so far.
    taken: u64,
    /// The last of them, to rewind to.
    tail: VecDeque<f32>,
    /// The sentences queued, by the sample each starts at.
    marks: VecDeque<(u64, String)>,
    /// Everything sent to the speaker (silence too), newest last, and how much in all.
    played: VecDeque<f32>,
    played_total: u64,
    rate: u32,
}

impl Queue {
    fn sound(&self) -> std::sync::MutexGuard<'_, Sound> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn clear(&self) {
        let mut s = self.sound();
        s.waiting.clear();
        s.tail.clear();
        s.marks.clear();
    }
    pub fn len(&self) -> usize {
        self.sound().waiting.len()
    }
    fn extend(&self, samples: &[f32]) {
        self.sound().waiting.extend(samples.iter().copied());
    }
    /// The samples queued from here on say `text`.
    pub fn mark(&self, text: &str) {
        let mut s = self.sound();
        let at = s.taken + s.waiting.len() as u64;
        s.marks.push_back((at, text.to_owned()));
    }
    /// The sentence being heard now (generation runs ahead of the speaker).
    pub fn saying(&self) -> Option<String> {
        let s = self.sound();
        if s.waiting.is_empty() {
            return None;
        }
        s.marks.iter().take_while(|(at, _)| *at <= s.taken).last().map(|(_, t)| t.clone())
    }
    /// The sentences not heard to their end yet, the one being heard first.
    pub fn left(&self) -> Vec<String> {
        let s = self.sound();
        if s.waiting.is_empty() {
            return Vec::new();
        }
        let begun = s.marks.iter().take_while(|(at, _)| *at <= s.taken).count();
        s.marks.iter().skip(begun.saturating_sub(1)).map(|(_, t)| t.clone()).collect()
    }
    /// Falls silent within milliseconds, keeping what was still to be said.
    pub fn hold(&self) {
        self.sound().held = true;
    }
    /// Goes on from just before where it was held.
    pub fn release(&self) {
        let mut s = self.sound();
        if std::mem::take(&mut s.held) {
            let tail = std::mem::take(&mut s.tail);
            s.taken -= tail.len() as u64;
            for x in tail.into_iter().rev() {
                s.waiting.push_front(x);
            }
        }
    }
    /// How much has gone to the speaker, and its rate (0 before it was ever opened).
    pub fn played(&self) -> (u64, u32) {
        let s = self.sound();
        (s.played_total, s.rate)
    }
    /// `n` samples of what went to the speaker, from sample `from` of it. None while they have
    /// not been played yet, or when they are too old to be kept.
    pub fn played_from(&self, from: u64, n: usize) -> Option<Vec<f32>> {
        let s = self.sound();
        let oldest = s.played_total - s.played.len() as u64;
        let start = usize::try_from(from.checked_sub(oldest)?).ok()?;
        (start + n <= s.played.len()).then(|| s.played.range(start..start + n).copied().collect())
    }
    fn fill(&self, out: &mut [f32], channels: usize) {
        let mut guard = self.sound();
        let s = &mut *guard;
        let rate = s.rate.max(1) as usize;
        let step = 200.0 / rate as f32;
        let rewind = (rate as f32 * REWIND_S) as usize;
        for frame in out.chunks_mut(channels.max(1)) {
            s.gain = if s.held { (s.gain - step).max(0.0) } else { (s.gain + step).min(1.0) };
            let mut x = 0.0;
            if s.gain > 0.0 {
                if let Some(v) = s.waiting.pop_front() {
                    s.taken += 1;
                    s.tail.push_back(v);
                    if s.tail.len() > rewind {
                        s.tail.pop_front();
                    }
                    x = v * s.gain;
                }
            }
            frame.fill(x);
            s.played.push_back(x);
        }
        let n = out.len() / channels.max(1);
        s.played_total += n as u64;
        let extra = s.played.len().saturating_sub(rate * KEEP_PLAYED_S);
        s.played.drain(..extra);
        // A sentence that has been said is of no more use once the next one is playing.
        while s.marks.len() > 1 && s.marks[1].0 + rewind as u64 <= s.taken {
            s.marks.pop_front();
        }
    }
}

pub struct Player {
    queue: Queue,
    resampler: Resampler,
    _stream: cpal::Stream,
}

impl Player {
    /// Opens the default output at its own rate (changing the device's rate would disturb
    /// whatever else is playing).
    pub fn open(queue: Queue) -> Result<Self> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| anyhow!("no speaker found"))?;
        let supported = device.default_output_config().context("reading the speaker format")?;
        let channels = supported.channels() as usize;
        let rate = supported.sample_rate().0;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let err_fn = |e| log::warn!("speaker stream error: {e}");
        queue.sound().rate = rate;
        let q = queue.clone();
        let stream = match format {
            cpal::SampleFormat::F32 => device.build_output_stream(&config, move |data: &mut [f32], _| q.fill(data, channels), err_fn, None)?,
            cpal::SampleFormat::I16 => {
                let mut tmp = Vec::new();
                device.build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        tmp.resize(data.len(), 0.0);
                        q.fill(&mut tmp, channels);
                        for (d, s) in data.iter_mut().zip(&tmp) {
                            *d = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                        }
                    },
                    err_fn,
                    None,
                )?
            }
            other => bail!("unsupported speaker sample format {other:?}"),
        };
        stream.play().context("starting the speaker")?;
        log::info!("voice plays on {} at {rate} Hz", device.name().unwrap_or_else(|_| "the speaker".into()));
        Ok(Self { queue, resampler: Resampler::new(RATE, rate), _stream: stream })
    }

    /// Queues 24 kHz samples.
    pub fn push(&mut self, samples: &[f32]) {
        let out = self.resampler.process(samples);
        self.queue.extend(&out);
    }
}

/// Linear resampler that keeps its place between chunks, so chunk joins are seamless.
pub struct Resampler {
    step: f64,
    /// Position of the next output sample, relative to `last` (index -1 of the next chunk).
    pos: f64,
    last: f32,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 1.0, last: 0.0 }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if (self.step - 1.0).abs() < 1e-9 {
            return input.to_vec();
        }
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 2);
        // Sample i of the extended signal: i = 0 is `last`, i >= 1 is input[i - 1].
        let at = |i: usize| if i == 0 { self.last } else { input[i - 1] };
        let n = input.len();
        while self.pos <= n as f64 {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            let a = at(i);
            let b = if i < n { at(i + 1) } else { a };
            out.push(a + (b - a) * frac);
            self.pos += self.step;
        }
        if let Some(&l) = input.last() {
            self.last = l;
        }
        self.pos -= n as f64;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(q: &Queue, n: usize) -> Vec<f32> {
        let mut out = vec![0.0; n * 2];
        q.fill(&mut out, 2);
        out.chunks(2).map(|f| f[0]).collect()
    }

    #[test]
    fn held_speech_goes_silent_and_goes_on_from_just_before() {
        let q = Queue::default();
        q.sound().rate = 1_000;
        q.mark("One.");
        q.extend(&vec![0.5; 2_000]);
        q.mark("Two.");
        q.extend(&vec![0.25; 2_000]);
        assert_eq!(q.left(), ["One.", "Two."]);
        assert_eq!(play(&q, 1_000)[999], 0.5);
        assert_eq!(q.saying().as_deref(), Some("One."));
        q.hold();
        let quiet = play(&q, 1_000);
        assert!(quiet[10..].iter().all(|x| *x == 0.0), "silent at once");
        assert!(q.len() > 2_900, "nothing is lost");
        q.release();
        // Half a second again, then the rest: 1.5 s of the first sentence.
        let on = play(&q, 1_400);
        assert!(on[10..].iter().all(|x| *x == 0.5));
        play(&q, 200);
        assert_eq!(q.saying().as_deref(), Some("Two."));
        assert_eq!(q.left(), ["Two."]);
        q.clear();
        assert_eq!(q.saying(), None);
        assert!(q.left().is_empty());
        assert!(play(&q, 10).iter().all(|x| *x == 0.0));
    }

    #[test]
    fn what_was_played_can_be_read_back() {
        let q = Queue::default();
        q.sound().rate = 1_000;
        q.extend(&(0..500).map(|i| i as f32).collect::<Vec<_>>());
        q.sound().gain = 1.0;
        play(&q, 400);
        assert_eq!(q.played(), (400, 1_000));
        assert_eq!(q.played_from(100, 3), Some(vec![100.0, 101.0, 102.0]));
        assert_eq!(q.played_from(399, 2), None, "not played yet");
        play(&q, 5_000);
        assert_eq!(q.played_from(100, 3), None, "too old");
    }

    #[test]
    fn resampling_in_chunks_matches_one_go() {
        let signal: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.05).sin()).collect();
        let mut whole = Resampler::new(24_000, 48_000);
        let a = whole.process(&signal);
        let mut parts = Resampler::new(24_000, 48_000);
        let mut b = Vec::new();
        for c in signal.chunks(37) {
            b.extend(parts.process(c));
        }
        assert_eq!(a.len(), b.len());
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-6));
        assert!((a.len() as i64 - 2000).abs() <= 2);
        let mut odd = Resampler::new(24_000, 44_100);
        let c = odd.process(&signal);
        assert!((c.len() as i64 - 1837).abs() <= 2);
    }
}
