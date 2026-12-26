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
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};

use super::overhear::{Around, Overhear, Said};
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
        sha256: None,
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

/// Finds where each sentence starts, on 100 ms frames, and collects its first seconds.
struct Heads {
    rate: u32,
    /// Recent frame levels; the quietest is the room.
    recent: VecDeque<f32>,
    /// Quiet frames in a row.
    quiet: u32,
    speaking: bool,
    /// The last moments before now, so a sentence's first sound is whole.
    before: VecDeque<f32>,
    head: Option<Vec<f32>>,
}

/// Quieter than this is not a sentence start, however quiet the room (about -56 dBFS). It was
/// 0.004, which a whispered "hey wisp" never reaches at a laptop's microphone; the sound must
/// still stand three times above the room.
const LOUD_ENOUGH: f32 = 0.0015;

/// Quiet frames (100 ms each) that end a sentence. Short, so "Hey Wisp" after a brief pause
/// in other talk is a sentence of its own.
const QUIET_FRAMES: u32 = 3;

impl Heads {
    fn new(rate: u32) -> Self {
        Self { rate: rate.max(1), recent: VecDeque::new(), quiet: 0, speaking: false, before: VecDeque::new(), head: None }
    }

    fn secs(&self, n: usize) -> f32 {
        n as f32 / self.rate as f32
    }

    /// Takes the next frame. A sentence start worth checking, when one is complete: its first
    /// `HEAD` seconds, or all of it if it ended sooner.
    fn push(&mut self, frame: &[f32]) -> Option<Vec<f32>> {
        let level = audio::rms(frame);
        if self.recent.len() >= 100 {
            self.recent.pop_front();
        }
        self.recent.push_back(level);
        let room = self.recent.iter().copied().fold(f32::MAX, f32::min);
        let loud = level > (room * 3.0).max(LOUD_ENOUGH);
        let mut ready = None;
        if loud {
            self.quiet = 0;
            if !self.speaking {
                self.speaking = true;
                let mut h: Vec<f32> = self.before.iter().copied().collect();
                h.extend_from_slice(frame);
                self.head = Some(h);
            } else if let Some(h) = self.head.as_mut() {
                h.extend_from_slice(frame);
            }
        } else {
            self.quiet += 1;
            if let Some(h) = self.head.as_mut() {
                h.extend_from_slice(frame);
            }
            if self.speaking && self.quiet >= QUIET_FRAMES {
                self.speaking = false;
                ready = self.head.take().filter(|h| self.secs(h.len()) >= SHORTEST + self.secs(frame.len()) * QUIET_FRAMES as f32);
            }
        }
        if self.head.as_ref().is_some_and(|h| self.secs(h.len()) >= HEAD) {
            ready = self.head.take();
        }
        self.before.extend(frame.iter().copied());
        let keep = (self.rate as f32 * LEAD_IN) as usize;
        while self.before.len() > keep {
            self.before.pop_front();
        }
        ready
    }

    /// Forgets everything (whisp is listening itself, or has just been called).
    fn reset(&mut self) {
        self.quiet = 0;
        self.speaking = false;
        self.head = None;
    }
}

/// What the microphone hears from the end of the name on, until whisp has the request.
pub struct Capture {
    buffer: SharedBuffer,
    on: Arc<AtomicBool>,
    /// The room before the name, and the name itself: a sample of the caller's voice (16 kHz).
    pub before: Vec<f32>,
    pub name: Vec<f32>,
}

impl Capture {
    /// Sound that comes from no microphone, for tests.
    #[cfg(test)]
    pub fn of(buffer: SharedBuffer) -> Self {
        Capture { buffer, on: Arc::default(), before: Vec::new(), name: Vec::new() }
    }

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

/// The last seconds the microphone heard, at its own rate.
struct Ring {
    rate: u32,
    sound: VecDeque<f32>,
}

impl Ring {
    fn push(&mut self, fresh: &[f32]) {
        self.sound.extend(fresh);
        let keep = (self.rate as f32 * KEPT_S) as usize;
        self.sound.drain(..self.sound.len().saturating_sub(keep));
    }

    /// Up to `BEFORE_S` that ended `ago` samples before now (16 kHz).
    fn before(&self, ago: usize) -> Vec<f32> {
        let end = self.sound.len().saturating_sub(ago);
        let from = end.saturating_sub((self.rate as f32 * BEFORE_S) as usize);
        audio::resample(&self.sound.range(from..end).copied().collect::<Vec<f32>>(), self.rate, WHISPER_RATE)
    }
}

/// The running wake word. Dropping it closes the microphone.
pub struct Listener {
    stop: Arc<AtomicBool>,
    ring: Arc<Mutex<Ring>>,
}

impl Listener {
    /// The last seconds its microphone heard (16 kHz): the room, for a request that starts with the key.
    pub fn room(&self) -> Vec<f32> {
        self.ring.lock().unwrap_or_else(|e| e.into_inner()).before(0)
    }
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

/// The room before a request, for telling its voices apart, and what is kept for it: also the
/// name's sentence, and what came while it was being checked.
const BEFORE_S: f32 = 12.0;
const KEPT_S: f32 = 16.0;
/// The name takes about this long from its first sound.
const NAME_S: f32 = 0.7;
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
    sentence_starts(text).into_iter().any(|from| {
        let words: Vec<&str> = text[from..].split_whitespace().collect();
        (1..=words.len().min(2)).any(|take| names.contains(&squash(&words[..take].join(""))))
    })
}

/// `whisp agent wake-test` prints each check.
pub static SHOW_CHECKS: AtomicBool = AtomicBool::new(false);

/// Asks the checker whether this sentence start (at `rate`) begins with the name.
fn check(stt: &Transcriber, phrases: &[String], head: &[f32], rate: u32) -> Option<String> {
    let audio = audio::resample(head, rate, WHISPER_RATE);
    // The name as a hint, so Whisper spells it the way it is listened for. A whisper is
    // brought up to speaking level first.
    let hint = vec!["Hey Wisp".to_owned()];
    let opts = Options {
        language: "en",
        words: &hint,
        i_use: false,
        vad: false,
    };
    let text = stt::join_text(&stt.transcribe(&audio::leveled(&audio), &opts).ok()?);
    log::debug!("wake check: {text:?}");
    if SHOW_CHECKS.load(Ordering::Relaxed) {
        println!("    heard at a sentence start: \"{}\"", text.trim());
    }
    if !is_called(&text, phrases) {
        return None;
    }
    // Someone said the name. Anyone else's voice saying it is not a call: no chime, no pop-up.
    if let Some(score) = someone_else(&audio) {
        log::info!(
            "wake word heard ({}), but not in your voice (likeness {score:.2}): ignored",
            text.trim()
        );
        if SHOW_CHECKS.load(Ordering::Relaxed) {
            println!("    ✗ the name, but not your voice (likeness {score:.2})");
        }
        return None;
    }
    Some(text)
}

/// The likeness of a sentence start to the user's voiceprint when it is clearly someone else:
/// voiced speech that doesn't match. `None` when it is them, a whisper, or cannot be told (no
/// trusted voiceprint yet, "only my voice" off).
fn someone_else(head: &[f32]) -> Option<f32> {
    if crate::config::live().is_some_and(|c| !c.dictation.only_my_voice) {
        return None;
    }
    let prints = crate::myvoice::trusted_prints()?;
    match crate::myvoice::get()?.now(&prints, head)? {
        (crate::whose::Who::Other, score) => Some(score.unwrap_or(0.0)),
        _ => None,
    }
}

/// Listens on the same microphone for a word to whisp without its name, while `on` (`overhear.rs`).
pub struct Aside {
    pub on: Box<dyn Fn() -> bool + Send>,
    pub around: Arc<Around>,
    pub said: Sender<Said>,
}

/// Starts listening for the wake word. While `busy` is set (whisp is already listening) nothing
/// is checked. Each time the name is heard, a capture goes to `heard`.
pub fn start(stt: Arc<Transcriber>, phrases: &[String], mic: &str, busy: Arc<AtomicBool>, aside: Option<Aside>, heard: Sender<Capture>) -> Result<Listener> {
    let phrases = phrases.to_vec();
    let stop = Arc::new(AtomicBool::new(false));
    let mic = mic.to_owned();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
    let ring = Arc::new(Mutex::new(Ring { rate: WHISPER_RATE, sound: VecDeque::new() }));
    {
        let (stop, ring) = (stop.clone(), ring.clone());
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
            let ring = || ring.lock().unwrap_or_else(|e| e.into_inner());
            ring().rate = rate;
            let mut heads = Heads::new(rate);
            let capturing = Arc::new(AtomicBool::new(false));
            let mut capture: Option<SharedBuffer> = None;
            let frame = (rate / 10) as usize;
            let mut pending: Vec<f32> = Vec::new();
            let mut overhear = Overhear::new(rate);
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                let fresh = raw.drain();
                if fresh.is_empty() {
                    continue;
                }
                ring().push(&fresh);
                if let Some(buffer) = &capture {
                    if capturing.load(Ordering::Relaxed) {
                        buffer.push(&fresh);
                        continue;
                    }
                    // whisp has what it needs: start afresh.
                    capture = None;
                    pending.clear();
                    heads.reset();
                }
                if busy.load(Ordering::Relaxed) {
                    heads.reset();
                    pending.clear();
                } else {
                    pending.extend_from_slice(&fresh);
                }
                let mut ready = Vec::new();
                let aside = aside.as_ref().filter(|a| !busy.load(Ordering::Relaxed) && (a.on)());
                if aside.is_none() {
                    overhear.reset();
                }
                let mut said = None;
                while pending.len() >= frame {
                    let f: Vec<f32> = pending.drain(..frame).collect();
                    // With how much was heard since, to find it again.
                    ready.extend(heads.push(&f).map(|h| (h, pending.len())));
                    if let Some(a) = aside {
                        said = overhear.push(&f, &mut |sound| a.around.look(sound)).or(said);
                    }
                }
                let mut called = None;
                for (h, since) in ready {
                    if called.is_none() {
                        called = check(&stt, &phrases, &h, rate).map(|text| (text, h, since));
                    }
                }
                // With the name in it, it goes the usual way.
                if let (Some(a), Some(said), None) = (aside, said, &called) {
                    let _ = a.said.send(said);
                }
                if let Some((text, head, since)) = called {
                    log::info!("wake word heard ({})", text.trim());
                    let buffer = SharedBuffer::new(rate);
                    // The name starts where the gate opened, a frame earlier at most.
                    let at = |s: f32| ((s * rate as f32) as usize).min(head.len());
                    let (from, to) = (at(LEAD_IN - 0.1), at(LEAD_IN + NAME_S));
                    let before = ring().before(head.len() - from + since);
                    buffer.push(&head[to..]);
                    // What was said after it, also while the check ran.
                    let later = raw.drain();
                    let mut ring = ring();
                    let all = ring.sound.len();
                    buffer.push(&ring.sound.range(all.saturating_sub(since)..).copied().collect::<Vec<f32>>());
                    buffer.push(&later);
                    ring.push(&later);
                    drop(ring);
                    capturing.store(true, Ordering::Relaxed);
                    capture = Some(buffer.clone());
                    heads.reset();
                    pending.clear();
                    let name = audio::resample(&head[from..to], rate, WHISPER_RATE);
                    if heard.send(Capture { buffer, on: capturing.clone(), before, name }).is_err() {
                        break;
                    }
                }
            }
        })?;
    }
    ready_rx.recv().map_err(|_| anyhow!("the wake word's thread ended"))??;
    LISTENING.store(true, Ordering::Relaxed);
    Ok(Listener { stop, ring })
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
    for from in sentence_starts(text) {
        let words: Vec<&str> = text[from..].split_whitespace().collect();
        // The word is within the sentence's first three words; try the longest stretch first.
        for take in (1..=words.len().min(3)).rev() {
            let front = squash(&words[..take].join(""));
            if names.contains(&front) {
                let rest = words[take..].join(" ");
                return Some(rest.trim_start_matches([',', '.', '!', '?', ' ']).to_owned());
            }
        }
    }
    None
}

/// The request after a wake the name check already confirmed. The whole sentence goes through
/// the bigger model without the name as a hint, so it can come back spelled as something close
/// ("Hey Lisp, …", "Hey Swiss, …", "Wiz, …"): that counts as the name too. `None` when nothing
/// at a sentence start is the name or close to it.
pub fn request(text: &str, phrases: &[String]) -> Option<String> {
    strip(text, phrases).or_else(|| near_name(text))
}

/// What comes in front of the name ("Hey Wisp").
const GREETINGS: [&str; 6] = ["hey", "hi", "ok", "okay", "hello", "a"];

/// Real words that sound like the name but start ordinary sentences ("Wish me luck").
const NOT_THE_NAME: [&str; 12] = ["with", "wish", "was", "wise", "whip", "list", "risk", "this", "his", "whisper", "west", "wasp"];

fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase()
}

/// Whether a word could be Whisper's spelling of the name.
fn sounds_like_name(word: &str) -> bool {
    let w = squash(word);
    (3..=6).contains(&w.chars().count()) && ["wisp", "whisp"].iter().any(|n| distance(&w, n) <= 2)
}

/// Edit distance between two short words.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let here = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(here + 1);
            prev = here;
        }
    }
    row[b.len()]
}

fn near_name(text: &str) -> Option<String> {
    let rest = |words: &[&str]| words.join(" ").trim_start_matches([',', '.', '!', '?', ' ']).to_owned();
    for from in sentence_starts(text) {
        let words: Vec<&str> = text[from..].split_whitespace().collect();
        let Some(first) = words.first() else { continue };
        let first = squash(first);
        if GREETINGS.contains(&first.as_str()) && words.len() >= 2 && sounds_like_name(words[1]) {
            return Some(rest(&words[2..]));
        }
        if sounds_like_name(&first) && !NOT_THE_NAME.contains(&first.as_str()) {
            return Some(rest(&words[1..]));
        }
    }
    None
}

/// Where each sentence in `text` starts (byte offsets): the start, and after each ". ", "? ",
/// "! ". The name often comes right after something else said ("What time is it? Hey Wisp").
fn sentence_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    let mut after_end = false;
    for (i, c) in text.char_indices() {
        if after_end && c.is_whitespace() {
            starts.push(i);
        }
        after_end = matches!(c, '.' | '?' | '!');
    }
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_sentence_start_is_handed_over_once() {
        let mut h = Heads::new(1_000);
        let quiet = vec![0.001f32; 100];
        let loud: Vec<f32> = (0..100).map(|i| if i % 2 == 0 { 0.05 } else { -0.05 }).collect();
        for _ in 0..20 {
            assert!(h.push(&quiet).is_none(), "a quiet room");
        }
        // "Hey wisp" (0.8 s), a 0.3 s pause, then a long sentence.
        let mut got = Vec::new();
        for _ in 0..8 {
            got.extend(h.push(&loud));
        }
        for _ in 0..3 {
            got.extend(h.push(&quiet));
        }
        assert_eq!(got.len(), 1, "the short sentence ended with the pause");
        assert!((got[0].len() as f32 / 1_000.0 - (0.3 + 0.8 + 0.3)).abs() < 0.01, "lead-in, sentence, pause");
        let mut long = Vec::new();
        for _ in 0..40 {
            long.extend(h.push(&loud));
        }
        assert_eq!(long.len(), 1, "a long sentence is checked once, at its start");
        assert!((long[0].len() as f32 / 1_000.0 - HEAD).abs() < 0.11);
        for _ in 0..2 {
            assert!(h.push(&quiet).is_none(), "a short breath does not start a new sentence");
        }
        assert!(h.push(&loud).is_none());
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
        assert_eq!(strip("What time is it? Hey Wisp, open notes.", &words).as_deref(), Some("open notes."), "a new sentence may start with it");
    }

    #[test]
    fn a_name_whisper_spelled_differently_still_counts() {
        let words = vec!["wisp".to_owned(), "whisp".to_owned(), "hey wisp".to_owned()];
        assert_eq!(request("Hey Lisp, on Teams send Asha 'hi'.", &words).as_deref(), Some("on Teams send Asha 'hi'."));
        assert_eq!(request("Hey Swiss on Teams send Asha hi", &words).as_deref(), Some("on Teams send Asha hi"));
        assert_eq!(request("Hey, Wisp, on Teams send Asha hi", &words).as_deref(), Some("on Teams send Asha hi"));
        assert_eq!(request("Wiz, open notes.", &words).as_deref(), Some("open notes."));
        assert_eq!(request("Hey whisk.", &words).as_deref(), Some(""));
        // Still not a request: ordinary sentences.
        assert_eq!(request("Wish me luck for the demo.", &words), None);
        assert_eq!(request("Please whisper it to me slowly", &words), None);
        assert_eq!(request("Hey, can you check this?", &words), None);
        assert_eq!(request("On Teams send Asha hi", &words), None);
    }

    #[test]
    fn only_the_name_at_the_start_counts_as_a_call() {
        let words = vec!["wisp".to_owned(), "whisp".to_owned(), "hey wisp".to_owned()];
        for yes in ["Hey Wisp. What time is it?", "Hey, Whisp!", "Wisp, open notes", "Okay wisp play music", "hey wisp's", "What time is it? Hey Wisp."] {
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
            let mut heads = Heads::new(rate);
            // A second of quiet room first, as a real microphone has.
            let mut seed = 7u32;
            let mut audio_in: Vec<f32> = (0..rate).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.002 - 0.001 }).collect();
            audio_in.extend(audio);
            let mut lines = Vec::new();
            let started = std::time::Instant::now();
            let mut checks = 0;
            for (i, chunk) in audio_in.chunks(frame).enumerate() {
                if let Some(h) = heads.push(chunk) {
                    checks += 1;
                    let audio16 = audio::resample(&h, rate, WHISPER_RATE);
                    let hint = vec!["Hey Wisp".to_owned()];
                    let text = stt::join_text(&stt.transcribe(&audio16, &Options { language: "en", words: &hint, i_use: false, vad: false }).unwrap());
                    lines.push(format!("{:>5.1}s {} {text}", i as f32 / 10.0 - 1.0, if is_called(&text, &words) { "WAKE" } else { "    " }));
                }
            }
            println!("CHECK {} ({checks} checks, {} ms):\n{}", f.display(), started.elapsed().as_millis(), lines.join("\n"));
        }
        stt.unload();
    }
}
