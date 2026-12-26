//! A task in an open office: what the microphone hears is followed through the whole session, to
//! see that nobody but the asker can lose, change or stall it. People are tones (`listen::tests`):
//! the asker is one pitch, the colleague another. Whisper is a function that tells who is in the
//! sound it is given and says their line.

use super::listen::tests::{model, room, talk, ANA, OWNER};
use super::tests::{mic_for, reads_with, Desk, Order};
use super::*;

const RATE: usize = audio::WHISPER_RATE as usize;
const SOON: Duration = Duration::from_secs(10);
const ASKED: &str = "Mail the March budget to Asha.";

const SEND: &str = "press \"Send\" in Mail (send)";
/// As loud as they asked, and like somebody who only sounds like them from further away: whisp
/// knows the asker's voice, and can't tell whether this one is theirs.
const NEAR: f32 = -20.0;
const FAR: f32 = -32.0;

/// Who says what at the moment.
type Lines = Arc<Mutex<(String, String)>>;

struct Office {
    d: Desk,
    lines: Lines,
}

/// How much of this voice there is in some sound, in seconds.
fn seconds_of(who: f32, sound: &[f32]) -> f32 {
    let heard = |piece: &&[f32]| {
        let v = model(piece).unwrap();
        let mine = if who == OWNER { v[0] } else { v[1] };
        mine > v[0].max(v[1]) * 0.6 && mine > 8.0
    };
    sound.chunks(RATE / 10).filter(heard).count() as f32 / 10.0
}

/// Somebody says something for so long, and then nobody does.
fn says(who: f32, db: f32, secs: f32) -> Vec<f32> {
    let mut sound = room(secs + 4.0);
    talk(&mut sound, who, db, 0.3, 0.3 + secs);
    sound
}

fn name(who: f32) -> Vec<f32> {
    let mut name = room(0.8);
    talk(&mut name, who, -20.0, 0.0, 0.8);
    name
}

impl Office {
    /// The session with nothing to do. `voice`: whether this Mac has the voice model.
    fn new(name: &str, voice: bool) -> Self {
        let mut around = Around::default();
        around.voice = if voice { model } else { |_| None };
        around.hears_voices = if voice { || true } else { || false };
        let mut d = Desk::idle(name, around);
        let mut cfg = (*d.s.cfg).clone();
        cfg.agent.screen_names = false;
        d.s.cfg = Arc::new(cfg);
        let lines = Lines::default();
        let say = lines.clone();
        reads_with(&d.s.stt, Arc::new(move |sound| {
            let lines = say.lock().unwrap();
            let said = [(OWNER, &lines.0), (ANA, &lines.1)].into_iter().filter(|(who, _)| seconds_of(*who, sound) >= 0.3);
            (said.map(|(_, line)| line.as_str()).collect::<Vec<_>>().join(" "), 0.9)
        }));
        Self { d, lines }
    }

    /// The asker has asked for something with the key, and it is at work on it.
    fn at_work(name: &str, voice: bool) -> Self {
        let mut o = Self::new(name, voice);
        o.asks(Kind::Key, OWNER, ASKED);
        assert!(o.d.told().contains(ASKED));
        o
    }

    fn line(&self, who: f32, words: &str) {
        let mut lines = self.lines.lock().unwrap();
        *if who == OWNER { &mut lines.0 } else { &mut lines.1 } = words.to_owned();
    }

    /// One event, as the session's own thread would take it.
    fn takes(&mut self, event: Event) {
        let (tx, rx) = mpsc::channel();
        tx.send(event).unwrap();
        drop(tx);
        self.d.s.run(rx);
    }

    /// A recording of this kind that hears `sound`. Gives how it ended; its words were acted on.
    fn records(&mut self, kind: Kind, lead: Vec<f32>, sound: &[f32]) -> Step {
        let s = &mut self.d.s;
        let mic = SharedBuffer::new(audio::WHISPER_RATE);
        let hearing = Hearing { cfg: s.cfg.clone(), stt: s.stt.clone(), around: s.around.clone(), kind, voice: Is::Unsure, answer: false };
        let mut capture = wake::Capture::of(mic.clone());
        (capture.name, capture.before) = (lead, room(3.0));
        let source = Source::Wake(capture);
        let meter = MeterStop(Default::default());
        let listen = s.listen(&hearing, &source, &meter.0);
        let (free, spoke) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(true)));
        s.recording = Some(Recording { id: 7, kind, began: Instant::now(), source, _meter: meter, free, spoke, hearing, listen: listen.clone() });
        let mut over = Step::Nothing;
        for fresh in sound.chunks(RATE / 10) {
            mic.push(fresh);
            over = listen.lock().unwrap().step(&mic, true);
            if matches!(over, Step::Done | Step::Nobody) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2)); // what is being read is read quickly here
        }
        self.takes(if over == Step::Nobody { Event::Silent(7) } else { Event::Finished(7) });
        if self.d.s.hearing > 0 {
            let words = loop {
                if let Event::Heard(words) = self.d.rx.recv_timeout(SOON).expect("it says what it read") {
                    break words;
                }
            };
            self.takes(Event::Heard(words));
        }
        over
    }

    /// Somebody presses the key, or says its name, and then this.
    fn asks(&mut self, kind: Kind, who: f32, words: &str) {
        self.line(who, words);
        let lead = if kind == Kind::Wake { name(who) } else { Vec::new() };
        self.records(kind, lead, &says(who, -20.0, 1.5));
    }

    /// The model finishes with this answer, and it has been said.
    fn answers(&mut self, text: &'static str) {
        self.d.answers(text);
        self.d.s.speaker.stop();
        let id = self.d.id().unwrap();
        let listen = self.d.ends();
        self.takes(Event::Done(id, listen));
    }

    /// Whisp asks whether to send the mail, aloud, and this is said in the room: who, how loud
    /// and what, one after the other. Gives what it took for the answer.
    fn asked_to_send(&mut self, said: &[(f32, f32, &str)]) -> Answer {
        let s = &self.d.s;
        s.speaker.release(Hold::Checking);
        s.quiet.store(false, Ordering::Relaxed);
        let mic = SharedBuffer::new(audio::WHISPER_RATE);
        let closed = mic_for(&s.stt, mic.clone());
        let core = s.core.clone();
        let answer = std::thread::spawn(move || core.tools.front.confirm(SEND, &core.tools.question).answer);
        let started = Instant::now();
        while s.core.tools.question.waits().is_none() {
            assert!(started.elapsed() < SOON);
            std::thread::sleep(Duration::from_millis(2));
        }
        // Ten times as fast as in life: the microphone is open for a second here, not for ten.
        let hears = |sound: &[f32]| {
            for piece in sound.chunks(RATE / 10) {
                mic.push(piece);
                if closed.recv_timeout(Duration::from_millis(10)).is_ok() {
                    return false;
                }
            }
            true
        };
        let mut open = hears(&room(3.0));
        for (who, db, words) in said {
            self.line(*who, words);
            open = open && hears(&says(*who, *db, 0.8));
            // It may be asking again.
            while open && s.speaker.speaking() {
                open = hears(&room(0.1));
            }
            open = open && hears(&room(2.0));
        }
        while open {
            assert!(started.elapsed() < 2 * SOON);
            open = hears(&room(1.0));
        }
        // The microphone is closed. Without an answer the question stands on the card.
        std::thread::sleep(Duration::from_millis(50));
        let standing = !answer.is_finished();
        s.cancel.store(standing, Ordering::Relaxed);
        let answer = answer.join().unwrap();
        s.cancel.store(false, Ordering::Relaxed);
        s.speaker.hold(Hold::Checking);
        answer
    }

    /// Whose voice whisp takes for its asker's.
    fn asker(&self) -> Option<f32> {
        let is = |who| self.d.s.around.look(&says(who, -20.0, 2.0)[RATE / 2..2 * RATE]).map(|l| l.is);
        [OWNER, ANA].into_iter().find(|who| is(*who) == Some(Is::Them))
    }

    fn goes_on(&self, id: Option<u64>) -> bool {
        self.d.id() == id && !self.d.s.cancel.load(Ordering::Relaxed) && self.d.s.stopped.is_none()
    }
}

#[test]
fn a_colleague_who_calls_it_for_nothing_does_not_become_the_asker() {
    // What the colleague said after the name, none of it a request of their own.
    for said in ["Hey Wisp, be quiet.", "Hey Wisp, hold on.", "Hey Wisp, no, the other file.", "Hey Wisp, carry on.", "Hey Wisp."] {
        let mut o = Office::at_work("called-for-nothing", true);
        assert_eq!(o.asker(), Some(OWNER));
        let id = o.d.id();
        o.asks(Kind::Wake, ANA, said);
        if said == "Hey Wisp." {
            // It listens for the request now, and none comes.
            assert_eq!(o.records(Kind::Called, Vec::new(), &room(9.0)), Step::Nobody);
        }
        assert_eq!((o.asker(), o.goes_on(id)), (Some(OWNER), true), "after {said:?}");
        o.d.s.end_pause();
        o.d.s.speaker.stop();
        // The asker goes on without the name, as after any answer: it is still their voice.
        o.d.order(Order::Finish);
        if said.contains("file") {
            assert!(o.d.told().contains("the other file"));
            o.d.order(Order::Finish);
        }
        o.d.ends();
        o.d.s.working = None;
        o.asks(Kind::FollowUp, OWNER, "And what about April?");
        assert!(o.d.told().contains("what about April"));
        assert_eq!(o.asker(), Some(OWNER), "{said:?}, and then the asker went on");
        o.d.s.on_escape();
    }
}

#[test]
fn what_comes_after_the_task_belongs_to_whoever_asked_for_it() {
    // Waiting its turn, and a colleague calls in between.
    let mut o = Office::at_work("queue-owner", true);
    o.asks(Kind::Wake, OWNER, "Hey Wisp, open Slack.");
    o.asks(Kind::Wake, ANA, "Hey Wisp, what's the score?");
    o.asks(Kind::Wake, ANA, "Hey Wisp, carry on.");
    assert_eq!((o.asker(), o.d.s.queue.len()), (Some(OWNER), 2));
    o.answers("Sent.");
    assert!(o.d.told().contains("open Slack"));
    assert_eq!(o.asker(), Some(OWNER), "their own next request");
    o.answers("It is open.");
    assert!(o.d.told().contains("the score"));
    assert_eq!(o.asker(), Some(ANA), "the colleague's request is the colleague's");
    // News from a background task asks for nobody.
    o.asks(Kind::Wake, OWNER, "Hey Wisp, carry on.");
    o.answers("Two nil.");
    o.takes(Event::Note(Note { answer: false, task: "build".into(), text: "ready".into() }));
    assert!(o.d.told().contains("<background>"));
    assert_eq!(o.asker(), Some(ANA));
    o.d.s.on_escape();
}

#[test]
fn a_task_that_is_carried_on_is_still_its_askers() {
    // The name gets anyone in, so a colleague can stop it. The button brings it back.
    let mut o = Office::at_work("carry-on-owner", true);
    o.asks(Kind::Wake, ANA, "Hey Wisp, stop.");
    assert!(o.d.s.stopped.is_some());
    o.takes(Event::CarryOn);
    assert!(o.d.told().contains(ASKED));
    assert_eq!(o.asker(), Some(OWNER));
    // Pushed aside for something of the colleague's, and back again: each time it is about the right one.
    o.asks(Kind::Wake, ANA, "Hey Wisp, stop and open Chess.");
    assert!(o.d.told().contains("open Chess"));
    assert_eq!(o.asker(), Some(ANA));
    o.asks(Kind::Wake, ANA, "Hey Wisp, stop.");
    o.takes(Event::CarryOn);
    assert!(o.d.told().contains("open Chess"));
    assert_eq!(o.asker(), Some(ANA));
    o.d.s.on_escape();
}

#[test]
fn a_yes_for_something_that_cant_be_undone_is_the_askers() {
    use Answer::{No, Unclear, Yes};
    let cases: [(&str, bool, &[(f32, f32, &str)], Answer); 9] = [
        ("the asker", true, &[(OWNER, NEAR, "Send it.")], Yes),
        ("the asker, nobody else talking", true, &[(OWNER, NEAR, "Yes.")], Yes),
        ("a colleague", true, &[(ANA, NEAR, "Yes, send it."), (ANA, NEAR, "Send it.")], Unclear),
        ("a voice it can't tell", true, &[(OWNER, FAR, "Send it.")], Unclear),
        ("a voice it can't tell, asked again", true, &[(OWNER, FAR, "Send it."), (OWNER, FAR, "Send it.")], Yes),
        ("a voice it can't tell, no yes before", true, &[(OWNER, FAR, "I like it."), (OWNER, FAR, "Send it.")], Unclear),
        ("a voice it can't tell, with a no", true, &[(OWNER, FAR, "No.")], No),
        ("no voice model, the action's own word", false, &[(ANA, NEAR, "Send it.")], Yes),
        ("no voice model, any other yes", false, &[(ANA, NEAR, "Yes, go ahead."), (ANA, NEAR, "Haan, okay.")], Unclear),
    ];
    for (who, voice, said, answer) in cases {
        let mut o = Office::at_work("whose-yes", voice);
        assert_eq!(o.asked_to_send(said), answer, "{who}");
        o.d.s.on_escape();
    }
}
