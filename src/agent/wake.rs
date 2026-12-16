//! The wake word: say "wisp" and whisp listens, no key needed.
//!
//! A small keyword model (sherpa-onnx, about 5 MB in memory) runs on the Mac. To stay cheap it
//! only looks at the microphone while something is being said: a level gate keeps silence away
//! from the model, so an idle room costs next to nothing. Nothing leaves the Mac here; audio
//! goes to Whisper only after the word is heard, and Whisper is local too.
//!
//! The words are plain text in the settings. The model spells in word pieces, so each word is
//! cut into the pieces the model knows before it is handed over.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use sherpa_onnx::{KeywordSpotter, KeywordSpotterConfig, OnlineStream};

use crate::audio::{self, SharedBuffer, WHISPER_RATE};
use crate::models::ModelFile;

/// The keyword model (Apache-2.0, from sherpa-onnx's releases): English, 3.3 M parameters.
pub const MODEL: &str = "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01";

pub fn model_file() -> ModelFile {
    ModelFile {
        name: MODEL.into(),
        url: format!("https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/{MODEL}.tar.bz2"),
        min_bytes: 10_000_000,
        archive: true,
    }
}

pub fn installed(models_dir: &Path) -> bool {
    models_dir.join(MODEL).join("tokens.txt").exists()
}

/// The word pieces the model spells with, most common first.
pub struct Vocab {
    pieces: Vec<String>,
}

impl Vocab {
    pub fn read(tokens: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(tokens).with_context(|| format!("reading {}", tokens.display()))?;
        Ok(Self::parse(&text))
    }

    /// `tokens.txt` has one piece and its number per line, in order of how common the piece is.
    pub fn parse(text: &str) -> Self {
        Self { pieces: text.lines().filter_map(|l| l.split_whitespace().next()).map(str::to_owned).collect() }
    }

    /// Cuts one word into pieces: the way with the most common pieces, which is how the model
    /// itself would spell it. `None` when the word has a letter the model cannot write.
    fn word(&self, word: &str) -> Option<Vec<&str>> {
        let text: Vec<char> = format!("▁{}", word.to_uppercase()).chars().collect();
        let n = text.len();
        // best[i]: the cheapest cut of the first i characters, and the piece it ends with.
        let mut best: Vec<Option<(f32, usize, usize)>> = vec![None; n + 1];
        best[0] = Some((0.0, 0, 0));
        for end in 1..=n {
            for start in 0..end {
                let Some((so_far, _, _)) = best[start] else { continue };
                let piece: String = text[start..end].iter().collect();
                // A lone "▁" is a piece too, but only worth using when nothing else fits.
                let Some(rank) = self.pieces.iter().position(|p| *p == piece) else { continue };
                let cost = so_far + ((rank + 2) as f32).ln() + if piece == "▁" { 4.0 } else { 0.0 };
                if best[end].is_none_or(|(c, _, _)| cost < c) {
                    best[end] = Some((cost, start, rank));
                }
            }
        }
        let mut out = Vec::new();
        let mut at = n;
        while at > 0 {
            let (_, start, rank) = best[at]?;
            out.push(self.pieces[rank].as_str());
            at = start;
        }
        out.reverse();
        Some(out)
    }

    /// One line of the model's keyword list for a phrase, or `None` if it cannot be spelled.
    fn line(&self, phrase: &str) -> Option<String> {
        let words: Vec<&str> = phrase.split(|c: char| !c.is_alphabetic() && c != '\'').filter(|w| !w.is_empty()).collect();
        if words.is_empty() {
            return None;
        }
        let mut pieces = Vec::new();
        for w in &words {
            pieces.extend(self.word(w)?);
        }
        // The threshold matters little with this model (0.08 to 0.35 heard the same test
        // voices); a false wake is caught afterwards, when Whisper finds no wake word at the
        // start of what it heard (`strip` returns `None`).
        let (boost, threshold) = tuning();
        Some(format!("{} :{boost} #{threshold} @{}", pieces.join(" "), words.join("_").to_lowercase()))
    }

    /// The keyword list for the configured words. Words that cannot be spelled are left out
    /// and named in the second value.
    pub fn keywords(&self, phrases: &[String]) -> (String, Vec<String>) {
        let mut lines = Vec::new();
        let mut skipped = Vec::new();
        for p in phrases {
            match self.line(p) {
                Some(l) if !lines.contains(&l) => lines.push(l),
                Some(_) => {}
                None => skipped.push(p.clone()),
            }
        }
        (lines.join("\n"), skipped)
    }
}

#[cfg(test)]
thread_local! {
    static TUNE: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
}

/// The keyword boost and trigger threshold.
fn tuning() -> (f32, f32) {
    #[cfg(test)]
    if let Some(t) = TUNE.with(|t| t.get()) {
        return t;
    }
    // Measured on the microphone's own 48 kHz audio fed straight to the model (sherpa filters
    // it down): 8 of 12 test phrases woke it here against 6 at 1.5/0.25. A false wake costs one
    // short Whisper check.
    (2.0, 0.15)
}

/// The keyword model with one stream of audio going through it.
pub struct Spotter {
    kws: KeywordSpotter,
    stream: OnlineStream,
}

impl Spotter {
    pub fn new(models_dir: &Path, phrases: &[String]) -> Result<Self> {
        let dir = models_dir.join(MODEL);
        if !installed(models_dir) {
            bail!("the wake word's model is missing. Run `whisp models pull` (about 18 MB).");
        }
        let vocab = Vocab::read(&dir.join("tokens.txt"))?;
        let (keywords, skipped) = vocab.keywords(phrases);
        for s in skipped {
            log::warn!("wake word \"{s}\" cannot be used (letters only, in English spelling)");
        }
        if keywords.is_empty() {
            bail!("no usable wake word in [agent] wake_words");
        }
        log::debug!("wake words:\n{keywords}");
        let file = |part: &str| -> Result<String> {
            let name = format!("{part}-epoch-12-avg-2-chunk-16-left-64.int8.onnx");
            let path = dir.join(&name);
            if !path.exists() {
                bail!("{} is missing", path.display());
            }
            Ok(path.to_string_lossy().into_owned())
        };
        let mut config = KeywordSpotterConfig::default();
        config.model_config.transducer.encoder = Some(file("encoder")?);
        config.model_config.transducer.decoder = Some(file("decoder")?);
        config.model_config.transducer.joiner = Some(file("joiner")?);
        config.model_config.tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
        config.model_config.num_threads = 1;
        config.model_config.provider = Some("cpu".into());
        config.keywords_buf = Some(keywords);
        let kws = KeywordSpotter::create(&config).ok_or_else(|| anyhow!("the wake word's model could not be loaded"))?;
        let stream = kws.create_stream();
        Ok(Self { kws, stream })
    }

    /// Takes more audio (16 kHz). The word that was heard, if one was.
    #[cfg(test)]
    pub fn feed(&mut self, samples: &[f32]) -> Option<String> {
        self.feed_at(WHISPER_RATE, samples)
    }

    /// Takes more audio at its own rate: sherpa resamples it with a proper low-pass filter.
    pub fn feed_at(&mut self, rate: u32, samples: &[f32]) -> Option<String> {
        self.stream.accept_waveform(rate as i32, samples);
        let mut heard = None;
        while self.kws.is_ready(&self.stream) {
            self.kws.decode(&self.stream);
            if let Some(r) = self.kws.get_result(&self.stream) {
                if !r.keyword.is_empty() {
                    heard = Some(r.keyword);
                    self.kws.reset(&self.stream);
                }
            }
        }
        heard
    }

    /// Forgets the audio so far (after a silence, or once whisp has listened).
    pub fn clear(&mut self) {
        self.stream = self.kws.create_stream();
    }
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

/// Audio kept from before the word was recognised: the word itself and what came right after.
const KEPT_BEFORE: f32 = 1.5;
/// Audio from before the gate opened that the model still gets, so a word's start is whole.
const LEAD_IN: f32 = 0.3;

/// Starts listening for the wake word. While `busy` is set (whisp is talking, listening or in
/// a call) the word is ignored. Each time it is heard, a capture goes to `heard`.
pub fn start(models_dir: &Path, phrases: &[String], mic: &str, busy: Arc<AtomicBool>, heard: Sender<Capture>) -> Result<Listener> {
    let mut spotter = Spotter::new(models_dir, phrases)?;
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
                    spotter.clear();
                    gate = Gate::default();
                    open = false;
                }
                let before = ring.len();
                ring.extend(fresh.iter().copied());
                let loud = gate.frame(audio::rms(&fresh));
                if busy.load(Ordering::Relaxed) {
                    if open {
                        spotter.clear();
                        open = false;
                    }
                } else if loud {
                    let from = if open { before } else { before.saturating_sub((rate as f32 * LEAD_IN) as usize) };
                    let piece: Vec<f32> = ring.iter().skip(from).copied().collect();
                    open = true;
                    if let Some(word) = spotter.feed_at(rate, &piece) {
                        log::info!("wake word heard ({word})");
                        let buffer = SharedBuffer::new(rate);
                        buffer.push(&ring.iter().copied().collect::<Vec<f32>>());
                        capturing.store(true, Ordering::Relaxed);
                        capture = Some(buffer.clone());
                        if heard.send(Capture { buffer, on: capturing.clone() }).is_err() {
                            break;
                        }
                    }
                } else if open {
                    // Quiet again: a word is never split across a silence.
                    spotter.clear();
                    open = false;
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
/// what was heard does not start with it: the keyword model was wrong ("whisper it to me"),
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

/// Where the real model is, for the tests that need it (set by hand; never in CI).
#[cfg(test)]
fn test_models() -> Option<std::path::PathBuf> {
    std::env::var_os("WHISP_KWS_MODELS").map(std::path::PathBuf::from).filter(|p| installed(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab() -> Vocab {
        // In the order of the real list: the most common pieces first.
        Vocab::parse("<blk> 0\nS 1\nT 2\n▁THE 3\n▁ 4\nY 5\nO 6\nP 7\n▁HE 8\nI 9\nLL 10\n▁W 11\nH 12\nIS 13\n▁WORLD 14\n▁HI 15\n▁S 16\nRI 17\nW 18\n")
    }

    #[test]
    fn words_are_cut_into_the_models_pieces() {
        let v = vocab();
        assert_eq!(v.word("hello").unwrap().join(" "), "▁HE LL O");
        assert_eq!(v.word("wisp").unwrap().join(" "), "▁W IS P");
        assert_eq!(v.word("whisp").unwrap().join(" "), "▁W H IS P");
        assert_eq!(v.word("world").unwrap().join(" "), "▁WORLD");
        assert!(v.word("zebra").is_none(), "a letter the model cannot write");
    }

    #[test]
    fn the_keyword_list_names_each_phrase_once() {
        let v = vocab();
        let (list, skipped) = v.keywords(&["wisp".into(), "Wisp".into(), "hey wisp".into(), "größe".into()]);
        let lines: Vec<&str> = list.lines().collect();
        assert_eq!(lines.len(), 2, "{list}");
        assert_eq!(lines[0], "▁W IS P :2 #0.15 @wisp");
        assert_eq!(lines[1], "▁HE Y ▁W IS P :2 #0.15 @hey_wisp");
        assert_eq!(skipped, vec!["größe".to_owned()]);
    }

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
        // What the spotter also fired on in the ElevenLabs recordings: Whisper's text drops them.
        assert_eq!(strip("I'll whisper it to you later.", &words), None);
        assert_eq!(strip("A wasp flew past the window.", &words), None);
        assert_eq!(strip("So whisp handles it", &words), None, "the name in the middle of talk is not a request");
    }

    #[test]
    fn the_real_model_spells_like_its_own_examples() {
        let Some(models) = test_models() else { return };
        let dir = models.join(MODEL);
        let v = Vocab::read(&dir.join("tokens.txt")).unwrap();
        let raw = std::fs::read_to_string(dir.join("keywords_raw.txt")).unwrap();
        let cut = std::fs::read_to_string(dir.join("keywords.txt")).unwrap();
        let mut same = 0;
        let mut total = 0;
        for (phrase, want) in raw.lines().zip(cut.lines()) {
            total += 1;
            let got = v.line(phrase).unwrap();
            if got.split(" :").next() == Some(want.trim()) {
                same += 1;
            } else {
                eprintln!("{phrase}: {got} (theirs: {want})");
            }
        }
        assert!(same * 10 >= total * 8, "{same} of {total} spelled as the model's own list");
    }

    // whisper-rs and sherpa-onnx abort when loaded in one Linux test process, so this runs on
    // the Mac only (where whisp runs).
    #[cfg(target_os = "macos")]
    #[test]
    fn the_real_model_hears_its_test_recordings() {
        let Some(models) = test_models() else { return };
        let wav = models.join(MODEL).join("test_wavs/1.wav");
        let audio = crate::audio::decode_file(&wav).unwrap();
        let mut s = Spotter::new(&models, &["lovely child".into(), "wisp".into()]).unwrap();
        let mut heard = Vec::new();
        for chunk in audio.chunks(1_600) {
            heard.extend(s.feed(chunk));
        }
        heard.extend(s.feed(&vec![0.0; 8_000]));
        assert_eq!(heard, vec!["lovely_child".to_owned()]);
    }
    /// Reports what the spotter hears in recordings of the wake word (set WHISP_WAKE_SAMPLES to a
    /// folder of audio files). A tuning aid: run with `--nocapture --ignored` and read the lines.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn wake_live_path_report() {
        // WHISP_WAKE_LIVE: a folder of WAV files at the microphone's rate (48 kHz), played
        // through the listener's loop as 100 ms frames, at a quiet laptop-mic level.
        let (Some(models), Some(dir)) = (test_models(), std::env::var_os("WHISP_WAKE_LIVE")) else { return };
        let words: Vec<String> = crate::config::Agent::default().wake_words;
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            let Ok(mut r) = hound::WavReader::open(&f) else { continue };
            let rate = r.spec().sample_rate;
            let speech: Vec<f32> = r.samples::<i16>().map(|x| x.unwrap() as f32 / 32768.0).collect();
            let peak = speech.iter().fold(0f32, |m, x| m.max(x.abs())).max(1e-6);
            for tune in [(1.5f32, 0.25f32), (2.0, 0.15), (2.5, 0.1), (3.0, 0.05)] {
                TUNE.with(|t| t.set(Some(tune)));
                let mut line = Vec::new();
                for gain in [0.0f32, 0.1, 0.5] {
                    let mut seed = 7u32;
                    let mut audio: Vec<f32> = (0..rate).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.004 - 0.002 }).collect();
                    audio.extend(speech.iter().map(|x| if gain == 0.0 { *x } else { x / peak * gain }));
                    audio.extend(vec![0.0f32; rate as usize]);
                    for (native, gated) in [(false, true), (true, true), (true, false)] {
                        let mut s = Spotter::new(&models, &words).unwrap();
                        let mut gate = Gate::default();
                        let mut open = false;
                        let mut hits = Vec::new();
                        let frame = (rate / 10) as usize;
                        for (i, chunk) in audio.chunks(frame).enumerate() {
                            if gated && !gate.frame(crate::audio::rms(chunk)) {
                                if open { s.clear(); }
                                open = false;
                                continue;
                            }
                            let at = i * frame;
                            let from = if open { at } else { at.saturating_sub((rate as f32 * LEAD_IN) as usize) };
                            let piece = &audio[from..at + chunk.len()];
                            open = true;
                            let hit = if native { s.feed_at(rate, piece) } else { s.feed(&crate::audio::resample(piece, rate, WHISPER_RATE)) };
                            if let Some(w) = hit { hits.push(w); }
                        }
                        line.push(format!("{}{}{}={}", if native { "N" } else { "L" }, if gated { "" } else { "nogate" }, gain, hits.join("+")));
                    }
                }
                println!("LIVE {:<14} {:?}: {}", f.file_name().unwrap().to_string_lossy(), tune, line.join("  "));
            }
        }
    }

    #[test]
    #[ignore]
    fn wake_samples_report() {
        let (Some(models), Some(dir)) = (test_models(), std::env::var_os("WHISP_WAKE_SAMPLES")) else { return };
        let words: Vec<String> = crate::config::Agent::default().wake_words;
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            let Ok(speech) = crate::audio::decode_file(&f) else { continue };
            // A second of quiet room first, as a real microphone has, so the gate learns the floor.
            let mut seed = 1u32;
            let mut audio: Vec<f32> = (0..16_000)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.002 - 0.001
                })
                .collect();
            audio.extend(speech);
            audio.extend(vec![0.0f32; 8_000]);
            let mut s = Spotter::new(&models, &words).unwrap();
            let mut gate = Gate::default();
            let mut open = false;
            let started = std::time::Instant::now();
            let mut hits = Vec::new();
            let chunks: Vec<&[f32]> = audio.chunks(1_600).collect();
            for (i, chunk) in chunks.iter().enumerate() {
                let rms = (chunk.iter().map(|x| x * x).sum::<f32>() / chunk.len() as f32).sqrt();
                if !gate.frame(rms) {
                    if open {
                        s.clear();
                    }
                    open = false;
                    continue;
                }
                if !open && i > 0 {
                    // The lead-in the listener keeps, so the word's start is whole.
                    let at = i * 1_600;
                    s.feed(&audio[at.saturating_sub((LEAD_IN * 16_000.0) as usize)..at]);
                }
                open = true;
                if let Some(w) = s.feed(chunk) {
                    hits.push(format!("{w}@{:.1}s", i as f32 / 10.0 - 1.0));
                }
            }
            println!("WAKE {}: {} ({} ms for {:.1} s)", f.file_name().unwrap().to_string_lossy(), hits.join(" "),
                started.elapsed().as_millis(), audio.len() as f32 / 16_000.0);
        }
    }
}
