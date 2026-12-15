//! Push-to-talk dictation: hold the key and speak, release to paste. A quick tap starts
//! hands-free dictation instead, which the next press ends.

use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::audio::MicRecorder;
use crate::config::Config;
use crate::llm::Provider;
use crate::platform::{self, KeyEvent};
use crate::stt::{self, Options, Transcriber};
use crate::{dictionary, stats, status};

/// A press shorter than this is a tap (hands-free on/off), not a hold.
const TAP: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Finish,
    Cancel,
}

/// Turns key events into recording actions. Pure, so it can be tested without a keyboard.
#[derive(Debug, Default)]
pub struct Gesture {
    recording: bool,
    hands_free: bool,
    pressed_at: Option<Instant>,
    /// The press that ended hands-free dictation: its release must be ignored.
    swallow_release: bool,
}

impl Gesture {
    pub fn on(&mut self, event: KeyEvent, now: Instant) -> Option<Action> {
        match event {
            KeyEvent::Down => {
                if self.recording && self.hands_free {
                    self.recording = false;
                    self.hands_free = false;
                    self.swallow_release = true;
                    return Some(Action::Finish);
                }
                self.pressed_at = Some(now);
                if !self.recording {
                    self.recording = true;
                    return Some(Action::Start);
                }
                None
            }
            KeyEvent::Up => {
                if std::mem::take(&mut self.swallow_release) {
                    return None;
                }
                let held = self.pressed_at.take().map(|t| now.duration_since(t)).unwrap_or_default();
                if !self.recording {
                    return None;
                }
                if held < TAP {
                    self.hands_free = true;
                    return None;
                }
                self.recording = false;
                Some(Action::Finish)
            }
            KeyEvent::Chord => {
                // The key was used as a modifier (Option+e and the like): not a dictation.
                if self.recording && !self.hands_free {
                    self.recording = false;
                    self.pressed_at = None;
                    return Some(Action::Cancel);
                }
                None
            }
        }
    }
}

pub fn run(cfg: Arc<Config>, stt: Arc<Transcriber>, llm: Arc<dyn Provider>, keys: Receiver<KeyEvent>) -> Result<()> {
    let mut gesture = Gesture::default();
    let mut recorder: Option<MicRecorder> = None;
    let sounds = cfg.dictation.sounds;
    for event in keys {
        match gesture.on(event, Instant::now()) {
            Some(Action::Start) => match MicRecorder::start() {
                Ok(r) => {
                    recorder = Some(r);
                    status::set_dictating(true);
                    if sounds {
                        platform::play_sound("Tink");
                    }
                    // Load the model while the user speaks.
                    let warm = stt.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = warm.warm() {
                            log::error!("{e:#}");
                        }
                    });
                }
                Err(e) => log::error!("microphone: {e:#}"),
            },
            Some(Action::Cancel) => {
                recorder = None;
                status::set_dictating(false);
                status::set_phase(status::Phase::Idle);
            }
            Some(Action::Finish) => {
                let Some(r) = recorder.take() else { continue };
                status::set_dictating(false);
                if sounds {
                    platform::play_sound("Pop");
                }
                let audio = r.finish();
                // The dictionary can change in the UI while whisp runs: use what is in force now.
                let cfg = crate::config::live_or(&cfg);
                let stt = stt.clone();
                let llm = llm.clone();
                // Transcribe off the key thread so the next press is never missed.
                std::thread::spawn(move || {
                    if let Err(e) = finish(&cfg, &stt, llm.as_ref(), &audio) {
                        log::error!("dictation: {e:#}");
                    }
                });
            }
            None => {}
        }
    }
    Ok(())
}

fn finish(cfg: &Config, stt: &Transcriber, llm: &dyn Provider, audio: &[f32]) -> Result<()> {
    let started = Instant::now();
    let dict = &cfg.dictation.replacements;
    let words = dictionary::vocabulary(&cfg.dictation.words, dict);
    let opts = Options { language: &cfg.dictation.language, words: &words, vad: false };
    status::set_phase(status::Phase::Transcribing);
    let pieces = stt.transcribe(audio, &opts);
    let pieces = match pieces {
        Ok(p) => p,
        Err(e) => {
            status::set_phase(status::Phase::Idle);
            return Err(e);
        }
    };
    let raw = dictionary::apply(&stt::join_text(&pieces), dict);
    if raw.trim().is_empty() {
        status::set_phase(status::Phase::Idle);
        log::info!("no speech heard");
        return Ok(());
    }
    let speech_ms = started.elapsed().as_millis();
    let (text, cleaned) = if cfg.dictation.cleanup {
        status::set_phase(status::Phase::Cleaning);
        match llm.clean(&raw, &words) {
            // The model may "fix" a replacement back: apply the dictionary once more.
            Ok(t) => (dictionary::apply(&t, dict), true),
            Err(e) => {
                log::warn!("cleanup skipped: {e:#}");
                (raw.clone(), false)
            }
        }
    } else {
        (raw.clone(), false)
    };
    let audio_s = audio.len() as f32 / crate::audio::WHISPER_RATE as f32;
    let words = text.split_whitespace().count() as u32;
    stats::record(stats::Event::Dictation {
        at: chrono::Local::now(),
        words,
        audio_s,
        stt_ms: speech_ms as u32,
        confidence: stt::mean_confidence(&pieces),
        kept: stats::kept_share(&raw, &text),
        cleaned,
    });
    status::set_last_dictation(&raw, &text, speech_ms as u32, started.elapsed().as_millis() as u32);
    status::set_phase(status::Phase::Idle);
    log::info!("dictated {words} words ({audio_s:.1}s): speech {speech_ms} ms, total {} ms", started.elapsed().as_millis());
    platform::paste_text(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn hold_records_until_release() {
        let t = Instant::now();
        let mut g = Gesture::default();
        assert_eq!(g.on(KeyEvent::Down, t), Some(Action::Start));
        assert_eq!(g.on(KeyEvent::Up, at(t, 2_000)), Some(Action::Finish));
    }

    #[test]
    fn tap_goes_hands_free_and_next_press_finishes() {
        let t = Instant::now();
        let mut g = Gesture::default();
        assert_eq!(g.on(KeyEvent::Down, t), Some(Action::Start));
        assert_eq!(g.on(KeyEvent::Up, at(t, 120)), None);
        assert_eq!(g.on(KeyEvent::Chord, at(t, 3_000)), None, "typing keeps hands-free going");
        assert_eq!(g.on(KeyEvent::Down, at(t, 9_000)), Some(Action::Finish));
        assert_eq!(g.on(KeyEvent::Up, at(t, 9_100)), None);
        assert_eq!(g.on(KeyEvent::Down, at(t, 12_000)), Some(Action::Start));
    }

    #[test]
    fn using_the_key_as_a_modifier_cancels() {
        let t = Instant::now();
        let mut g = Gesture::default();
        g.on(KeyEvent::Down, t);
        assert_eq!(g.on(KeyEvent::Chord, at(t, 50)), Some(Action::Cancel));
        assert_eq!(g.on(KeyEvent::Up, at(t, 400)), None);
    }
}
