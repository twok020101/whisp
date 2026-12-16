//! The wake word: say "wisp" and whisp listens, no key needed.
//!
//! A level gate finds where you start saying something, and the first two seconds of it go to a
//! small Whisper model (base.en, about 60 MB) on the Mac, which is asked whether they start
//! with the name. An idle room costs next to nothing, and talk costs one short check per
//! sentence. Nothing leaves the Mac.
//!
//! A keyword model (sherpa-onnx's 3.3 M English spotter) did this before. It heard test voices
//! well but caught "hey wisp" from Kshitij's voice twice in ten tries, where Whisper's base
//! model wrote "Hey Wisp" every time.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};

use crate::audio::{self, SharedBuffer, WHISPER_RATE};
use crate::models::ModelFile;
use crate::stt::{self, Options, Transcriber};

/// The Whisper model that listens for the name (MIT, from whisper.cpp's model list).
pub const MODEL: &str = "ggml-base.en-q5_1.bin";

pub fn model_file() -> ModelFile {
    ModelFile {
        name: MODEL.into(),
        url: format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{MODEL}"),
        min_bytes: 50_000_000,
        archive: false,
    }
}

pub fn installed(models_dir: &Path) -> bool {
    std::fs::metadata(models_dir.join(MODEL)).is_ok_and(|m| m.len() >= 50_000_000)
}

/// The model that checks each sentence's start, loaded on first use and freed after
/// `unload_after_minutes` idle like the main one.
pub fn checker(models_dir: &Path, unload_after_minutes: u32) -> Arc<Transcriber> {
    let t = Arc::new(Transcriber::new(models_dir.join(MODEL), models_dir.join("none"), unload_after_minutes));
    stt::register(&t);
    t
}

/// Tells sound worth looking at from a quiet room, on 100 ms frames.
#[derive(Debug, Default)]
struct Gate {
    recent: VecDeque<f32>,
    /// Frames left to keep open after the last loud one, so the end of a word gets through.
    hold: u32,
}

impl Gate {
    /// Whether this frame should go to the model.
    fn frame(&mut self, rms: f32) -> bool {
        if self.recent.len() >= 30 {
            self.recent.pop_front();
        }
        self.recent.push_back(rms);
        let floor = self.recent.iter().copied().fold(f32::MAX, f32::min);
        if rms > (floor * 3.0).max(0.004) {
            self.hold = 10;
            true
        } else if self.hold > 0 {
            self.hold -= 1;
            true
        } else {
            false
        }
    }
}

/// What the microphone hears from the wake word on, until whisp has the request.
pub struct Capture {
    buffer: SharedBuffer,
    on: Arc<AtomicBool>,
}

impl Capture {
    pub fn buffer(&self) -> SharedBuffer {
        self.buffer.clone()
    }

    /// Stops and returns the audio at 16 kHz.
    pub fn finish(self) -> Vec<f32> {
        self.on.store(false, Ordering::Relaxed);
        audio::resample(&self.buffer.drain(), self.buffer.rate, WHISPER_RATE)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.on.store(false, Ordering::Relaxed);
    }
}

/// The running wake word. Dropping it closes the microphone.
pub struct Listener {
    stop: Arc<AtomicBool>,
}

/// Whether a wake word listener is running (for whisp's window).
static LISTENING: AtomicBool = AtomicBool::new(false);

pub fn listening() -> bool {
    LISTENING.load(Ordering::Relaxed)
}

impl Drop for Listener {
    fn drop(&mut self) {
        LISTENING.store(false, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Audio kept from before the name was recognised: the name itself and what came right after.
const KEPT_BEFORE: f32 = 3.5;
/// Audio from before the gate opened that the check still gets, so a word's start is whole.
const LEAD_IN: f32 = 0.3;
/// How much of a sentence's start is checked for the name.
const HEAD: f32 = 2.0;
/// A start shorter than this is a cough or a click, not worth a check.
const SHORTEST: f32 = 0.4;

/// Whether this text starts with the name: the configured words or the ways Whisper spells
/// "wisp". Stricter than `strip`, since it runs on everything said near the Mac ("West Bengal",
/// "whisper it" are not calls).
pub fn is_called(text: &str, phrases: &[String]) -> bool {
    let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let mut names: Vec<String> = phrases.iter().map(|p| squash(p)).collect();
    for extra in ["wisp", "whisp", "wispr", "whispr", "wisps"] {
        for lead in ["", "hey", "hi", "ok", "okay"] {
            names.push(format!("{lead}{extra}"));
        }
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    (1..=words.len().min(2)).any(|take| names.contains(&squash(&words[..take].join(""))))
}

/// Asks the checker whether this sentence start (at `rate`) begins with the name.
fn check(stt: &Transcriber, phrases: &[String], head: &[f32], rate: u32) -> Option<String> {
    let audio = audio::resample(head, rate, WHISPER_RATE);
    // The name as a hint, so Whisper spells it the way it is listened for.
    let hint = vec!["Hey Wisp".to_owned()];
    let opts = Options { language: "en", words: &hint, vad: false };
    let text = stt::join_text(&stt.transcribe(&audio, &opts).ok()?);
    log::debug!("wake check: {text:?}");
    is_called(&text, phrases).then_some(text)
}

/// Starts listening for the wake word. While `busy` is set (whisp is already listening) nothing
/// is checked. Each time the name is heard, a capture goes to `heard`.
pub fn start(stt: Arc<Transcriber>, phrases: &[String], mic: &str, busy: Arc<AtomicBool>, heard: Sender<Capture>) -> Result<Listener> {
    let phrases = phrases.to_vec();
    let stop = Arc::new(AtomicBool::new(false));
    let mic = mic.to_owned();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
    {
        let stop = stop.clone();
        std::thread::Builder::new().name("whisp-wake".into()).spawn(move || {
            // The audio stream cannot move between threads, so it is opened here.
            let (_stream, raw) = match audio::open_input(Some(&mic)) {
                Ok(open) => {
                    let _ = ready_tx.send(Ok(()));
                    open
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let rate = raw.rate.max(1);
            let keep = (rate as f32 * KEPT_BEFORE) as usize;
            let mut ring: VecDeque<f32> = VecDeque::with_capacity(keep + rate as usize);
            let mut gate = Gate::default();
            let mut open = false;
            // The start of the sentence being said, until it is checked.
            let mut head: Option<Vec<f32>> = None;
            let capturing = Arc::new(AtomicBool::new(false));
            let mut capture: Option<SharedBuffer> = None;
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                let fresh = raw.drain();
                if fresh.is_empty() {
                    continue;
                }
                if let Some(buffer) = &capture {
                    if capturing.load(Ordering::Relaxed) {
                        buffer.push(&fresh);
                        continue;
                    }
                    // whisp has what it needs: start afresh.
                    capture = None;
                    ring.clear();
                    gate = Gate::default();
                    open = false;
                    head = None;
                }
                let before = ring.len();
                ring.extend(fresh.iter().copied());
                let loud = gate.frame(audio::rms(&fresh));
                let mut ready: Option<Vec<f32>> = None;
                if busy.load(Ordering::Relaxed) {
                    open = false;
                    head = None;
                } else if loud {
                    if !open {
                        let from = before.saturating_sub((rate as f32 * LEAD_IN) as usize);
                        head = Some(ring.iter().skip(from).copied().collect());
                        open = true;
                    } else if let Some(h) = head.as_mut() {
                        h.extend_from_slice(&fresh);
                    }
                    if head.as_ref().is_some_and(|h| h.len() as f32 >= rate as f32 * HEAD) {
                        ready = head.take();
                    }
                } else if open {
                    // Quiet again: the sentence (or what was said of it) ended.
                    open = false;
                    ready = head.take().filter(|h| h.len() as f32 >= rate as f32 * SHORTEST);
                }
                if let Some(h) = ready {
                    if let Some(text) = check(&stt, &phrases, &h, rate) {
                        log::info!("wake word heard ({})", text.trim());
                        let buffer = SharedBuffer::new(rate);
                        // Whatever was said since the check started is in `raw` still.
                        ring.extend(raw.drain());
                        buffer.push(&ring.iter().copied().collect::<Vec<f32>>());
                        capturing.store(true, Ordering::Relaxed);
                        capture = Some(buffer.clone());
                        if heard.send(Capture { buffer, on: capturing.clone() }).is_err() {
                            break;
                        }
                    }
                }
                while ring.len() > keep {
                    ring.pop_front();
                }
            }
        })?;
    }
    ready_rx.recv().map_err(|_| anyhow!("the wake word's thread ended"))??;
    LISTENING.store(true, Ordering::Relaxed);
    Ok(Listener { stop })
}

/// Takes the wake word off the front of what was heard ("Wisp, play some music"). `None` when
/// what was heard does not start with it: the first check was wrong ("whisper it to me"),
/// and whisp goes back to waiting without a word.
pub fn strip(text: &str, phrases: &[String]) -> Option<String> {
    let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    // Whisper writes the word in many ways.
    let mut names: Vec<String> = phrases.iter().map(|p| squash(p)).collect();
    for extra in ["wisp", "whisp", "whisper", "wisper", "wispr", "whispr", "wisps", "west", "wasp"] {
        names.push(extra.into());
        names.push(format!("hey{extra}"));
        names.push(format!("ok{extra}"));
        names.push(format!("okay{extra}"));
    }
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    let words: Vec<&str> = text.split_whitespace().collect();
    // The word is within the first three words; try the longest stretch first.
    for take in (1..=words.len().min(3)).rev() {
        let front = squash(&words[..take].join(""));
        if names.contains(&front) {
            let rest = words[take..].join(" ");
            return Some(rest.trim_start_matches([',', '.', '!', '?', ' ']).to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_opens_for_sound_and_closes_after_it() {
        let mut g = Gate::default();
        for _ in 0..20 {
            assert!(!g.frame(0.001), "a quiet room");
        }
        assert!(g.frame(0.05), "someone speaks");
        for _ in 0..10 {
            assert!(g.frame(0.001), "the end of the word still gets through");
        }
        assert!(!g.frame(0.001));
    }

    #[test]
    fn the_wake_word_is_taken_off_the_request() {
        let words = vec!["wisp".to_owned(), "whisp".to_owned(), "hey wisp".to_owned()];
        assert_eq!(strip("Wisp, play some music.", &words).as_deref(), Some("play some music."));
        assert_eq!(strip("Hey Whisp! What's running?", &words).as_deref(), Some("What's running?"));
        assert_eq!(strip("Whisper start Wakanda", &words).as_deref(), Some("start Wakanda"));
        assert_eq!(strip("Wisp.", &words).as_deref(), Some(""));
        assert_eq!(strip("Please whisper it to me slowly", &words), None, "a false wake is dropped");
        assert_eq!(strip("Play whisper by George Michael", &words), None);
        // What a keyword spotter fired on in the ElevenLabs recordings: Whisper's text drops them.
        assert_eq!(strip("I'll whisper it to you later.", &words), None);
        assert_eq!(strip("A wasp flew past the window.", &words), None);
        assert_eq!(strip("So whisp handles it", &words), None, "the name in the middle of talk is not a request");
    }

    #[test]
    fn only_the_name_at_the_start_counts_as_a_call() {
        let words = vec!["wisp".to_owned(), "whisp".to_owned(), "hey wisp".to_owned()];
        for yes in ["Hey Wisp. What time is it?", "Hey, Whisp!", "Wisp, open notes", "Okay wisp play music", "hey wisp's"] {
            assert!(is_called(yes, &words), "{yes}");
        }
        for no in ["West Bengal is far.", "Whisper it to me", "A wasp flew in", "Avis, can you set an alarm?", "So wisp handles it", ""] {
            assert!(!is_called(no, &words), "{no}");
        }
    }

    /// Runs the listener's check over WAV files at the microphone's rate (WHISP_WAKE_LIVE, a
    /// folder) with the real model (WHISP_WAKE_MODELS, the models folder). A tuning aid: run
    /// with `--ignored --nocapture` and read the lines.
    #[test]
    #[ignore]
    fn wake_check_report() {
        let (Some(models), Some(dir)) = (std::env::var_os("WHISP_WAKE_MODELS"), std::env::var_os("WHISP_WAKE_LIVE")) else { return };
        let stt = checker(Path::new(&models), 0);
        let words: Vec<String> = crate::config::Agent::default().wake_words;
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            let Ok(mut r) = hound::WavReader::open(&f) else { continue };
            let rate = r.spec().sample_rate;
            let audio: Vec<f32> = r.samples::<i16>().map(|x| x.unwrap() as f32 / 32768.0).collect();
            let frame = (rate / 10) as usize;
            let mut gate = Gate::default();
            let (mut open, mut head, mut lines) = (false, None::<Vec<f32>>, Vec::new());
            let started = std::time::Instant::now();
            let mut checks = 0;
            for (i, chunk) in audio.chunks(frame).enumerate() {
                let at = i * frame;
                let mut ready = None;
                if gate.frame(audio::rms(chunk)) {
                    if !open {
                        head = Some(audio[at.saturating_sub((rate as f32 * LEAD_IN) as usize)..at + chunk.len()].to_vec());
                        open = true;
                    } else if let Some(h) = head.as_mut() {
                        h.extend_from_slice(chunk);
                    }
                    if head.as_ref().is_some_and(|h| h.len() as f32 >= rate as f32 * HEAD) {
                        ready = head.take();
                    }
                } else if open {
                    open = false;
                    ready = head.take().filter(|h| h.len() as f32 >= rate as f32 * SHORTEST);
                }
                if let Some(h) = ready {
                    checks += 1;
                    let audio16 = audio::resample(&h, rate, WHISPER_RATE);
                    let hint = vec!["Hey Wisp".to_owned()];
                    let text = stt::join_text(&stt.transcribe(&audio16, &Options { language: "en", words: &hint, vad: false }).unwrap());
                    lines.push(format!("{:>5.1}s {} {text}", at as f32 / rate as f32, if is_called(&text, &words) { "WAKE" } else { "    " }));
                }
            }
            println!("CHECK {} ({checks} checks, {} ms):\n{}", f.display(), started.elapsed().as_millis(), lines.join("\n"));
        }
        stt.unload();
    }
}
