//! Push-to-talk dictation: hold the key and speak, release to paste. A quick tap starts
//! hands-free dictation instead, which the next press ends, or a pause once you have spoken
//! (`[dictation] auto_stop_seconds`). While you speak, the words show in the overlay and the UI.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::audio::MicRecorder;
use crate::config::Config;
use crate::llm::Provider;
use crate::platform::{self, KeyEvent};
use crate::stt::{self, Options, Transcriber};
use crate::live::{AutoStop, Session};
use crate::overlay;
use crate::focus::{self, Focus};
use crate::myvoice::{self, Checked};
use crate::samples::How;
use crate::{dictionary, stats, status, usage};

/// A press shorter than this is a tap (hands-free on/off), not a hold.
pub(crate) const TAP: Duration = Duration::from_millis(300);
/// The key may be the first half of another shortcut (right command and C), which follows within
/// this. Until then whisp records and doesn't show it, or every such shortcut would chime and
/// flash its card.
pub(crate) const ALONE: Duration = Duration::from_millis(250);

/// Whether a press is for whisp for all that is known: it was let go of as a tap, or has been
/// down by itself for a while.
pub(crate) fn alone(pressed: Instant, tapped: bool, now: Instant) -> bool {
    tapped || now.saturating_duration_since(pressed) >= ALONE
}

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
                let held = self.pressed_at.take().map(|t| now.saturating_duration_since(t)).unwrap_or_default();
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

    pub fn hands_free(&self) -> bool {
        self.recording && self.hands_free
    }

    /// How the recording now running is spoken. Ask before the event that ends it.
    fn how(&self) -> How {
        if self.hands_free() { How::Tapped } else { How::Held }
    }

    /// A pause ended hands-free dictation.
    pub fn pause_ended(&mut self) -> Option<Action> {
        if !self.hands_free() {
            return None;
        }
        self.recording = false;
        self.hands_free = false;
        self.pressed_at = None;
        Some(Action::Finish)
    }
}

enum Msg {
    /// A key, and when it moved: opening a headset's microphone keeps this thread for up to a
    /// second and a half, and a tap must not count as a hold for that.
    Key(KeyEvent, Instant),
    Pause(AutoStop),
}

pub fn run(cfg: Arc<Config>, stt: Arc<Transcriber>, llm: Arc<dyn Provider>, keys: Receiver<KeyEvent>) -> Result<()> {
    let mut gesture = Gesture::default();
    let mut recorder: Option<(MicRecorder, Session, String)> = None; // and the microphone's name
    let sounds = cfg.dictation.sounds;
    crate::mac_words::get(&cfg); // found by the time of the first dictation
    // Key events and the end of a pause arrive on one channel, in order.
    let (tx, rx) = mpsc::channel::<Msg>();
    let (pause_tx, pause_rx) = mpsc::channel::<AutoStop>();
    {
        let key_tx = tx.clone();
        std::thread::spawn(move || {
            for k in keys {
                if key_tx.send(Msg::Key(k, Instant::now())).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            for p in pause_rx {
                if tx.send(Msg::Pause(p)).is_err() {
                    break;
                }
            }
        });
    }
    let mut recording_id = 0u64;
    for msg in rx {
        let how = gesture.how();
        let mut pressed = Instant::now();
        let action = match msg {
            Msg::Key(event, at) => {
                pressed = at;
                gesture.on(event, at)
            }
            // Only the pause of the recording still running counts.
            Msg::Pause(AutoStop(id)) if id == recording_id => gesture.pause_ended(),
            Msg::Pause(_) => None,
        };
        if let Some((_, session, _)) = &recorder {
            let free = gesture.hands_free();
            if session.hands_free.swap(free, Ordering::Relaxed) != free {
                status::set_hands_free(free);
            }
        }
        if matches!(action, Some(Action::Start)) && cfg.dictation.cleanup {
            llm.warm(); // Claude Code starts while you speak
        }
        match action {
            // The session plays Tink once the microphone really hears (AirPods take a moment to
            // switch) and no other key came with this one.
            Some(Action::Start) => match MicRecorder::start_ready() {
                Ok(r) => {
                    recording_id += 1;
                    let live_cfg = crate::config::live_or(&cfg);
                    let session = Session::start(&live_cfg, r.buffer.clone(), stt.clone(), recording_id, Some(pressed), pause_tx.clone());
                    recorder = Some((r, session, crate::audio::input_name(None).unwrap_or_default()));
                    status::set_dictating(true);
                    // Load the model while the user speaks.
                    let warm = stt.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = warm.warm() {
                            log::error!("{e:#}");
                        }
                    });
                }
                Err(e) => {
                    log::error!("microphone: {e:#}");
                    // Not recording after all: the next press starts afresh.
                    gesture = Gesture::default();
                    overlay_result(&crate::config::live_or(&cfg), overlay::Phase::Failed, "Could not open the microphone");
                }
            },
            Some(Action::Cancel) => {
                recorder = None;
                status::set_dictating(false);
                status::set_phase(status::Phase::Idle);
                overlay::hide();
            }
            Some(Action::Finish) => {
                let Some((r, session, mic)) = recorder.take() else { continue };
                let partial = session.partial();
                drop(session);
                status::set_dictating(false);
                if sounds {
                    platform::play_sound("Pop");
                }
                let audio = r.finish();
                // Settings can change in the UI while whisp runs: use what is in force now.
                let cfg = crate::config::live_or(&cfg);
                if cfg.dictation.overlay {
                    overlay::show(&overlay::State { phase: overlay::Phase::Transcribing, text: partial, ..Default::default() });
                }
                let stt = stt.clone();
                let llm = llm.clone();
                // Transcribe off the key thread so the next press is never missed.
                std::thread::spawn(move || {
                    if let Err(e) = finish(&cfg, &stt, llm.as_ref(), &audio, &mic) {
                        log::error!("dictation: {e:#}");
                    }
                    // Afterwards, so it never holds up the words.
                    if let Some(me) = myvoice::get().filter(|_| cfg.dictation.only_my_voice) {
                        me.learn(&audio, how, &mic, chrono::Local::now().timestamp());
                    }
                });
            }
            None => {}
        }
    }
    Ok(())
}

/// The overlay's last word on a dictation, shown for a moment.
fn overlay_result(cfg: &Config, phase: overlay::Phase, text: &str) {
    if cfg.dictation.overlay {
        let state = overlay::State { phase, text: text.to_owned(), ..Default::default() };
        overlay::flash(state, Duration::from_millis(if phase == overlay::Phase::Done { 1_400 } else { 3_000 }));
    }
}

/// Your voice from the recording: voices well below yours and noise left out, and, once whisp
/// is sure of your voice, loud stretches that aren't you. The whole recording with
/// `only_my_voice` off.
fn my_voice(cfg: &Config, audio: &[f32], mic: &str) -> Vec<f32> {
    if !cfg.dictation.only_my_voice {
        return audio.to_vec();
    }
    let keep = Focus::new(cfg.dictation.background_db).find(audio);
    let loud_s = focus::seconds(&keep);
    let checked = match myvoice::get() {
        Some(me) if !keep.is_empty() => me.check(audio, keep, mic),
        _ => Checked { keep, dropped_s: 0.0 },
    };
    let total_s = audio.len() as f32 / crate::audio::WHISPER_RATE as f32;
    log::info!(
        "your voice: kept {:.1} s of {total_s:.1} s ({:.1} s quieter than you, {:.1} s not your voice)",
        focus::seconds(&checked.keep),
        (total_s - loud_s).max(0.0),
        checked.dropped_s
    );
    focus::join(audio, &checked.keep)
}

fn finish(cfg: &Config, stt: &Transcriber, llm: &dyn Provider, audio: &[f32], mic: &str) -> Result<()> {
    let started = Instant::now();
    let dict = &dictionary::dictation_replacements(cfg);
    let words = dictionary::spoken_vocabulary(cfg);
    let opts = Options { language: &cfg.dictation.language, words: &words, i_use: true, vad: false };
    status::set_phase(status::Phase::Transcribing);
    let heard = my_voice(cfg, audio, mic);
    if heard.is_empty() {
        status::set_phase(status::Phase::Idle);
        overlay_result(cfg, overlay::Phase::Failed, "Only voices behind you: nothing pasted");
        log::info!("only background voices heard");
        return Ok(());
    }
    // A whisper is brought up to speaking level: Whisper reads the same words better loud.
    let pieces = stt.transcribe(&crate::audio::leveled(&heard), &opts);
    let pieces = match pieces {
        Ok(p) => p,
        Err(e) => {
            status::set_phase(status::Phase::Idle);
            overlay_result(cfg, overlay::Phase::Failed, "Could not transcribe: see whisp's log");
            return Err(e);
        }
    };
    let raw = dictionary::spell_names(&stt::join_text(&pieces), &crate::mac_words::get(cfg));
    let raw = dictionary::apply(&raw, dict);
    if raw.trim().is_empty() {
        status::set_phase(status::Phase::Idle);
        overlay_result(cfg, overlay::Phase::Failed, "No speech heard");
        log::info!("no speech heard");
        return Ok(());
    }
    let speech_ms = started.elapsed().as_millis();
    let (text, cleaned) = if cfg.dictation.cleanup {
        status::set_phase(status::Phase::Cleaning);
        if cfg.dictation.overlay {
            overlay::show(&overlay::State { phase: overlay::Phase::Cleaning, text: raw.clone(), ..Default::default() });
        }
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
    let pasted = platform::paste_text(&text);
    let phase = if pasted.is_ok() { overlay::Phase::Done } else { overlay::Phase::Copied };
    overlay_result(cfg, phase, &text);
    if pasted.is_ok() && usage::sharing() {
        usage::watch_fixes(text);
    }
    pasted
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
    fn a_held_key_vouches_for_the_voice_and_a_tap_only_for_the_opening() {
        let t = Instant::now();
        let mut g = Gesture::default();
        g.on(KeyEvent::Down, t);
        assert_eq!(g.how(), How::Held, "just before the release");
        g.on(KeyEvent::Up, at(t, 2000));
        g.on(KeyEvent::Down, at(t, 3000));
        g.on(KeyEvent::Up, at(t, 3100));
        assert_eq!(g.how(), How::Tapped, "just before the press or the pause that ends it");
    }

    #[test]
    fn using_the_key_as_a_modifier_cancels() {
        let t = Instant::now();
        let mut g = Gesture::default();
        g.on(KeyEvent::Down, t);
        assert_eq!(g.on(KeyEvent::Chord, at(t, 50)), Some(Action::Cancel));
        assert_eq!(g.on(KeyEvent::Up, at(t, 400)), None);
    }

    #[test]
    fn a_press_shows_once_it_is_no_other_shortcuts() {
        let t = Instant::now();
        assert!(!alone(t, false, at(t, 100)), "right command, and C is about to follow");
        assert!(alone(t, true, at(t, 100)), "a tap: nothing can follow any more");
        assert!(alone(t, false, at(t, 250)), "held by itself: they are about to speak");
    }

    #[test]
    fn a_pause_finishes_hands_free_only() {
        let t = Instant::now();
        let mut g = Gesture::default();
        g.on(KeyEvent::Down, t);
        assert!(!g.hands_free());
        assert_eq!(g.pause_ended(), None, "holding the key: the release finishes it");
        g.on(KeyEvent::Up, at(t, 100));
        assert!(g.hands_free());
        assert_eq!(g.pause_ended(), Some(Action::Finish));
        assert!(!g.hands_free());
        assert_eq!(g.pause_ended(), None, "only once");
        assert_eq!(g.on(KeyEvent::Down, at(t, 5_000)), Some(Action::Start), "the next press starts a new one");
    }
}
