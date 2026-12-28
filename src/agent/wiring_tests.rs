//! A recording's whole way through the session: from what the microphone hears to the words it
//! acts on. Whisper is a function that notes what it was given; people are tones (`listen::tests`).

use super::listen::tests::{model, room, talk, ANA, OWNER};
use super::tests::{reads_with, silent_session, SOON};
use super::*;

const RATE: f32 = audio::WHISPER_RATE as f32;

fn source(mic: &SharedBuffer) -> Source {
    Source::Wake(wake::Capture::of(mic.clone()))
}

pub(super) fn open(s: &mut Session, mic: &SharedBuffer, id: u64, kind: Kind) {
    let hearing = Hearing { cfg: s.cfg.clone(), stt: s.stt.clone(), around: s.around.clone(), kind, voice: Is::Unsure, answer: false };
    let source = source(mic);
    let meter = MeterStop(Default::default());
    let listen = s.listen(&hearing, &source, &meter.0);
    let (free, spoke) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(true)));
    s.recording = Some(Recording { id, kind, began: Instant::now(), source, _meter: meter, free, spoke, hearing, listen });
}

struct Office {
    s: Session,
    rx: Receiver<Event>,
    mic: SharedBuffer,
    /// Everything Whisper was given.
    read: Arc<Mutex<Vec<Vec<f32>>>>,
    /// Whisper has read what it is given before more is heard.
    quick: bool,
}

impl Office {
    fn new(name: &str, says: impl Fn(&[f32]) -> (&'static str, f32) + Send + Sync + 'static) -> Self {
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
            let (words, sure) = says(sound);
            (words.to_owned(), sure)
        }));
        Self { s, rx, mic: SharedBuffer::new(audio::WHISPER_RATE), read, quick: true }
    }

    /// A recording that has gone on for a while, and that nothing has ended yet.
    fn open(&mut self, kind: Kind) {
        open(&mut self.s, &self.mic, 1, kind);
    }

    /// What the meter does, without waiting for it: hears `sound` as it comes in. What that came to.
    fn hears(&mut self, sound: &[f32]) -> Step {
        for fresh in sound.chunks(audio::WHISPER_RATE as usize / 10) {
            self.mic.push(fresh);
            let mut listen = self.s.recording.as_ref().unwrap().listen.lock().unwrap();
            let step = listen.step(&self.mic, true);
            if matches!(step, Step::Done | Step::Nobody) {
                return step;
            }
            if self.quick {
                listen.settle();
            }
        }
        Step::Nothing
    }

    /// The words of the recording that has just ended.
    fn heard(&self) -> Words {
        loop {
            if let Event::Heard(words) = self.rx.recv_timeout(SOON).expect("it says what it read") {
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
        let mut o = Office::new("tap-sends", |_| ("open Chrome", 0.9));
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
    let mut o = Office::new("hold-sends", |_| ("open Chrome", 0.9));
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
        let mut o = Office::new("short", |_| ("yes", 0.9));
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

/// "Open the browser and…", a pause, and Whisper is slow: they throw it away while it is read.
#[test]
fn nothing_is_opened_for_a_request_that_was_thrown_away() {
    for keep in [true, false] {
        let mut sound = room(2.2);
        talk(&mut sound, OWNER, -20.0, 0.2, 1.4);
        let (reads, reading) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        let (reads, wait) = (Mutex::new(reads), Mutex::new(wait));
        let mut o = Office::new("thrown-away", move |_| {
            reads.lock().unwrap().send(()).unwrap();
            let _ = wait.lock().unwrap().recv_timeout(SOON);
            ("open the browser and", 0.9)
        });
        o.quick = false;
        o.open(Kind::Key);
        assert_eq!(o.hears(&sound), Step::Nothing);
        reading.recv_timeout(SOON).expect("it is read at the pause");
        if !keep {
            o.s.discard();
        }
        go.send(()).unwrap();
        let since = Instant::now();
        while o.s.core.did.lock().unwrap().is_empty() && since.elapsed() < Duration::from_millis(if keep { 20_000 } else { 500 }) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(!o.s.core.did.lock().unwrap().is_empty(), keep);
    }
}

/// A soft reply in a voice it can't place, and Whisper isn't sure of the words: they are left out,
/// for it may be the room. Then they tap the key, so it was them.
#[test]
fn a_reply_sent_with_the_key_counts_however_unsure_the_words_are() {
    let mut sound = room(2.4);
    talk(&mut sound, OWNER, -30.0, 0.2, 1.5);
    let mut o = Office::new("sent-anyway", |_| ("make it Thursday", 0.4));
    o.open(Kind::FollowUp);
    o.hears(&sound);
    let since = Instant::now();
    while o.read.lock().unwrap().is_empty() && since.elapsed() < SOON {
        std::thread::sleep(Duration::from_millis(10));
    }
    o.s.send_now(None, false);
    let words = o.heard();
    assert_eq!((words.text.as_deref(), words.whose), (Some("make it Thursday"), Is::Them));
}

/// The headset is taken off: the microphone stays open and gives nothing more.
#[test]
fn a_microphone_that_gives_nothing_more_ends_the_recording() {
    for (kind, heard_s, said) in [(Kind::Key, 1.0, false), (Kind::Key, 1.0, true), (Kind::FollowUp, 1.0, false), (Kind::App, 0.0, false)] {
        let mut o = Office::new("dead-mic", |_| ("open the browser", 0.9));
        let mut sound = room(heard_s);
        if said {
            talk(&mut sound, OWNER, -20.0, 0.1, 1.0);
        }
        o.open(kind);
        assert_eq!(o.hears(&sound), Step::Nothing);
        // The meter asks every 100 ms.
        let listen = o.s.recording.as_ref().unwrap().listen.clone();
        let over = (0..200).find_map(|i| Some(i / 10).zip(Some(listen.lock().unwrap().step(&o.mic, true)).filter(|step| *step != Step::Nothing)));
        assert_eq!(over, Some((if heard_s > 0.0 { 2 } else { 7 }, if said { Step::Done } else { Step::Nobody })), "{kind:?}");
    }
}

/// whisp has just answered out of the speakers, and they press the key for the next request.
#[test]
fn its_own_answer_is_not_the_room_the_key_is_pressed_in() {
    let mut before = room(12.0);
    for from in [0.0, 2.0, 4.0, 6.0] {
        talk(&mut before, ANA, -18.0, from, from + 1.6); // whisp's voice is nobody's here
    }
    let heard = |room: Vec<f32>| {
        let mut o = Office::new("own-voice", |_| ("open the report", 0.9));
        *o.s.around.room.lock().unwrap() = room;
        let mut sound = super::listen::tests::room(12.0);
        talk(&mut sound, OWNER, -28.0, 0.8, 3.0);
        o.open(Kind::Key);
        o.hears(&sound)
    };
    // (With all 12 seconds of `before` as the room, the floor takes them for a colleague further away.)
    let silent_for = |s: f32| Some(Duration::from_secs_f32(s));
    assert_eq!(heard(without_its_voice(before.clone(), silent_for(4.4)).unwrap()), Step::Done);
    let seconds = |silent_for| without_its_voice(before.clone(), silent_for).map(|room| room.len() as f32 / RATE);
    assert_eq!((seconds(None), seconds(silent_for(60.0))), (Some(12.0), Some(12.0)));
    assert_eq!((seconds(silent_for(0.0)), seconds(silent_for(2.0))), (None, None), "too little: what it knew before stays");
}

/// whisp chimes when the key is tapped, and the open microphone hears it. They think for a moment.
#[test]
fn a_chime_or_a_cough_is_not_the_request() {
    for (kind, ends_s) in [(Kind::Key, 4.7), (Kind::App, 4.7), (Kind::FollowUp, 4.7), (Kind::Key, 8.2)] {
        // Whisper finds words where the asker is, and nowhere else.
        let mut o = Office::new("chime", |sound| if model(sound).unwrap()[0] > 0.002 * sound.len() as f32 { ("open the report", 0.9) } else { ("", 0.0) });
        *o.s.around.room.lock().unwrap() = room(12.0);
        let mut sound = room(12.0);
        for (i, s) in sound[1_600..].iter_mut().take(8_000).enumerate() {
            let t = i as f32 / RATE;
            *s += 0.08 * (-9.0 * t).exp() * (std::f32::consts::TAU * 3_500.0 * t).sin();
        }
        let asks = ends_s < 8.0;
        if asks {
            talk(&mut sound, OWNER, -26.0, 2.0, 4.0);
        }
        o.open(kind);
        let mut over = (Step::Nothing, 0.0);
        for (i, fresh) in sound.chunks(1_600).enumerate() {
            let step = o.hears(fresh);
            if step != Step::Nothing {
                over = (step, (i + 1) as f32 / 10.0);
                break;
            }
        }
        assert_eq!(over.0, if asks { Step::Done } else { Step::Nobody }, "{kind:?}");
        assert!((over.1 - ends_s).abs() < 0.8, "{kind:?}: over after {} s", over.1);
        if asks {
            let rec = o.s.recording.take().unwrap();
            o.s.finish(rec, Ended::Itself);
            assert_eq!(o.heard().text.as_deref(), Some("open the report"));
            let read_s = o.last_read().len() as f32 / RATE;
            assert!((2.0..3.5).contains(&read_s), "all of the request, and little else: {read_s:.2} s");
        }
    }
}

#[test]
fn a_reading_that_breaks_still_ends() {
    let mut o = Office::new("breaks", |_| panic!("the model broke (this test wants it to)"));
    let mut sound = room(3.0);
    talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
    o.mic.push(&sound);
    o.open(Kind::Key);
    o.s.send_now(None, false);
    assert_eq!(o.heard().text.as_deref(), Some(""), "or the wake word would stay off");
}

#[test]
fn a_name_read_wrong_ends_no_recording_and_what_follows_decides() {
    // "Hey Wisp", and then nothing for a second: Whisper reads the name by itself as something else.
    let asked = |after: &'static str| move |sound: &[f32]| (if seconds_of(OWNER, sound) > 1.0 { after } else { "Hey, Louis." }, 0.9);
    for (after, taken) in [
        ("Hey Wisp, open the budget sheet.", Some("open the budget sheet.")),
        ("Open the budget sheet.", Some("Open the budget sheet.")),
        ("Hey, Louis. Are you coming for lunch?", None),
    ] {
        let mut o = Office::new("misread", asked(after));
        let mut capture = wake::Capture::of(o.mic.clone());
        capture.name = room(0.7);
        talk(&mut capture.name, OWNER, -20.0, 0.1, 0.6);
        let hearing = Hearing { cfg: o.s.cfg.clone(), stt: o.s.stt.clone(), around: o.s.around.clone(), kind: Kind::Wake, voice: Is::Unsure, answer: false };
        let source = Source::Wake(capture);
        let stop = MeterStop(Default::default());
        let listen = o.s.listen(&hearing, &source, &stop.0);
        let (free, spoke) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
        let (tx, over) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let metered = {
            let (mic, listen, stop, free, spoke, busy) = (o.mic.clone(), listen.clone(), stop.0.clone(), free.clone(), spoke.clone(), busy.clone());
            std::thread::spawn(move || meter(1, &listen, &mic, &stop, &free, (&spoke, &busy), None, false, &tx))
        };
        o.mic.push(&room(1.5));
        let started = Instant::now();
        while o.read.lock().unwrap().is_empty() {
            assert!(started.elapsed() < SOON, "the name is read by itself");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(over.recv_timeout(Duration::from_millis(400)).is_err(), "that ends nothing");
        assert_eq!(o.read.lock().unwrap().len(), 1, "nor is it read again");
        assert!(!busy.load(Ordering::Relaxed));
        let mut rest = room(6.0);
        talk(&mut rest, OWNER, -20.0, 0.3, 2.3);
        o.mic.push(&rest);
        assert!(matches!(over.recv_timeout(SOON), Ok(Event::Finished(1))), "{after}");
        metered.join().unwrap();
        o.s.finish(Recording { id: 1, kind: Kind::Wake, began: Instant::now(), source, _meter: stop, free, spoke, hearing, listen }, Ended::Itself);
        assert_eq!(o.heard().text.as_deref(), taken, "{after}");
    }
}

#[test]
fn words_the_name_was_left_out_of_are_nobodys_while_others_talk_on() {
    let o = Office::new("left-out", |_| ("", 0.0));
    let hearing = |kind| Hearing { cfg: o.s.cfg.clone(), stt: o.s.stt.clone(), around: o.s.around.clone(), kind, voice: Is::Unsure, answer: false };
    let said = "Open the budget sheet.";
    assert_eq!(hearing(Kind::Wake).whole_request(said, false).as_deref(), Some(said));
    assert_eq!(hearing(Kind::Wake).whole_request(said, true), None, "it may be theirs");
    assert_eq!(hearing(Kind::Wake).request(said), None, "nor is anything opened for it while it is still being said");
    // With its name it counts either way, and with the key nobody needs a name.
    assert_eq!(hearing(Kind::Wake).whole_request("Hey Wisp, open the budget sheet.", true).as_deref(), Some("open the budget sheet."));
    assert_eq!(hearing(Kind::Key).whole_request("Hey, what's up?", true).as_deref(), Some("Hey, what's up?"));
}
