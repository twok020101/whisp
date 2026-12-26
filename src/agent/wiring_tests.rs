//! A recording's whole way through the session: from what the microphone hears to the words it
//! acts on. Whisper is a function that notes what it was given; people are tones (`listen::tests`).

use super::listen::tests::{model, room, talk, ANA, OWNER};
use super::tests::{reads_with, silent_session};
use super::*;

const RATE: f32 = audio::WHISPER_RATE as f32;
const SOON: Duration = Duration::from_secs(20);

struct Office {
    s: Session,
    rx: Receiver<Event>,
    mic: SharedBuffer,
    /// Everything Whisper was given.
    read: Arc<Mutex<Vec<Vec<f32>>>>,
}

impl Office {
    fn new(name: &str, says: impl Fn(&[f32]) -> String + Send + Sync + 'static) -> Self {
        let (mut s, rx, _) = silent_session(name);
        let mut around = Around::default();
        around.voice = model;
        s.around = Arc::new(around);
        let mut cfg = (*s.cfg).clone();
        cfg.agent.screen_names = false;
        s.cfg = Arc::new(cfg);
        let read = Arc::new(Mutex::new(Vec::new()));
        let seen = read.clone();
        reads_with(&s.stt, Arc::new(move |sound| {
            seen.lock().unwrap().push(sound.to_vec());
            says(sound)
        }));
        Self { s, rx, mic: SharedBuffer::new(audio::WHISPER_RATE), read }
    }

    fn source(&self) -> Source {
        Source::Wake(wake::Capture::of(self.mic.clone()))
    }

    /// A recording that has gone on for a while, and that nothing has ended yet.
    fn open(&mut self, kind: Kind) {
        let hearing = Hearing { cfg: self.s.cfg.clone(), stt: self.s.stt.clone(), around: self.s.around.clone(), kind, voice: Is::Unsure, answer: false };
        let source = self.source();
        let listen = self.s.listen(&hearing, &source);
        let (free, spoke) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(true)));
        self.s.recording = Some(Recording { id: 1, kind, began: Instant::now(), source, _meter: MeterStop(Default::default()), free, spoke, hearing, listen });
    }

    /// What the meter does, without waiting for it: hears `sound` as it comes in. What that came to.
    fn hears(&mut self, sound: &[f32]) -> Step {
        for fresh in sound.chunks(audio::WHISPER_RATE as usize / 10) {
            self.mic.push(fresh);
            let step = self.s.recording.as_ref().unwrap().listen.lock().unwrap().step(&self.mic, true);
            if matches!(step, Step::Done | Step::Nobody) {
                return step;
            }
        }
        Step::Nothing
    }

    /// The words of the recording that has just ended.
    fn heard(&self) -> Words {
        loop {
            if let Event::Heard(words) = self.rx.recv_timeout(SOON).expect("its words are read") {
                return words;
            }
        }
    }

    fn last_read(&self) -> Vec<f32> {
        self.read.lock().unwrap().last().cloned().unwrap_or_default()
    }
}

/// How long this voice (a tone) is heard in some sound, in seconds.
fn seconds_of(who: f32, sound: &[f32]) -> f32 {
    let frame = 1_600;
    let loud = |piece: &&[f32]| {
        let v = model(piece).unwrap();
        let mine = if who == OWNER { v[0] } else { v[1] };
        mine > v[0].max(v[1]) * 0.9 && mine > 8.0
    };
    sound.chunks(frame).filter(loud).count() as f32 * frame as f32 / RATE
}

#[test]
fn a_tap_sends_the_askers_words_and_a_hold_everything_said_while_it_was_down() {
    let mut sound = room(9.0);
    talk(&mut sound, OWNER, -20.0, 0.5, 2.5);
    talk(&mut sound, ANA, -30.0, 3.0, 8.5);
    for kind in [Kind::Wake, Kind::App, Kind::Key, Kind::CutIn] {
        let mut o = Office::new("tap-sends", |_| "open Chrome".into());
        o.mic.push(&sound);
        o.open(kind);
        let pressed = Instant::now();
        o.s.on_key(KeyEvent::Down, pressed);
        o.s.on_key(KeyEvent::Up, pressed + Duration::from_millis(90));
        assert_eq!(o.heard().text.as_deref(), Some("open Chrome").filter(|_| kind != Kind::Wake), "{kind:?}");
        let (hers, theirs) = (seconds_of(ANA, &o.last_read()), seconds_of(OWNER, &o.last_read()));
        assert!(theirs > 1.7 && hers < 0.6, "{kind:?}: Whisper got {theirs:.1} s of the asker and {hers:.1} s of the colleague");
    }
    // Held from the start: whoever holds the key decides what counts.
    let mut o = Office::new("hold-sends", |_| "open Chrome".into());
    o.mic.push(&sound);
    o.open(Kind::Key);
    o.s.send_now(None, true);
    o.heard();
    assert_eq!(o.last_read(), sound);
}

#[test]
fn a_word_of_one_syllable_is_long_enough_for_whisper() {
    // `Transcriber::transcribe` takes anything under half a second for a click of the key.
    for (kind, word_s) in [(Kind::Key, 0.15), (Kind::Key, 0.25), (Kind::FollowUp, 0.2), (Kind::CutIn, 0.3)] {
        let mut sound = room(5.0);
        talk(&mut sound, OWNER, -20.0, 0.8, 0.8 + word_s);
        let mut o = Office::new("short", |_| "yes".into());
        o.open(kind);
        assert_eq!(o.hears(&sound), Step::Done);
        let rec = o.s.recording.take().unwrap();
        o.s.finish(rec, Ended::Itself);
        let heard = o.heard();
        assert_eq!(heard.text.unwrap(), "yes");
        let read_s = o.last_read().len() as f32 / RATE;
        assert!(read_s >= 0.5, "{kind:?}: a word of {word_s} s is read as {read_s:.2} s");
    }
    let short = |seconds: f32| at_least_a_second(&vec![0.1; (seconds * RATE) as usize]).len() as f32 / RATE;
    assert_eq!((short(0.0), short(0.3), short(0.4), short(1.2)), (0.0, 0.3, 1.0, 1.2), "nothing and a click stay what they are");
}
