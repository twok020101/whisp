//! Your voiceprint, learnt from your own dictations, so speech that is loud but isn't you
//! (someone leaning over your shoulder) is dropped too. Only numbers describing your voice are
//! kept, never audio: a sample from each recording in my-voice.json (`samples.rs` says when they
//! make a print), and the print in voices.json beside the voices named in meetings.
//!
//! It needs the voice model (`whisp models pull`). Without it, dictation relies on loudness alone.

use std::ops::Range;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::agent::owner::Print;
use crate::audio::WHISPER_RATE;
use crate::config::Models;
use crate::diarize::Embedder;
use crate::focus::{self, Focus, FRAME};
use crate::samples::{self, How, Known, Sample, Samples, State};
use crate::voices::{cosine, Voices};
use crate::whose::{self, WINDOW};

/// A stretch scoring below this against your voiceprint is someone else (CAM++ embeddings).
pub const NOT_YOU: f32 = 0.30;
/// A stretch scoring at least this is surely you.
const SURELY_YOU: f32 = 0.45;
/// Samples from here on (`Voice::samples` in voices.json) mean an older whisp trusted the print.
pub const TRUSTED_AFTER: u32 = 3;
/// Shorter stretches are kept: too short to tell voices apart.
const CHECK_MIN_S: f32 = 1.0;
/// After a tap or the wake phrase the first words are yours; later a colleague may be the one
/// still talking.
const OPENING_S: f32 = 3.5;
/// Within one recording, windows of speech at least this alike are one voice.
const ONE_VOICE: f32 = 0.45;
/// Windows compared for one sample, a fiftieth of a second of work each.
const WINDOWS: usize = 12;
/// A window needs this many 20 ms frames of speech at your level, this share of them voiced.
const SPEECH_FRAMES: usize = 45;
const VOICED_SHARE: f32 = 0.3;
/// Less speech than this says too little about a voice.
const SAMPLE_MIN_S: f32 = 1.5;
/// Voices this much quieter than the loudest one aren't looked at when learning.
const BEHIND_DB: f32 = 12.0;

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
/// Nothing is dropped until whisp is sure of your voice, nor unless this dictation has a stretch
/// that is surely you: a dictation by a voice whisp doesn't know yet (you, with a cold) is kept
/// whole rather than lost.
pub fn judge(state: State, scores: &[Option<f32>]) -> Vec<bool> {
    let trusted = state == State::Sure;
    let you_present = scores.iter().flatten().any(|s| *s >= SURELY_YOU);
    scores.iter().map(|s| !(trusted && you_present && s.is_some_and(|s| s < NOT_YOU))).collect()
}

/// The voice of one recording and the seconds of speech behind it: the windows of speech that
/// sound alike, so someone breaking in stays out of it. None when no two do.
fn one_voice(samples: &[f32], embed: &mut dyn FnMut(&[f32]) -> Option<Vec<f32>>) -> Option<Print> {
    let voiced = whose::voicing(&focus::high_passed(samples));
    let mut speech = vec![false; voiced.len()];
    for r in Focus::new(BEHIND_DB).find(samples) {
        speech[(r.start / FRAME).min(voiced.len())..(r.end / FRAME).min(voiced.len())].fill(true);
    }
    let mut starts: Vec<usize> = (0..=samples.len().checked_sub(WINDOW)?).step_by(WINDOW / 3).collect();
    starts.push(samples.len() - WINDOW);
    starts.retain(|s| {
        let frames = s / FRAME..((s + WINDOW) / FRAME).min(voiced.len());
        let spoken = speech[frames.clone()].iter().filter(|x| **x).count();
        let hummed = frames.filter(|&f| speech[f] && voiced[f] > whose::VOICED_PEAK).count();
        spoken >= SPEECH_FRAMES && hummed as f32 >= VOICED_SHARE * spoken as f32
    });
    starts.dedup();
    // A long dictation is sampled all along rather than read in full.
    let step = starts.len().div_ceil(WINDOWS).max(1);
    let heard: Vec<(usize, Vec<f32>)> =
        starts.into_iter().step_by(step).filter_map(|s| Some((s, crate::voices::normalized(&embed(&samples[s..s + WINDOW])?)))).collect();
    let alike = |v: &[f32]| heard.iter().filter(|(_, w)| cosine(v, w) >= ONE_VOICE).collect::<Vec<_>>();
    let mut most = heard.iter().map(|(_, v)| alike(v)).max_by_key(|g| g.len())?;
    let mut voice = Vec::new();
    for _ in 0..2 {
        if most.len() < 2 {
            return None;
        }
        voice = (0..most[0].1.len()).map(|i| most.iter().map(|(_, v)| v[i]).sum()).collect();
        most = alike(&voice);
    }
    // Windows overlap: count each moment once.
    let mut end = 0;
    let covered: usize = most.iter().map(|(s, _)| (s + WINDOW) - std::mem::replace(&mut end, s + WINDOW).max(*s)).sum();
    (most.len() >= 2).then(|| Print { voice: crate::voices::normalized(&voice), speech_s: covered as f32 / WHISPER_RATE as f32 })
}

/// What whisp knows of your voice.
pub fn known() -> Known {
    load().known()
}

/// Every print of your voice, once it is surely yours: these may drop other people's words.
pub fn trusted_prints() -> Option<Vec<Vec<f32>>> {
    let known = known();
    (known.state == State::Sure).then(|| known.prints.into_iter().map(|p| p.voice).collect())
}

/// Forgets your voice.
pub fn forget() -> anyhow::Result<()> {
    let _one_at_a_time = LEARNING.lock();
    let mut voices = Voices::load();
    voices.me = None;
    voices.me_more.clear();
    voices.save()?;
    Samples { model: model().unwrap_or_default().to_owned(), ..Default::default() }.save_to(&samples::path())
}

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

    /// Whether the voice model is there.
    pub fn available(&self) -> bool {
        Embedder::available(&self.models)
    }

    /// The voice in a stretch of sound (16 kHz), for comparing with another. None when it is
    /// shorter than 0.3 s or the voice model is missing.
    pub fn voice(&self, samples: &[f32]) -> Option<Vec<f32>> {
        self.with(|emb| emb.embed(samples, 0.3)).flatten()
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
        let at = chrono::Local::now().timestamp();
        let more: Vec<Vec<f32>> = prints.flatten().collect();
        let alike = more.first().map(|m| cosine(&main, m));
        let mut samples = Samples { model: self.models.speaker_embedding.clone(), ..Default::default() };
        for voice in std::iter::once(main).chain(more) {
            samples.add(Sample { at, how: How::Read, mic: String::new(), speech_s: speech_s[0], voice });
        }
        let _one_at_a_time = LEARNING.lock();
        save(&mut samples)?;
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

    /// Drops the stretches of `samples` that clearly aren't you. `keep` comes from
    /// `focus::Focus::find`; an empty `mic` is any microphone.
    pub fn check(&self, samples: &[f32], keep: Vec<Range<usize>>, mic: &str) -> Checked {
        let known = known();
        let state = known.on(mic);
        // Before whisp is sure nothing would be dropped: spare the work.
        if state != State::Sure {
            return Checked { keep, dropped_s: 0.0 };
        }
        let prints: Vec<Vec<f32>> = known.prints.into_iter().map(|p| p.voice).collect();
        let result = self.with(|emb| {
            let scores: Vec<Option<f32>> = keep
                .iter()
                .map(|r| {
                    let short = (r.len() as f32) < CHECK_MIN_S * WHISPER_RATE as f32;
                    if short { None } else { likeness_to(emb, &prints, &samples[r.clone()]) }
                })
                .collect();
            let verdict = judge(state, &scores);
            let mut checked = Checked::default();
            for ((r, ok), score) in keep.iter().zip(&verdict).zip(&scores) {
                if *ok {
                    checked.keep.push(r.clone());
                } else {
                    checked.dropped_s += r.len() as f32 / WHISPER_RATE as f32;
                    log::info!("dropped {:.1}s of someone else's voice (likeness {:.2})", r.len() as f32 / WHISPER_RATE as f32, score.unwrap_or(0.0));
                }
            }
            checked
        });
        result.unwrap_or(Checked { keep, dropped_s: 0.0 })
    }

    /// Learns from a finished recording, once: from all of it when the key was held down, else
    /// from the opening words. `at` is when it was made, in seconds since 1970.
    pub fn learn(&self, audio: &[f32], how: How, mic: &str, at: i64) {
        if !load().wants(at) {
            return;
        }
        let said = if how == How::Held { audio } else { opening(audio) };
        let Some(Some(print)) = self.with(|emb| one_voice(said, &mut |w| emb.embed(w, 0.3))) else { return };
        learn_print(&print, how, mic, at);
    }
}

/// Learns from a voice already worked out: a finished recording's, or the one the agent took for
/// its owner's all through a request (`Owner::them[0]`, with `how` the request was started).
/// Call it once per request, and only when that voice really was one person's.
pub fn learn_print(print: &Print, how: How, mic: &str, at: i64) {
    let _one_at_a_time = LEARNING.lock();
    let mut samples = load();
    if print.speech_s < SAMPLE_MIN_S || !samples.wants(at) {
        return;
    }
    samples.add(Sample { at, how, mic: mic.to_owned(), speech_s: print.speech_s, voice: print.voice.clone() });
    if let Err(e) = save(&mut samples) {
        log::warn!("could not save your voiceprint: {e:#}");
    }
    let known = samples.known();
    log::info!("your voice: {:?}, {} of {} recordings agree", known.state, known.agree, known.heard);
}

/// Held while the samples are read, added to and written: a dictation and a request can finish
/// at the same moment.
static LEARNING: Mutex<()> = Mutex::new(());

fn model() -> Option<&'static str> {
    get().map(|me| me.models.speaker_embedding.as_str())
}

/// The samples, with what an older whisp left in voices.json. A file that can't be read says
/// nothing: `Voices::load` would make it look as if your voice had been forgotten.
fn load() -> Samples {
    let mut samples = Samples::load_from(&samples::path(), model());
    let left = std::fs::read_to_string(crate::voices::path()).ok().and_then(|t| serde_json::from_str::<Voices>(&t).ok());
    if let Some(left) = left {
        samples.take_in(&left);
    }
    samples
}

/// Writes the samples, and the print for an older whisp once it is surely yours.
fn save(samples: &mut Samples) -> anyhow::Result<()> {
    let mut voices = Voices::load();
    if samples.give(&mut voices) {
        voices.save()?;
    }
    samples.save_to(&samples::path())
}

/// The first words of a recording, from the first moment as loud as the person at the
/// microphone.
fn opening(audio: &[f32]) -> &[f32] {
    let start = Focus::new(BEHIND_DB).find(audio).first().map_or(0, |r| r.start);
    &audio[start..audio.len().min(start + (OPENING_S * WHISPER_RATE as f32) as usize)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_dropped_before_whisp_is_sure_of_your_voice() {
        let scores = [Some(0.8), Some(0.1)];
        for state in [State::None, State::Learning, State::Likely] {
            assert_eq!(judge(state, &scores), vec![true, true]);
        }
        assert_eq!(judge(State::Sure, &scores), vec![true, false]);
    }

    #[test]
    fn an_unknown_voice_alone_is_kept_whole() {
        // No stretch is surely you (a cold, a new microphone): keep everything.
        assert_eq!(judge(State::Sure, &[Some(0.2), Some(0.25)]), vec![true, true]);
    }

    #[test]
    fn short_stretches_are_kept() {
        assert_eq!(judge(State::Sure, &[Some(0.7), None, Some(0.05)]), vec![true, true, false]);
    }

    /// Sound that repeats itself like a voice, 0.4 s on and 0.1 s off, at some pitch.
    fn speech(seconds: f32, pitch: f32, level: f32) -> Vec<f32> {
        let n = (seconds * WHISPER_RATE as f32) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 / WHISPER_RATE as f32;
                let on = if t % 0.5 < 0.4 { level } else { level / 100.0 };
                on * (1..6).map(|k| (std::f32::consts::TAU * pitch * k as f32 * t).sin() / k as f32).sum::<f32>()
            })
            .collect()
    }

    /// In the voice model's place: a low voice points one way, a high one another.
    fn by_pitch(w: &[f32]) -> Option<Vec<f32>> {
        let crossings = w.windows(2).filter(|p| p[0] <= 0.0 && p[1] > 0.0).count() as f32 / (w.len() as f32 / WHISPER_RATE as f32);
        Some(if crossings < 160.0 { vec![1.0, 0.0] } else { vec![0.0, 1.0] })
    }

    #[test]
    fn a_sample_is_the_voice_heard_most_in_a_recording() {
        let both = [speech(4.0, 110.0, 0.2), speech(1.5, 230.0, 0.2)].concat();
        let p = one_voice(&both, &mut by_pitch).unwrap();
        assert!(p.voice[0] > 0.99, "{:?}", p.voice);
        assert!((3.5..=5.0).contains(&p.speech_s), "{} s", p.speech_s);
    }

    #[test]
    fn too_little_speech_or_none_leaves_no_sample() {
        assert_eq!(one_voice(&speech(1.4, 110.0, 0.2), &mut by_pitch), None);
        assert_eq!(one_voice(&vec![0.0; 80_000], &mut by_pitch), None);
        assert_eq!(one_voice(&[], &mut by_pitch), None);
    }

    #[test]
    fn a_long_dictation_costs_no_more_than_a_short_one() {
        let mut calls = 0;
        let p = one_voice(&speech(60.0, 110.0, 0.2), &mut |w| {
            calls += 1;
            by_pitch(w)
        });
        assert!(calls <= WINDOWS && p.unwrap().speech_s > 10.0, "{calls} windows");
    }

    #[test]
    fn hands_free_only_the_opening_words_count_from_when_you_speak() {
        // A colleague behind you first, then you, then the colleague louder than before.
        let all = [speech(3.0, 230.0, 0.01), speech(3.5, 110.0, 0.2), speech(8.0, 230.0, 0.2)].concat();
        let said = opening(&all);
        assert!((3.4..=3.6).contains(&(said.len() as f32 / WHISPER_RATE as f32)));
        assert!(one_voice(said, &mut by_pitch).unwrap().voice[0] > 0.99);
        assert!(one_voice(&all, &mut by_pitch).unwrap().voice[1] > 0.99, "the whole of it would be the colleague");
    }
}
