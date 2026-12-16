//! Local speech to text with whisper.cpp (Metal on Apple Silicon).
//!
//! The model loads on first use and is freed after the configured idle time, so the tool holds
//! about 30 MB between uses instead of about 1 GB.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperVadParams,
};

use crate::audio::WHISPER_RATE;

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
}

pub struct Options<'a> {
    /// "auto" or a language code.
    pub language: &'a str,
    /// Names and terms to expect.
    pub words: &'a [String],
    /// Skip silence with the VAD model (meetings).
    pub vad: bool,
}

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
    model: PathBuf,
    vad_model: PathBuf,
    idle_unload: Option<Duration>,
    state: Mutex<Option<Loaded>>,
    /// Set by `unload` on the way out: the model is not loaded again after that.
    closed: std::sync::atomic::AtomicBool,
}

struct Loaded {
    ctx: WhisperContext,
    last_used: Instant,
}

impl Transcriber {
    pub fn new(model: PathBuf, vad_model: PathBuf, unload_after_minutes: u32) -> Self {
        let idle_unload = (unload_after_minutes > 0)
            .then(|| Duration::from_secs(u64::from(unload_after_minutes) * 60));
        Self { model, vad_model, idle_unload, state: Mutex::new(None), closed: Default::default() }
    }

    /// Loads the model now, so the first dictation does not wait for it.
    pub fn warm(&self) -> Result<()> {
        let mut guard = self.state.lock().map_err(|_| anyhow!("model lock poisoned"))?;
        self.ensure_loaded(&mut guard)?;
        Ok(())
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
    }

    /// Frees the model for good, before whisp exits. The Metal backend asserts at exit when a
    /// model is still loaded, which turned every quit into "Abort trap: 6". Waits for a
    /// transcription in progress to finish.
    pub fn unload(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    fn ensure_loaded<'g>(&self, guard: &'g mut Option<Loaded>) -> Result<&'g mut Loaded> {
        if guard.is_none() {
            if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
                bail!("whisp is quitting");
            }
            if !self.model.exists() {
                bail!(
                    "speech model not found at {}. Run `whisp models pull` first.",
                    self.model.display()
                );
            }
            let started = Instant::now();
            let path = self.model.to_str().ok_or_else(|| anyhow!("model path is not UTF-8"))?;
            let mut params = WhisperContextParameters::default();
            params.flash_attn(true);
            let ctx = WhisperContext::new_with_params(path, params)
                .map_err(|e| anyhow!("loading the speech model: {e}"))?;
            log::info!("speech model loaded in {:.1}s", started.elapsed().as_secs_f32());
            *guard = Some(Loaded { ctx, last_used: Instant::now() });
        }
        Ok(guard.as_mut().expect("loaded above"))
    }

    /// Transcribes 16 kHz mono audio. Calls are serialised: the GPU runs one at a time.
    pub fn transcribe(&self, samples: &[f32], opts: &Options) -> Result<Vec<Piece>> {
        // Whisper pads anything under a second; very short clips are usually key clicks.
        if samples.len() < (WHISPER_RATE as usize) / 2 {
            return Ok(Vec::new());
        }
        let mut guard = self.state.lock().map_err(|_| anyhow!("model lock poisoned"))?;
        let loaded = self.ensure_loaded(&mut guard)?;
        loaded.last_used = Instant::now();

        let mut state =
            loaded.ctx.create_state().map_err(|e| anyhow!("creating whisper state: {e}"))?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        let auto = opts.language == "auto";
        params.set_language(Some(if auto { "auto" } else { opts.language }));
        params.set_detect_language(false);
        params.set_translate(false);
        params.set_no_context(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_suppress_blank(true);
        params.set_n_threads(threads());
        let prompt = initial_prompt(opts.words);
        if !prompt.is_empty() {
            params.set_initial_prompt(&prompt);
        }
        let vad_path = self.vad_model.to_str().map(str::to_owned);
        if opts.vad {
            if let Some(path) = vad_path.as_deref().filter(|_| self.vad_model.exists()) {
                params.set_vad_model_path(Some(path));
                let mut vad = WhisperVadParams::new();
                vad.set_min_silence_duration(500);
                vad.set_speech_pad(200);
                params.set_vad_params(vad);
                params.enable_vad(true);
            }
        }

        state.full(params, samples).map_err(|e| anyhow!("transcribing: {e}"))?;
        let lang = if auto {
            whisper_rs::get_lang_str(state.full_lang_id_from_state()).unwrap_or("auto").to_owned()
        } else {
            opts.language.to_owned()
        };

        let mut pieces = Vec::new();
        for seg in state.as_iter() {
            let text = seg.to_str_lossy().map(|t| t.trim().to_owned()).unwrap_or_default();
            if text.is_empty() || is_hallucination(&text) || seg.no_speech_probability() > 0.8 {
                continue;
            }
            let n = seg.n_tokens();
            let probs: Vec<f32> = (0..n).filter_map(|i| seg.get_token(i)).map(|t| t.token_probability()).collect();
            let confidence = if probs.is_empty() { 0.0 } else { probs.iter().sum::<f32>() / probs.len() as f32 };
            pieces.push(Piece {
                confidence,
                start_ms: (seg.start_timestamp().max(0) as u64) * 10,
                end_ms: (seg.end_timestamp().max(0) as u64) * 10,
                text,
                lang: lang.clone(),
            });
        }
        loaded.last_used = Instant::now();
        Ok(pieces)
    }
}

fn threads() -> i32 {
    std::thread::available_parallelism().map(|n| n.get().min(8) as i32).unwrap_or(4)
}

/// Whisper treats the prompt as preceding text, so a short list of terms biases spelling.
fn initial_prompt(words: &[String]) -> String {
    let words: Vec<&str> = words.iter().map(|w| w.trim()).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        String::new()
    } else {
        format!("Glossary: {}.", words.join(", "))
    }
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
    t.is_empty() || KNOWN.contains(&t.as_str()) || t.starts_with("glossary") || text.starts_with('[') && text.ends_with(']')
        || text.starts_with('(') && text.ends_with(')')
}

/// A piece made only of the hint words, two or more ("Bedrock, Kshitij."): Whisper repeating its
/// prompt, not someone listing them. One word alone ("Kshitij?") may well be someone calling.
/// Meetings only: in a dictation you may well say two of your own words.
pub fn is_prompt_echo(text: &str, hints: &[String]) -> bool {
    let split = |t: &str| -> Vec<String> {
        t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
    };
    let known: Vec<String> = hints.iter().flat_map(|h| split(h)).collect();
    let said = split(text);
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
        assert_eq!(initial_prompt(&[]), "");
        assert_eq!(
            initial_prompt(&["Bedrock".into(), " Kshitij ".into()]),
            "Glossary: Bedrock, Kshitij."
        );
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
        let p = |t: &str| Piece { start_ms: 0, end_ms: 0, text: t.into(), lang: "en".into(), confidence: 0.5 };
        assert_eq!(join_text(&[p("Hello"), p("world.")]), "Hello world.");
        assert_eq!(mean_confidence(&[p("Hello"), p("world.")]), 0.5);
    }
}
