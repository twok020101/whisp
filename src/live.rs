//! What happens while the microphone is open: the level meter, the words heard so far, and the
//! pause that ends hands-free dictation by itself.
//!
//! Two threads per recording. The *meter* runs every 100 ms: it measures the level, tells speech
//! from silence and counts down the pause. The *preview* re-transcribes the recent audio every few
//! seconds so the words appear while you speak. Both stop when the recording does, the preview in
//! the middle of a pass: the final text needs the GPU then.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::{self, SharedBuffer, WHISPER_RATE};
use crate::config::Config;
use crate::focus::{self, Focus};
use crate::stt::{self, Options, Transcriber};
use crate::{dictionary, overlay, status};

const TICK: Duration = Duration::from_millis(100);
/// The preview transcribes at most this much of the most recent audio, so it stays quick.
const PREVIEW_WINDOW_S: usize = 25;
/// A pass costs about the same however short the audio is (Whisper always listens to 30 s), and
/// one still running when you stop holds up the final text. So passes start at least this far
/// apart, and further on a slow Mac: at least `PREVIEW_REST` times as long as the last one took.
const PREVIEW_EVERY_S: f32 = 3.0;
const PREVIEW_REST: f32 = 1.6;
/// Speech the first pass waits for: less is a word or a piece of one.
const PREVIEW_FIRST_S: f32 = 1.0;
/// Speech there must be, since the last pass, for another to be worth it.
const PREVIEW_NEW_S: f32 = 0.3;
/// Quiet for longer than this, you may be about to stop: no pass starts then...
const PREVIEW_TALKING_S: f32 = 0.3;
/// ...until you have been quiet this long, and are thinking rather than stopping.
const PREVIEW_THINKING_S: f32 = 1.0;
/// The countdown appears once the pause is this long, so ordinary gaps between words don't flash it.
const SHOW_COUNTDOWN_AFTER: f32 = 0.6;
/// Hands-free dictation with no speech at all ends after this long.
const NOTHING_SAID_S: f32 = 15.0;

/// Microphone level as 0..1 for display: -60 dBFS and below is 0, -10 dBFS and above is 1.
pub fn display_level(rms: f32) -> f32 {
    if rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db + 60.0) / 50.0).clamp(0.0, 1.0)
}

/// Tells speech from silence on 100 ms frames, against the room's noise: the quietest frame of
/// the last 3 seconds (speech always has gaps that fall back to it). With `only_my_voice`, speech
/// must also be near the level of the person at the microphone, so colleagues talking behind
/// them count as silence and don't hold a hands-free dictation open.
#[derive(Debug, Clone, Default)]
pub struct Pause {
    recent: std::collections::VecDeque<f32>,
    /// Levels of the recent frames that sounded like speech, to find how loud you are.
    voices: std::collections::VecDeque<f32>,
    /// Speech this many dB below yours is background (None: any speech counts).
    quieter_db: Option<f32>,
    speech_s: f32,
    silence_s: f32,
    listened_s: f32,
    /// Sound must be at least this loud to be speech, however quiet the room (0: `LOUD_ENOUGH`).
    at_least: f32,
    /// The voice heard right now is someone else's (`someone_else`): not speech.
    not_you: bool,
}

const FLOOR_FRAMES: usize = 30;
/// Quieter than this is not speech (about -42 dBFS): ordinary talk at a laptop is well above it.
const LOUD_ENOUGH: f32 = 0.008;
/// The same for a listener that takes whispers (about -54 dBFS). A whisper reaches the
/// microphone 20 to 30 dB below talk, so `LOUD_ENOUGH` hears none of it. The sound must
/// still stand four times above the room, which is what keeps a noisy room from counting.
pub const WHISPER_ENOUGH: f32 = 0.002;
/// Frames of speech the level of your voice is taken from (8 s).
const VOICE_FRAMES: usize = 80;

/// What the pause detector says after a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Heard {
    /// Speech, or not enough of it yet to count a pause.
    Talking,
    /// A pause after speech, with seconds left before it counts as the end.
    Pausing { left: f32 },
    /// The pause was long enough (or nothing was said for a long time): finish.
    Done,
}

impl Pause {
    /// `quieter_db`: speech this much quieter than yours counts as silence.
    pub fn new(quieter_db: Option<f32>) -> Self {
        Self { quieter_db, ..Self::default() }
    }

    /// A detector that takes whispers as speech, and leaves telling you from others to
    /// `someone_else` (the voiceprint), since a whisper is far quieter than your own talk.
    pub fn for_whispers() -> Self {
        Self {
            at_least: WHISPER_ENOUGH,
            ..Self::default()
        }
    }

    /// Says whether the voice heard right now is someone else's. While it is, nothing counts
    /// as speech: other people talking neither start a request nor hold one open.
    pub fn someone_else(&mut self, yes: bool) {
        self.not_you = yes;
    }

    /// Feeds one frame (its RMS and length) and says where the dictation is, given the pause
    /// that ends it (`stop_after` seconds; None: pauses never end it, as while the key is held).
    pub fn frame(&mut self, rms: f32, secs: f32, stop_after: Option<f32>) -> Heard {
        self.listened_s += secs;
        if self.recent.len() >= FLOOR_FRAMES {
            self.recent.pop_front();
        }
        self.recent.push_back(rms);
        let floor = self.recent.iter().copied().fold(f32::MAX, f32::min);
        let at_least = if self.at_least > 0.0 {
            self.at_least
        } else {
            LOUD_ENOUGH
        };
        let mut speech = rms > (floor * 4.0).max(at_least) && !self.not_you;
        if let (true, Some(q)) = (speech, self.quieter_db) {
            if self.voices.len() >= VOICE_FRAMES {
                self.voices.pop_front();
            }
            self.voices.push_back(rms);
            let mut sorted: Vec<f32> = self.voices.iter().copied().collect();
            sorted.sort_by(f32::total_cmp);
            let yours = sorted[(sorted.len() - 1) * 9 / 10];
            speech = rms >= yours * 10f32.powf(-q / 20.0);
        }
        if speech {
            self.speech_s += secs;
            self.silence_s = 0.0;
        } else {
            self.silence_s += secs;
        }
        let Some(stop_after) = stop_after else { return Heard::Talking };
        // A cough or a click is not speech yet: wait for about a third of a second of it.
        if self.speech_s < 0.3 {
            return if self.listened_s >= NOTHING_SAID_S { Heard::Done } else { Heard::Talking };
        }
        if speech || self.silence_s < SHOW_COUNTDOWN_AFTER.min(stop_after) {
            return Heard::Talking;
        }
        let left = stop_after - self.silence_s;
        if left <= 0.0 {
            Heard::Done
        } else {
            Heard::Pausing { left }
        }
    }

    /// How much speech has been heard so far, in seconds.
    pub fn speech_seconds(&self) -> f32 {
        self.speech_s
    }

    /// How long it has been quiet, in seconds.
    pub fn silence_seconds(&self) -> f32 {
        self.silence_s
    }

    pub fn heard_speech(&self) -> bool {
        self.speech_s >= 0.3
    }
}

/// Sent to the dictation loop when the pause has ended a hands-free dictation.
pub struct AutoStop(pub u64);

/// The running meter and preview of one recording. Dropping it stops both.
pub struct Session {
    stop: Arc<AtomicBool>,
    pub hands_free: Arc<AtomicBool>,
    partial: Arc<Mutex<String>>,
}

impl Session {
    /// Starts the meter (and the preview when `[dictation] live_preview` is on).
    pub fn start(
        cfg: &Config,
        buffer: SharedBuffer,
        stt: Arc<Transcriber>,
        id: u64,
        auto_stop: Sender<AutoStop>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let hands_free = Arc::new(AtomicBool::new(false));
        let partial = Arc::new(Mutex::new(String::new()));
        let stop_after = cfg.dictation.auto_stop_seconds;
        let quieter_db = cfg.dictation.only_my_voice.then_some(cfg.dictation.background_db);
        let show_overlay = cfg.dictation.overlay;
        {
            let (stop, hands_free, partial, buffer) = (stop.clone(), hands_free.clone(), partial.clone(), buffer.clone());
            std::thread::Builder::new()
                .name("whisp-meter".into())
                .spawn(move || meter(buffer, stop, hands_free, partial, stop_after, quieter_db, show_overlay, id, auto_stop))
                .ok();
        }
        if cfg.dictation.live_preview {
            let (stop, partial, hands_free) = (stop.clone(), partial.clone(), hands_free.clone());
            let dict = dictionary::dictation_replacements(cfg);
            let words = dictionary::spoken_vocabulary(cfg);
            let language = cfg.dictation.language.clone();
            std::thread::Builder::new()
                .name("whisp-preview".into())
                .spawn(move || preview(buffer, stt, stop, hands_free, partial, &words, &dict, &language, stop_after, quieter_db))
                .ok();
        }
        Self { stop, hands_free, partial }
    }

    /// The words the preview has so far.
    pub fn partial(&self) -> String {
        self.partial.lock().map(|p| p.clone()).unwrap_or_default()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        status::set_auto_stop_in(None);
    }
}

#[allow(clippy::too_many_arguments)]
fn meter(
    buffer: SharedBuffer,
    stop: Arc<AtomicBool>,
    hands_free: Arc<AtomicBool>,
    partial: Arc<Mutex<String>>,
    stop_after: f32,
    quieter_db: Option<f32>,
    show_overlay: bool,
    id: u64,
    auto_stop: Sender<AutoStop>,
) {
    let mut read = 0usize;
    let mut pause = Pause::new(quieter_db);
    let mut levels: Vec<f32> = Vec::new();
    let started = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(TICK);
        let fresh = buffer.copy_from(read);
        read += fresh.len();
        let secs = fresh.len() as f32 / buffer.rate.max(1) as f32;
        let rms = audio::rms(&fresh);
        let level = display_level(rms);
        status::set_level(level);
        levels.push(level);
        if levels.len() > overlay::LEVELS {
            levels.remove(0);
        }
        let free = hands_free.load(Ordering::Relaxed);
        let auto = free && stop_after > 0.0;
        let heard = if secs > 0.0 { pause.frame(rms, secs, auto.then_some(stop_after)) } else { Heard::Talking };
        let countdown = match heard {
            Heard::Pausing { left } if auto => Some(left),
            _ => None,
        };
        status::set_auto_stop_in(countdown);
        if show_overlay {
            overlay::show_unless(&stop, &overlay::State {
                phase: overlay::Phase::Listening,
                text: partial.lock().map(|p| p.clone()).unwrap_or_default(),
                levels: levels.clone(),
                hands_free: free,
                auto_stop_in: countdown,
                seconds: started.elapsed().as_secs_f32(),
                ..overlay::State::default()
            });
        }
        if auto && heard == Heard::Done {
            let _ = auto_stop.send(AutoStop(id));
            break;
        }
    }
}

/// What decides whether the preview reads the audio again now.
#[derive(Debug, Clone, Copy)]
struct Pace {
    /// Seconds since the last pass started, and how long it took. None: there was none yet.
    last: Option<(f32, f32)>,
    /// Speech the last pass has not seen, in seconds.
    new_speech_s: f32,
    /// How long it has been quiet, in seconds.
    quiet_s: f32,
    /// A pause ends this dictation by itself, so quiet means it is about to end.
    ends_itself: bool,
}

impl Pace {
    fn due(self) -> bool {
        let Some((since, took)) = self.last else { return self.new_speech_s >= PREVIEW_FIRST_S };
        self.new_speech_s >= PREVIEW_NEW_S
            && since >= PREVIEW_EVERY_S.max(took * PREVIEW_REST)
            && (self.quiet_s < PREVIEW_TALKING_S || (self.quiet_s >= PREVIEW_THINKING_S && !self.ends_itself))
    }
}

#[allow(clippy::too_many_arguments)]
fn preview(
    buffer: SharedBuffer,
    stt: Arc<Transcriber>,
    stop: Arc<AtomicBool>,
    hands_free: Arc<AtomicBool>,
    partial: Arc<Mutex<String>>,
    words: &[String],
    dict: &std::collections::BTreeMap<String, String>,
    language: &str,
    stop_after: f32,
    quieter_db: Option<f32>,
) {
    let began = Instant::now();
    // When the last pass started and how long it took, and the speech heard up to then.
    let mut last: Option<(Instant, Duration)> = None;
    let mut seen_s = 0.0;
    let mut speech = Pause::new(quieter_db);
    let mut read = 0usize;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
        let fresh = buffer.copy_from(read);
        read += fresh.len();
        for frame in fresh.chunks((buffer.rate as usize / 10).max(1)) {
            speech.frame(audio::rms(frame), frame.len() as f32 / buffer.rate.max(1) as f32, None);
        }
        let pace = Pace {
            last: last.map(|(at, took)| (at.elapsed().as_secs_f32(), took.as_secs_f32())),
            new_speech_s: speech.speech_seconds() - seen_s,
            quiet_s: speech.silence_seconds(),
            ends_itself: stop_after > 0.0 && hands_free.load(Ordering::Relaxed),
        };
        if !pace.due() {
            continue;
        }
        let len = buffer.len();
        let window = PREVIEW_WINDOW_S * buffer.rate as usize;
        let start = len.saturating_sub(window);
        let mut clip = audio::resample(&buffer.copy_from(start), buffer.rate, WHISPER_RATE);
        if let Some(q) = quieter_db {
            // Only your voice, as the final pass will hear it.
            let keep = Focus::new(q).find(&clip);
            if keep.is_empty() {
                continue;
            }
            clip = focus::join(&clip, &keep);
        }
        if clip.len() < WHISPER_RATE as usize / 2 {
            continue; // too short for Whisper
        }
        seen_s = speech.speech_seconds();
        let started = Instant::now();
        // Finding the language doubles the work: once "auto" is sure in this dictation, keep it.
        let language = if language == "auto" { stt.sure_language(began).unwrap_or(language) } else { language };
        let opts = Options { language, words, i_use: true, vad: false };
        match stt.transcribe_unless(&clip, &opts, &stop) {
            Ok(None) => break,
            Ok(Some(pieces)) => {
                last = Some((started, started.elapsed()));
                let mut text = dictionary::apply(stt::join_text(&pieces).trim(), dict);
                if start > 0 && !text.is_empty() {
                    text = format!("… {text}");
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                status::set_partial(&text);
                if let Ok(mut p) = partial.lock() {
                    *p = text;
                }
            }
            Err(e) => {
                log::debug!("live preview: {e:#}");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(p: &mut Pause, rms: f32, secs: f32, stop_after: impl Into<Option<f32>> + Copy) -> Heard {
        let mut last = Heard::Talking;
        for _ in 0..(secs / 0.1).round() as usize {
            last = p.frame(rms, 0.1, stop_after.into());
        }
        last
    }

    #[test]
    fn levels_scale_from_quiet_to_loud() {
        assert_eq!(display_level(0.0), 0.0);
        assert_eq!(display_level(0.0005), 0.0, "-66 dB is silence");
        assert!((display_level(0.0178) - 0.5).abs() < 0.01, "-35 dB is half way");
        assert_eq!(display_level(0.5), 1.0);
    }

    #[test]
    fn a_whisper_counts_only_for_a_listener_that_takes_whispers() {
        // A quiet room (0.0004) and a whisper at 0.003, far below ordinary talk.
        let mut plain = Pause::default();
        feed(&mut plain, 0.0004, 1.0, 1.4);
        feed(&mut plain, 0.003, 2.0, 1.4);
        assert!(
            !plain.heard_speech(),
            "dictation's detector hears no speech in it"
        );
        let mut soft = Pause::for_whispers();
        feed(&mut soft, 0.0004, 1.0, 1.4);
        assert_eq!(feed(&mut soft, 0.003, 2.0, 1.4), Heard::Talking);
        assert!(soft.heard_speech());
        assert_eq!(
            feed(&mut soft, 0.0004, 1.5, 1.4),
            Heard::Done,
            "and the pause after it ends the request"
        );
        // A noisy room's own hiss is not a whisper.
        let mut noisy = Pause::for_whispers();
        feed(&mut noisy, 0.003, 4.0, 1.4);
        assert!(!noisy.heard_speech());
    }

    #[test]
    fn someone_elses_talk_neither_starts_nor_holds_a_request() {
        let mut p = Pause::for_whispers();
        feed(&mut p, 0.0004, 1.0, 1.4);
        p.someone_else(true);
        feed(&mut p, 0.05, 3.0, 1.4);
        assert!(!p.heard_speech(), "a colleague talking is not you speaking");
        feed(&mut p, 0.0004, 0.2, 1.4);
        p.someone_else(false);
        assert_eq!(feed(&mut p, 0.05, 2.0, 1.4), Heard::Talking, "you");
        p.someone_else(true);
        assert_eq!(
            feed(&mut p, 0.05, 1.5, 1.4),
            Heard::Done,
            "the colleague carries on: your request has ended"
        );
    }

    #[test]
    fn a_pause_after_speech_counts_down_then_finishes() {
        let mut p = Pause::default();
        assert_eq!(feed(&mut p, 0.002, 1.0, 2.0), Heard::Talking, "room noise before speaking");
        assert_eq!(feed(&mut p, 0.1, 2.0, 2.0), Heard::Talking);
        assert_eq!(feed(&mut p, 0.002, 0.3, 2.0), Heard::Talking, "a gap between words");
        match feed(&mut p, 0.002, 0.7, 2.0) {
            Heard::Pausing { left } => assert!((left - 1.0).abs() < 0.05, "{left}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(feed(&mut p, 0.002, 1.0, 2.0), Heard::Done);
    }

    #[test]
    fn speaking_again_resets_the_pause() {
        let mut p = Pause::default();
        feed(&mut p, 0.002, 0.3, 2.0);
        feed(&mut p, 0.1, 1.0, 2.0);
        assert!(matches!(feed(&mut p, 0.002, 1.5, 2.0), Heard::Pausing { .. }));
        assert_eq!(feed(&mut p, 0.1, 0.2, 2.0), Heard::Talking);
        assert!(matches!(feed(&mut p, 0.002, 1.5, 2.0), Heard::Pausing { .. }));
    }

    #[test]
    fn clicks_and_noise_are_not_speech() {
        let mut p = Pause::default();
        assert_eq!(feed(&mut p, 0.2, 0.1, 2.0), Heard::Talking, "one click");
        assert_eq!(feed(&mut p, 0.002, 5.0, 2.0), Heard::Talking, "no countdown without speech");
        assert_eq!(feed(&mut p, 0.002, 10.0, 2.0), Heard::Done, "but give up after 15 s of nothing");
    }

    #[test]
    fn a_noisy_room_raises_the_bar() {
        let mut p = Pause::default();
        feed(&mut p, 0.02, 3.0, 2.0);
        assert!(!p.heard_speech(), "steady fan noise is learned as the floor");
        feed(&mut p, 0.2, 0.5, 2.0);
        assert!(p.heard_speech());
    }

    /// The meter thread end to end, on a fake microphone: speech, then a pause, then AutoStop.
    #[test]
    fn hands_free_session_stops_itself_after_the_pause() {
        let mut cfg = Config::default();
        cfg.dictation.auto_stop_seconds = 1.0;
        cfg.dictation.live_preview = false;
        cfg.dictation.overlay = false;
        let rate = 16_000u32;
        let buffer = SharedBuffer::new(rate);
        let stt = Arc::new(Transcriber::new("/nonexistent".into(), "/nonexistent".into(), 0));
        let (tx, rx) = std::sync::mpsc::channel();
        let session = Session::start(&cfg, buffer.clone(), stt, 7, tx);
        session.hands_free.store(true, Ordering::Relaxed);
        let tone = move |secs: f32, amp: f32| -> Vec<f32> {
            (0..(secs * rate as f32) as usize).map(|i| amp * (i as f32 * 0.07).sin() * if i % 1600 < 800 { 1.0 } else { 0.6 }).collect()
        };
        let feeder = std::thread::spawn(move || {
            let started = Instant::now();
            // 0.3 s of room, 1 s of "speech", then quiet, in 100 ms pieces like a real mic.
            let script = [tone(0.3, 0.002), tone(1.0, 0.2), tone(3.0, 0.002)].concat();
            for chunk in script.chunks(rate as usize / 10) {
                buffer.push(chunk);
                std::thread::sleep(Duration::from_millis(100));
            }
            started
        });
        let got = rx.recv_timeout(Duration::from_secs(5)).expect("auto-stop");
        assert_eq!(got.0, 7);
        drop(session);
        let _ = feeder.join();
    }

    /// Colleagues talking behind you: words 16 dB below your voice, with gaps between them.
    fn chatter(p: &mut Pause, secs: f32) -> Heard {
        let mut last = Heard::Talking;
        for i in 0..(secs / 0.1).round() as usize {
            last = p.frame(if i % 3 == 2 { 0.003 } else { 0.032 }, 0.1, Some(2.0));
        }
        last
    }

    #[test]
    fn chatter_behind_you_does_not_hold_the_dictation_open() {
        let mut p = Pause::new(Some(12.0));
        feed(&mut p, 0.003, 0.5, 2.0);
        assert_eq!(feed(&mut p, 0.2, 2.0, 2.0), Heard::Talking);
        assert!(matches!(chatter(&mut p, 1.0), Heard::Pausing { .. }), "their voices count as a pause");
        assert_eq!(chatter(&mut p, 1.1), Heard::Done);
        // Without the filter, the same chatter keeps it open.
        let mut p = Pause::new(None);
        feed(&mut p, 0.003, 0.5, 2.0);
        feed(&mut p, 0.2, 2.0, 2.0);
        assert_eq!(chatter(&mut p, 3.0), Heard::Talking);
    }

    #[test]
    fn the_live_words_leave_the_gpu_free_when_you_stop() {
        let talking = Pace { last: None, new_speech_s: 1.1, quiet_s: 0.0, ends_itself: false };
        assert!(talking.due(), "the first few words show soon");
        assert!(!Pace { new_speech_s: 0.3, ..talking }.due(), "one word is not worth a pass");

        let later = Pace { last: Some((3.1, 1.2)), new_speech_s: 2.5, ..talking };
        assert!(later.due());
        assert!(!Pace { last: Some((2.0, 1.2)), ..later }.due(), "not more often than every 3 s");
        assert!(!Pace { last: Some((3.5, 2.5)), ..later }.due(), "a slow pass is followed by a longer rest");
        assert!(Pace { last: Some((4.1, 2.5)), ..later }.due());
        assert!(!Pace { new_speech_s: 0.0, quiet_s: 9.0, ..later }.due(), "nothing new was said");

        assert!(!Pace { quiet_s: 0.5, ..later }.due(), "you may be about to let go of the key");
        assert!(Pace { quiet_s: 1.2, ..later }.due(), "you are thinking: show the rest");
        assert!(!Pace { quiet_s: 1.2, ends_itself: true, ..later }.due(), "the pause is about to end it");
    }

    #[test]
    fn no_auto_stop_while_holding_the_key() {
        let mut p = Pause::default();
        feed(&mut p, 0.002, 0.3, None);
        feed(&mut p, 0.1, 1.0, None);
        assert_eq!(feed(&mut p, 0.002, 20.0, None), Heard::Talking);
    }
}
