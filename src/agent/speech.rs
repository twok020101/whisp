//! Speaking the answer aloud, sentence by sentence, as the model writes it.
//!
//! The voice is the natural one (Chatterbox Turbo, see `crate::voice`) on Apple silicon once it
//! is downloaded, else macOS's own (`say`). Either can be cut off the instant the user starts
//! talking, or held mid-word while whisp works out who is talking (`cutin.rs`) and let go again
//! when it was nothing. Each sentence starts as soon as it is complete, so the first words are heard while
//! the rest is still being written, and the natural voice starts within a sentence as it is made.

use std::collections::VecDeque;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Cuts streamed text into pieces worth speaking: whole sentences, or a long clause.
#[derive(Debug, Default)]
pub struct Splitter {
    pending: String,
}

/// A clause this long is spoken at its comma rather than waiting for the full stop.
const LONG_CLAUSE: usize = 90;

impl Splitter {
    /// Adds text and returns the sentences it completed.
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.pending.push_str(text);
        let mut out = Vec::new();
        while let Some(end) = boundary(&self.pending) {
            let rest = self.pending.split_off(end);
            let sentence = std::mem::replace(&mut self.pending, rest);
            let spoken = speakable(&sentence);
            if !spoken.is_empty() {
                out.push(spoken);
            }
        }
        out
    }

    /// What is left when the reply ends.
    pub fn finish(&mut self) -> Option<String> {
        let spoken = speakable(&std::mem::take(&mut self.pending));
        (!spoken.is_empty()).then_some(spoken)
    }
}

/// Where the first speakable piece of `text` ends (a byte index), if it has one yet.
fn boundary(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut in_code = false;
    for (i, c) in text.char_indices() {
        if c == '`' {
            in_code = !in_code;
        }
        if in_code {
            continue;
        }
        let next = text[i + c.len_utf8()..].chars().next();
        match c {
            '\n' => return Some(i + 1),
            '.' | '!' | '?' | '…' | '।' => {
                // "3.5", "v1.2", "e.g.": a full stop inside a word or number is not an end.
                let Some(n) = next else { continue };
                if !n.is_whitespace() {
                    continue;
                }
                if c == '.' && is_abbreviation(&text[..i]) {
                    continue;
                }
                return Some(i + c.len_utf8());
            }
            ',' | ';' | ':' | '—' if i >= LONG_CLAUSE && next.is_some_and(char::is_whitespace) => {
                return Some(i + c.len_utf8());
            }
            _ => {}
        }
        let _ = bytes;
    }
    None
}

fn is_abbreviation(before: &str) -> bool {
    let word = before.rsplit(|c: char| c.is_whitespace()).next().unwrap_or("").to_lowercase();
    matches!(word.as_str(), "mr" | "mrs" | "ms" | "dr" | "vs" | "etc" | "e.g" | "i.e" | "no" | "st" | "approx")
        || (word.len() == 1 && word.chars().all(char::is_alphabetic))
}

/// Whether the line so far ends in a word and a space, so that a `>` next is no quote mark.
fn follows_a_word(so_far: &str) -> bool {
    let line = so_far.rsplit('\n').next().unwrap_or("");
    line.ends_with(' ') && line.trim_end().ends_with(char::is_alphanumeric)
}

/// Text as it should be said: no Markdown marks, no code fences, links by their words. Marks that
/// mean something are said: `audio_ctx` is "audio ctx", "~5" is "about 5", "load > 80" is "load over
/// 80", and "Settings > Models" gets a pause.
pub fn speakable(text: &str) -> String {
    let text = text.replace("->", " to ").replace("=>", " to ").replace(">=", " at least ");
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let after_word = out.ends_with(char::is_alphanumeric);
        match c {
            '_' if after_word && chars.peek().is_some_and(|n| n.is_alphanumeric()) => out.push(' '),
            '~' if !after_word && chars.peek().is_some_and(char::is_ascii_digit) => out.push_str("about "),
            '>' if follows_a_word(&out) => {
                if chars.clone().find(|n| *n != ' ').is_some_and(|n| n.is_ascii_digit()) {
                    out.push_str("over");
                } else {
                    out.truncate(out.trim_end().len());
                    out.push(',');
                }
            }
            '*' | '_' | '#' | '`' | '>' | '~' => {}
            '[' => {
                // [words](link) is said as "words".
                let mut words = String::new();
                let mut closed = false;
                for d in chars.by_ref() {
                    if d == ']' {
                        closed = true;
                        break;
                    }
                    words.push(d);
                }
                out.push_str(&words);
                if closed && chars.peek() == Some(&'(') {
                    for d in chars.by_ref() {
                        if d == ')' {
                            break;
                        }
                    }
                }
            }
            '\n' => out.push('\n'),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    let joined = out.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.trim_start_matches(['-', '•', ' ']).trim().to_owned()
}

/// Who is keeping the voice quiet. Each lets go of its own hold; the voice goes on when all have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Hold {
    /// Someone may be talking over it: being checked.
    Checking = 1,
    /// The user has the floor: they are being listened to.
    Listening = 2,
    /// They said "wait", or something that may have been "stop": what comes next decides.
    Waiting = 4,
    /// They may be going on with what they asked.
    GoingOn = 8,
}

/// Says sentences in order on a background thread. `stop` cuts it off mid-word.
pub struct Speaker {
    inner: Arc<Inner>,
}

struct Inner {
    queue: Mutex<VecDeque<String>>,
    wake: Condvar,
    child: Mutex<Option<Child>>,
    speaking: AtomicBool,
    /// When it last stopped speaking.
    silent_since: Mutex<Option<Instant>>,
    /// Bumped by `stop`, so a sentence queued before it is never said after it.
    epoch: AtomicU64,
    voice: String,
    rate: u32,
    quit: AtomicBool,
    /// The sentence being said now.
    current: Mutex<String>,
    /// Use the natural voice when it is ready.
    natural: bool,
    /// The holds in force (`Hold` bits); the voice is silent unless 0.
    holds: AtomicU8,
    /// The macOS voice was cut off by a hold: that sentence is said again afterwards.
    again: AtomicBool,
    /// The voice's samples waiting for the speaker (emptied by `stop`).
    audio: crate::voice::player::Queue,
    /// Unload the natural voice after this long without speaking.
    idle: Duration,
}

impl Speaker {
    /// The macOS voice only.
    #[allow(dead_code)]
    pub fn new(voice: &str, rate: u32) -> Self {
        Self::build(voice, rate, false, Duration::from_secs(600))
    }

    /// The agent's voice as configured: natural when `voice_engine` allows and the Mac can run
    /// it (fetched in the background the first time), else the macOS voice.
    pub fn for_agent(cfg: &crate::config::Agent) -> Self {
        let natural = cfg.voice_engine != "system" && crate::voice::supported();
        if natural {
            crate::voice::fetch_in_background();
        }
        let idle = Duration::from_secs(u64::from(cfg.idle_minutes.max(1)) * 60);
        Self::build(&cfg.voice, cfg.rate, natural, idle)
    }

    fn build(voice: &str, rate: u32, natural: bool, idle: Duration) -> Self {
        let inner = Arc::new(Inner {
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            child: Mutex::new(None),
            speaking: AtomicBool::new(false),
            silent_since: Mutex::default(),
            epoch: AtomicU64::new(0),
            voice: voice.to_owned(),
            rate: rate.clamp(90, 400),
            quit: AtomicBool::new(false),
            current: Mutex::new(String::new()),
            natural,
            holds: AtomicU8::new(0),
            again: AtomicBool::new(false),
            audio: Default::default(),
            idle,
        });
        let worker = inner.clone();
        let _ = std::thread::Builder::new().name("whisp-voice".into()).spawn(move || worker.run());
        Self { inner }
    }

    pub fn say(&self, sentence: &str) {
        let sentence = sentence.trim();
        if sentence.is_empty() {
            return;
        }
        if let Ok(mut q) = self.inner.queue.lock() {
            // Under the queue's lock: the voice's thread falls silent when it finds nothing there.
            self.inner.speaking.store(true, Ordering::SeqCst);
            q.push_back(sentence.to_owned());
        }
        self.inner.wake.notify_one();
    }

    /// Stops at once and forgets what was queued.
    pub fn stop(&self) {
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut q) = self.inner.queue.lock() {
            q.clear();
        }
        self.inner.audio.clear();
        if let Ok(mut c) = self.inner.current.lock() {
            c.clear();
        }
        if let Ok(mut c) = self.inner.child.lock() {
            if let Some(child) = c.as_mut() {
                let _ = child.kill();
            }
        }
        self.inner.fall_silent();
    }

    /// True while something is being said or waiting to be.
    pub fn speaking(&self) -> bool {
        self.inner.speaking.load(Ordering::SeqCst)
    }

    /// It is being heard, or about to be: it has something to say and nobody holds it.
    pub fn aloud(&self) -> bool {
        self.speaking() && self.inner.holds.load(Ordering::SeqCst) == 0
    }

    /// As if it were being heard: there is no sound in a test.
    #[cfg(test)]
    pub fn pretends(&self) {
        self.inner.holds.store(0, Ordering::SeqCst);
        self.inner.speaking.store(true, Ordering::SeqCst);
    }

    /// For how long it has been silent. None when it never spoke.
    pub fn silent_for(&self) -> Option<Duration> {
        if self.speaking() {
            return Some(Duration::ZERO);
        }
        self.inner.silent_since.lock().unwrap_or_else(|e| e.into_inner()).map(|at| at.elapsed())
    }

    /// Falls silent at once but forgets nothing: `release` goes on from the same place.
    pub fn hold(&self, who: Hold) {
        if self.inner.holds.fetch_or(who as u8, Ordering::SeqCst) != 0 {
            return;
        }
        self.inner.audio.hold();
        if let Ok(mut c) = self.inner.child.lock() {
            if let Some(child) = c.as_mut() {
                self.inner.again.store(true, Ordering::SeqCst);
                let _ = child.kill();
            }
        }
    }

    /// Lets go of one hold.
    pub fn release(&self, who: Hold) {
        let before = self.inner.holds.fetch_and(!(who as u8), Ordering::SeqCst);
        if before != 0 && before & !(who as u8) == 0 {
            self.inner.audio.release();
        }
    }

    pub fn held(&self, who: Hold) -> bool {
        self.inner.holds.load(Ordering::SeqCst) & who as u8 != 0
    }

    /// The sound going to the speaker, for taking it out of what the microphone hears.
    pub fn audio(&self) -> crate::voice::player::Queue {
        self.inner.audio.clone()
    }

    /// The sentence being said right now (empty when silent).
    pub fn saying(&self) -> String {
        if let Some(s) = self.inner.audio.saying() {
            return s;
        }
        self.inner.current.lock().map(|c| c.clone()).unwrap_or_default()
    }

    /// What was not heard to its end yet, the sentence being said first.
    pub fn left(&self) -> Vec<String> {
        let mut left = self.inner.audio.left();
        // Being made into sound, or said by the macOS voice.
        let current = self.inner.current.lock().map(|c| c.clone()).unwrap_or_default();
        if !current.is_empty() && self.speaking() && left.last() != Some(&current) {
            left.push(current);
        }
        left.extend(self.inner.queue.lock().map(|q| q.iter().cloned().collect::<Vec<_>>()).unwrap_or_default());
        left
    }

    /// Waits until everything queued has been said (or `stop` was called).
    pub fn wait(&self) {
        while self.speaking() {
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.inner.quit.store(true, Ordering::SeqCst);
        self.stop();
        self.inner.wake.notify_all();
    }
}

impl Inner {
    fn fall_silent(&self) {
        if self.speaking.swap(false, Ordering::SeqCst) {
            *self.silent_since.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        }
    }

    fn run(&self) {
        // No voice set: the most natural one installed, else the system's own.
        let voice = if self.voice.is_empty() && HAS_SAY {
            let list = Command::new("/usr/bin/say").args(["-v", "?"]).stderr(Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            let best = best_voice(&list);
            log::info!("agent voice: {}", best.as_deref().unwrap_or("the system voice"));
            best.unwrap_or_default()
        } else {
            self.voice.clone()
        };
        let mut natural = crate::voice::Voice::new(self.audio.clone(), self.idle);
        loop {
            let next = {
                let Ok(mut q) = self.queue.lock() else { return };
                loop {
                    if self.quit.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Some(s) = q.pop_front() {
                        break s;
                    }
                    // The natural voice runs ahead of the speaker: still speaking until it drains.
                    let playing = natural.playing();
                    if !playing {
                        self.fall_silent();
                        if let Ok(mut c) = self.current.lock() {
                            c.clear();
                        }
                        natural.tidy();
                    }
                    let wait = if playing { Duration::from_millis(30) } else { Duration::from_millis(500) };
                    q = match self.wake.wait_timeout(q, wait) {
                        Ok((g, _)) => g,
                        Err(_) => return,
                    };
                }
            };
            let epoch = self.epoch.load(Ordering::SeqCst);
            if let Ok(mut c) = self.current.lock() {
                c.clone_from(&next);
            }
            let go_on = || self.epoch.load(Ordering::SeqCst) == epoch && !self.quit.load(Ordering::SeqCst);
            if self.natural {
                match natural.speak(&next, &go_on) {
                    Ok(true) => {
                        if !go_on() {
                            self.audio.clear();
                        }
                        continue;
                    }
                    Ok(false) => {}
                    Err(e) => log::warn!("natural voice: {e:#}; using the macOS voice"),
                }
                if !go_on() {
                    continue;
                }
            }
            match rendered(&voice, self.rate, &next) {
                Some(samples) if go_on() => match natural.play(&next, &samples) {
                    Ok(()) => {
                        if !go_on() {
                            self.audio.clear();
                        }
                        continue;
                    }
                    Err(e) => log::warn!("speaker: {e:#}"),
                },
                Some(_) => continue,
                None => {}
            }
            // The macOS voice speaking for itself: it can be stopped, but its sound can't be
            // told from the user's on speakers.
            while self.holds.load(Ordering::SeqCst) != 0 && go_on() {
                std::thread::sleep(Duration::from_millis(20));
            }
            if !go_on() {
                continue;
            }
            self.again.store(false, Ordering::SeqCst);
            match voice_command(&voice, self.rate, &next) {
                Some(mut cmd) => match cmd.spawn() {
                    Ok(child) => {
                        if let Ok(mut c) = self.child.lock() {
                            *c = Some(child);
                        }
                        // `stop` may have run between the pop and the spawn.
                        if self.epoch.load(Ordering::SeqCst) != epoch {
                            if let Ok(mut c) = self.child.lock() {
                                if let Some(child) = c.as_mut() {
                                    let _ = child.kill();
                                }
                            }
                        }
                        loop {
                            let done = match self.child.lock() {
                                Ok(mut c) => match c.as_mut().map(Child::try_wait) {
                                    Some(Ok(None)) => false,
                                    _ => {
                                        *c = None;
                                        true
                                    }
                                },
                                Err(_) => true,
                            };
                            if done {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(15));
                        }
                    }
                    Err(e) => log::warn!("voice: {e}"),
                },
                None => log::info!("(would say) {next}", next = crate::logfile::private(&next)),
            }
            if self.again.swap(false, Ordering::SeqCst) && go_on() {
                if let Ok(mut q) = self.queue.lock() {
                    q.push_front(next);
                }
            }
            if let Ok(mut c) = self.current.lock() {
                c.clear();
            }
        }
    }
}

/// The most natural English voice in `say -v ?`'s list: a Premium voice, then an Enhanced one,
/// then the better plain ones. None leaves the system voice (which may be a Siri voice) in use
/// when nothing installed is clearly better.
pub fn best_voice(list: &str) -> Option<String> {
    let mut best: Option<(u32, String)> = None;
    for line in list.lines() {
        let line = line.split('#').next().unwrap_or("");
        // "Ava (Premium)          en_US": the locale is the last word, the name all before it.
        let mut parts = line.trim_end().rsplitn(2, char::is_whitespace);
        let (Some(locale), Some(name)) = (parts.next(), parts.next()) else { continue };
        let name = name.trim();
        if !locale.starts_with("en_") || name.is_empty() {
            continue;
        }
        let quality = if name.contains("(Premium)") {
            30
        } else if name.contains("(Enhanced)") {
            20
        } else {
            continue;
        };
        let place = match locale {
            "en_IN" => 3,
            "en_US" | "en_GB" => 2,
            _ => 1,
        };
        let score = quality + place;
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, name.to_owned()));
        }
    }
    best.map(|(_, name)| name)
}

/// A sentence in the macOS voice as 24 kHz samples, so it plays through whisp's own speaker.
/// None when the voice won't write to a file (some Siri voices don't).
fn rendered(voice: &str, rate: u32, sentence: &str) -> Option<Vec<f32>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let file = crate::folders::passing().ok()?.join(format!("say-{}-{}.wav", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let mut cmd = voice_command(voice, rate, "")?;
    cmd.args(["--file-format=WAVE", "--data-format=LEI16@24000", "-o"]).arg(&file).args(["--", sentence]);
    let ok = cmd.status().is_ok_and(|s| s.success());
    let samples = ok.then(|| std::fs::read(&file).ok()).flatten().map(|b| wav_samples(&b)).filter(|s| s.iter().any(|x| x.abs() > 1e-4));
    let _ = std::fs::remove_file(&file);
    if samples.is_none() {
        log::debug!("the macOS voice gave no sound file; it speaks for itself");
    }
    samples
}

/// The samples of a 16-bit mono WAV file (empty when it isn't one).
fn wav_samples(bytes: &[u8]) -> Vec<f32> {
    let mut at = 12;
    while let Some(head) = bytes.get(at..at + 8) {
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        let body = at + 8;
        if &head[..4] == b"data" {
            let end = body.saturating_add(size).min(bytes.len());
            return bytes[body..end].chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0).collect();
        }
        at = body.saturating_add(size).saturating_add(size % 2);
    }
    Vec::new()
}

/// The Mac has a voice of its own. Tests say nothing: dozens of them speak at once, and that is
/// both heard and so much work that a slow Mac has no time left for the tests themselves.
const HAS_SAY: bool = cfg!(target_os = "macos") && !cfg!(test);

/// The command that says one sentence, where the system has a voice. With an empty sentence,
/// the caller adds the rest.
fn voice_command(voice: &str, rate: u32, sentence: &str) -> Option<Command> {
    if !HAS_SAY {
        return None;
    }
    let mut cmd = Command::new("/usr/bin/say");
    if !voice.is_empty() {
        cmd.args(["-v", voice]);
    }
    cmd.args(["-r", &rate.to_string()]);
    if !sentence.is_empty() {
        cmd.args(["--", sentence]);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    Some(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_natural_installed_voice_is_chosen() {
        let list = "Albert              en_US    # Hello! My name is Albert.\n\
Samantha (English (US)) en_US    # Hello! My name is Samantha.\n\
Zoe (Premium)       en_US    # Hello! My name is Zoe.\n\
Rishi (Enhanced)    en_IN    # Hello! My name is Rishi.\n\
Lekha               hi_IN    # नमस्ते\n";
        assert_eq!(best_voice(list).as_deref(), Some("Zoe (Premium)"));
        assert_eq!(best_voice(&list.replace("Zoe (Premium)", "Zoe")).as_deref(), Some("Rishi (Enhanced)"));
        assert_eq!(best_voice("Albert              en_US    # Hello!\nSamantha            en_US    # Hi\n"), None, "nothing better than the system voice");
    }

    #[test]
    fn sentences_come_out_as_they_complete() {
        let mut s = Splitter::default();
        assert!(s.push("Opening YouTube").is_empty());
        assert_eq!(s.push(" Music. Then I'll").len(), 1);
        assert_eq!(s.push(" search for it! Done"), vec!["Then I'll search for it!"]);
        assert_eq!(s.finish().as_deref(), Some("Done"));
        assert_eq!(s.finish(), None);
    }

    #[test]
    fn numbers_and_abbreviations_do_not_end_a_sentence() {
        let mut s = Splitter::default();
        assert!(s.push("It is version 3.5 of e.g. the tool, by Dr. Rao").is_empty());
        assert_eq!(s.push(". Next"), vec!["It is version 3.5 of e.g. the tool, by Dr. Rao."]);
    }

    #[test]
    fn a_long_clause_is_spoken_at_its_comma() {
        let mut s = Splitter::default();
        let long = "The server for the Wakanda project is starting on port three thousand and it looks healthy so far, and next";
        let out = s.push(long);
        assert_eq!(out.len(), 1);
        assert!(out[0].ends_with("so far,"));
    }

    #[test]
    fn markdown_is_not_read_out() {
        assert_eq!(speakable("**Done.** See [the PR](https://x.y/z) and `cargo test`"), "Done. See the PR and cargo test");
        assert_eq!(speakable("- first item\n"), "first item");
        assert_eq!(speakable("## Heading"), "Heading");
        assert_eq!(speakable("_Really_ __done__, ~~not~~ now"), "Really done, not now");
        assert_eq!(speakable("> Quoted\n> twice"), "Quoted twice");
    }

    #[test]
    fn marks_that_mean_something_are_said() {
        assert_eq!(speakable("Set `audio_ctx` in `my_app.rs`."), "Set audio ctx in my app.rs.");
        assert_eq!(speakable("It takes ~5 minutes."), "It takes about 5 minutes.");
        assert_eq!(speakable("Settings -> Models"), "Settings to Models");
        assert_eq!(speakable("when load > 80"), "when load over 80");
        assert_eq!(speakable("when load >= 80"), "when load at least 80");
        assert_eq!(speakable("Open Settings > Models."), "Open Settings, Models.");
    }

    #[test]
    fn new_lines_end_a_piece() {
        let mut s = Splitter::default();
        assert_eq!(s.push("One\nTwo\n"), vec!["One", "Two"]);
    }

    #[test]
    fn both_holds_must_be_let_go() {
        let sp = Speaker::new("", 200);
        sp.hold(Hold::Checking);
        sp.hold(Hold::Listening);
        sp.release(Hold::Checking);
        assert!(sp.held(Hold::Listening) && !sp.held(Hold::Checking));
        sp.release(Hold::Listening);
        assert!(!sp.held(Hold::Listening));
    }

    #[test]
    fn a_voice_file_is_read() {
        let file = std::env::temp_dir().join(format!("whisp-wav-{}.wav", std::process::id()));
        crate::audio::save_wav(&file, 24_000, &[0.0, 0.5, -0.5]).unwrap();
        let s = wav_samples(&std::fs::read(&file).unwrap());
        std::fs::remove_file(&file).unwrap();
        assert_eq!(s.len(), 3);
        assert!((s[1] - 0.5).abs() < 1e-3 && (s[2] + 0.5).abs() < 1e-3);
        assert!(wav_samples(b"nonsense").is_empty());
    }

    #[test]
    fn stop_clears_the_queue() {
        let sp = Speaker::new("", 200);
        assert_eq!(sp.silent_for(), None);
        sp.say("hello there");
        assert_eq!(sp.silent_for(), Some(Duration::ZERO));
        sp.stop();
        sp.wait();
        assert!(!sp.speaking());
        assert!(sp.silent_for().is_some_and(|s| s < Duration::from_secs(10)));
    }
}
