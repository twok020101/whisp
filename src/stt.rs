//! Local speech to text with whisper.cpp (Metal on Apple Silicon).
//!
//! The model loads on first use and is freed after the configured idle time, so the tool holds
//! about 30 MB between uses instead of about 1 GB.

use std::ffi::{c_int, c_void};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperVadContext,
    WhisperVadContextParams, WhisperVadParams,
};

use crate::audio::WHISPER_RATE;
use crate::focus::Joined;

/// The downloads for Linux and Windows are made for processors with these (Intel since 2013, AMD
/// since 2015). On an older one whisper.cpp would end whisp on the spot, without a word.
#[cfg(all(target_arch = "x86_64", not(target_os = "macos")))]
fn processor_will_do() -> Result<()> {
    use std::is_x86_feature_detected as has;
    if has!("avx2") && has!("fma") && has!("f16c") && has!("bmi2") {
        return Ok(());
    }
    bail!("this computer's processor is too old to turn speech into text: whisp needs one with AVX2 (Intel since 2013, AMD since 2015)")
}

#[cfg(not(all(target_arch = "x86_64", not(target_os = "macos"))))]
fn processor_will_do() -> Result<()> {
    Ok(())
}

/// The graphics card to listen with: its place among whisper.cpp's, and its name. One with memory of
/// its own comes before the one inside the processor. None: the processor does the work.
#[cfg(not(target_os = "macos"))]
pub fn graphics_card() -> Option<&'static (c_int, String)> {
    extern "C" {
        fn ggml_backend_dev_count() -> usize;
        fn ggml_backend_dev_get(index: usize) -> *mut c_void;
        fn ggml_backend_dev_type(device: *mut c_void) -> c_int;
        fn ggml_backend_dev_description(device: *mut c_void) -> *const std::ffi::c_char;
    }
    const OWN_MEMORY: c_int = 1;
    const INSIDE_THE_PROCESSOR: c_int = 2;
    static CARD: OnceLock<Option<(c_int, String)>> = OnceLock::new();
    if CARD_FAILED.load(Ordering::Relaxed) {
        return None;
    }
    CARD.get_or_init(|| {
        // SAFETY: the devices whisper.cpp found stay as they are until whisp ends.
        let devices = (0..unsafe { ggml_backend_dev_count() }).map(|i| unsafe { ggml_backend_dev_get(i) });
        let cards = devices.map(|d| (d, unsafe { ggml_backend_dev_type(d) })).filter(|(_, kind)| [OWN_MEMORY, INSIDE_THE_PROCESSOR].contains(kind));
        let (place, (card, _)) = cards.enumerate().min_by_key(|(_, (_, kind))| *kind)?;
        let name = unsafe { std::ffi::CStr::from_ptr(ggml_backend_dev_description(card)) };
        Some((place as c_int, name.to_string_lossy().into_owned()))
    })
    .as_ref()
}

/// The graphics card couldn't take the speech model: the processor does the work until whisp ends.
#[cfg(not(target_os = "macos"))]
static CARD_FAILED: AtomicBool = AtomicBool::new(false);

/// The card helps, but not enough to listen to anything twice: those inside older processors.
#[cfg(not(target_os = "macos"))]
static CARD_SLOW: AtomicBool = AtomicBool::new(false);

/// What the shortest window may take before a card counts as slow. A meeting is up to ten of them
/// for every 15 seconds, when both sides talk and each phrase is asked for its language first.
#[cfg(not(target_os = "macos"))]
const SLOW: Duration = Duration::from_millis(800);

/// Has the card listen to two made-up sounds. The driver makes its programs for the first one, which
/// your first words would have to wait for; the second tells how fast it is.
#[cfg(not(target_os = "macos"))]
fn warm_up(state: &mut whisper_rs::WhisperState, own: bool) -> Option<Duration> {
    let length = WINDOWS[0].0 as usize * WHISPER_RATE as usize;
    // SAFETY: it only sets a number for this thread.
    unsafe { whisp_set_lang_audio_ctx(if own { window(length) } else { 0 }) };
    let mut listen = |pitch: f32| {
        let hum: Vec<f32> = (0..length).map(|i| (i as f32 * pitch).sin() * 0.1).collect();
        let started = Instant::now();
        state.pcm_to_mel(&hum, threads() as usize).and_then(|_| state.lang_detect(0, threads() as usize)).ok()?;
        Some(started.elapsed())
    };
    listen(0.05)?;
    listen(0.1)
}

/// Loads a model, on the graphics card when there is one and it fits.
fn load(path: &str, own: bool) -> Result<WhisperContext> {
    #[cfg(target_os = "macos")]
    let _ = own;
    let open = |card: Option<c_int>| {
        let mut params = WhisperContextParameters::default();
        // Made for graphics cards: on a processor it took a tenth longer.
        params.flash_attn(cfg!(target_os = "macos") || card.is_some());
        if cfg!(not(target_os = "macos")) {
            params.use_gpu(card.is_some()).gpu_device(card.unwrap_or(0));
        }
        WhisperContext::new_with_params(path, params).map_err(|e| anyhow!("loading the speech model: {e}"))
    };
    #[cfg(not(target_os = "macos"))]
    if let Some((place, name)) = graphics_card() {
        // A state is what it needs to listen, and may be what doesn't fit.
        if let Some((ctx, mut state)) = open(Some(*place)).ok().and_then(|c| c.create_state().ok().map(|s| (c, s))) {
            let took = warm_up(&mut state, own).unwrap_or_default();
            let slow = took > if own { SLOW } else { 3 * SLOW }; // another model listens to 30 seconds, not 10
            CARD_SLOW.store(slow, Ordering::Relaxed);
            log::info!("speech runs on {name}{}, {} ms for a sentence", if slow { ", a slow one" } else { "" }, took.as_millis());
            return Ok(ctx);
        }
        log::warn!("the speech model doesn't fit on {name}: the processor does the work");
        CARD_FAILED.store(true, Ordering::Relaxed);
    }
    open(None)
}

/// Listening costs next to nothing, so it may be done more than once. Not so on a processor, which
/// needs about as long as people talk, or on a slow graphics card.
pub fn quick() -> bool {
    #[cfg(target_os = "macos")]
    return true;
    #[cfg(not(target_os = "macos"))]
    return graphics_card().is_some() && !CARD_SLOW.load(Ordering::Relaxed);
}

/// A meeting is read in stretches that fit the shortest window, and each is listened to once, for its
/// language and its words together (patches/whisper.cmake). Only without a quick graphics card: with one,
/// a longer stretch and the voice detector's cut are worth listening twice.
fn listens_once(own: bool) -> bool {
    own && !quick()
}

/// How much of a meeting's waiting audio to read now. A stretch costs the same however short it is
/// where it is listened to once, so what would only begin another one waits for more.
pub fn worth_reading(samples: usize) -> usize {
    if quick() { samples } else { crate::focus::filling(samples, WINDOWS[0].0) }
}

/// One piece of recognised speech, timed relative to the audio it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    /// Language Whisper detected or was told ("en", "hi", ...).
    pub lang: String,
    /// Mean token probability Whisper gave this piece, 0–1.
    pub confidence: f32,
    /// Each word as Whisper wrote it, and how sure it was of that word, 0–1.
    pub words: Vec<(String, f32)>,
}

#[derive(Clone, Copy)]
pub struct Options<'a> {
    /// "auto" or a language code.
    pub language: &'a str,
    /// Names and terms to expect.
    pub words: &'a [String],
    /// The speaker is dictating or asking the agent, and `words` are the things they use: Whisper
    /// is told "I use Claude, Codex and Cursor.", which it follows far better than a glossary.
    pub i_use: bool,
    /// Skip silence with the VAD model (meetings).
    pub vad: bool,
}

/// The model for Hindi frees itself after this long without Hindi, when the main model stays
/// loaded for good.
const HINDI_IDLE_MINUTES: u32 = 10;

/// This many seconds of Hindi in meetings, and the model for Hindi is worth having.
const HINDI_WORTH_A_MODEL_S: usize = 30;

/// Every model that may be loaded when whisp quits, so `unload_all` can free them first.
static ALL: Mutex<Vec<std::sync::Weak<Transcriber>>> = Mutex::new(Vec::new());

/// Puts a transcriber on the list `unload_all` frees.
pub fn register(t: &std::sync::Arc<Transcriber>) {
    let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|w| w.strong_count() > 0);
    all.push(std::sync::Arc::downgrade(t));
}

/// Frees every registered model for good, before whisp exits (see `Transcriber::unload`).
pub fn unload_all() {
    let all: Vec<_> = ALL.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(|w| w.upgrade()).collect();
    for t in all {
        t.unload();
    }
}

pub struct Transcriber {
    model: Mutex<PathBuf>,
    vad_model: PathBuf,
    idle_unload: Option<Duration>,
    state: Mutex<Option<Loaded>>,
    /// Set by `unload` on the way out: the model is not loaded again after that.
    closed: AtomicBool,
    /// The last language "auto" was sure of, for clips too short to tell.
    recent: Mutex<Option<(&'static str, Instant)>>,
    /// A model that hears Hindi better, for the Hindi in a meeting (docs/speech-model.md).
    hindi: OnceLock<Box<Transcriber>>,
    /// Told when meetings had enough Hindi in them and that model was not on this Mac yet.
    hindi_missed: tokio::sync::Notify,
    /// How much Hindi that was so far, in samples.
    hindi_heard: std::sync::atomic::AtomicUsize,
    /// See `first_try_only`.
    first_try_only: bool,
}

struct Loaded {
    ctx: WhisperContext,
    /// It is whisp's own model (docs/speech-model.md), which takes short windows too (`window`).
    own: bool,
    last_used: Instant,
}

impl Transcriber {
    pub fn new(model: PathBuf, vad_model: PathBuf, unload_after_minutes: u32) -> Self {
        let idle_unload = (unload_after_minutes > 0)
            .then(|| Duration::from_secs(u64::from(unload_after_minutes) * 60));
        Self {
            model: Mutex::new(model),
            vad_model,
            idle_unload,
            state: Mutex::new(None),
            closed: Default::default(),
            recent: Mutex::new(None),
            hindi: OnceLock::new(),
            hindi_missed: Default::default(),
            hindi_heard: Default::default(),
            first_try_only: false,
        }
    }

    /// What Whisper isn't happy with it writes again, up to five times, each time more of a guess,
    /// and it calls itself surer of a guess than of what it heard. A model that is asked how sure
    /// it is should not.
    pub fn first_try_only(mut self) -> Self {
        self.first_try_only = true;
        self
    }

    /// With a second model for the Hindi in a meeting, used from the moment its file is there.
    /// It is only loaded while meetings have Hindi in them, so it always frees itself when idle.
    pub fn with_hindi(self, model: Option<PathBuf>) -> Self {
        self.add_hindi(model);
        self
    }

    /// The same for one that is at work already: it began with a model the second one doesn't go
    /// with, and changed over since. A second model it has stays.
    pub fn add_hindi(&self, model: Option<PathBuf>) {
        let minutes = self.idle_unload.map_or(HINDI_IDLE_MINUTES, |d| (d.as_secs() / 60) as u32);
        if let Some(m) = model {
            let _ = self.hindi.set(Box::new(Transcriber::new(m, self.vad_model.clone(), minutes)));
        }
    }

    /// The model for `samples` of Hindi: the second one when it is on this Mac.
    fn for_hindi(&self, samples: usize) -> &Transcriber {
        match self.hindi.get() {
            Some(hindi) if hindi.model.lock().unwrap_or_else(|e| e.into_inner()).exists() => hindi,
            Some(_) => {
                // A phrase taken for Hindi by mistake is not worth a download of 570 MB.
                let heard = self.hindi_heard.fetch_add(samples, Ordering::Relaxed) + samples;
                if heard >= HINDI_WORTH_A_MODEL_S * WHISPER_RATE as usize {
                    self.hindi_missed.notify_one();
                }
                self
            }
            None => self,
        }
    }

    #[cfg(test)]
    pub fn heard_hindi(&self, seconds: usize) {
        self.for_hindi(seconds * WHISPER_RATE as usize);
    }

    /// Returns once meetings had enough Hindi in them that the second model would have heard
    /// better.
    pub async fn hindi_missed(&self) {
        self.hindi_missed.notified().await;
    }

    /// Loads the model now, so the first dictation does not wait for it.
    pub fn warm(&self) -> Result<()> {
        let mut guard = self.state.lock().map_err(|_| anyhow!("model lock poisoned"))?;
        self.ensure_loaded(&mut guard)?;
        Ok(())
    }

    /// Uses another model file from the next transcription on.
    pub fn change_model(&self, model: PathBuf) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *self.model.lock().unwrap_or_else(|e| e.into_inner()) = model;
        *guard = None;
    }

    /// Frees the model when it has been idle long enough. Called from a timer.
    pub fn unload_if_idle(&self) {
        let Some(limit) = self.idle_unload else { return };
        if let Ok(mut guard) = self.state.try_lock() {
            if guard.as_ref().is_some_and(|l| l.last_used.elapsed() >= limit) {
                *guard = None;
                log::info!("speech model unloaded after {} idle minutes", limit.as_secs() / 60);
            }
        }
        if let Some(hindi) = self.hindi.get() {
            hindi.unload_if_idle();
        }
    }

    /// Frees the model for good, before whisp exits. The Metal backend asserts at exit when a
    /// model is still loaded, which turned every quit into "Abort trap: 6". Waits for a
    /// transcription in progress to finish.
    pub fn unload(&self) {
        self.closed.store(true, Ordering::Relaxed);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
        if let Some(hindi) = self.hindi.get() {
            hindi.unload();
        }
    }

    fn ensure_loaded<'g>(&self, guard: &'g mut Option<Loaded>) -> Result<&'g mut Loaded> {
        if guard.is_none() {
            if self.closed.load(Ordering::Relaxed) {
                bail!("whisp is quitting");
            }
            let model = self.model.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if !model.exists() {
                bail!(
                    "speech model not found at {}. Run `whisp models pull` first.",
                    model.display()
                );
            }
            processor_will_do()?;
            let started = Instant::now();
            let path = model.to_str().ok_or_else(|| anyhow!("model path is not UTF-8"))?;
            let own = model.file_name().is_some_and(|n| n == crate::config::SPEECH_MODEL);
            let ctx = load(path, own)?;
            log::info!("speech model loaded in {:.1}s", started.elapsed().as_secs_f32());
            *guard = Some(Loaded { ctx, own, last_used: Instant::now() });
        }
        Ok(guard.as_mut().expect("loaded above"))
    }

    /// Transcribes 16 kHz mono audio. Calls are serialised: the GPU runs one at a time.
    pub fn transcribe(&self, samples: &[f32], opts: &Options) -> Result<Vec<Piece>> {
        let never = AtomicBool::new(false);
        Ok(self.transcribe_unless(samples, opts, &never)?.unwrap_or_default())
    }

    /// The same, but given up as soon as `stop` is set, so the GPU is free for something more
    /// urgent: None then. Whisper looks at `stop` after listening to the audio (about a second,
    /// which can't be cut short) and after every word it writes.
    pub fn transcribe_unless(&self, samples: &[f32], opts: &Options, stop: &AtomicBool) -> Result<Option<Vec<Piece>>> {
        let Some(mut pieces) = self.read(samples, opts, true, stop)? else { return Ok(None) };
        // "करेंगे।" ("we will") is an answer people give, and also what Whisper reads from the end of
        // its prompt when it hears next to nothing. Asked again without the prompt, it can't.
        if pieces.iter().any(|p| p.lang == "hi" && is_style_end(&p.text)) {
            let Some(heard) = self.read(samples, &Options { language: "hi", ..*opts }, false, stop)? else { return Ok(None) };
            pieces.retain(|p| !is_style_end(&p.text) || heard.iter().any(|h| ends_with_words(&h.text, &p.text)));
        }
        Ok(Some(pieces))
    }

    /// One pass of Whisper, with or without its prompt.
    fn read(&self, samples: &[f32], opts: &Options, prompted: bool, stop: &AtomicBool) -> Result<Option<Vec<Piece>>> {
        // Whisper pads anything under a second; very short clips are usually key clicks.
        if samples.len() < (WHISPER_RATE as usize) / 2 {
            return Ok(Some(Vec::new()));
        }
        let mut guard = self.state.lock().map_err(|_| anyhow!("model lock poisoned"))?;
        if stop.load(Ordering::Relaxed) {
            return Ok(None); // while waiting for its turn
        }
        let loaded = self.ensure_loaded(&mut guard)?;
        loaded.last_used = Instant::now();

        let mut state =
            loaded.ctx.create_state().map_err(|e| anyhow!("creating whisper state: {e}"))?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        let once = opts.vad && listens_once(loaded.own);
        if once && has_voice(&self.vad_model, samples) == Some(false) {
            return Ok(Some(Vec::new()));
        }
        let lang: String = if opts.language == "auto" {
            self.pick_language(&mut state, samples, loaded.own, once).to_owned()
        } else {
            opts.language.to_owned()
        };
        if stop.load(Ordering::Relaxed) {
            return Ok(None); // finding the language takes as long as listening does
        }
        if once && opts.language == "auto" && lang == "hi" {
            let hindi = self.for_hindi(samples.len());
            if !std::ptr::eq(hindi, self) {
                return hindi.read(samples, &Options { language: "hi", ..*opts }, prompted, stop);
            }
        }
        params.set_language(Some(&lang));
        params.set_detect_language(false);
        params.set_translate(false);
        params.set_no_context(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_suppress_blank(true);
        params.set_n_threads(if once { threads_beside_a_call() } else { threads() });
        if self.first_try_only {
            params.set_temperature_inc(0.0);
        }
        let short = if loaded.own && (!opts.vad || once) { window(samples.len()) } else { 0 };
        let timed = short == 0 || once;
        if short > 0 {
            params.set_audio_ctx(short);
            // The model writes its times as if the window were 30 seconds, so a sentence that ends
            // half way looked like the end of the clip, and Whisper left out the rest. Only the
            // builds that listen once put them right (patches/whisper.cmake).
            params.set_no_timestamps(!timed);
        }
        let written = |w: &[String]| {
            let lead = if loaded.own && opts.i_use && lang == "en" { lead_in(w) } else { "" };
            format!("{lead}{}", initial_prompt(&lang, w, opts.i_use))
        };
        let fits = |w: &[String]| {
            let prompt = written(w);
            // Room for one token per byte: whisper-rs doesn't catch a list that is too short.
            loaded.ctx.tokenize(&prompt, prompt.len() + 8).map_or(true, |t| t.len() <= PROMPT_TOKENS)
        };
        let prompt = written(hints_that_fit(opts.words, fits));
        if !prompt.is_empty() && prompted {
            params.set_initial_prompt(&prompt);
        }
        let vad_path = self.vad_model.to_str().map(str::to_owned);
        if opts.vad && !once {
            if let Some(path) = vad_path.as_deref().filter(|_| self.vad_model.exists()) {
                params.set_vad_model_path(Some(path));
                let mut vad = WhisperVadParams::new();
                vad.set_min_silence_duration(500);
                vad.set_speech_pad(200);
                params.set_vad_params(vad);
                params.enable_vad(true);
            }
        }

        // SAFETY: Whisper calls `is_set` with this pointer only while `full` runs, and `stop` is
        // borrowed for longer than that. (whisper-rs's own `set_abort_callback_safe` hands the
        // closure over as the wrong type, so it is not used.)
        unsafe {
            params.set_abort_callback(Some(is_set));
            params.set_abort_callback_user_data(std::ptr::from_ref(stop).cast_mut().cast());
        }
        if let Err(e) = state.full(params, samples) {
            if stop.load(Ordering::Relaxed) {
                loaded.last_used = Instant::now();
                return Ok(None);
            }
            bail!("transcribing: {e}");
        }
        let mut pieces = Vec::new();
        for seg in state.as_iter() {
            let text = seg.to_str_lossy().map(|t| whole_letters(t.trim())).unwrap_or_default();
            let tokens = || (0..seg.n_tokens()).filter_map(|i| seg.get_token(i));
            let probs: Vec<f32> = tokens().map(|t| t.token_probability()).collect();
            let confidence = if probs.is_empty() { 0.0 } else { probs.iter().sum::<f32>() / probs.len() as f32 };
            if text.is_empty() || seg.no_speech_probability() > 0.8 {
                continue;
            }
            // Whisper writes "Thank you." over silence, and now and then "Okay." or "Yes." over
            // noise, and is about as sure of them as of real ones: the voice detector decides.
            let voice = || has_voice(&self.vad_model, samples);
            let doubtful = if is_hallucination(&text) {
                !(opts.i_use && is_goodbye(&text) && voice() == Some(true))
            } else {
                !opts.vad && confidence < UNSURE && plain_words(&text).len() == 1 && voice() == Some(false)
            };
            if doubtful {
                log::debug!("left out \"{text}\" ({confidence:.2} sure): Whisper writes that over silence", text = crate::logfile::private(&text));
                continue;
            }
            if opts.i_use && is_sentence_echo(&text, opts.words) {
                continue;
            }
            let (start_ms, end_ms) = if !timed {
                (0, samples.len() as u64 * 1000 / u64::from(WHISPER_RATE)) // one piece, no times
            } else {
                (seg.start_timestamp().max(0) as u64 * 10, seg.end_timestamp().max(0) as u64 * 10)
            };
            // (What comes after the last word in the token list are times and marks, not text.)
            let written = tokens().filter(|t| t.token_id() < loaded.ctx.token_eot());
            let words = words(written.map(|t| (t.to_str_lossy().unwrap_or_default().into_owned(), t.token_probability())));
            pieces.push(Piece {
                confidence,
                words,
                start_ms,
                end_ms,
                text,
                lang: lang.clone(),
            });
        }
        log::debug!("read {:.1} s of sound in {:.1} s", samples.len() as f32 / WHISPER_RATE as f32, loaded.last_used.elapsed().as_secs_f32());
        loaded.last_used = Instant::now();
        Ok(Some(without_repeats(pieces)))
    }

    /// Audio in which people may change language from one sentence to the next (meetings). With
    /// the language on "auto", every phrase is asked for its own, and each stretch in one language
    /// is transcribed by itself: heard as one, English among Hindi came out in Hindi letters and
    /// Hindi among English was translated or left out.
    pub fn transcribe_mixed(&self, audio: &Joined, opts: &Options) -> Result<Vec<Piece>> {
        let mut out = Vec::new();
        for (run, language) in self.stretches(&audio.samples, opts.language)? {
            let part = audio.part(run);
            let back = |ms: u64| part.original(ms as usize * WHISPER_RATE as usize / 1000) as u64 * 1000 / u64::from(WHISPER_RATE);
            // whisp's own model is half a model tuned on many languages and half Whisper as it
            // was, for the sake of English names. The tuned model alone gets more Hindi right.
            let model = if language == "hi" { self.for_hindi(part.samples.len()) } else { self };
            let pieces = model.transcribe(&part.samples, &Options { language, ..*opts })?;
            out.extend(pieces.into_iter().map(|p| Piece { start_ms: back(p.start_ms), end_ms: back(p.end_ms), ..p }));
        }
        Ok(out)
    }

    /// The stretches of `samples` to read one by one, each in one language, or in "auto" where `read`
    /// finds it.
    fn stretches<'a>(&self, samples: &[f32], language: &'a str) -> Result<Vec<(Range<usize>, &'a str)>> {
        let mut guard = self.state.lock().map_err(|_| anyhow!("model lock poisoned"))?;
        let loaded = self.ensure_loaded(&mut guard)?;
        loaded.last_used = Instant::now();
        if listens_once(loaded.own) {
            return Ok(crate::focus::clips(samples, WINDOWS[0].0).into_iter().map(|r| (r, language)).collect());
        }
        if language != "auto" {
            return Ok(vec![(0..samples.len(), language)]);
        }
        let mut state = loaded.ctx.create_state().map_err(|e| anyhow!("creating whisper state: {e}"))?;
        // Another model listens to 30 seconds for every phrase: too much work, so it is asked once.
        // So is any model without a graphics card.
        let phrases = if loaded.own && quick() { crate::focus::phrases(samples) } else { std::iter::once(0..samples.len()).collect() };
        let picks = phrases.into_iter().map(|r| {
            let lang = self.pick_language(&mut state, &samples[r.clone()], loaded.own, true);
            (r, lang)
        });
        Ok(runs(picks))
    }

    /// The language "auto" was last sure of, if that was after `since`.
    pub fn sure_language(&self, since: Instant) -> Option<&'static str> {
        let recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        recent.filter(|(_, at)| *at >= since).map(|(lang, _)| lang)
    }
}

/// Puts the pieces Whisper writes words in together: a word is as sure as all of its pieces are.
/// A comma or full stop belongs to the word before it and says nothing about how sure that is.
fn words(tokens: impl Iterator<Item = (String, f32)>) -> Vec<(String, f32)> {
    let mut words: Vec<(String, f32)> = Vec::new();
    for (text, sure) in tokens {
        let sure = if text.chars().any(char::is_alphanumeric) { sure } else { 1.0 };
        match words.last_mut().filter(|_| !text.starts_with(' ')) {
            Some((word, all)) => {
                word.push_str(&text);
                *all *= sure;
            }
            None => words.push((text.trim_start().to_owned(), sure)),
        }
    }
    words
}

/// Whisper's question "should I give up?", answered from the `AtomicBool` it was given.
unsafe extern "C" fn is_set(stop: *mut c_void) -> bool {
    // SAFETY: `transcribe_unless` passes a live `AtomicBool`.
    unsafe { &*stop.cast::<AtomicBool>() }.load(Ordering::Relaxed)
}

/// Whisper listens to 30 seconds however short the clip is, which is most of the wait. A model
/// trained on shorter windows too can listen to just enough of them: up to so many seconds of
/// audio, so many steps of 20 ms. The Metal backend needs a multiple of 256. With less room than
/// this after the last word, more words went wrong (docs/speech-model.md).
const WINDOWS: &[(f32, c_int)] = &[(8.0, 512), (14.0, 768), (19.0, 1024)];

/// The window for a clip, as whisper.cpp's `audio_ctx`: 0 is all 30 seconds.
fn window(samples: usize) -> c_int {
    let seconds = samples as f32 / WHISPER_RATE as f32;
    WINDOWS.iter().find(|(up_to, _)| seconds <= *up_to).map_or(0, |(_, steps)| *steps)
}

extern "C" {
    /// The window language detection listens to, on this thread from now on. Added to whisper.cpp
    /// by patches/whisper.cmake, which also makes short windows work: when this one is "undefined"
    /// at the end of a build, run `cargo clean -p whisper-rs-sys` and build in whisp's own folder.
    pub(crate) fn whisp_set_lang_audio_ctx(audio_ctx: c_int);
}

fn threads() -> i32 {
    std::thread::available_parallelism().map(|n| n.get().min(8) as i32).unwrap_or(4)
}

/// Leaves the call a core of its own. whisper.cpp's threads wait for the slowest of them: with one
/// of four cores taken by something else, four needed 13.5 seconds where three needed 9.
fn threads_beside_a_call() -> i32 {
    std::thread::available_parallelism().map(|n| (n.get() - 1).clamp(1, 8) as i32).unwrap_or(4)
}

/// How long a clip's speech must be, and how far ahead one language must be, for "auto" to trust
/// its pick. "हाँ ये ठीक है" alone (one second) came out as Chinese, then as English.
const SURE_SECONDS: f32 = 2.0;
const SURE_SHARE: f32 = 0.75;
/// A phrase of a longer talk is whole words between two pauses, so less speech tells: "Did you
/// talk to Ramesh?" among Hindi has 1.6 seconds, and was read as Hindi.
const PHRASE_SECONDS: f32 = 1.5;
/// How long a sure pick stands in for clips too short to tell.
const RECENT_FOR: Duration = Duration::from_secs(5 * 60);

/// English or Hindi: whichever Whisper finds likelier, counting Urdu as Hindi. Returns the pick
/// and whether it is sure. Of a `phrase` in a longer talk it isn't when a third language is likely
/// too: a mumbled Hindi one was half English and a third something else, and came out as English
/// nobody had said.
fn choose(en: f32, hindi: f32, speech_seconds: f32, phrase: bool) -> (&'static str, bool) {
    let lang = if hindi > en { "hi" } else { "en" };
    let total = if phrase { 1.0 } else { en + hindi };
    let share = if total > 0.0 { en.max(hindi) / total } else { 0.0 };
    let enough = if phrase { PHRASE_SECONDS } else { SURE_SECONDS };
    (lang, speech_seconds >= enough && share >= SURE_SHARE)
}

/// A clip too short or too mixed to tell takes the last sure pick, if it is recent.
fn settle(pick: (&'static str, bool), recent: Option<(&'static str, Instant)>) -> &'static str {
    match (pick, recent) {
        ((lang, true), _) => lang,
        ((_, false), Some((last, at))) if at.elapsed() < RECENT_FOR => last,
        ((lang, false), _) => lang,
    }
}

impl Transcriber {
    /// The languages "auto" chooses between: calls at the office are in English or Hindi.
    ///
    /// Whisper's own detection picks from about 100 languages and often hears Hindi as Urdu
    /// (spoken they are nearly the same language, written in different scripts), which writes
    /// Hindi in Urdu script, and short clips come out as anything. So whisp asks Whisper how likely
    /// each language is, counts Urdu as Hindi, and lets a short clip follow the last sure pick.
    fn pick_language(&self, state: &mut whisper_rs::WhisperState, samples: &[f32], own: bool, phrase: bool) -> &'static str {
        let speech = speech_only(samples);
        let seconds = speech.len() as f32 / WHISPER_RATE as f32;
        // On a processor the clip as it is, unless most of it is silence: then reading it needs no
        // second listening.
        let threads = if listens_once(own) && phrase { threads_beside_a_call() } else { threads() } as usize;
        let heard = if !quick() && 2 * speech.len() > samples.len() { samples } else { &speech };
        // SAFETY: it only sets a number for this thread.
        unsafe { whisp_set_lang_audio_ctx(if own { window(heard.len()) } else { 0 }) };
        let probs = state
            .pcm_to_mel(heard, threads)
            .and_then(|_| state.lang_detect(0, threads))
            .map(|(_, p)| p);
        let p = match probs {
            Ok(p) => p,
            Err(e) => {
                log::warn!("language detection failed ({e}); using English");
                return "en";
            }
        };
        let at = |code: &str| whisper_rs::get_lang_id(code).and_then(|i| p.get(i as usize)).copied().unwrap_or(0.0);
        let pick = choose(at("en"), at("hi") + at("ur"), seconds, phrase);
        let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        let lang = settle(pick, *recent);
        if pick.1 {
            *recent = Some((pick.0, Instant::now()));
        }
        log::debug!("language: en {:.2}, hi {:.2}, ur {:.2}, {seconds:.1}s -> {lang}", at("en"), at("hi"), at("ur"));
        lang
    }
}

/// Neighbours in the same language made one.
fn runs(phrases: impl Iterator<Item = (Range<usize>, &'static str)>) -> Vec<(Range<usize>, &'static str)> {
    let mut out: Vec<(Range<usize>, &'static str)> = Vec::new();
    for (phrase, lang) in phrases {
        match out.last_mut() {
            Some((run, l)) if *l == lang => run.end = phrase.end,
            _ => out.push((phrase, lang)),
        }
    }
    out
}

/// The audible parts of a clip, up to the 30 s Whisper looks at, so a chunk that starts with
/// silence or someone else's murmur is judged on its speech.
fn speech_only(samples: &[f32]) -> Vec<f32> {
    let max = 30 * WHISPER_RATE as usize;
    let mut out = Vec::new();
    for r in crate::focus::audible(samples) {
        out.extend_from_slice(&samples[r]);
        if out.len() >= max {
            out.truncate(max);
            break;
        }
    }
    if out.len() < WHISPER_RATE as usize { samples.to_vec() } else { out }
}

/// Text Whisper reads as if it came just before the audio. For Hindi it shows the way people
/// mix English into Hindi at work (Hinglish): Hindi in Devanagari, English words in English, so
/// "meeting" stays "meeting" instead of "मीटिंग".
const HINGLISH_STYLE: &str = "हाँ, तो आज की meeting में हम project का status और next steps discuss करेंगे।";

/// What Whisper's prompt holds. It keeps the end of a longer one, so the first hints (your own
/// words) would be the ones lost.
const PROMPT_TOKENS: usize = 220;

/// The hints from the start of `words` that fit, per `fits`.
fn hints_that_fit(words: &[String], fits: impl Fn(&[String]) -> bool) -> &[String] {
    if fits(words) {
        return words;
    }
    // Most hints that fit: `low` always fits, `high` never does.
    let (mut low, mut high) = (0, words.len());
    while high - low > 1 {
        let mid = (low + high) / 2;
        if fits(&words[..mid]) {
            low = mid;
        } else {
            high = mid;
        }
    }
    log::debug!("{low} of {} hints fit the speech model", words.len());
    &words[..low]
}

/// The agent's wake phrase as a hint, given first when a request may start with it.
pub const WAKE_HINT: &str = "Hey Wisp";

/// Whisper treats the prompt as preceding text, so the names in it bias spelling. How it is
/// written matters: with the same names in the same order, a real "What's going on in my Claude?"
/// came out as "cloud" after "Glossary: …" and right after "I use …".
fn initial_prompt(lang: &str, words: &[String], i_use: bool) -> String {
    let words: Vec<&str> = words.iter().map(|w| w.trim()).filter(|w| !w.is_empty()).collect();
    let names = match words.as_slice() {
        [] => String::new(),
        [WAKE_HINT] if i_use => format!("{WAKE_HINT}."),
        [WAKE_HINT, rest @ ..] if i_use => format!("{WAKE_HINT}, I use {}.", listed(rest)),
        _ if i_use => format!("I use {}.", listed(&words)),
        _ => format!("Glossary: {}.", words.join(", ")),
    };
    match (lang, names.is_empty()) {
        ("hi", true) => HINGLISH_STYLE.to_owned(),
        ("hi", false) => format!("{HINGLISH_STYLE} {names}"),
        _ => names,
    }
}

/// "A, B and C".
fn listed(words: &[&str]) -> String {
    match words {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => words.concat(),
    }
}

/// Said before the names when "Codex" is one of them. Without it whisp's own model wrote every
/// "codecs" as "Codex"; with it none, and "Codex" stayed right. The same trick with "cloud" is not
/// used: it costs "Claude", which is said more.
const CODECS: &str = "Audio and video codecs. ";

fn lead_in(words: &[String]) -> &'static str {
    let wake = words.first().is_some_and(|w| w == WAKE_HINT);
    if !wake && words.iter().any(|w| w.trim().eq_ignore_ascii_case("codex")) { CODECS } else { "" }
}

/// "I use Claude, Codex, Cursor and Warp.": the prompt read back over silence. Someone who names
/// one or two of them that way is left alone.
fn is_sentence_echo(text: &str, hints: &[String]) -> bool {
    let said = plain_words(text);
    let lead = plain_words(lead_in(hints));
    if !said.is_empty() && said == lead {
        return true;
    }
    let known: Vec<String> = hints.iter().flat_map(|h| plain_words(h)).chain(lead).collect();
    let Some(at) = said.windows(2).position(|w| w[0] == "i" && w[1] == "use") else { return false };
    let (before, after) = (&said[..at], &said[at + 2..]);
    let names = after.iter().filter(|w| *w != "and").count();
    names >= 4 && before.iter().chain(after).all(|w| w == "and" || known.contains(w))
}

/// Whisper writes when a sentence ended and listens on from there. Now and then that time is wrong
/// (fifteen seconds of talk in a sixth of a second, or in no time at all), so it hears the same
/// words again, often as several shorter pieces. What it wrote the first time is left out.
fn without_repeats(pieces: Vec<Piece>) -> Vec<Piece> {
    // Nobody says more letters a second than this; 19 was the most in our recordings.
    const LETTERS_A_SECOND: u64 = 40;
    let again: Vec<bool> = pieces
        .iter()
        .enumerate()
        .map(|(at, piece)| {
            let words = whole_words(&piece.text);
            let time = piece.end_ms.saturating_sub(piece.start_ms);
            // A short word's time can be a little off, but not nothing.
            let room = if time == 0 { 0 } else { 20 + time * LETTERS_A_SECOND / 1000 };
            if words.is_empty() || piece.text.chars().count() as u64 <= room {
                return false;
            }
            // What follows, for about as many words.
            let mut next: Vec<String> = Vec::new();
            for later in &pieces[at + 1..] {
                if next.len() > words.len() * 3 / 2 {
                    break;
                }
                next.extend(whole_words(&later.text));
            }
            let said_again = words.iter().filter(|x| next.contains(x)).count();
            !next.is_empty() && said_again * 2 >= words.len()
        })
        .collect();
    let mut again = again.into_iter();
    pieces.into_iter().filter(|_| !again.next().unwrap_or(false)).collect()
}

/// The words of `text`, Hindi ones with their vowel signs, which are not letters to Rust.
fn whole_words(text: &str) -> Vec<String> {
    let in_word = |c: char| c.is_alphanumeric() || (('\u{900}'..='\u{97f}').contains(&c) && c != '।' && c != '॥');
    text.split(|c: char| !in_word(c)).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// Hindi with its letters whole. whisp's own model now and then writes a part of a letter twice
/// ("थोडड़ा", "फ्लााइट", about 1 word in 120), half of its bytes, or a letter of a neighbouring script.
fn whole_letters(text: &str) -> String {
    // The vowels as signs on a letter, and standing alone.
    const SIGNS: &str = "ािीुूृॅेैॉोौ";
    const ALONE: &str = "आइईउऊऋऍएऐऑओऔ";
    const VIRAMA: char = '्';
    let hindi = text.contains(|c| ('\u{900}'..='\u{97f}').contains(&c));
    // Bengali, Gurmukhi and Gujarati have the same letters in the same places.
    let own_script = |c: char| match c {
        '\u{980}'..='\u{aff}' if hindi => char::from_u32(0x900 + (c as u32 & 0x7f)).unwrap_or(c),
        _ => c,
    };
    let mut out = String::with_capacity(text.len());
    let text: String = text.chars().map(own_script).collect();
    let text = text.replace(char::REPLACEMENT_CHARACTER, "").replace("डड़", "ड़").replace("डड\u{93c}", "ड\u{93c}");
    for c in text.replace("ढढ़", "ढ़").replace("ढढ\u{93c}", "ढ\u{93c}").chars() {
        let after_sign = out.chars().next_back().filter(|b| SIGNS.contains(*b));
        match (SIGNS.chars().position(|s| s == c), after_sign) {
            (Some(_), Some(before)) if before == c => {}
            (Some(i), Some(_)) => out.extend(ALONE.chars().nth(i)),
            _ if c == VIRAMA && out.ends_with(VIRAMA) => {}
            _ => out.push(c),
        }
    }
    out
}

fn plain_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// A lone word Whisper is less sure of than this counts only when a voice is heard with it.
const UNSURE: f32 = 0.8;

/// Whether anyone speaks in `samples`, says the voice detector (the one meetings use). None when
/// it can't be asked: its file isn't there.
fn has_voice(vad_model: &Path, samples: &[f32]) -> Option<bool> {
    let path = vad_model.to_str().filter(|_| vad_model.exists())?;
    let louder = crate::audio::leveled(samples); // it misses whispers otherwise
    let mut on_cpu = WhisperVadContextParams::new();
    on_cpu.set_use_gpu(false);
    let mut params = WhisperVadParams::new();
    params.set_min_speech_duration(100); // "Bye" is short
    WhisperVadContext::new(path, on_cpu)
        .and_then(|mut vad| vad.segments_from_samples(params, &louder))
        .ok()
        .map(|speech| speech.num_segments() > 0)
}

/// All there is to a short reply, but also what Whisper writes over silence.
fn is_goodbye(text: &str) -> bool {
    ["thank you", "bye"].contains(&plain_words(text).join(" ").as_str())
}

/// Phrases Whisper is known to invent over silence or noise.
fn is_hallucination(text: &str) -> bool {
    let t = text.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    const KNOWN: &[&str] = &[
        "thank you",
        "thanks for watching",
        "thank you for watching",
        "please subscribe",
        "subtitles by the amara.org community",
        "you",
        "bye",
    ];
    // Whisper sometimes repeats its prompt ("Glossary: …") over silence.
    let style = HINGLISH_STYLE.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    t.is_empty() || KNOWN.contains(&t.as_str()) || t.starts_with("glossary") || t.starts_with(&style) || text.starts_with('[') && text.ends_with(']')
        || text.starts_with('(') && text.ends_with(')')
}

/// The last word or words of the Hindi prompt and nothing else.
fn is_style_end(text: &str) -> bool {
    !plain_words(text).is_empty() && ends_with_words(HINGLISH_STYLE, text)
}

/// Whether the last words of `text` are `end`.
fn ends_with_words(text: &str, end: &str) -> bool {
    plain_words(text).ends_with(&plain_words(end))
}

/// A piece made only of the hint words, two or more ("Bedrock, Kshitij."): Whisper repeating its
/// prompt, not someone listing them. One word alone ("Kshitij?") may well be someone calling.
/// For meetings: in a dictation or a request you may well say two of your own words.
pub fn is_prompt_echo(text: &str, hints: &[String]) -> bool {
    let known: Vec<String> = hints.iter().flat_map(|h| plain_words(h)).collect();
    let said = plain_words(text);
    said.len() >= 2 && said.iter().all(|w| known.contains(w))
}

/// Mean confidence over pieces, weighted by text length.
pub fn mean_confidence(pieces: &[Piece]) -> f32 {
    let total: usize = pieces.iter().map(|p| p.text.len()).sum();
    if total == 0 {
        return 0.0;
    }
    pieces.iter().map(|p| p.confidence * p.text.len() as f32).sum::<f32>() / total as f32
}

/// Joins pieces into one line of text.
pub fn join_text(pieces: &[Piece]) -> String {
    pieces.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_lists_words() {
        assert_eq!(initial_prompt("en", &[], false), "");
        assert_eq!(
            initial_prompt("en", &["Bedrock".into(), " Kshitij ".into()], false),
            "Glossary: Bedrock, Kshitij."
        );
    }

    #[test]
    fn what_you_use_is_written_as_a_sentence() {
        let p = |w: &[&str]| initial_prompt("en", &w.iter().map(|w| w.to_string()).collect::<Vec<_>>(), true);
        assert_eq!(p(&[]), "");
        assert_eq!(p(&["Claude"]), "I use Claude.");
        assert_eq!(p(&["Claude", "Codex", "Warp"]), "I use Claude, Codex and Warp.");
        assert_eq!(p(&["Hey Wisp", "Claude", "Warp"]), "Hey Wisp, I use Claude and Warp.");
        assert_eq!(p(&["Hey Wisp"]), "Hey Wisp.");
    }

    #[test]
    fn the_sentence_read_back_is_dropped() {
        let hints: Vec<String> = ["Hey Wisp", "Claude", "Claude Code", "Codex", "Cursor"].map(String::from).to_vec();
        assert!(is_sentence_echo("I use Claude, Claude Code, Codex and Cursor.", &hints));
        assert!(is_sentence_echo("Hey Wisp, I use Claude, Codex, Cursor, Claude", &hints));
        assert!(!is_sentence_echo("I use Claude and Codex.", &hints), "someone may say that");
        assert!(!is_sentence_echo("I use Claude, Codex and Cursor for work every day.", &hints));
        assert!(!is_sentence_echo("Open Claude.", &hints));
        let dictation = &hints[1..];
        assert!(is_sentence_echo("Audio and video codecs.", dictation));
        assert!(is_sentence_echo("Audio and video codecs. I use Claude, Claude Code, Codex and Cursor.", dictation));
        assert!(!is_sentence_echo("Audio and video codecs.", &["Claude".into()]), "not in that prompt");
    }

    #[test]
    fn codecs_are_named_before_codex() {
        let lead = |w: &[&str]| lead_in(&w.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert_eq!(lead(&["Claude", "Codex"]), CODECS);
        assert_eq!(lead(&["Claude", "Cursor"]), "");
        assert_eq!(lead(&[WAKE_HINT, "Codex"]), "", "the wake phrase comes first");
    }

    #[test]
    fn a_word_is_as_sure_as_its_pieces() {
        let tokens = [(" Hey", 0.9), (" W", 0.5), ("isp", 0.8), (",", 0.1), (" open", 1.0), (".", 0.2)];
        let words = words(tokens.into_iter().map(|(t, p)| (t.to_owned(), p)));
        assert_eq!(words, [("Hey".to_owned(), 0.9), ("Wisp,".to_owned(), 0.4), ("open.".to_owned(), 1.0)]);
    }

    #[test]
    fn too_many_hints_lose_the_last_ones() {
        let words: Vec<String> = (0..50).map(|i| format!("w{i}")).collect();
        let room = |n: usize| move |w: &[String]| w.len() <= n;
        assert_eq!(hints_that_fit(&words, room(50)).len(), 50);
        assert_eq!(hints_that_fit(&words, room(17)), &words[..17]);
        assert!(hints_that_fit(&words, room(0)).is_empty());
        assert!(hints_that_fit(&[], room(0)).is_empty());
    }

    #[test]
    fn hindi_letters_are_made_whole() {
        for (wrote, meant) in [
            ("थोडड़ा सा", "थोड़ा सा"),
            ("थोड\u{921}\u{93c}ी", "थोड\u{93c}ी"),
            ("फ्लााइट", "फ्लाइट"),
            ("इनििशियली", "इनिशियली"),
            ("सेकंड स्लािड?", "सेकंड स्लाइड?"),
            ("मॉर्\u{fffd}्निंग", "मॉर्निंग"),
            ("मजা\u{995}", "मजाक"),
            ("মিটিং", "মিটিং"),
            ("हाँ, गड्डा और लड़ाई। Let's go", "हाँ, गड्डा और लड़ाई। Let's go"),
        ] {
            assert_eq!(whole_letters(wrote), meant);
        }
    }

    #[test]
    fn words_heard_twice_are_written_once() {
        let piece = |start_ms, end_ms, text: &str| Piece { start_ms, end_ms, text: text.into(), lang: "hi".into(), confidence: 0.8, words: Vec::new() };
        let first = piece(3060, 3220, "प्लस फिर पहले मैं सोच रही थी कि flatmates देखूँ पर flatmates में भी");
        let again = piece(3220, 9840, "पहले मैं सोच रही थी कि flatmates देखूँ, बट flatmates में भी आगे है।");
        let before = piece(1020, 3060, "ये समझ नहीं आ रहा।");
        assert_eq!(without_repeats(vec![before.clone(), first.clone(), again.clone()]), [before, again.clone()]);
        // The last words, other words, and words said twice at an ordinary speed all stay.
        let other = piece(3220, 9840, "तो इसलिए मैंने अकेले रहने का सोचा।");
        let slowly = piece(1000, 5000, &first.text);
        for kept in [vec![first.clone()], vec![first.clone(), other.clone()], vec![slowly, again.clone()]] {
            assert_eq!(without_repeats(kept.clone()), kept);
        }
        // Written in no time at all, and then again in several pieces: a sentence, and a few words.
        let all = piece(5000, 5000, "इसलिए मेरे को ये समझ नहीं आ रहा। प्लस फिर पहले मैं सोच रही थी कि फ्लैटमेट देखो");
        let parts = [piece(5100, 7600, "इसलिए मेरे को ये समझ नहीं आ रहा। प्लस फिर"), piece(7600, 9500, "पहले मैं सोच रही थी कि फ्लैटमेट देखो,")];
        let cut = piece(9500, 9500, "मेरा फ्रेंड र");
        let whole = piece(9500, 13300, "मेरा फ्रेंड रहने आ रहे हैं या पेरेंट्स आ रहे हैं");
        let heard = vec![all, parts[0].clone(), parts[1].clone(), cut.clone(), whole.clone()];
        assert_eq!(without_repeats(heard), [parts[0].clone(), parts[1].clone(), whole]);
        // A word in no time that is not said again stays.
        assert_eq!(without_repeats(vec![cut.clone(), other.clone()]), [cut, other]);
        let yes = piece(9500, 9500, "हाँ");
        let is = piece(9500, 11000, "है ना, यही तो है।");
        assert_eq!(without_repeats(vec![yes.clone(), is.clone()]), [yes, is]);
    }

    #[test]
    fn hindi_goes_to_the_second_model_once_it_is_on_this_mac() {
        let second = std::env::temp_dir().join(format!("whisp-hindi-{}.bin", std::process::id()));
        let _ = std::fs::remove_file(&second);
        let stt = Transcriber::new("main.bin".into(), "vad.bin".into(), 0).with_hindi(Some(second.clone()));
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let missed = |stt: &Transcriber| rt.block_on(async { tokio::time::timeout(Duration::from_millis(20), stt.hindi_missed()).await.is_ok() });
        let seconds = |s: usize| s * WHISPER_RATE as usize;
        assert!(std::ptr::eq(stt.for_hindi(seconds(5)), &stt), "not here yet: the main model does it");
        assert!(!missed(&stt), "a phrase that may not have been Hindi at all");
        assert!(std::ptr::eq(stt.for_hindi(seconds(25)), &stt));
        assert!(missed(&stt), "half a minute of it: worth downloading the model");
        std::fs::write(&second, "a model").unwrap();
        assert!(std::ptr::eq(stt.for_hindi(seconds(60)), &**stt.hindi.get().unwrap()));
        assert!(!missed(&stt));
        // It frees itself when idle though the main model stays loaded for good.
        assert_eq!(stt.hindi.get().unwrap().idle_unload, Some(Duration::from_secs(600)));
        let plain = Transcriber::new("main.bin".into(), "vad.bin".into(), 0);
        assert!(std::ptr::eq(plain.for_hindi(seconds(60)), &plain) && !missed(&plain), "without one, nothing is asked for");
        std::fs::remove_file(second).unwrap();
    }

    #[test]
    fn phrases_in_one_language_stay_together() {
        let got = runs([(0..5, "hi"), (5..9, "hi"), (9..12, "en"), (12..20, "hi")].into_iter());
        assert_eq!(got, vec![(0..9, "hi"), (9..12, "en"), (12..20, "hi")]);
        assert!(runs(std::iter::empty()).is_empty());
    }

    #[test]
    fn hindi_prompt_shows_hinglish() {
        assert_eq!(initial_prompt("hi", &[], false), HINGLISH_STYLE);
        let p = initial_prompt("hi", &["Bedrock".into()], false);
        assert!(p.starts_with(HINGLISH_STYLE) && p.ends_with("Glossary: Bedrock."));
        assert!(is_hallucination(HINGLISH_STYLE), "its own prompt read back");
        // Or only its end, which people say too: that is asked again without the prompt.
        assert!(is_style_end("करेंगे।") && is_style_end("discuss करेंगे"));
        assert!(!is_style_end("हम कल करेंगे।") && !is_style_end("discuss") && !is_style_end("…"));
        assert!(ends_with_words("हाँ, करेंगे", "करेंगे।") && !ends_with_words("देशी दूने", "करेंगे।"));
    }

    #[test]
    fn urdu_counts_as_hindi() {
        // Whisper's own pick here would be Urdu (0.45) and write Hindi in Urdu script.
        assert_eq!(choose(0.10, 0.40 + 0.45, 5.0, false), ("hi", true));
        assert_eq!(choose(0.90, 0.05 + 0.03, 5.0, false), ("en", true));
        assert_eq!(choose(0.90, 0.05, 1.0, false), ("en", false), "too short to be sure");
        assert_eq!(choose(0.45, 0.40, 5.0, false), ("en", false), "too close to be sure");
        assert_eq!(choose(0.49, 0.16, 5.0, false), ("en", true));
        assert_eq!(choose(0.49, 0.16, 5.0, true), ("en", false), "it may be a third language");
        assert_eq!(choose(0.86, 0.13, 1.6, true), ("en", true), "a short question among Hindi");
        assert_eq!(choose(0.86, 0.13, 1.6, false), ("en", false));
        assert_eq!(choose(0.90, 0.05, 1.0, true), ("en", false));
    }

    #[test]
    fn short_clips_follow_the_last_sure_pick() {
        let now = Instant::now();
        assert_eq!(settle(("en", false), Some(("hi", now))), "hi");
        assert_eq!(settle(("en", true), Some(("hi", now))), "en", "a sure pick stands");
        assert_eq!(settle(("en", false), None), "en");
        if let Some(old) = now.checked_sub(RECENT_FOR + Duration::from_secs(1)) {
            assert_eq!(settle(("en", false), Some(("hi", old))), "en", "too long ago");
        }
    }

    #[test]
    fn silence_is_left_out_of_the_language_check() {
        let rate = WHISPER_RATE as usize;
        let mut clip = vec![0.0; 5 * rate];
        clip.extend((0..3 * rate).map(|i| (i as f32 * 0.05).sin() * 0.2));
        let speech = speech_only(&clip);
        assert!(speech.len() < 4 * rate && speech.len() > 2 * rate, "{}", speech.len());
        assert_eq!(speech_only(&vec![0.0; rate / 2]).len(), rate / 2, "too little: the whole clip");
    }

    #[test]
    fn known_hallucinations_are_dropped() {
        assert!(is_hallucination("Thank you."));
        assert!(is_hallucination("[BLANK_AUDIO]"));
        assert!(is_hallucination("(music)"));
        assert!(is_hallucination("Glossary: Bedrock, Kshitij."), "its own prompt");
        assert!(!is_hallucination("Thank you for the update on the launch."));
    }

    #[test]
    fn a_dictated_goodbye_can_be_told_apart() {
        assert!(is_goodbye("Thank you.") && is_goodbye("Bye!"));
        assert!(!is_goodbye("Thank you for watching.") && !is_goodbye("you"));
        assert_eq!(has_voice(Path::new("/no/such/model"), &[0.0; 16_000]), None);
    }

    #[test]
    fn short_clips_get_a_short_window() {
        let seconds = |s: f32| window((s * WHISPER_RATE as f32) as usize);
        assert_eq!([3.0, 8.0, 12.0, 14.5, 19.0].map(seconds), [512, 512, 768, 1024, 1024]);
        assert_eq!([19.5, 31.0].map(seconds), [0, 0]);
        for (up_to, steps) in WINDOWS {
            assert!(steps % 256 == 0 && *steps as f32 * 0.02 > *up_to, "{up_to} s in {steps} steps");
        }
    }

    #[test]
    fn the_prompt_read_back_is_dropped() {
        let hints = vec!["Bedrock".to_owned(), "Kshitij".to_owned(), "Claude Code".to_owned()];
        assert!(is_prompt_echo("Bedrock, Kshitij.", &hints));
        assert!(is_prompt_echo("Kshitij, Claude Code", &hints));
        assert!(!is_prompt_echo("Kshitij?", &hints), "one word may be someone calling");
        assert!(!is_prompt_echo("Kshitij, can you check Bedrock?", &hints));
        assert!(!is_prompt_echo("Bedrock, Kshitij.", &[]));
    }

    #[test]
    fn join_keeps_order() {
        let p = |t: &str| Piece { start_ms: 0, end_ms: 0, text: t.into(), lang: "en".into(), confidence: 0.5, words: Vec::new() };
        assert_eq!(join_text(&[p("Hello"), p("world.")]), "Hello world.");
        assert_eq!(mean_confidence(&[p("Hello"), p("world.")]), 0.5);
    }
}
