//! Plays the voice's 24 kHz samples on the default output, as they are made.
//!
//! The queue is shared, so `stop` can empty it from any thread and the voice is cut off
//! within one audio buffer. The stream itself lives on the voice thread and is closed when
//! nothing has played for a while, so whisp holds no audio device while quiet.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub const RATE: u32 = 24_000;

/// Samples waiting to be played, at the device's rate.
#[derive(Clone, Default)]
pub struct Queue(Arc<Mutex<VecDeque<f32>>>);

impl Queue {
    pub fn clear(&self) {
        if let Ok(mut q) = self.0.lock() {
            q.clear();
        }
    }
    pub fn len(&self) -> usize {
        self.0.lock().map(|q| q.len()).unwrap_or(0)
    }
    fn extend(&self, s: &[f32]) {
        if let Ok(mut q) = self.0.lock() {
            q.extend(s.iter().copied());
        }
    }
    fn fill(&self, out: &mut [f32], channels: usize) {
        let mut q = match self.0.lock() {
            Ok(q) => q,
            Err(_) => {
                out.fill(0.0);
                return;
            }
        };
        for frame in out.chunks_mut(channels.max(1)) {
            let s = q.pop_front().unwrap_or(0.0);
            frame.fill(s);
        }
    }
}

pub struct Player {
    queue: Queue,
    rate: u32,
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
        log::info!("natural voice plays on {} at {rate} Hz", device.name().unwrap_or_else(|_| "the speaker".into()));
        Ok(Self { queue, rate, resampler: Resampler::new(RATE, rate), _stream: stream })
    }

    /// Queues 24 kHz samples.
    pub fn push(&mut self, samples: &[f32]) {
        let out = self.resampler.process(samples);
        self.queue.extend(&out);
    }

    /// Seconds of audio still to play.
    pub fn pending(&self) -> f32 {
        self.queue.len() as f32 / self.rate as f32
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
