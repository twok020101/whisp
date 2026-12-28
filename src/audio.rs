//! Microphone capture, resampling to 16 kHz mono, and audio file decoding.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub const WHISPER_RATE: u32 = 16_000;

/// The longest a microphone is waited for before listening anyway.
const MIC_READY_MAX: std::time::Duration = std::time::Duration::from_millis(1_500);

/// How soon a microphone that went away is asked for again.
const LOOK_AT_MIC_EVERY: std::time::Duration = std::time::Duration::from_millis(500);

/// Mono samples at a known rate, shared between a capture callback and its reader.
#[derive(Clone)]
pub struct SharedBuffer {
    inner: Arc<Mutex<Vec<f32>>>,
    pub rate: u32,
}

impl SharedBuffer {
    pub fn new(rate: u32) -> Self {
        Self { inner: Arc::new(Mutex::new(Vec::new())), rate }
    }
    pub fn push(&self, samples: &[f32]) {
        if let Ok(mut buf) = self.inner.lock() {
            buf.extend_from_slice(samples);
        }
    }
    /// Samples captured so far.
    pub fn len(&self) -> usize {
        self.inner.lock().map(|b| b.len()).unwrap_or(0)
    }
    /// A copy of the samples from `start` on, leaving them in place (for the live views).
    pub fn copy_from(&self, start: usize) -> Vec<f32> {
        self.inner.lock().map(|b| b.get(start..).map(<[f32]>::to_vec).unwrap_or_default()).unwrap_or_default()
    }
    /// Takes everything captured so far.
    pub fn drain(&self) -> Vec<f32> {
        self.inner.lock().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default()
    }
}

/// Records the default microphone until dropped or stopped. The cpal stream is not `Send`, so
/// it lives on its own thread.
pub struct MicRecorder {
    pub buffer: SharedBuffer,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// A microphone opens in a second or two. While a question from macOS waits on the screen it may
/// never, and a recording that says nothing about it looks as if it had started.
const MIC_OPENS_WITHIN: std::time::Duration = std::time::Duration::from_secs(20);

fn opened(ready: &mpsc::Receiver<Result<SharedBuffer>>, within: std::time::Duration) -> Result<SharedBuffer> {
    match ready.recv_timeout(within) {
        Ok(buffer) => buffer,
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(anyhow!("microphone thread ended")),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(anyhow!(
            "the microphone did not open in {} seconds. If a question is on the screen, answer it and try again",
            within.as_secs()
        )),
    }
}

impl MicRecorder {
    /// A microphone that hears what a test puts in, and tells it when it is closed.
    #[cfg(test)]
    pub fn of(buffer: SharedBuffer, closed: mpsc::Sender<()>) -> Self {
        Self { buffer, stop: Some(closed), thread: None }
    }

    pub fn start() -> Result<Self> {
        Self::start_named(None)
    }

    /// Records the microphone whose name contains `wanted` (see `open_input`).
    pub fn start_named(wanted: Option<&str>) -> Result<Self> {
        let wanted = wanted.map(str::to_owned);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<SharedBuffer>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("whisp-mic".into())
            .spawn(move || {
                let broken = Arc::new(AtomicBool::new(false));
                let (stream, buffer) = match open_input_into(wanted.as_deref(), None, broken.clone()) {
                    Ok(opened) => opened,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(buffer.clone()));
                if cfg!(target_os = "macos") {
                    let _ = stop_rx.recv();
                    return;
                }
                // Linux and Windows end the stream when the microphone is pulled out or the sound
                // server starts anew, and what is said after that would be lost.
                let mut stream = Some(stream);
                while stop_rx.recv_timeout(LOOK_AT_MIC_EVERY) == Err(mpsc::RecvTimeoutError::Timeout) {
                    if broken.load(Ordering::Relaxed) {
                        drop(stream.take());
                        broken.store(false, Ordering::Relaxed);
                        match open_input_into(wanted.as_deref(), Some(buffer.clone()), broken.clone()) {
                            Ok((again, _)) => stream = Some(again),
                            Err(_) => broken.store(true, Ordering::Relaxed),
                        }
                    }
                }
            })?;
        // Given up, `stop_tx` goes too: a microphone that opens later is closed at once.
        let buffer = opened(&ready_rx, MIC_OPENS_WITHIN)?;
        Ok(Self { buffer, stop: Some(stop_tx), thread: Some(thread) })
    }

    /// Opens the default microphone and waits until it really hears (see `wait_live`), so
    /// nothing said after a cue is lost. AirPods take about a second; the Mac's own microphone
    /// is ready at once. As in OpenWhispr, whichever microphone is the system's default is used.
    pub fn start_ready() -> Result<Self> {
        let rec = Self::start()?;
        // The Mac's own microphone is live at once; one that only gives zeros (no permission)
        // should not hold the cue up for long.
        let max = if input_name(None).is_some_and(|n| is_built_in(&n)) { std::time::Duration::from_millis(300) } else { MIC_READY_MAX };
        match rec.wait_live(max) {
            Some(t) if t > std::time::Duration::from_millis(150) => log::info!("microphone ready after {} ms", t.as_millis()),
            Some(_) => {}
            None => log::warn!("microphone still silent after {} ms", max.as_millis()),
        }
        Ok(rec)
    }

    /// Waits until the microphone delivers real sound, up to `max`. A Bluetooth headset
    /// (AirPods) switches to its call profile when its microphone opens: for half a second or
    /// more it sends nothing, or silence made of zeros, and whatever was said then is lost. The
    /// Mac's own microphone is live at once. Returns how long it took, or `None` if it never
    /// went live in time.
    pub fn wait_live(&self, max: std::time::Duration) -> Option<std::time::Duration> {
        let started = std::time::Instant::now();
        let mut read = 0;
        loop {
            let fresh = self.buffer.copy_from(read);
            read += fresh.len();
            if fresh.iter().any(|s| s.abs() > 1e-6) {
                return Some(started.elapsed());
            }
            if started.elapsed() >= max {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// What was captured from sample `from` on, at 16 kHz, leaving the microphone open.
    pub fn take_from(&self, from: usize) -> Vec<f32> {
        resample(&self.buffer.copy_from(from), self.buffer.rate, WHISPER_RATE)
    }

    /// Stops recording and returns what was captured, at 16 kHz.
    pub fn finish(mut self) -> Vec<f32> {
        self.shutdown();
        resample(&self.buffer.drain(), self.buffer.rate, WHISPER_RATE)
    }

    fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for MicRecorder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Whether a microphone is the computer's own, by its name (as OpenWhispr's
/// `isBuiltInMicrophone`). Anything else (AirPods, a USB or Bluetooth headset, an iPhone) may
/// take a moment to start.
pub fn is_built_in(name: &str) -> bool {
    let name = name.to_lowercase();
    if ["built-in", "internal", "macbook", "integrated"].iter().any(|w| name.contains(w)) {
        return true;
    }
    if name.contains("microphone") {
        let rest = name.replace("microphone", " ");
        let external = ["bluetooth", "airpods", "wireless", "usb", "external", "headset", "headphone", "phone", "buds", "beats", "webcam", "camera"];
        return !external.iter().any(|w| rest.contains(w));
    }
    false
}

/// Whether an audio device is worn on the head, by its name.
pub fn is_headset(name: &str) -> bool {
    let name = name.to_lowercase();
    ["airpods", "headphone", "earpods", "buds", "beats", "headset"].iter().any(|w| name.contains(w))
}

/// The input device whose name contains `wanted` ("built-in" finds the Mac's own microphone).
fn named_input(host: &cpal::Host, wanted: &str) -> Option<cpal::Device> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() || wanted == "default" {
        return None;
    }
    host.input_devices().ok()?.find(|d| {
        let name = d.name().unwrap_or_default().to_lowercase();
        if wanted == "built-in" {
            name.contains("built-in") || (name.contains("macbook") && name.contains("microphone"))
        } else {
            name.contains(&wanted)
        }
    })
}

/// The name of the microphone `open_input` would open.
pub fn input_name(wanted: Option<&str>) -> Option<String> {
    let host = cpal::default_host();
    let named = wanted.and_then(|w| named_input(&host, w));
    #[cfg(target_os = "linux")]
    if let Some(name) = crate::platform::microphone_name().filter(|_| named.is_none()) {
        return Some(name);
    }
    named.or_else(|| host.default_input_device()).and_then(|d| d.name().ok())
}

/// Opens a microphone: the one named, or the system's default input when it is `None` or not
/// found. The stream records into the buffer until it is dropped.
pub fn open_input(wanted: Option<&str>) -> Result<(cpal::Stream, SharedBuffer)> {
    open_input_into(wanted, None, Arc::default())
}

/// The same, going on with a `buffer` there is already. `broken` is set when the stream ends by
/// itself.
fn open_input_into(wanted: Option<&str>, buffer: Option<SharedBuffer>, broken: Arc<AtomicBool>) -> Result<(cpal::Stream, SharedBuffer)> {
    let host = cpal::default_host();
    let device = wanted
        .and_then(|w| named_input(&host, w))
        .or_else(|| host.default_input_device())
        .ok_or_else(|| anyhow!("no microphone found"))?;
    let supported = device.default_input_config().context("reading microphone format")?;
    let channels = supported.channels() as usize;
    let rate = supported.sample_rate().0;
    // Which microphone each recording used (AirPods and the built-in one hear very differently).
    log::info!("microphone: {} ({rate} Hz)", device.name().unwrap_or_else(|_| "unnamed".into()));
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let buffer = buffer.unwrap_or_else(|| SharedBuffer::new(rate));
    // Linux reports a lost sound server thousands of times a second.
    let err_fn = move |e| {
        if !broken.swap(true, Ordering::Relaxed) {
            log::warn!("microphone stream error: {e}");
        }
    };
    let push = move |b: &SharedBuffer, heard: Vec<f32>| if b.rate == rate { b.push(&heard) } else { b.push(&resample(&heard, rate, b.rate)) };

    // Only the first channel is kept: on a stereo mic both carry the same voice, and some
    // interfaces carry it on the first input only.
    let stream = match format {
        cpal::SampleFormat::F32 => {
            let b = buffer.clone();
            device.build_input_stream(
                &config,
                move |data: &[f32], _| push(&b, first_channel(data, channels, |s| s)),
                err_fn,
                None,
            )?
        }
        cpal::SampleFormat::I16 => {
            let b = buffer.clone();
            device.build_input_stream(
                &config,
                move |data: &[i16], _| {
                    push(&b, first_channel(data, channels, |s| s as f32 / i16::MAX as f32))
                },
                err_fn,
                None,
            )?
        }
        cpal::SampleFormat::I32 => {
            let b = buffer.clone();
            device.build_input_stream(
                &config,
                move |data: &[i32], _| {
                    push(&b, first_channel(data, channels, |s| s as f32 / i32::MAX as f32))
                },
                err_fn,
                None,
            )?
        }
        other => bail!("unsupported microphone sample format {other:?}"),
    };
    stream.play().context("starting the microphone (check the Microphone permission)")?;
    Ok((stream, buffer))
}

fn first_channel<T: Copy>(data: &[T], channels: usize, conv: impl Fn(T) -> f32) -> Vec<f32> {
    data.chunks(channels.max(1)).map(|frame| conv(frame[0])).collect()
}

/// Linear-interpolation resampler. Good enough for speech going into Whisper.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let out_len = (input.len() as f64 / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = input[idx];
        let b = *input.get(idx + 1).unwrap_or(&a);
        out.push(a + (b - a) * frac);
    }
    out
}

/// Root mean square level, used to skip silent chunks.
/// Quiet speech brought up to an ordinary speaking level before Whisper hears it. A whisper
/// reaches the microphone some 20 to 30 dB below talk, and Whisper was trained on speech at
/// ordinary levels: the same whisper is read better loud. The loudest moments (not a lone
/// click: the level one frame in twenty exceeds) are brought to about -20 dBFS, by at most
/// 36 dB, and never so far that a peak clips. Speech already loud enough is left alone.
pub fn leveled(samples: &[f32]) -> Vec<f32> {
    leveled_by(samples, 63.0)
}

/// `leveled`, by at most `max_gain` times.
pub fn leveled_by(samples: &[f32], max_gain: f32) -> Vec<f32> {
    const TARGET: f32 = 0.1;
    let mut frames: Vec<f32> = samples.chunks(320).map(rms).collect();
    if frames.is_empty() {
        return Vec::new();
    }
    frames.sort_by(f32::total_cmp);
    let loud = frames[(frames.len() - 1) * 19 / 20];
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if loud <= 1e-6 || loud >= TARGET {
        return samples.to_vec();
    }
    let gain = (TARGET / loud)
        .min(max_gain)
        .min(0.95 / peak.max(1e-6))
        .max(1.0);
    samples.iter().map(|s| s * gain).collect()
}

pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Writes mono audio at `rate` as a 16-bit WAV file.
pub fn save_wav(path: &Path, rate: u32, samples: &[f32]) -> Result<()> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for x in samples {
        out.extend_from_slice(&((x.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes());
    }
    std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))
}

/// Writes 16 kHz mono audio as a 16-bit WAV file (tests).
#[cfg(test)]
pub fn write_wav(path: &Path, samples: &[f32]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: WHISPER_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    for s in samples {
        w.write_sample((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)?;
    }
    w.finalize()?;
    Ok(())
}

/// Decodes WAV, MP3, M4A/AAC or FLAC into 16 kHz mono.
pub fn decode_file(path: &Path) -> Result<Vec<f32>> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .context("unrecognised audio format")?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| anyhow!("no audio track in {}", path.display()))?;
    let track_id = track.id;
    let rate = track.codec_params.sample_rate.ok_or_else(|| anyhow!("unknown sample rate"))?;
    let mut decoder =
        symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;

    let mut mono = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(_)) => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let mut buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        buf.copy_interleaved_ref(decoded);
        for frame in buf.samples().chunks(channels) {
            mono.push(frame.iter().sum::<f32>() / channels as f32);
        }
    }
    Ok(resample(&mono, rate, WHISPER_RATE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_microphone_that_never_opens_is_given_up_with_a_reason() {
        let short = std::time::Duration::from_millis(10);
        let (tx, rx) = mpsc::channel();
        let said = opened(&rx, short).err().expect("nothing came").to_string();
        assert!(said.contains("did not open") && said.contains("on the screen"), "{said}");
        tx.send(Ok(SharedBuffer { inner: Default::default(), rate: 48_000 })).unwrap();
        assert_eq!(opened(&rx, short).unwrap().rate, 48_000);
        drop(tx);
        assert!(opened(&rx, short).is_err());
    }

    #[test]
    fn built_in_microphones_by_name() {
        assert!(is_built_in("MacBook Air Microphone"));
        assert!(is_built_in("MacBook Pro Microphone"));
        assert!(is_built_in("Built-in Microphone"));
        assert!(!is_built_in("Asha's AirPods Pro"));
        assert!(!is_built_in("AirPods Microphone"));
        assert!(!is_built_in("iPhone Microphone"));
        assert!(!is_built_in("USB Audio Device"));
        assert!(!is_built_in("Jabra Evolve Headset"));
    }

    #[test]
    fn resample_halves_length() {
        let input: Vec<f32> = (0..32_000).map(|i| (i as f32 / 100.0).sin()).collect();
        let out = resample(&input, 32_000, 16_000);
        assert_eq!(out.len(), 16_000);
        assert!((out[100] - input[200]).abs() < 1e-6);
    }

    #[test]
    fn resample_same_rate_is_identity() {
        let input = vec![0.1, 0.2, 0.3];
        assert_eq!(resample(&input, 16_000, 16_000), input);
    }

    #[test]
    fn first_channel_takes_left() {
        let data = [1.0f32, 9.0, 2.0, 9.0];
        assert_eq!(first_channel(&data, 2, |s| s), vec![1.0, 2.0]);
    }

    #[test]
    fn wav_round_trip() {
        let dir = std::env::temp_dir().join(format!("whisp-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        let tone: Vec<f32> = (0..16_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        write_wav(&path, &tone).unwrap();
        let back = decode_file(&path).unwrap();
        assert_eq!(back.len(), tone.len());
        assert!((back[1234] - tone[1234]).abs() < 1e-3);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_wav_reads_back() {
        let path = std::env::temp_dir().join("whisp-save-wav-test.wav");
        save_wav(&path, 48_000, &[0.0, 0.5, -0.5, 1.0]).unwrap();
        let mut r = hound::WavReader::open(&path).unwrap();
        assert_eq!(r.spec().sample_rate, 48_000);
        let got: Vec<i16> = r.samples::<i16>().map(|x| x.unwrap()).collect();
        assert_eq!(got, vec![0, 16_383, -16_383, 32_767]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn quiet_speech_is_brought_up_and_loud_speech_left_alone() {
        let whisper: Vec<f32> = (0..16_000)
            .map(|i| if i % 2 == 0 { 0.002 } else { -0.002 })
            .collect();
        let up = leveled(&whisper);
        assert!((rms(&up) - 0.1).abs() < 0.005, "{}", rms(&up));
        let loud: Vec<f32> = (0..16_000)
            .map(|i| if i % 2 == 0 { 0.3 } else { -0.3 })
            .collect();
        assert_eq!(leveled(&loud), loud);
        // A click in a quiet recording: it must not clip, and silence stays silence.
        let mut clicked = whisper.clone();
        clicked[500] = 0.5;
        assert!(leveled(&clicked).iter().all(|s| s.abs() <= 0.96));
        assert_eq!(leveled(&[0.0; 4_000]), vec![0.0; 4_000]);
        assert!(leveled(&[]).is_empty());
    }

    #[test]
    fn rms_of_silence_is_zero() {
        assert_eq!(rms(&[0.0; 100]), 0.0);
        assert!(rms(&[0.5; 100]) > 0.49);
    }
}
