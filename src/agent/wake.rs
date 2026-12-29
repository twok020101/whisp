//! The wake word: say "wisp" and whisp listens, no key needed.
//!
//! A level gate finds where you start saying something, and the first two seconds of it go to a
//! small Whisper model (base.en, about 60 MB) on the Mac, which is asked whether they start
//! with the name. In an office nobody waits for quiet before they say it, so the name is also
//! looked for by its shape in running talk (`called.rs`): the second that ends with a vowel, a
//! hiss and a stop. When the small model isn't sure of the name, the bigger one that reads the
//! requests decides. An idle room costs next to nothing, talk costs one short check per sentence,
//! and an office that talks all day at most one in two seconds. Nothing leaves the Mac.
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

use super::called::{Budget, Found, Hiss, Levels};
use super::overhear::{Around, Overhear, Said};
use super::owner::{Is, Owner, Print};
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
        sha256: crate::models::known(MODEL),
    }
}

pub fn installed(models_dir: &Path) -> bool {
    std::fs::metadata(models_dir.join(MODEL)).is_ok_and(|m| m.len() >= 50_000_000)
}

/// The model that checks each sentence's start, loaded on first use and freed after
/// `unload_after_minutes` idle like the main one.
pub fn checker(models_dir: &Path, unload_after_minutes: u32) -> Arc<Transcriber> {
    let t = Arc::new(Transcriber::new(models_dir.join(MODEL), models_dir.join("none"), unload_after_minutes).first_try_only());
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
    /// The room before the name (16 kHz, up to 12 s): who else was talking.
    pub before: Vec<f32>,
    /// The name itself, from its first sound to its end (16 kHz): a sample of the caller's voice.
    pub name: Vec<f32>,
    /// All that microphone hears, and where in it `buffer` begins.
    all: Option<(Arc<Mutex<Ring>>, usize)>,
}

/// The same microphone after the request. The name counts there again, unlike while it was asked.
pub struct Along {
    buffer: SharedBuffer,
    all: Option<(Arc<Mutex<Ring>>, usize)>,
}

impl Along {
    /// The capture's sound as it goes on, up to now.
    pub fn hear(&self) -> SharedBuffer {
        if let Some((ring, from)) = &self.all {
            let ring = ring.lock().unwrap_or_else(|e| e.into_inner());
            self.buffer.push(&ring.between(from + self.buffer.len(), ring.end));
        }
        self.buffer.clone()
    }
}

impl Capture {
    /// Sound that comes from no microphone, for tests.
    #[cfg(test)]
    #[allow(dead_code)]
    pub fn of(buffer: SharedBuffer) -> Self {
        Capture { buffer, on: Arc::default(), before: Vec::new(), name: Vec::new(), all: None }
    }

    pub fn buffer(&self) -> SharedBuffer {
        self.buffer.clone()
    }

    /// whisp has the request, and listens on: its sound so far (16 kHz), and what comes after it.
    pub fn go_on(mut self) -> (Vec<f32>, Along) {
        self.on.store(false, Ordering::Relaxed);
        let heard = audio::resample(&self.buffer.copy_from(0), self.buffer.rate, WHISPER_RATE);
        (heard, Along { buffer: self.buffer.clone(), all: self.all.take() })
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
    /// Samples heard since the microphone opened: where `sound` ends.
    end: usize,
}

impl Ring {
    fn push(&mut self, fresh: &[f32]) {
        self.sound.extend(fresh);
        self.end += fresh.len();
        let keep = (self.rate as f32 * KEPT_S) as usize;
        self.sound.drain(..self.sound.len().saturating_sub(keep));
    }

    /// The sound between two moments (samples since the microphone opened), as far as it is kept.
    fn between(&self, from: usize, to: usize) -> Vec<f32> {
        let first = self.end - self.sound.len();
        let (a, b) = (from.clamp(first, self.end) - first, to.clamp(first, self.end) - first);
        self.sound.range(a..b.max(a)).copied().collect()
    }

    /// Up to `BEFORE_S` that ended at `to`, at 16 kHz.
    fn before(&self, to: usize) -> Vec<f32> {
        let long = (self.rate as f32 * BEFORE_S) as usize;
        audio::resample(&self.between(to.saturating_sub(long), to), self.rate, WHISPER_RATE)
    }
}

/// The running wake word. Dropping it closes the microphone.
pub struct Listener {
    stop: Arc<AtomicBool>,
    ring: Arc<Mutex<Ring>>,
}

impl Listener {
    /// The last 12 s its microphone heard (16 kHz): the room, for a request that starts with
    /// the key. It goes on while whisp listens or speaks.
    pub fn room(&self) -> Vec<f32> {
        let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        ring.before(ring.end)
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

/// The room before a request, for telling its voices apart; and what is kept for it: also the
/// name's sentence, and what came while it was being checked.
const BEFORE_S: f32 = 12.0;
const KEPT_S: f32 = 16.0;
/// The name takes about this long from its first sound, when its end cannot be found.
const NAME_S: f32 = 0.7;
/// A look at sound that ended longer ago than this is dropped: the model was busy, and a name
/// said back then is no call any more.
const STALE_S: f32 = 1.5;
/// Less of the name than this tells nothing about whose voice it is.
const TELLS_S: f32 = 0.5;
/// Audio from before the gate opened that the check still gets, so a word's start is whole.
const LEAD_IN: f32 = 0.3;
/// How much of a sentence's start is checked for the name.
const HEAD: f32 = 2.0;
/// A start shorter than this is a cough or a click, not worth a check.
const SHORTEST: f32 = 0.4;

/// Whether the name is called in this text: a sentence starts with the configured words or the
/// ways Whisper spells "wisp", or "hey wisp" stands anywhere in it. Stricter than `strip`, since
/// it runs on everything said near the Mac ("West Bengal", "whisper it" are not calls).
pub fn is_called(text: &str, phrases: &[String]) -> bool {
    if greeted(text).is_some() {
        return true;
    }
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

/// The two speech models that know the name.
pub struct Ears {
    /// The small one that listens all day.
    pub checker: Arc<Transcriber>,
    /// The one that reads the request. It is asked when the small one isn't sure of the name.
    pub bigger: Arc<Transcriber>,
}

/// What a model wrote for some sound.
struct Wrote {
    text: String,
    /// Each word of it, and how sure the model was of that word.
    words: Vec<(String, f32)>,
}

/// What a model writes for some sound (16 kHz), with the name as a hint or without.
fn read(stt: &Transcriber, sound: &[f32], hint: bool) -> Option<Wrote> {
    // The name as a hint, so Whisper spells it the way it is listened for. A whisper is
    // brought up to speaking level first.
    let words = if hint { vec![stt::WAKE_HINT.to_owned()] } else { Vec::new() };
    let opts = Options { language: "en", words: &words, i_use: false, vad: false };
    let pieces = stt.transcribe(&audio::leveled(sound), &opts).ok()?;
    Some(Wrote { text: stt::join_text(&pieces), words: pieces.into_iter().flat_map(|p| p.words).collect() })
}

/// Whether the checker is sure enough of the name it wrote to be believed. With the name as a
/// hint it also writes "Hey Wisp" for "Hey Vishesh" and "Hi Vishwas", but then it is seldom sure.
///
/// How sure it must be depends on what stands before the name. "Okay Wisp" is not what the hint
/// says, so there the "okay" was heard and less will do. The name alone is a single short word,
/// and "Lisp is an old language" came out as one with 0.91.
fn sure_enough(words: &[(String, f32)], phrases: &[String]) -> bool {
    let said: Vec<String> = words.iter().map(|w| squash(&w.0)).collect();
    let phrases: Vec<String> = phrases.iter().map(|p| squash(p)).collect();
    (0..said.len()).any(|i| {
        let sure = words[i].1;
        let before = i.checked_sub(1).map_or("", |b| said[b].as_str());
        if NAMES.contains(&said[i].as_str()) {
            return match before {
                "hey" | "hi" => sure >= SURE,
                "ok" | "okay" => sure >= SURE_AFTER_OKAY,
                _ => sure >= SURE_ALONE,
            };
        }
        // Other words somebody chose to call it by. The hint doesn't name them.
        phrases.contains(&said[i]) && sure >= SURE_ALONE || i > 0 && phrases.contains(&format!("{before}{}", said[i])) && sure * words[i - 1].1 >= SURE
    })
}

/// Chosen on made-up voices (docs/hearing-you.md, "Measured"). In simulated offices 136 of 140 real
/// "Hey Wisp"s came with 0.85 or more.
const SURE: f32 = 0.85;
const SURE_AFTER_OKAY: f32 = 0.6;
const SURE_ALONE: f32 = 0.9;

/// Whether the bigger model heard the name too. It gets no hint, so it writes the name only when
/// that is what it heard: "Hey Vicious!", "Hi, Bishop." and "Lisp is an old language." for what
/// the checker took for it. "A whisp, open Slack" is the name with its greeting misheard.
fn heard_too(text: &str, phrases: &[String]) -> bool {
    is_called(text, phrases) || text.split_whitespace().any(|w| NAMES.contains(&squash(w).as_str()))
}

/// Asks the checker whether the name is called in this sound (at `rate`): a sentence start, or
/// `in_talk` a second of running talk that ends the way the name does.
fn check(ears: &Ears, phrases: &[String], sound: &[f32], rate: u32, in_talk: bool) -> Checked {
    let sound = audio::resample(sound, rate, WHISPER_RATE);
    let show = SHOW_CHECKS.load(Ordering::Relaxed);
    let Some(Wrote { text, words }) = read(&ears.checker, &sound, true) else { return Checked::Unsure };
    log::debug!("wake check: \"{}\"", crate::logfile::private(&text));
    if show {
        println!("    heard {}: \"{}\"", if in_talk { "in running talk" } else { "at a sentence start" }, text.trim());
    }
    if !is_called(&text, phrases) {
        return Checked::No;
    }
    let sure = sure_enough(&words, phrases);
    if sure && !in_talk {
        return Checked::Called(text);
    }
    // With the hint the checker also writes the name for another name, or over a second of
    // somebody's Hindi. Without it, both models write what is there.
    let (model, who) = if sure { (&ears.checker, "a second look") } else { (&ears.bigger, "the bigger model") };
    let Some(plain) = read(model, &sound, false).map(|w| w.text) else { return Checked::Unsure };
    let called = if sure { sounds_called(&plain) } else { heard_too(&plain, phrases) };
    if called {
        return Checked::Called(text);
    }
    // What it wrote are somebody's words that weren't for whisp: not for the log.
    log::info!("the name may have been said ({}), but {who} heard something else: ignored", crate::logfile::private(text.trim()));
    if show {
        println!("    ✗ {who} wrote \"{}\" without the hint", plain.trim());
    }
    Checked::Unsure
}

/// What a check came to.
enum Checked {
    /// The name is called: what Whisper wrote.
    Called(String),
    /// It wrote something else.
    No,
    /// It wrote the name with the hint, and nothing like it was heard without; or could not read: no
    /// call, and the sentence start that may follow is still worth its own check.
    Unsure,
}

/// Whether a sentence start was read already: a look in running talk that found no name began
/// by the sentence's start and ended well into it, which is where its name would be.
fn read_already(head: &Look, read: &VecDeque<(usize, usize)>, rate: u32) -> bool {
    let (by, into) = ((0.4 * rate as f32) as usize, (0.7 * rate as f32) as usize);
    read.iter().any(|(from, to)| *from <= head.from + by && *to >= head.from + into)
}

/// Whether what Whisper wrote without the hint could be the name. It writes "Hey, Whis.",
/// "Hey, Wiz!", "Hey, wait.", in a loud room "Hey, Liz." or "Okay, listen." for it: a greeting
/// will do, or the name. For the "बस दो minute" it took for the name with the hint, it writes
/// "That was the one."
fn sounds_called(text: &str) -> bool {
    let words: Vec<String> = text.split_whitespace().map(squash).filter(|w| !w.is_empty()).collect();
    words.iter().any(|w| NAMES.contains(&w.as_str()) || GREETINGS[..5].contains(&w.as_str())) || words.windows(2).any(|w| w[0] == "a" && sounds_like_name(&w[1]))
}

/// How unlike the user's voiceprint the name's own sound is (16 kHz), when that can be told:
/// half a second of it with a voice in it, and clearly another's. `None` when it is them, may be
/// them, is a whisper, or cannot be told (no trusted voiceprint yet, "only my voice" off): in
/// doubt it is a call, and whoever says what follows is judged by that, with more to go by.
/// Only the name is compared, so a colleague talking before or after it doesn't count.
fn someone_else(name: &[f32]) -> Option<f32> {
    if crate::config::live().is_some_and(|c| !c.dictation.only_my_voice) {
        return None;
    }
    let secs = name.len() as f32 / WHISPER_RATE as f32;
    let voiced = crate::whose::voicing(&crate::focus::high_passed(name)).into_iter().filter(|v| *v > VOICED).count();
    if secs < TELLS_S || voiced < VOICED_FRAMES {
        return None;
    }
    let prints = crate::myvoice::trusted_prints()?;
    not_theirs(&crate::myvoice::get()?.voice(name)?, secs, prints)
}

/// A frame (20 ms) that repeats itself this well has a pitch; a name with fewer such frames is
/// whispered, and a whisper is like nobody's print.
const VOICED: f32 = 0.6;
const VOICED_FRAMES: usize = 6;

/// The likeness of a voice heard for `secs` to the user's prints, when it is clearly not theirs.
fn not_theirs(voice: &[f32], secs: f32, prints: Vec<Vec<f32>>) -> Option<f32> {
    // Learnt over many recordings: as good as half a minute of speech.
    let owner = Owner { them: prints.into_iter().map(|voice| Print { voice, speech_s: 30.0 }).collect(), room: Vec::new(), level: None };
    (owner.is(voice, secs) == Is::Another).then(|| owner.compare(voice, secs).0.unwrap_or(0.0))
}

/// Sound that may have the name in it, worth a run of the model (samples since the microphone opened).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    from: usize,
    to: usize,
    /// Where the name is, when it was found by its shape in running talk. A sentence start has none.
    name: Option<(usize, usize)>,
}

impl Look {
    /// `tenth`: samples in 10 ms.
    fn in_talk(found: Found, tenth: usize) -> Self {
        Self { from: found.look.0 * tenth, to: found.look.1 * tenth, name: Some((found.name.0 * tenth, found.name.1 * tenth)) }
    }

    /// Where the name is in it. A sentence start has it at its front (after the lead-in) when
    /// the text starts with it, `first`, and else at its end; its hiss places it better, when one
    /// was found there (`lately`: where the last few names may have been).
    fn name(&self, first: bool, lately: &[(usize, usize)], rate: u32) -> (usize, usize) {
        if let Some(name) = self.name {
            return name;
        }
        let secs = |s: f32| (s * rate as f32) as usize;
        let mut inside = lately.iter().filter(|n| n.0 >= self.from.saturating_sub(secs(0.1)) && n.1 <= self.to);
        let by_hiss = if first { inside.find(|n| n.0 <= self.from + secs(LEAD_IN + 0.3)) } else { inside.last() };
        match by_hiss {
            Some(name) => *name,
            None if first => ((self.from + secs(LEAD_IN - 0.1)).min(self.to), (self.from + secs(LEAD_IN + NAME_S)).min(self.to)),
            None => (self.to.saturating_sub(secs(NAME_S + 0.3)).max(self.from), self.to.saturating_sub(secs(0.3)).max(self.from)),
        }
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
pub fn start(ears: Ears, phrases: &[String], mic: &str, busy: Arc<AtomicBool>, aside: Option<Aside>, heard: Sender<Capture>) -> Result<Listener> {
    let phrases = phrases.to_vec();
    let stop = Arc::new(AtomicBool::new(false));
    let mic = mic.to_owned();
    let ring = Arc::new(Mutex::new(Ring { rate: WHISPER_RATE, sound: VecDeque::new(), end: 0 }));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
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
            let all = ring.clone();
            let ring = || ring.lock().unwrap_or_else(|e| e.into_inner());
            ring().rate = rate;
            let mut heads = Heads::new(rate);
            let capturing = Arc::new(AtomicBool::new(false));
            let mut capture: Option<SharedBuffer> = None;
            let frame = (rate / 10) as usize;
            let mut pending: Vec<f32> = Vec::new();
            let mut overhear = Overhear::new(rate);
            // The levels see every sample the ring gets, so a frame of theirs is a place in it.
            let (mut levels, mut hiss, mut budget) = (Levels::new(rate), Hiss::new(), Budget::default());
            let tenth = levels.frame();
            // Where the last few names may have been, looked at or not.
            let mut lately: VecDeque<(usize, usize)> = VecDeque::new();
            // The looks in running talk that found no name, for a few seconds.
            let mut read: VecDeque<(usize, usize)> = VecDeque::new();
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                let fresh = raw.drain();
                if fresh.is_empty() {
                    continue;
                }
                ring().push(&fresh);
                budget.earn(fresh.len() as f32 / rate as f32);
                let mut looks = Vec::new();
                levels.push(&fresh, &mut |level| looks.extend(hiss.push(level).map(|f| Look::in_talk(f, tenth))));
                if let Some(buffer) = &capture {
                    if capturing.load(Ordering::Relaxed) {
                        buffer.push(&fresh);
                        continue;
                    }
                    // whisp has what it needs: start afresh.
                    capture = None;
                    pending.clear();
                    heads.reset();
                    lately.clear();
                    looks.clear();
                }
                if busy.load(Ordering::Relaxed) {
                    heads.reset();
                    pending.clear();
                    looks.clear();
                } else {
                    pending.extend_from_slice(&fresh);
                }
                let end = ring().end;
                lately.extend(looks.iter().filter_map(|l| l.name));
                while lately.front().is_some_and(|n| end - n.1 > (KEPT_S * rate as f32 / 4.0) as usize) {
                    lately.pop_front();
                }
                while read.front().is_some_and(|r| end - r.1 > (KEPT_S * rate as f32 / 4.0) as usize) {
                    read.pop_front();
                }
                let aside = aside.as_ref().filter(|a| !busy.load(Ordering::Relaxed) && (a.on)());
                if aside.is_none() {
                    overhear.reset();
                }
                let mut said = None;
                while pending.len() >= frame {
                    let f: Vec<f32> = pending.drain(..frame).collect();
                    // `pending` ends where the ring does, so this is where the sentence start is.
                    let to = end - pending.len();
                    looks.extend(heads.push(&f).map(|h| Look { from: to.saturating_sub(h.len()), to, name: None }));
                    if let Some(a) = aside {
                        said = overhear.push(&f, &mut |sound| a.around.look(sound)).or(said);
                    }
                }
                // One at a time, the oldest first. What the model has no time for is dropped
                // (it ran long, or the room is over its budget), never kept for later.
                looks.sort_by_key(|l| l.to);
                let mut called = None;
                for look in looks {
                    let keep = if look.name.is_some() { 0.0 } else { 1.0 };
                    let known = look.name.is_none() && read_already(&look, &read, rate);
                    if called.is_some() || known || end - look.to > (STALE_S * rate as f32) as usize || !budget.spend(keep) {
                        continue;
                    }
                    let sound = ring().between(look.from, look.to);
                    let text = match check(&ears, &phrases, &sound, rate, look.name.is_some()) {
                        Checked::Called(text) => text,
                        Checked::No => {
                            if look.name.is_some() {
                                read.push_back((look.from, look.to));
                            }
                            continue;
                        }
                        Checked::Unsure => continue,
                    };
                    // Whose voice the name is in, by the name alone.
                    let lately: Vec<(usize, usize)> = lately.iter().copied().collect();
                    let (from, to) = look.name(starts_with_name(&text, &phrases), &lately, rate);
                    let name = audio::resample(&ring().between(from, to), rate, WHISPER_RATE);
                    if let Some(score) = someone_else(&name) {
                        log::info!("wake word heard ({}), but not in your voice (likeness {score:.2}): ignored", crate::logfile::private(text.trim()));
                        if SHOW_CHECKS.load(Ordering::Relaxed) {
                            println!("    ✗ the name, but not your voice (likeness {score:.2})");
                        }
                        continue;
                    }
                    called = Some((text, from, to, name));
                }
                // With the name in it, it goes the usual way.
                if let (Some(a), Some(said), None) = (aside, said, &called) {
                    let _ = a.said.send(said);
                }
                if let Some((text, from, to, name)) = called {
                    log::info!("wake word heard ({})", crate::logfile::private(text.trim()));
                    let buffer = SharedBuffer::new(rate);
                    // What was said after the name, also while the checks ran, is in the ring
                    // and in `raw` still: "Hey Wisp, open Slack" in one breath loses nothing.
                    let later = raw.drain();
                    levels.push(&later, &mut |level| {
                        hiss.push(level);
                    });
                    let mut ring = ring();
                    ring.push(&later);
                    buffer.push(&ring.between(to, ring.end));
                    let before = ring.before(from);
                    drop(ring);
                    capturing.store(true, Ordering::Relaxed);
                    capture = Some(buffer.clone());
                    heads.reset();
                    pending.clear();
                    if heard.send(Capture { buffer, on: capturing.clone(), before, name, all: Some((all.clone(), to)) }).is_err() {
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

/// Whether what the checker wrote starts with the name, so the name is at the sound's front.
fn starts_with_name(text: &str, phrases: &[String]) -> bool {
    let first = text.split_inclusive(['.', '?', '!', '।']).next().unwrap_or(text);
    is_called(first, phrases) && greeted(first).is_none_or(|(at, _)| first[..at].trim().is_empty())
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
    // After a colleague's words: "…the report on Monday hey wisp open Slack".
    greeted(text).map(|(_, end)| text[end..].trim_start_matches([',', '.', '!', '?', ' ']).to_owned())
}

/// What is said to the name to call it, and how the checker spells the name itself.
const CALLS: [&str; 4] = ["hey", "hi", "ok", "okay"];
const NAMES: [&str; 5] = ["wisp", "whisp", "wispr", "whispr", "wisps"];

/// Where "hey wisp" stands in what was written, wherever that is: where it begins and where
/// the words after it do (byte offsets). With a colleague's words before it Whisper writes no
/// full stop: "…the report on Monday hey wisp open Slack". The name without its greeting in
/// the middle is talk about it ("so wisp handles it"), and "he whispered", "West Bengal" and
/// "a wasp" are not the name at all.
fn greeted(text: &str) -> Option<(usize, usize)> {
    let mut words: Vec<(usize, usize, String)> = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        if !c.is_whitespace() {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            words.push((s, i, squash(&text[s..i])));
        }
    }
    words.windows(2).find(|w| CALLS.contains(&w[0].2.as_str()) && NAMES.contains(&w[1].2.as_str())).map(|w| (w[0].0, w[1].1))
}

/// The request after a wake the name check already confirmed. The whole sentence goes through
/// the bigger model without the name as a hint, so it can come back spelled as something close
/// ("Hey Lisp, …", "Hey Swiss, …", "Wiz, …"): that counts as the name too. `None` when nothing
/// at a sentence start is the name or close to it.
pub fn request(text: &str, phrases: &[String]) -> Option<String> {
    strip(text, phrases).or_else(|| near_name(text))
}

/// The request when the bigger model left the name out of it: "Open the budget sheet and tell me
/// the total." came back whole for "Hey Wisp, open the budget sheet…". What made the listener stop
/// is a greeting and a hiss, and in a false wake both are words of somebody's sentence ("Hey, what's
/// up?", "They whisper all day", "है इस पर"). So this is only for words that begin with neither, nor
/// with one that sounds like the name.
pub fn nameless(text: &str) -> Option<String> {
    let front: Vec<String> = text.split_whitespace().map(squash).filter(|w| !w.is_empty()).take(FRONT_WORDS).collect();
    let said = front.len() == FRONT_WORDS && !front.iter().any(|w| GREETINGS[..5].contains(&w.as_str()) || hisses(w) || sounds_like_name(w));
    said.then(|| text.trim().to_owned())
}

/// "Hey Wisp" takes as long as two or three short words.
const FRONT_WORDS: usize = 3;

/// Whether a word may have the name's hiss in it, by its letters: one that ends the word or runs
/// into a stop ("was", "which", "whisper"), not one that opens into a vowel ("send"). Hindi letters
/// don't tell the two apart, and in another script (Whisper writes some Hindi the Urdu way) nothing
/// is known, so there it may.
fn hisses(word: &str) -> bool {
    if !word.is_ascii() {
        return word.contains(['स', 'श', 'ष', 'ज', 'झ', 'च', 'छ']) || !word.chars().all(|c| ('\u{900}'..='\u{97f}').contains(&c));
    }
    // "Whose" and "nice" end with it too.
    let spoken = word.strip_suffix('e').unwrap_or(word).as_bytes();
    let soft = |i: usize| matches!(spoken.get(i), None | Some(b'e' | b'i' | b'y'));
    let stops = |i: usize| match spoken.get(i) {
        None | Some(b'p' | b'b' | b't' | b'd' | b'k' | b'g' | b'q') => true,
        Some(b'c') => !soft(i + 1),
        _ => false,
    };
    (0..spoken.len()).any(|i| match spoken[i] {
        b's' | b'z' | b'x' => stops(i + 1),
        b'h' => i > 0 && matches!(spoken[i - 1], b's' | b'c') && stops(i + 1),
        b'c' => spoken.len() == i + 1 && word.ends_with('e'),
        _ => false,
    })
}

/// What comes in front of the name ("Hey Wisp").
const GREETINGS: [&str; 6] = ["hey", "hi", "ok", "okay", "hello", "a"];

/// Real words that sound like the name but start ordinary sentences ("Wish me luck", "Hey, this is
/// blocked").
const NOT_THE_NAME: [&str; 16] = ["with", "wish", "was", "wise", "whip", "list", "risk", "this", "his", "whisper", "west", "wasp", "which", "whose", "whos", "miss"];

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
        let like_it = |w: &str| sounds_like_name(w) && !NOT_THE_NAME.contains(&squash(w).as_str());
        if GREETINGS.contains(&first.as_str()) && words.len() >= 2 && like_it(words[1]) {
            return Some(rest(&words[2..]));
        }
        // "Hey, who is? Can you change…" is how the bigger model writes it most often when it
        // can't make it out, and "He wisps.": no sentences of anybody's.
        if words.len() >= 3 && GREETINGS.contains(&first.as_str()) && words[2].ends_with(['?', '.', '!', ',']) && like_it(&words[1..3].concat()) {
            return Some(rest(&words[3..]));
        }
        if first == "he" && words.len() >= 2 && NAMES.contains(&squash(words[1]).as_str()) {
            return Some(rest(&words[2..]));
        }
        if like_it(&first) {
            return Some(rest(&words[1..]));
        }
    }
    None
}

/// Where each sentence in `text` starts (byte offsets): the start, and after each ". ", "? ",
/// "! " and the Hindi "। ". The name often comes right after something else said ("What time
/// is it? Hey Wisp").
fn sentence_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    let mut after_end = false;
    for (i, c) in text.char_indices() {
        if after_end && c.is_whitespace() {
            starts.push(i);
        }
        after_end = matches!(c, '.' | '?' | '!' | '।' | '॥');
    }
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_a_request_its_microphone_is_heard_on_and_looks_for_the_name_again() {
        let ring = Arc::new(Mutex::new(Ring { rate: WHISPER_RATE, sound: VecDeque::new(), end: 0 }));
        // The name ended at 0.1 s; the wake word's thread gives both the same sound for as long as it is `on`.
        let sound: Vec<f32> = (0..4_800).map(|i| i as f32).collect();
        ring.lock().unwrap().push(&sound[..3_200]);
        let (buffer, on) = (SharedBuffer::new(WHISPER_RATE), Arc::new(AtomicBool::new(true)));
        buffer.push(&sound[1_600..3_200]);
        let capture = Capture { buffer, on: on.clone(), before: vec![], name: vec![], all: Some((ring.clone(), 1_600)) };
        let (heard, along) = capture.go_on();
        assert_eq!((heard.as_slice(), on.load(Ordering::Relaxed)), (&sound[1_600..3_200], false));
        assert_eq!(along.hear().len(), 1_600, "nothing twice");
        ring.lock().unwrap().push(&sound[3_200..]);
        assert_eq!(along.hear().copy_from(0), sound[1_600..], "and nothing left out");
    }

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
    fn a_name_the_checker_is_not_sure_of_is_not_taken_at_its_word() {
        let phrases = vec!["wisp".to_owned(), "whisp".to_owned(), "hey wisp".to_owned()];
        let sure = |said: &[(&str, f32)]| sure_enough(&said.iter().map(|(w, p)| (w.to_string(), *p)).collect::<Vec<_>>(), &phrases);
        // Said clearly, and in a loud office.
        assert!(sure(&[("Hey", 0.98), ("Wisp,", 0.95), ("open", 0.9), ("Slack.", 0.7)]));
        assert!(sure(&[("report", 0.8), ("on", 0.9), ("Monday.", 0.9), ("Hey", 0.6), ("Wisp.", 0.87)]));
        assert!(sure(&[("Okay", 0.4), ("Wisp.", 0.7)]));
        assert!(sure(&[("Wisp,", 0.93), ("play", 0.9), ("some", 0.9), ("music.", 0.9)]));
        // "Hey, wisdom tooth", "Hi Vishwas", "Okay, wise choice", "Risk is low".
        assert!(!sure(&[("Hey", 0.9), ("Wisp.", 0.82)]));
        assert!(!sure(&[("Hi", 0.9), ("Wisp.", 0.55)]));
        assert!(!sure(&[("Okay,", 0.9), ("Wisp", 0.45), ("choice.", 0.3)]));
        assert!(!sure(&[("Wisp", 0.79), ("is", 0.99), ("low.", 0.9)]));
        assert!(!sure(&[]), "nothing to go by");
        // A name of somebody's own.
        let own = vec!["hey jarvis".to_owned(), "computer".to_owned()];
        let sure = |said: &[(&str, f32)]| sure_enough(&said.iter().map(|(w, p)| (w.to_string(), *p)).collect::<Vec<_>>(), &own);
        assert!(sure(&[("Hey,", 0.95), ("Jarvis!", 0.95)]) && sure(&[("Computer,", 0.95), ("stop.", 0.9)]));
        assert!(!sure(&[("Hey,", 0.95), ("Jarvis!", 0.6)]) && !sure(&[("Computer", 0.5)]));
    }

    #[test]
    fn the_bigger_model_has_the_last_word_on_a_doubtful_name() {
        let phrases = vec!["wisp".to_owned(), "whisp".to_owned(), "hey wisp".to_owned()];
        for yes in ["Hey, wisp, open slide.", "A whisp closed the door.", "Okay, Wisp.", "Wisp. Play some."] {
            assert!(heard_too(yes, &phrases), "{yes}");
        }
        for no in ["Hey Vicious!", "Hi, Bishop.", "Hey Whiskey.", "Lisp is an old language.", "Whisper is a model.", "Hey, wish me.", "Risk is low.", ""] {
            assert!(!heard_too(no, &phrases), "{no}");
        }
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
    fn everyday_words_after_a_greeting_are_not_the_name() {
        let words = vec!["wisp".to_owned(), "whisp".to_owned(), "hey wisp".to_owned()];
        // The listener takes some of these for the name; the bigger model reads them well.
        for no in [
            "Hey, which one is it?",
            "Hey, this is not working.",
            "Hey, his phone is ringing.",
            "Hey, with this one it works.",
            "Hey, was that you?",
            "Hey, who's paying for lunch?",
            "Hey, who is presenting today?",
            "Hey, miss, one minute.",
            "Okay, this part is done.",
            "Which one is it?",
            "They whisper all day.",
        ] {
            assert_eq!(request(no, &words), None, "{no}");
        }
        // How it writes the name when it can't make it out.
        assert_eq!(request("Hey, who is? Okay. Can you change the warehouse, please?", &words).as_deref(), Some("Okay. Can you change the warehouse, please?"));
        assert_eq!(request("He Wisps.", &words).as_deref(), Some(""));
        assert_eq!(request("Hey, Wis, can you open Slack?", &words).as_deref(), Some("can you open Slack?"));
    }

    #[test]
    fn a_request_the_name_was_left_out_of_is_told_from_somebodys_sentence() {
        for yes in [
            "Open the budget sheet and tell me the total for November.",
            "Send Anita a message saying I will be 10 minutes late.",
            "Open Excel and add the March numbers.",
            "Show me the last mail from Priya.",
            "नया नोट बनाओ",
        ] {
            assert_eq!(nameless(yes).as_deref(), Some(yes));
        }
        // What stopped the listener is still in these: a greeting, or a hiss.
        for no in [
            "Hey, what's up?",
            "Okay, we have time. Final.",
            "Hey, Vivek, can you come here?",
            "He was supposed to call.",
            "They whisper all day.",
            "The way his presentation went was nice.",
            "Which one is it?",
            "And whose pen is this?",
            "A nice place to eat.",
            "The next page is blank.",
            "With people like that you never know.",
            "है इस पर कोई जवाब?",
            "ये वीज़ा प्रॉब्लम है।",
            "ہے اس پر کوئی جواب؟",
            // Too little to go by.
            "Yes.",
            "Thank you.",
            "",
        ] {
            assert_eq!(nameless(no), None, "{no}");
        }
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

    #[test]
    fn the_name_after_a_colleagues_words_counts_with_its_greeting() {
        let words = vec!["wisp".to_owned(), "whisp".to_owned(), "hey wisp".to_owned()];
        // Whisper writes no full stop between a colleague's words and the name said over them.
        let said = "and send me the report on Monday hey wisp open Slack";
        assert!(is_called(said, &words));
        assert_eq!(strip(said, &words).as_deref(), Some("open Slack"));
        assert_eq!(strip("the budget, Hey, Wisp! What time is it?", &words).as_deref(), Some("What time is it?"));
        assert_eq!(request("so I told him okay whisp, play music", &words).as_deref(), Some("play music"));
        // Talk about it, and words that only sound like it.
        for no in [
            "he whispered something and then left",
            "they went to West Bengal, hey, what a trip",
            "there was a wasp, hey Chris, look",
            "so wisp handles it and then we wait",
            "they wisp around the lamp",
            "oh hey, with a bit of luck",
            "say hi to Wes for me",
        ] {
            assert!(!is_called(no, &words) && strip(no, &words).is_none(), "{no}");
        }
        assert!(!is_called("hey whisper it to me", &words) && !is_called("and hey whisper it to me", &words));
        assert!(starts_with_name("Hey Wisp. What time is it?", &words) && starts_with_name("Wisp, open notes", &words));
        assert!(!starts_with_name("What time is it? Hey Wisp.", &words) && !starts_with_name(said, &words));
    }

    #[test]
    fn a_hindi_full_stop_ends_a_sentence_too() {
        let words = vec!["wisp".to_owned(), "whisp".to_owned(), "hey wisp".to_owned()];
        assert!(is_called("ठीक है। Wisp, open notes.", &words));
        assert_eq!(strip("बस दो मिनट। Wisp, notes खोलो।", &words).as_deref(), Some("notes खोलो।"));
        assert_eq!(strip("हाँ जी॥ Hey Wisp", &words).as_deref(), Some(""));
        assert!(!is_called("यह wisp नहीं है। ठीक है", &words), "the name inside a Hindi sentence");
    }

    #[test]
    fn a_sentence_start_that_a_look_in_talk_read_is_not_read_again() {
        let rate = 16_000;
        let head = Look { from: 160_000, to: 160_000 + 36_800, name: None };
        // The look began 0.3 s before the sentence and ended 0.9 s into it.
        let read = VecDeque::from([(155_200, 174_400)]);
        assert!(read_already(&head, &read, rate));
        // One that ended at the sentence's first word, or began a second into it, says nothing about its start.
        assert!(!read_already(&head, &VecDeque::from([(150_000, 166_400)]), rate));
        assert!(!read_already(&head, &VecDeque::from([(176_000, 190_000)]), rate));
        assert!(!read_already(&head, &VecDeque::new(), rate));
    }

    #[test]
    fn a_second_look_without_the_hint_must_sound_like_the_name() {
        // What base.en wrote for the name on the bench's office scenes, without the hint…
        for yes in ["Hey, Whis.", "Hey, Wiz!", "Hey, wait.", "Hey, whiz.", "Hey, Wisp.", "Hey, Whispe!", "Hey with", "Hey, a wiz.", "Hey, what's this?", "the wisp", "Hey, Liz.", "- Hey, Chris.", "Okay, listen.", "a whisp"] {
            assert!(sounds_called(yes), "{yes}");
        }
        // …and for a colleague's "बस दो minute", which it wrote as "Hey Wisp." with the hint.
        for no in ["That was the one.", "Remember, must go!", "(speaks in foreign language)", "According to the latest.", "Anyways...", "a week", ""] {
            assert!(!sounds_called(no), "{no}");
        }
    }

    #[test]
    fn only_a_voice_clearly_not_the_users_is_refused() {
        let print = vec![vec![1.0f32, 0.0, 0.0]];
        // The name takes about 0.6 s. The same voice scores well under 1 on that little.
        assert_eq!(not_theirs(&[0.6, 0.8, 0.0], 0.6, print.clone()), None, "like enough: theirs");
        assert_eq!(not_theirs(&[0.25, 0.97, 0.0], 0.6, print.clone()), None, "in doubt it is a call");
        let other = not_theirs(&[0.05, 1.0, 0.0], 0.6, print.clone());
        assert!(other.is_some_and(|l| l < 0.4), "{other:?}");
        // Too short or whispered never gets this far.
        let sine: Vec<f32> = (0..4_000).map(|i| (i as f32 * 0.05).sin() * 0.1).collect();
        assert_eq!(someone_else(&sine), None, "a quarter of a second tells nothing");
    }

    #[test]
    fn the_ring_gives_back_any_stretch_it_still_has() {
        let mut ring = Ring { rate: 100, sound: VecDeque::new(), end: 0 };
        for i in 0..30 {
            ring.push(&(0..100).map(|k| (i * 100 + k) as f32).collect::<Vec<f32>>());
        }
        // 16 s are kept of the 30 s heard.
        assert_eq!((ring.end, ring.sound.len()), (3_000, 1_600));
        assert_eq!(ring.between(2_990, 2_995), [2_990.0, 2_991.0, 2_992.0, 2_993.0, 2_994.0]);
        assert_eq!(ring.between(1_398, 1_402), [1_400.0, 1_401.0], "what is gone is left out");
        assert!(ring.between(2_999, 5_000).len() == 1 && ring.between(500, 400).is_empty());
        // The room before a name that started at 28 s: the 12 s before it, at 16 kHz.
        assert_eq!(ring.before(2_800).len(), 12 * WHISPER_RATE as usize);
        assert_eq!(ring.before(2_000).len(), 6 * WHISPER_RATE as usize, "or as much as is kept");
    }

    #[test]
    fn the_name_is_placed_by_its_hiss_or_by_its_usual_length() {
        let rate = 1_000;
        // In running talk the look knows where the name is.
        let found = Found { look: (125, 227), name: (158, 212) };
        let look = Look::in_talk(found, 10);
        assert_eq!((look.from, look.to), (1_250, 2_270));
        assert_eq!(look.name(true, &[], rate), (1_580, 2_120));
        // A sentence start: 0.3 s of lead-in, then "hey wisp", then "open Slack".
        let head = Look { from: 10_000, to: 12_000, name: None };
        assert_eq!(head.name(true, &[], rate), (10_200, 11_000), "no hiss found: its usual length");
        assert_eq!(head.name(true, &[(4_000, 4_500), (10_290, 10_840)], rate), (10_290, 10_840), "by its hiss");
        assert_eq!(head.name(true, &[(11_200, 11_700)], rate), (10_200, 11_000), "a later hiss is another word");
        // "What time is it? Hey Wisp.": the name is at the end.
        assert_eq!(head.name(false, &[(10_300, 10_700), (11_100, 11_650)], rate), (11_100, 11_650));
        assert_eq!(head.name(false, &[], rate), (11_000, 11_700));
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
