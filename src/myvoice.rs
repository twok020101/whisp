//! Your voiceprint, learnt from your own dictations, so speech that is loud but isn't you
//! (someone leaning over your shoulder) is dropped too. Only numbers describing your voice are
//! kept, in voices.json beside the voices named in meetings; never audio.
//!
//! It needs the voice model (`whisp models pull`). Without it, dictation relies on loudness alone.

use std::ops::Range;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::audio::WHISPER_RATE;
use crate::config::Models;
use crate::diarize::Embedder;
use crate::voices::{cosine, Voice, Voices};

/// A stretch scoring below this against your voiceprint is someone else (CAM++ embeddings).
pub const NOT_YOU: f32 = 0.30;
/// A stretch scoring at least this is surely you.
const SURELY_YOU: f32 = 0.45;
/// Dictations learnt before the voiceprint is trusted to drop speech.
pub const TRUSTED_AFTER: u32 = 3;
/// Shorter stretches are kept: too short to tell voices apart.
const CHECK_MIN_S: f32 = 1.0;
/// A dictation needs this much of your speech to teach the voiceprint.
const LEARN_MIN_S: f32 = 3.0;

pub struct MyVoice {
    models: Models,
    idle: Option<Duration>,
    loaded: Mutex<Option<(Embedder, Instant)>>,
}

static MY_VOICE: OnceLock<MyVoice> = OnceLock::new();

/// Sets up the voiceprint check (the model loads on first use).
pub fn init(models: &Models) {
    let idle = (models.unload_after_minutes > 0).then(|| Duration::from_secs(u64::from(models.unload_after_minutes) * 60));
    let _ = MY_VOICE.set(MyVoice { models: models.clone(), idle, loaded: Mutex::new(None) });
}

pub fn get() -> Option<&'static MyVoice> {
    MY_VOICE.get()
}

/// Frees the voice model after the idle time, like the speech model.
pub fn unload_if_idle() {
    let Some(me) = get() else { return };
    let Some(limit) = me.idle else { return };
    if let Ok(mut guard) = me.loaded.try_lock() {
        if guard.as_ref().is_some_and(|(_, used)| used.elapsed() >= limit) {
            *guard = None;
        }
    }
}

/// The best likeness of a stretch to any of your prints.
fn likeness_to(emb: &Embedder, prints: &[Vec<f32>], samples: &[f32]) -> Option<f32> {
    let e = emb.embed(samples, 0.3)?;
    prints.iter().map(|p| cosine(p, &e)).max_by(f32::total_cmp)
}

/// What the voiceprint made of one dictation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Checked {
    /// The stretches still kept.
    pub keep: Vec<Range<usize>>,
    /// Seconds dropped as someone else's voice.
    pub dropped_s: f32,
}

/// Which stretches to keep, given each one's likeness to your voice (None: too short to tell).
/// Pure, so it can be tested without the model.
///
/// Nothing is dropped until the voiceprint has learnt from a few dictations, nor unless this
/// dictation has a stretch that is surely you: a dictation by a voice whisp doesn't know yet
/// (you, with a cold) is kept whole rather than lost.
pub fn judge(me: Option<&Voice>, scores: &[Option<f32>]) -> Vec<bool> {
    let trusted = me.is_some_and(|v| v.samples >= TRUSTED_AFTER);
    let you_present = scores.iter().flatten().any(|s| *s >= SURELY_YOU);
    scores.iter().map(|s| !(trusted && you_present && s.is_some_and(|s| s < NOT_YOU))).collect()
}

/// Whether a dictation that scored `score` against your voiceprint should refine it.
pub fn should_learn(me: Option<&Voice>, score: Option<f32>) -> bool {
    match (me, score) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(v), Some(s)) => s >= SURELY_YOU || (v.samples < TRUSTED_AFTER && s >= NOT_YOU),
    }
}

/// Your voiceprint, once it has learnt enough to be trusted.
pub fn trusted_print() -> Option<Vec<f32>> {
    Voices::load().me.filter(|v| v.samples >= TRUSTED_AFTER).map(|v| v.embedding)
}

/// Every print of your voice (one per microphone taught), once the main one is trusted.
pub fn trusted_prints() -> Option<Vec<Vec<f32>>> {
    let voices = Voices::load();
    let me = voices.me.filter(|v| v.samples >= TRUSTED_AFTER)?;
    let size = me.embedding.len();
    let mut prints = vec![me.embedding];
    prints.extend(
        voices
            .me_more
            .into_iter()
            .filter(|v| v.embedding.len() == size)
            .map(|v| v.embedding),
    );
    Some(prints)
}

/// Samples a taught voiceprint counts for: trusted at once, and not swept away by the next
/// few dictations.
const TAUGHT_SAMPLES: u32 = 10;
/// Speech needed from a microphone to teach its print.
pub const TEACH_MIN_S: f32 = 8.0;

/// What `teach` learnt.
#[derive(Debug, Clone, PartialEq)]
pub struct Taught {
    /// Seconds of speech used, per microphone given.
    pub speech_s: Vec<f32>,
    /// How alike the microphones heard you (None with one microphone).
    pub alike: Option<f32>,
}

impl MyVoice {
    /// How like `print` this stretch of 16 kHz speech is. None when it is too short to tell or
    /// the voice model is missing. Learns nothing.
    pub fn likeness(&self, print: &[f32], samples: &[f32]) -> Option<f32> {
        self.with(|emb| emb.embed(samples, CHECK_MIN_S).map(|e| cosine(print, &e))).flatten()
    }

    /// Sorts a recording into you, whispers and other people (`whose.rs`). None until your
    /// voiceprint is trusted, or when the voice model is missing: the caller falls back on
    /// loudness.
    pub fn sort(&self, samples: &[f32]) -> Option<crate::whose::Sorted> {
        let prints = trusted_prints()?;
        self.with(|emb| crate::whose::sort(samples, &mut |w| likeness_to(emb, &prints, w)))
    }

    /// Who is speaking in the last moments of a recording still running. None as for `sort`.
    pub fn now(
        &self,
        prints: &[Vec<f32>],
        samples: &[f32],
    ) -> Option<(crate::whose::Who, Option<f32>)> {
        self.with(|emb| crate::whose::now(samples, &mut |w| likeness_to(emb, prints, w)))
    }

    /// Learns your voice from you reading aloud: `takes` are the same reading as each
    /// microphone heard it (16 kHz), the one you dictate with first. Replaces what was learnt
    /// from dictations, which may have picked up other people.
    pub fn teach(&self, takes: &[Vec<f32>]) -> anyhow::Result<Taught> {
        let learnt = self.with(|emb| {
            takes
                .iter()
                .map(|take| {
                    let keep = crate::focus::Focus::new(12.0).find(take);
                    let speech = crate::focus::join(take, &keep);
                    let secs = speech.len() as f32 / WHISPER_RATE as f32;
                    (
                        secs,
                        if secs >= TEACH_MIN_S {
                            emb.embed(&speech, TEACH_MIN_S)
                        } else {
                            None
                        },
                    )
                })
                .collect::<Vec<_>>()
        });
        let Some(learnt) = learnt else {
            anyhow::bail!("the voice model is missing: run `whisp models pull`")
        };
        let speech_s: Vec<f32> = learnt.iter().map(|(s, _)| *s).collect();
        let mut prints = learnt.into_iter().map(|(_, e)| e);
        let Some(Some(main)) = prints.next() else {
            anyhow::bail!("too little speech was heard ({:.0} s, {TEACH_MIN_S:.0} s needed): read the lines aloud at your usual volume", speech_s.first().copied().unwrap_or(0.0));
        };
        let more: Vec<Vec<f32>> = prints.flatten().collect();
        let alike = more.first().map(|m| cosine(&main, m));
        let mut voices = Voices::load();
        voices.me = Some(Voice {
            embedding: crate::voices::normalized(&main),
            samples: TAUGHT_SAMPLES,
        });
        voices.me_more = more
            .iter()
            .map(|e| Voice {
                embedding: crate::voices::normalized(e),
                samples: TAUGHT_SAMPLES,
            })
            .collect();
        voices.save()?;
        Ok(Taught { speech_s, alike })
    }

    /// Runs `f` with the voice model, loading it if needed. None when it isn't downloaded or
    /// fails to load.
    fn with<R>(&self, f: impl FnOnce(&Embedder) -> R) -> Option<R> {
        if !Embedder::available(&self.models) {
            return None;
        }
        let mut guard = self.loaded.lock().ok()?;
        if guard.is_none() {
            match Embedder::load(&self.models) {
                Ok(e) => *guard = Some((e, Instant::now())),
                Err(e) => {
                    log::warn!("voiceprint check off: {e:#}");
                    return None;
                }
            }
        }
        let (emb, used) = guard.as_mut()?;
        *used = Instant::now();
        Some(f(emb))
    }

    /// Drops the stretches of `samples` that clearly aren't you, then learns your voice from what
    /// is left. `keep` comes from `focus::Focus::find`.
    pub fn check(&self, samples: &[f32], keep: Vec<Range<usize>>) -> Checked {
        let mut voices = Voices::load();
        let result = self.with(|emb| {
            let scores: Vec<Option<f32>> = keep
                .iter()
                .map(|r| {
                    let me = voices.me.as_ref()?;
                    emb.embed(&samples[r.clone()], CHECK_MIN_S).map(|e| cosine(&me.embedding, &e))
                })
                .collect();
            let verdict = judge(voices.me.as_ref(), &scores);
            let mut checked = Checked::default();
            for ((r, ok), score) in keep.iter().zip(&verdict).zip(&scores) {
                if *ok {
                    checked.keep.push(r.clone());
                } else {
                    checked.dropped_s += r.len() as f32 / WHISPER_RATE as f32;
                    log::info!("dropped {:.1}s of someone else's voice (likeness {:.2})", r.len() as f32 / WHISPER_RATE as f32, score.unwrap_or(0.0));
                }
            }
            // Learn from what is kept, when there is enough of it.
            let kept: Vec<f32> = checked.keep.iter().flat_map(|r| samples[r.clone()].iter().copied()).collect();
            if let Some(e) = emb.embed(&kept, LEARN_MIN_S) {
                let score = voices.me.as_ref().map(|m| cosine(&m.embedding, &e));
                if should_learn(voices.me.as_ref(), score) {
                    voices.learn_me(&e);
                    if let Err(err) = voices.save() {
                        log::warn!("could not save your voiceprint: {err:#}");
                    }
                }
            }
            checked
        });
        result.unwrap_or(Checked { keep, dropped_s: 0.0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me(samples: u32) -> Voice {
        Voice { embedding: vec![1.0, 0.0], samples }
    }

    #[test]
    fn nothing_is_dropped_before_the_voiceprint_is_trusted() {
        let scores = [Some(0.8), Some(0.1)];
        assert_eq!(judge(None, &scores), vec![true, true]);
        assert_eq!(judge(Some(&me(2)), &scores), vec![true, true]);
        assert_eq!(judge(Some(&me(3)), &scores), vec![true, false]);
    }

    #[test]
    fn an_unknown_voice_alone_is_kept_whole() {
        // No stretch is surely you (a cold, a new microphone): keep everything.
        assert_eq!(judge(Some(&me(10)), &[Some(0.2), Some(0.25)]), vec![true, true]);
    }

    #[test]
    fn short_stretches_are_kept() {
        assert_eq!(judge(Some(&me(10)), &[Some(0.7), None, Some(0.05)]), vec![true, true, false]);
    }

    #[test]
    fn learning_needs_a_likely_match_once_trusted() {
        assert!(should_learn(None, None), "the first dictation starts the voiceprint");
        assert!(should_learn(Some(&me(1)), Some(0.35)), "still learning: a fair match counts");
        assert!(!should_learn(Some(&me(1)), Some(0.1)), "someone else doesn't");
        assert!(!should_learn(Some(&me(8)), Some(0.4)));
        assert!(should_learn(Some(&me(8)), Some(0.6)));
    }
}
