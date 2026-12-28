//! A task in an open office: what the microphone hears is followed through the whole session, to
//! see that nobody but the asker can lose, change or stall it. People are tones (`listen::tests`):
//! the asker is one pitch, the colleague another. Whisper is a function that tells who is in the
//! sound it is given and says their line.

use super::ears::{tests::{in_a_room, speech, Outcome}, Ears, Guard, Whose};
use super::listen::tests::{model, room, talk, ANA, OWNER};
use super::meant::testing::{lines, OFFICE_TALK};
use super::overhear::{Overhear, Said};
use super::tests::{mic_for, reads_with, Desk, Order, SOON};
use super::*;

const RATE: usize = audio::WHISPER_RATE as usize;
const ASKED: &str = "Mail the March budget to Asha.";

const SEND: &str = "press \"Send\" in Mail (send)";
/// As loud as they asked, and like somebody who only sounds like them from further away: whisp
/// knows the asker's voice, and can't tell whether this one is theirs.
const NEAR: f32 = -20.0;
const FAR: f32 = -32.0;

/// What is said one after the other: who, how loud (dB), what.
type Spoken = [(f32, f32, &'static str)];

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
        Self::of(name, around)
    }

    fn of(name: &str, around: Around) -> Self {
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

    /// Opens a recording of this kind. Gives its microphone and what listens to it.
    fn opens(&mut self, kind: Kind, lead: Vec<f32>) -> (SharedBuffer, Arc<Mutex<Listen>>) {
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
        (mic, listen)
    }

    /// A recording of this kind that hears `sound`. Gives how it ended; its words were acted on.
    fn records(&mut self, kind: Kind, lead: Vec<f32>, sound: &[f32]) -> Step {
        let (mic, listen) = self.opens(kind, lead);
        let mut over = Step::Nothing;
        for fresh in sound.chunks(RATE / 10) {
            mic.push(fresh);
            let mut listen = listen.lock().unwrap();
            over = listen.step(&mic, true);
            if matches!(over, Step::Done | Step::Nobody) {
                break;
            }
            listen.settle();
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

    /// What the session gets to hear of its other threads, until nobody is being listened to.
    fn settles(&mut self, mic: &SharedBuffer, sound: &[f32]) {
        let mut sound = sound.chunks(RATE / 10).map(<[f32]>::to_vec).chain(std::iter::repeat_with(|| room(0.1)));
        let started = Instant::now();
        while self.d.s.recording.is_some() || self.d.s.hearing > 0 {
            assert!(started.elapsed() < SOON);
            mic.push(&sound.next().unwrap());
            while let Ok(event) = self.d.rx.recv_timeout(Duration::from_millis(5)) {
                self.takes(event);
            }
        }
    }

    /// Whisp talks for `long` seconds, on speakers that its microphone hears, and somebody talks
    /// from `at` seconds on. `line` says what they say, each time words are read.
    fn talks_over(&mut self, long: f32, at: f32, near: &[f32], line: &mut dyn FnMut() -> &'static str) -> Outcome {
        self.d.order(Order::Say("This is a long answer. It has two sentences."));
        let started = Instant::now();
        while !self.d.s.speaker.speaking() {
            assert!(started.elapsed() < SOON);
            std::thread::sleep(Duration::from_millis(1));
        }
        let around = self.d.s.around.clone();
        let names = self.d.s.cfg.agent.wake_words.clone();
        let mut look = |sound: &[f32]| around.look(sound);
        let who: Option<Whose> = if around.knows() { Some(&mut look) } else { None };
        let mut words = None;
        let mut read = |said: &Said| {
            let text = line();
            let counts = around.for_whisp(text, said.voice, &names);
            words = counts.then(|| text.to_owned());
            counts
        };
        let rate = audio::WHISPER_RATE;
        let far = speech(long, 0.1, 210.0, 3);
        let mut heard = in_a_room(&mut Ears::new(rate, rate), &mut Guard::default(), 60, &far, 0.2, near, at, who, &mut read);
        if let Some((when, said)) = heard.listened.as_mut() {
            // As `cutin::watch` hands it over; the rest of what they say is still to come.
            let (words, lead) = (words.filter(|_| said.over), std::mem::take(&mut said.sound));
            let mic = SharedBuffer::new(rate);
            let (closed, _) = mpsc::channel();
            let cut = cutin::CutIn { rec: MicRecorder::of(mic.clone(), closed), lead, from: 0, voice: said.voice, words };
            self.takes(Event::CutIn(cut));
            self.d.s.speaker.hold(Hold::Checking);
            let rest = near.get(((*when - at) * RATE as f32) as usize..).unwrap_or_default().to_vec();
            self.settles(&mic, &rest);
        }
        heard
    }

    /// Whisp works without a word while this is heard. Gives what was read as for whisp.
    fn beside_the_work(&mut self, sound: &[f32], line: &mut dyn FnMut() -> &'static str) -> Vec<String> {
        let (mut overhear, mut heard) = (Overhear::new(audio::WHISPER_RATE), Vec::new());
        let s = &self.d.s;
        let (around, names) = (s.around.clone(), s.cfg.agent.wake_words.clone());
        for frame in room(3.0).chunks(RATE / 10).chain(sound.chunks(RATE / 10)) {
            // The switch in `Session::listen_aside`'s `wake::Aside`.
            if !(around.at_work.load(Ordering::Relaxed) && around.knows()) {
                overhear.reset();
                continue;
            }
            let Some(said) = overhear.push(frame, &mut |sound| around.look(sound)) else { continue };
            let text = line();
            if around.for_whisp(text, said.voice, &names) {
                heard.push(text.to_owned());
                self.takes(Event::Overheard(text.to_owned(), said.voice));
            }
        }
        heard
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
    fn asked_to_send(&mut self, said: &Spoken) -> Answer {
        self.asked_to_send_while(&said.iter().map(|(who, db, words)| (Some((*who, *words)), says(*who, *db, 0.8))).collect::<Vec<_>>())
    }

    /// And this is heard: whose line changes before it, and the sound.
    fn asked_to_send_while(&mut self, heard: &[(Option<(f32, &'static str)>, Vec<f32>)]) -> Answer {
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
        // A second of sound each time whisp looks, ten times as fast as in life. With a clock of its
        // own this was too slow for whisp on a slow Mac, or too fast: the next words came before it
        // had asked again.
        let question = &s.core.tools.question;
        let hears = |sound: &[f32]| {
            for piece in sound.chunks(RATE) {
                let looks = question.looks();
                mic.push(piece);
                while question.looks() == looks {
                    if closed.recv_timeout(Duration::from_millis(1)).is_ok() {
                        return false;
                    }
                    assert!(started.elapsed() < SOON);
                }
            }
            true
        };
        let mut open = hears(&room(3.0));
        for (line, sound) in heard {
            if let Some((who, words)) = line {
                self.line(*who, words);
            }
            open = open && hears(sound);
            // It may be asking again.
            while open && s.speaker.speaking() {
                open = hears(&room(0.1));
            }
            open = open && hears(&room(2.0));
        }
        while open {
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
    // The colleague's own request in between.
    let mut o = Office::at_work("carry-on-later", true);
    o.asks(Kind::Wake, ANA, "Hey Wisp, stop.");
    o.asks(Kind::Wake, ANA, "Hey Wisp, what's the score?");
    assert!(o.d.told().contains("the score"));
    o.answers("Two nil.");
    assert_eq!(o.asker(), Some(ANA));
    o.takes(Event::CarryOn);
    assert!(o.d.told().contains(ASKED));
    assert_eq!(o.asker(), Some(OWNER));
    o.d.s.on_escape();
}

#[test]
fn a_yes_for_something_that_cant_be_undone_is_the_askers() {
    use Answer::{No, Unclear, Yes};
    let cases: [(&str, bool, &Spoken, Answer); 13] = [
        ("the asker", true, &[(OWNER, NEAR, "Send it.")], Yes),
        ("the asker, nobody else talking", true, &[(OWNER, NEAR, "Yes.")], Yes),
        ("a colleague", true, &[(ANA, NEAR, "Yes, send it."), (ANA, NEAR, "Send it.")], Unclear),
        ("a voice it can't tell", true, &[(OWNER, FAR, "Send it.")], Unclear),
        ("a voice it can't tell, asked again", true, &[(OWNER, FAR, "Send it."), (OWNER, FAR, "Send it.")], Yes),
        ("a voice it can't tell, no yes before", true, &[(OWNER, FAR, "I like it."), (OWNER, FAR, "Send it.")], Unclear),
        ("a voice it can't tell, with a no", true, &[(OWNER, FAR, "No.")], No),
        ("no voice model, the action's own word", false, &[(ANA, NEAR, "Send it.")], Yes),
        ("no voice model, any other yes", false, &[(ANA, NEAR, "Yes, go ahead."), (ANA, NEAR, "Haan, okay.")], Unclear),
        ("no voice model, in Hindi", false, &[(OWNER, NEAR, "हाँ, भेज दो।")], Yes),
        ("no voice model, two colleagues about a mail", false, &[(ANA, NEAR, "Yes, send it. I'll put the comments there only."), (ANA, NEAR, "Haan bhai, bhej do.")], Unclear),
        ("a voice it can't tell, about a mail and twice", true, &[(OWNER, FAR, "Mail dekha? Bhej do."), (OWNER, FAR, "Send it. And copy Priya.")], Unclear),
        ("no voice model, a no among other words", false, &[(ANA, NEAR, "नहीं। मत भेजो। अभी रुको।")], No),
    ];
    for (who, voice, said, answer) in cases {
        let mut o = Office::at_work("whose-yes", voice);
        assert_eq!(o.asked_to_send(said), answer, "{who}");
        o.d.s.on_escape();
    }
}

/// A colleague talks for so long, in sentences with a breath between them.
fn minute(who: f32, secs: f32) -> Vec<f32> {
    let mut sound = room(secs);
    let (mut at, mut i) = (0.2, 0);
    while at < secs {
        let long = [1.4, 3.2, 0.8, 5.0, 2.1][i % 5];
        talk(&mut sound, who, NEAR, at, at + long);
        (at, i) = (at + long + [0.4, 0.9, 0.25][i % 3], i + 1);
    }
    sound
}

#[test]
fn a_colleague_talks_for_a_minute_and_nothing_changes() {
    for voice in [true, false] {
        let mut o = Office::at_work("a-minute", voice);
        let id = o.d.id();
        let mut next = lines(OFFICE_TALK).into_iter().cycle();
        let mut line = || next.next().unwrap();
        assert!(o.beside_the_work(&minute(ANA, 60.0), &mut line).is_empty());
        assert!(o.goes_on(id) && o.d.s.pausing.is_none());
        let heard = o.talks_over(25.0, 2.0, &minute(ANA, 23.0), &mut line);
        // It falls silent for two seconds at most, and not again in the eight after that.
        assert!(heard.pauses.iter().all(|p| p.1.is_some_and(|s| s < 2.1)), "{:?}", heard.pauses);
        assert!(heard.pauses.windows(2).all(|p| p[1].0 - p[0].0 - p[0].1.unwrap() > 7.9), "{:?}", heard.pauses);
        assert!(heard.listened.is_none() && o.goes_on(id));
        o.d.told_nothing();
        o.d.s.on_escape();
    }
}

#[test]
fn a_colleagues_sentence_as_whisp_starts_to_speak_is_talked_through() {
    for (voice, said) in [(true, "Stop sending me those files, yaar."), (false, "Can you wait for me at the lift?"), (false, "No, I told him the numbers are fine.")] {
        let mut o = Office::at_work("as-it-starts", voice);
        let id = o.d.id();
        let heard = o.talks_over(9.0, 0.2, &minute(ANA, 4.0), &mut || said);
        assert!(heard.listened.is_none() && o.goes_on(id), "{said:?}: {:?}", heard.pauses);
        assert!(heard.pauses.iter().all(|p| p.1.is_some_and(|s| s < 2.1)), "{said:?}: {:?}", heard.pauses);
        o.d.told_nothing();
        o.d.s.on_escape();
    }
}

/// Says one word or two over whisp's voice: what became of the task.
fn said_over_it(o: &mut Office, who: f32, secs: f32, words: &'static str) {
    o.line(who, words);
    let mut near = room(2.5);
    talk(&mut near, who, NEAR, 0.0, secs);
    o.talks_over(10.0, 6.5, &near, &mut || words);
}

#[test]
fn a_colleagues_stop_can_stop_a_task_but_never_replace_or_lose_it() {
    // Where it can't tell whose word it was, a plain stop counts at once: it may be the asker's.
    // "Wait" and "no no no" only make it hold still for a moment. It can't tell without the voice
    // model, and nor for a word this short from close by: half a second of anybody is hardly like them.
    for (said, stops) in [("Stop.", true), ("Cancel that.", true), ("Wait.", false), ("No no no.", false)] {
        let short = matches!(said, "Stop." | "Wait.");
        for (voice, secs) in [(true, 1.4), (true, 0.7), (false, 0.7)].into_iter().filter(|(voice, _)| short || !voice) {
            for aloud in [true, false] {
                let mut o = Office::at_work("their-stop", voice);
                let id = o.d.id();
                if aloud {
                    said_over_it(&mut o, ANA, secs, said);
                } else {
                    let mut sound = room(3.0);
                    talk(&mut sound, ANA, NEAR, 0.2, 0.2 + secs);
                    o.beside_the_work(&sound, &mut || said);
                }
                // (A silent task isn't listened to without the voice model.)
                let counts = if voice { secs < 1.0 } else { aloud };
                let (stopped, waits) = (o.d.s.stopped.is_some(), o.d.s.pausing.is_some());
                assert_eq!((stopped, waits), (counts && stops, counts && !stops), "{said:?} for {secs} s, voice model: {voice}, aloud: {aloud}");
                if waits {
                    o.d.time_passes();
                }
                o.d.told_nothing();
                if stopped {
                    o.takes(Event::CarryOn);
                    assert!(o.d.told().contains(ASKED), "all of it is still there");
                    assert_eq!(o.asker().is_some(), voice);
                } else {
                    assert!(o.goes_on(id));
                }
                o.d.s.on_escape();
            }
        }
    }
}

#[test]
fn the_asker_stops_it_at_once_and_changes_it_without_starting_over() {
    // Without the voice model only over its voice: a silent task isn't listened to then.
    for (voice, aloud) in [(true, false), (true, true), (false, true)] {
        for said in ["Stop.", "No, the other file."] {
            let mut o = Office::at_work("the-asker", voice);
            let id = o.d.id();
            if aloud {
                said_over_it(&mut o, OWNER, 0.7, said);
            } else {
                let mut sound = room(2.5);
                talk(&mut sound, OWNER, NEAR, 0.2, 1.2);
                assert_eq!(o.beside_the_work(&sound, &mut || said), [said]);
            }
            if said == "Stop." {
                assert!(o.d.s.stopped.is_some() && o.d.s.cancel.load(Ordering::Relaxed), "voice model: {voice}, aloud: {aloud}");
            } else {
                assert!(o.goes_on(id), "voice model: {voice}, aloud: {aloud}");
                o.d.order(Order::Finish);
                assert!(o.d.told().contains("the other file"), "voice model: {voice}, aloud: {aloud}");
            }
            o.d.s.on_escape();
        }
    }
}

#[test]
fn two_colleagues_at_once_are_nobody() {
    let both = |secs: f32| {
        let mut sound = minute(ANA, secs);
        talk(&mut sound, 410.0, NEAR, 0.5, secs - 1.0);
        sound
    };
    for voice in [true, false] {
        let mut o = Office::at_work("two-of-them", voice);
        let id = o.d.id();
        // What Whisper makes of the two.
        let mut line = || "No, stop, I said the other one, right?";
        assert!(o.beside_the_work(&both(20.0), &mut line).is_empty());
        let heard = o.talks_over(12.0, 2.0, &both(10.0), &mut || "so the budget I said Thursday but he is");
        assert!(heard.listened.is_none() && o.goes_on(id), "{:?}", heard.pauses);
        o.d.told_nothing();
        o.d.s.on_escape();
    }
}

#[test]
fn after_an_answer_talk_between_colleagues_starts_nothing() {
    // The first to speak is read, whoever it is; then their voice or their words say it was nobody.
    for (voice, db) in [(true, NEAR), (true, FAR), (false, NEAR), (false, FAR)] {
        for said in ["So did you send him the invoice?", "Haan, theek hai, let's go for lunch.", "I will be there by five."] {
            let mut o = Office::at_work("after-it", voice);
            o.d.order(Order::Finish);
            o.d.ends();
            o.d.s.working = None;
            o.line(ANA, said);
            let mut talk_on = room(21.0);
            [(0.4, 3.0), (3.5, 5.0), (5.3, 9.0)].into_iter().for_each(|(from, to)| talk(&mut talk_on, ANA, db, from, to));
            o.records(Kind::FollowUp, Vec::new(), &talk_on);
            assert!(o.d.id().is_none() && o.d.s.queue.is_empty(), "{said:?}");
            o.d.told_nothing();
        }
    }
}

#[test]
fn what_a_colleague_says_while_it_waits_for_the_rest_is_no_order() {
    for (said, voice) in [("Can you send me the deck by five?", false), ("Stop and open the other one.", false), ("Can you send me the deck by five?", true)] {
        let mut o = Office::at_work("the-rest", voice);
        let id = o.d.id();
        o.asks(Kind::Wake, OWNER, "Hey Wisp, wait.");
        assert!(o.d.s.pausing.is_some() && o.goes_on(id));
        o.line(ANA, said);
        o.records(Kind::More, Vec::new(), &says(ANA, NEAR, 1.5));
        assert!(o.goes_on(id), "{said:?} threw the task away");
        o.d.s.end_pause();
        o.d.order(Order::Finish);
        if voice {
            o.d.told_nothing();
        } else {
            // It may be the asker's own "the March one", so the task hears of it, with the doubt.
            let told = o.d.told();
            assert!(told.contains(said) && told.contains("others talk in this room"), "{told}");
        }
        o.d.s.on_escape();
    }
}

#[test]
fn a_yes_after_the_asker_said_wait_is_not_taken_for_theirs() {
    let mut o = Office::at_work("wait-then-yes", false);
    let core = o.d.s.core.clone();
    let _standing = core.tools.question.put(SEND);
    o.asks(Kind::Wake, OWNER, "Hey Wisp, wait.");
    for said in ["Yes.", "Haan, okay.", "Go ahead."] {
        o.line(ANA, said);
        o.records(Kind::More, Vec::new(), &says(ANA, NEAR, 1.0));
        assert_eq!(core.tools.question.answered(), None, "{said:?}");
        o.d.s.pause(WAIT, true);
    }
    o.asks(Kind::Wake, OWNER, "Hey Wisp, send it.");
    assert_eq!(core.tools.question.answered(), Some(true));
    o.d.s.on_escape();
}

/// `WHISP_SWEEP=file cargo test office_sweep -- --ignored --nocapture`: what every line of a file
/// ("where it is from, seconds, words", with tabs) would do to a task.
#[test]
#[ignore = "a count for the report"]
fn office_sweep() {
    let all = std::fs::read_to_string(std::env::var("WHISP_SWEEP").unwrap()).unwrap();
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    let mut said: Vec<(String, f32, String)> = all.lines().map(|l| l.splitn(3, '\t').collect::<Vec<_>>()).map(|l| (l[0].into(), l[1].parse().unwrap(), l[2].into())).collect();
    said.extend(lines(OFFICE_TALK).into_iter().map(|l| ("list".to_owned(), 0.0, l.to_owned())));
    let states = [("working", Doing::Working), ("speaking", Doing::Answering), ("after", Doing::After { asked: false }), ("after its question", Doing::After { asked: true })];
    for (from, _, words) in &said {
        for voice in [Is::Them, Is::Unsure, Is::Another] {
            for (state, doing) in states {
                for again in [false, true] {
                    let what = meant::meant(words, Now { doing, how: How::Unasked(voice), again, more: false });
                    if !matches!(what, Meant::Nothing | Meant::NeedsName) {
                        *counts.entry(format!("{from} | {voice:?} | {state}{} | {what:?}", if again { " (said twice)" } else { "" })).or_default() += 1;
                        if voice == Is::Unsure && !again && doing == Doing::Working {
                            println!("  {from}: {words:?} {what:?}");
                        }
                    }
                }
            }
            for question in [SEND, "delete ~/dev/notes.txt", "run git push origin main"] {
                for others in [false, true] {
                    let answer = meant::answer(words, How::Unasked(voice), others, question);
                    if answer != Answer::Unclear {
                        *counts.entry(format!("{from} | {voice:?} | asked {question:?}, others talk: {others} | {answer:?}")).or_default() += 1;
                        if answer == Answer::Yes && voice == Is::Unsure {
                            println!("  YES {from}: {words:?} to {question:?}");
                        }
                    }
                }
            }
        }
    }
    for from in said.iter().map(|s| &s.0).collect::<std::collections::BTreeSet<_>>() {
        let of: Vec<_> = said.iter().filter(|s| s.0 == *from).collect();
        println!("{from}: {} lines, {:.1} min", of.len(), of.iter().map(|s| s.1).sum::<f32>() / 60.0);
    }
    counts.iter().for_each(|(what, n)| println!("{n:4} {what}"));
}

#[test]
fn a_colleague_who_takes_over_and_stops_again_leaves_the_task_to_carry_on() {
    for finished in [true, false] {
        let mut o = Office::at_work("taken-over", true);
        o.asks(Kind::Wake, ANA, "Hey Wisp, stop and open Chess.");
        assert!(o.d.told().contains("open Chess"));
        if finished {
            // Two answers that were cut short don't push it out either.
            o.d.answers("It is open. Have fun with it.");
            o.asks(Kind::Wake, ANA, "Hey Wisp, stop.");
            o.asks(Kind::Wake, ANA, "Hey Wisp, what's the score?");
            assert!(o.d.told().contains("the score"));
            o.d.answers("Two nil. It was a good game.");
        }
        o.asks(Kind::Wake, ANA, "Hey Wisp, stop.");
        // First what was stopped last: Chess, or the rest of what whisp said about it.
        o.takes(Event::CarryOn);
        if !finished {
            assert!(o.d.told().contains("open Chess"));
        }
        o.takes(Event::CarryOn);
        assert!(o.d.told().contains(ASKED), "finished: {finished}");
        assert_eq!(o.asker(), Some(OWNER));
        o.d.s.on_escape();
    }
}

/// "Send Anita a message ... saying I'll be ten minutes late."
const HALF: &str = "Send Anita a message.";
const WHOLE: &str = "Send Anita a message. Saying I'll be ten minutes late.";

impl Office {
    /// The asker has asked for this much, and paused.
    fn half(name: &str, voice: bool) -> Self {
        let mut o = Self::new(name, voice);
        o.asks(Kind::Key, OWNER, HALF);
        assert!(o.d.told().contains(HALF));
        o
    }

    /// Everything the other threads told the session.
    fn catches_up(&mut self) {
        while let Ok(event) = self.d.rx.try_recv() {
            self.takes(event);
        }
    }

    /// The microphone that stayed open after the request hears this. `each` sees the session after every 100 ms.
    /// Gives for how long it was open, in tenths of a second, and whether it still is.
    fn hears_on(&mut self, sound: &[f32], each: &mut dyn FnMut(&mut Self)) -> (usize, bool) {
        let Some(mut ear) = goes_on::tests::ear_of(&self.d.s.stt) else { return (0, false) };
        for (i, fresh) in sound.chunks(RATE / 10).enumerate() {
            ear.mic.hear().push(fresh);
            let open = ear.step();
            ear.listen.lock().unwrap().settle();
            if !open {
                drop(ear);
                self.catches_up();
                each(self);
                return (i + 1, false);
            }
            self.catches_up();
            each(self);
        }
        goes_on::tests::keep(ear);
        (sound.len() / (RATE / 10), true)
    }

    /// The task and the voice wait for somebody who may be going on.
    fn waits(&self) -> bool {
        self.d.s.speaker.held(Hold::GoingOn)
    }

    /// The rest of it, after a pause: the asker says `whole` in all.
    fn goes_on_to(&mut self, whole: &str, each: &mut dyn FnMut(&mut Self)) {
        self.line(OWNER, whole);
        let mut sound = room(3.3);
        talk(&mut sound, OWNER, -20.0, 0.5, 1.9);
        self.hears_on(&sound, each);
    }
}

fn no_look(_: &mut Office) {}

#[test]
fn an_asker_who_goes_on_after_a_pause_gets_the_whole_request_done() {
    let mut o = Office::half("goes-on", true);
    let id = o.d.id();
    let mut stepped = false;
    o.goes_on_to(WHOLE, &mut |o| {
        // The model has made up its mind on half of it.
        if o.waits() && !std::mem::replace(&mut stepped, true) {
            o.d.order(Order::Step("echo half"));
            o.d.told_nothing();
            assert!(o.d.s.recording.is_none() && !o.d.s.busy.load(Ordering::Relaxed), "the name and the key work as ever");
        }
    });
    assert!(stepped && !o.waits());
    let told = o.d.told();
    assert!(told.starts_with("step: ") && told.contains(WHOLE) && told.contains("This step was not run"), "{told}");
    // It is one task, and all of it is what "carry on" would bring back. Nothing of the half is kept.
    assert_eq!(o.d.s.working.as_ref().and_then(|w| w.asked.clone()), Some((Kind::Key, WHOLE.to_owned())));
    assert!(o.goes_on(id) && o.d.s.queue.is_empty());
    o.d.order(Order::Step("echo whole"));
    let told = o.d.told();
    assert!(told.contains("whole") && !told.contains("<meanwhile>"), "it was told once: {told}");
    // And once more, after another pause.
    o.goes_on_to("Send Anita a message. Saying I'll be ten minutes late. And that I'm sorry.", &mut no_look);
    o.d.order(Order::Step("echo"));
    assert!(o.d.told().contains("And that I'm sorry."));
    o.d.s.on_escape();
}

#[test]
fn a_colleague_who_talks_right_after_a_request_changes_nothing_and_holds_it_up_for_a_moment_at_most() {
    for (db, from_s) in [(-20.0, 0.2), (-20.0, 1.0), (-28.0, 0.0), (-34.0, 1.5)] {
        let mut o = Office::half("colleague-after", true);
        let id = o.d.id();
        o.line(ANA, "Saying what? No, stop, the other one.");
        let mut sound = room(12.0);
        talk(&mut sound, ANA, db, from_s, 12.0);
        let mut waited = 0;
        let (_, open) = o.hears_on(&sound, &mut |o| waited += usize::from(o.waits()));
        assert!(!open && waited <= 15, "{db} dB from {from_s} s: waited {waited}");
        assert!(o.goes_on(id) && !o.waits());
        o.d.order(Order::Step("echo done"));
        let told = o.d.told();
        assert!(told.contains("done") && !told.contains("meanwhile"), "{told}");
        assert_eq!(o.d.s.working.as_ref().and_then(|w| w.asked.clone()), Some((Kind::Key, HALF.to_owned())));
        assert_eq!(o.asker(), Some(OWNER));
        o.d.s.on_escape();
    }
}

#[test]
fn when_that_was_all_nobody_notices_that_it_listened() {
    let mut o = Office::half("that-was-all", true);
    let id = o.d.id();
    let mut waited = false;
    assert_eq!(o.hears_on(&room(6.0), &mut |o| waited |= o.waits()), (25, false));
    assert!(!waited && o.goes_on(id) && o.d.s.goes_on.is_none());
    o.d.order(Order::Step("echo done"));
    assert!(!o.d.told().contains("meanwhile"));
    o.d.s.on_escape();
}

#[test]
fn it_listens_on_only_after_a_request_that_ended_by_itself_and_with_a_voice_model() {
    let closed = |o: &mut Office| o.d.s.goes_on.is_none() && goes_on::tests::ear_of(&o.d.s.stt).is_none_or(|mut ear| !ear.step());
    let mut o = Office::half("no-model", false);
    assert!(closed(&mut o), "nobody is surely the asker here");
    o.d.s.on_escape();
    let mut o = Office::new("in-a-call", true);
    o.d.s.call = Call::Muted;
    o.asks(Kind::Key, OWNER, HALF);
    assert!(closed(&mut o), "what they say next is for the call");
    o.d.s.on_escape();
    // Not a request: there is nothing to go on with.
    for said in ["", "Hey Wisp.", "Never mind.", "Hey Wisp, be quiet."] {
        let mut o = Office::new("no-request", true);
        o.asks(Kind::Wake, OWNER, said);
        assert!(closed(&mut o), "{said:?}");
    }
    // A colleague after an answer, who may not even mean whisp.
    let mut o = Office::at_work("maybe-not-for-whisp", true);
    o.answers("Sent. Anything else?");
    o.asks(Kind::FollowUp, ANA, "Can you send me the file, please?");
    assert!(closed(&mut o));
    o.d.s.on_escape();
}

#[test]
fn a_half_that_was_done_or_answered_already_is_asked_again_as_a_whole() {
    // Done without a word, as an app that is opened.
    let mut o = Office::half("half-done", true);
    o.d.order(Order::Finish);
    let id = o.d.id().unwrap();
    let listen = o.d.ends();
    o.takes(Event::Done(id, listen));
    assert!(!listen && o.d.s.working.is_none() && o.d.s.goes_on.is_some());
    o.goes_on_to(WHOLE, &mut no_look);
    let told = o.d.told();
    assert!(told.contains("<went_on>") && told.contains(&format!("<heard>{WHOLE}</heard>")), "{told}");
    assert!(o.d.s.stopped.is_none() && !o.waits(), "nothing of the half is kept for \"carry on\"");
    o.d.s.on_escape();
    // It asks back while they go on: they never hear it.
    let mut o = Office::half("asks-back", true);
    let mut asked = false;
    o.goes_on_to(WHOLE, &mut |o| {
        if o.waits() && !std::mem::replace(&mut asked, true) {
            o.d.s.speaker.release(Hold::Checking);
            o.d.answers("What should I tell Anita?");
            assert!(!o.d.s.speaker.aloud(), "it waits");
        }
    });
    assert!(asked && o.d.told().contains("<went_on>"));
    assert!(o.d.s.stopped.is_none() && o.d.left().is_empty());
    o.d.s.on_escape();
}

#[test]
fn whisps_own_voice_its_question_and_a_dictation_close_the_microphone() {
    let mut o = Office::half("answers-aloud", true);
    assert_eq!(o.hears_on(&room(0.1), &mut no_look), (1, true));
    o.d.s.speaker.pretends();
    assert_eq!(o.hears_on(&room(0.1), &mut no_look), (1, false), "its own voice would be all it hears");
    assert!(o.d.s.goes_on.is_none());
    o.d.s.on_escape();
    // They dictate something: that is for the page in front.
    let mut o = Office::half("dictates", true);
    let mut ear = goes_on::tests::ear_of(&o.d.s.stt).unwrap();
    assert!(ear.step());
    ear.dictating = || true;
    assert!(!ear.step());
    drop(ear);
    o.catches_up();
    assert!(o.d.s.goes_on.is_none() && !o.waits());
    o.d.s.on_escape();
    // "Send it?" stands on the card: a question of its own microphone.
    let mut o = Office::half("asks-first", true);
    let core = o.d.s.core.clone();
    let _standing = core.tools.question.put(SEND);
    assert_eq!(o.hears_on(&room(0.1), &mut no_look), (1, false));
    assert!(o.d.s.goes_on.is_none() && !o.waits());
    o.d.s.on_escape();
}

#[test]
fn esc_the_key_and_the_name_end_the_wait_at_once() {
    type Does = fn(&mut Office);
    let ways: [(&str, bool, Does); 6] = [
        ("esc", false, |o| o.takes(Event::Escape)),
        ("discard", true, |o| o.takes(Event::Discard)),
        ("key", true, |o| o.takes(Event::Key(KeyEvent::Down, Instant::now()))),
        ("name", true, |o| o.takes(Event::Wake(wake::Capture::of(SharedBuffer::new(audio::WHISPER_RATE))))),
        ("window", true, |o| o.takes(Event::Listen)),
        ("off", false, |o| o.takes(Event::Stop)),
    ];
    for (way, at_work, does) in ways {
        let mut o = Office::half(way, true);
        let id = o.d.id();
        o.line(OWNER, WHOLE);
        let mut sound = room(1.5);
        talk(&mut sound, OWNER, -20.0, 0.2, 1.5);
        assert_eq!(o.hears_on(&sound, &mut no_look), (15, true));
        assert!(o.waits(), "{way}");
        does(&mut o);
        assert!(!o.waits() && o.d.s.goes_on.is_none(), "{way}");
        assert_eq!(o.hears_on(&room(3.0), &mut no_look), (1, false), "{way}: the microphone is closed");
        if at_work {
            // The task goes on with what it had.
            assert!(o.goes_on(id), "{way}");
            o.d.order(Order::Step("echo done"));
            assert!(!o.d.told().contains(WHOLE), "{way}");
        } else {
            assert_ne!(o.d.s.current.load(Ordering::Relaxed), id.unwrap(), "{way}");
        }
        o.d.s.on_escape();
    }
}

#[test]
fn a_held_key_that_is_let_go_of_ends_the_request_for_good() {
    let mut o = Office::new("held", true);
    o.line(OWNER, HALF);
    let s = &mut o.d.s;
    let mic = SharedBuffer::new(audio::WHISPER_RATE);
    let hearing = Hearing { cfg: s.cfg.clone(), stt: s.stt.clone(), around: s.around.clone(), kind: Kind::Key, voice: Is::Unsure, answer: false };
    let source = Source::Wake(wake::Capture::of(mic.clone()));
    let meter = MeterStop(Default::default());
    let listen = s.listen(&hearing, &source, &meter.0);
    let (free, spoke) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(true)));
    s.recording = Some(Recording { id: 7, kind: Kind::Key, began: Instant::now(), source, _meter: meter, free, spoke, hearing, listen: listen.clone() });
    mic.push(&says(OWNER, -20.0, 1.5));
    listen.lock().unwrap().step(&mic, false);
    s.send_now(None, true);
    let words = o.d.rx.recv_timeout(SOON).unwrap();
    o.takes(words);
    assert!(o.d.told().contains(HALF));
    assert!(o.d.s.goes_on.is_none() && goes_on::tests::ear_of(&o.d.s.stt).is_none());
    o.d.s.on_escape();
}

#[test]
fn a_request_that_waits_its_turn_is_made_whole_where_it_waits() {
    let mut o = Office::at_work("whole-in-the-queue", true);
    let id = o.d.id();
    goes_on::tests::ear_of(&o.d.s.stt);
    o.asks(Kind::Key, OWNER, HALF);
    o.goes_on_to(WHOLE, &mut no_look);
    assert_eq!(o.d.s.queue.iter().map(|q| q.1.as_str()).collect::<Vec<_>>(), [WHOLE]);
    assert!(o.goes_on(id), "the task before it is not told");
    o.d.order(Order::Step("echo done"));
    assert!(!o.d.told().contains("meanwhile"));
    o.answers("Sent.");
    let told = o.d.told();
    assert!(told.contains(WHOLE) && !told.contains("<went_on>"), "{told}");
    assert_eq!(o.asker(), Some(OWNER));
    o.d.s.on_escape();
}

#[test]
fn a_stop_or_a_wait_after_the_pause_is_one_and_not_the_rest_of_the_request() {
    let mut o = Office::half("stop-after", true);
    o.goes_on_to("Send Anita a message. Stop, stop it.", &mut no_look);
    assert_eq!(o.d.s.current.load(Ordering::Relaxed), 0, "stopped");
    assert!(o.d.s.stopped.is_some() && !o.waits());
    let mut o = Office::half("wait-after", true);
    let id = o.d.id();
    o.goes_on_to("Send Anita a message. Wait, wait a second.", &mut no_look);
    assert!(o.goes_on(id) && o.d.s.pausing.is_some() && !o.waits(), "it holds still for what comes next");
    o.d.s.on_escape();
}

#[test]
fn where_nothing_asks_first_no_step_runs_before_the_microphone_is_closed() {
    let mut o = Office::half("never-asks", true);
    o.d.order(Order::Step("echo done"));
    let mut ran = false;
    let (tenths, open) = o.hears_on(&room(2.4), &mut |o| ran |= !o.d.s.core.tools.meanwhile.steps().is_empty());
    assert!(open && tenths == 24);
    o.d.told_nothing();
    assert!(!ran && !o.waits(), "only the step waits: its voice doesn't");
    assert!(!o.hears_on(&room(0.3), &mut no_look).1);
    assert!(o.d.told().contains("done"));
    o.d.s.on_escape();
}

#[test]
fn a_reply_that_was_due_while_they_went_on_is_listened_for_afterwards() {
    let mut o = Office::half("reply-later", true);
    let id = o.d.id().unwrap();
    let mut sound = room(1.5);
    talk(&mut sound, OWNER, -20.0, 0.2, 1.5);
    o.hears_on(&sound, &mut no_look);
    assert!(o.d.s.goes_on.as_ref().is_some_and(|on| on.sure));
    // Shown, not said: it is over before they are.
    o.d.order(Order::Finish);
    o.d.ends();
    o.takes(Event::Done(id, true));
    assert!(o.d.s.goes_on.as_ref().is_some_and(|on| on.reply), "their words are not cut off by a new microphone");
    o.goes_on_to(WHOLE, &mut no_look);
    assert!(o.d.told().contains("<went_on>"));
    o.d.s.on_escape();
}

#[test]
fn corrections_it_was_not_sure_of_are_answered_once_when_there_were_too_many() {
    let mut o = Office::at_work("too-many-doubts", true);
    let doubts = |o: &Office| o.d.s.working.as_ref().unwrap().doubts;
    for (n, said) in [(1, "No, the April file."), (2, "No, the other folder."), (3, "No, the last sheet."), (4, "No, the first page."), (4, "No, the big chart.")] {
        o.d.hears(Kind::CutIn, said, Is::Unsure);
        // The fourth is told on the card what it takes, and the ones after it say nothing new.
        assert_eq!(doubts(&o), n, "{said}");
    }
    let handed = o.d.s.core.tools.meanwhile.before_step(&AtomicBool::new(false), false).unwrap();
    assert!(handed.contains("the last sheet") && !handed.contains("the first page") && !handed.contains("the big chart"), "{handed}");
}

/// The asker is known by three seconds of their voice, and got an answer.
fn answered(name: &str, answer: &'static str) -> Office {
    let mut o = Office::new(name, true);
    o.line(OWNER, ASKED);
    o.records(Kind::Key, vec![], &says(OWNER, NEAR, 3.0));
    assert!(o.d.told().contains(ASKED));
    goes_on::tests::ear_of(&o.d.s.stt);
    o.answers(answer);
    o
}

#[test]
fn after_an_answer_the_name_gets_anybody_in() {
    // Whisp listens for the one who asked, and doesn't even read what another voice says. (It may be the
    // asker's own: it takes one short reply in four for somebody else's.)
    let mut o = answered("name-after-answer", "Sent.");
    o.line(ANA, "Hey Wisp, open Slack.");
    assert_eq!(o.records(Kind::FollowUp, vec![], &says(ANA, NEAR, 1.5)), Step::Nothing);
    // So the wake word listens as well, and what it hears counts for more.
    let of = |o: &Office| o.d.s.recording.as_ref().map(|r| r.kind);
    for (spoke, name_counts) in [(false, true), (true, false)] {
        o.opens(Kind::FollowUp, vec![]);
        o.d.s.recording.as_ref().unwrap().spoke.store(spoke, Ordering::Relaxed);
        o.takes(Event::Tick);
        assert_eq!(o.d.s.busy.load(Ordering::Relaxed), spoke, "whether nobody listens for the name");
        o.takes(Event::Wake(wake::Capture::of(SharedBuffer::new(audio::WHISPER_RATE))));
        // (There is no microphone here, so the name's own recording doesn't begin.) Once the asker has begun,
        // the name is among their words.
        assert_eq!(of(&o), (!name_counts).then_some(Kind::FollowUp), "the asker spoke: {spoke}");
    }
    // While somebody is asking, a name is part of what they say.
    o.opens(Kind::Key, vec![]);
    o.takes(Event::Tick);
    assert!(o.d.s.busy.load(Ordering::Relaxed));
    o.d.s.recording = None;
    o.asks(Kind::Wake, ANA, "Hey Wisp, open Slack.");
    assert!(o.d.told().contains("open Slack"));
    o.d.s.on_escape();
}

#[test]
fn a_yes_to_a_colleague_is_no_yes_to_whisp() {
    // "Send it?" stands, and somebody asks the asker something.
    for (asks_s, db, said, answer) in [(2.0, NEAR, "Yes.", Answer::Unclear), (0.9, NEAR - 6.0, "Yes.", Answer::Unclear), (2.0, NEAR, "Send it.", Answer::Yes), (2.0, NEAR - 26.0, "Yes.", Answer::Yes)] {
        let mut o = answered("yes-to-a-colleague", "Sent.");
        o.asks(Kind::Key, OWNER, ASKED);
        assert!(o.d.told().contains(ASKED));
        goes_on::tests::ear_of(&o.d.s.stt);
        (o.line(ANA, "Did you book the room?"), o.line(OWNER, said));
        let mut sound = room(asks_s + 4.5);
        talk(&mut sound, ANA, db, 0.3, 0.3 + asks_s);
        talk(&mut sound, OWNER, NEAR, 0.7 + asks_s, 1.5 + asks_s);
        assert_eq!(o.asked_to_send_while(&[(None, sound)]), answer, "{said:?} after {asks_s} s of a colleague at {db} dB");
        o.d.s.on_escape();
    }
}

#[test]
fn what_colleagues_say_after_an_answer_shows_that_others_talk() {
    let mut o = answered("others-talk", "Sent. Anything else?");
    o.line(ANA, "So did you send him the invoice?");
    for others in [false, true] {
        assert_eq!(o.records(Kind::FollowUp, vec![], &[says(ANA, NEAR, 2.0), room(4.0)].concat()), Step::Nobody);
        assert_eq!(o.d.s.others.talk(), others, "two such sentences are people talking");
    }
    o.d.s.on_escape();
}

#[test]
fn a_request_that_is_carried_on_keeps_its_words() {
    let mut o = Office::at_work("carry-on-and", true);
    goes_on::tests::ear_of(&o.d.s.stt);
    o.asks(Kind::Key, OWNER, "Stop.");
    assert!(o.d.s.stopped.is_some());
    o.asks(Kind::Key, OWNER, "Carry on.");
    assert!(o.d.told().contains(ASKED));
    o.goes_on_to("Carry on. And copy Ravi on it.", &mut no_look);
    // "Carry on" is no half of a request: it is about one that was whole.
    assert_eq!(o.d.s.working.as_ref().and_then(|w| w.asked.clone()), Some((Kind::Key, ASKED.to_owned())));
    assert!(o.d.s.goes_on.is_none());
    o.asks(Kind::Key, OWNER, "Stop.");
    o.takes(Event::CarryOn);
    assert!(o.d.told().contains(ASKED), "and it is still all there");
    o.d.s.on_escape();
}

#[test]
fn a_half_whose_turn_comes_while_they_go_on_waits_for_the_rest() {
    let mut o = Office::at_work("turn-comes", true);
    goes_on::tests::ear_of(&o.d.s.stt);
    o.asks(Kind::Key, OWNER, HALF);
    o.line(OWNER, WHOLE);
    let mut sound = room(1.5);
    talk(&mut sound, OWNER, -20.0, 0.2, 1.5);
    assert_eq!(o.hears_on(&sound, &mut no_look), (15, true));
    assert!(o.waits());
    o.answers("Sent.");
    assert!(o.d.told().contains(HALF));
    o.d.order(Order::Step("echo half"));
    o.d.told_nothing();
    o.goes_on_to(WHOLE, &mut no_look);
    assert!(o.d.told().contains(WHOLE));
    o.d.s.on_escape();
}

#[test]
fn thanks_after_a_request_is_not_more_of_it() {
    for more in ["Thanks.", "Okay.", "Okay, thank you."] {
        let mut o = Office::half("thanks", true);
        o.goes_on_to(&format!("{HALF} {more}"), &mut no_look);
        o.hears_on(&room(1.5), &mut no_look);
        assert!(!o.waits());
        o.d.order(Order::Step("echo done"));
        let told = o.d.told();
        assert!(told.contains("done") && !told.contains("meanwhile"), "{more:?}: {told}");
        assert_eq!(o.d.s.working.as_ref().and_then(|w| w.asked.clone()).map(|a| a.1).as_deref(), Some(HALF));
        o.d.s.on_escape();
    }
}

#[test]
fn a_stop_counts_however_the_half_before_it_is_read_the_second_time() {
    for whole in ["Send Anita message. Stop.", "Send Anita a message stop.", "Send an e to message. Stop.", "Send Anita a a message. Stop."] {
        let mut o = Office::half("stop-reread", true);
        o.goes_on_to(whole, &mut no_look);
        assert_eq!(o.d.s.current.load(Ordering::Relaxed), 0, "not stopped by {whole:?}");
        o.d.s.on_escape();
    }
}

#[test]
fn a_false_call_is_over_soon_however_long_they_talk_on() {
    // Something they said sounded like the name. Nobody can call whisp until that is over, and its voice waits.
    let mut no_breath = room(60.0);
    talk(&mut no_breath, ANA, NEAR, 0.0, 60.0);
    for voice in [true, false] {
        for sound in [&minute(ANA, 60.0), &no_breath] {
            let mut o = Office::new("false-call", voice);
            o.line(ANA, "They whisper all day about the budget.");
            let (mic, listen) = o.opens(Kind::Wake, name(ANA));
            let over = sound.chunks(RATE / 10).position(|fresh| {
                mic.push(fresh);
                let mut listen = listen.lock().unwrap();
                let step = listen.step(&mic, true);
                listen.settle();
                matches!(step, Step::Done | Step::Nobody)
            });
            assert!(over.is_some_and(|tenths| tenths <= 105), "voice model: {voice}, {over:?}");
        }
    }
    // A name that was read wrong at the first two pauses is no false call yet.
    let mut o = Office::new("misread-twice", true);
    let mut sound = room(12.0);
    [(0.3, 1.2), (1.8, 3.2), (3.9, 6.0)].into_iter().for_each(|(from, to)| talk(&mut sound, OWNER, NEAR, from, to));
    let reads = |sound: &[f32]| if seconds_of(OWNER, sound) < 3.5 { "Hey, what's open" } else { "Hey Wisp, open the budget sheet." };
    reads_with(&o.d.s.stt, Arc::new(move |sound| (reads(sound).into(), 0.9)));
    assert_eq!(o.records(Kind::Wake, name(OWNER), &sound), Step::Done);
    assert!(o.d.told().contains("open the budget sheet"));
    o.d.s.on_escape();
}

#[test]
fn after_wait_a_colleague_who_talks_on_holds_the_task_for_half_a_minute_at_most() {
    let mut o = Office::at_work("wait-for-ever", false);
    let id = o.d.id();
    o.asks(Kind::Wake, OWNER, "Hey Wisp, wait.");
    assert!(o.d.s.pausing.is_some());
    o.line(ANA, "So I told him that the numbers are fine and he said they are not.");
    let (mic, listen) = o.opens(Kind::More, vec![]);
    for fresh in minute(ANA, 30.5).chunks(RATE / 10) {
        mic.push(fresh);
        let mut listen = listen.lock().unwrap();
        assert!(!matches!(listen.step(&mic, true), Step::Done | Step::Nobody), "without a voice model it may be the asker");
        listen.settle();
    }
    o.takes(Event::Tick);
    assert!(o.d.s.recording.is_some());
    let half_a_minute = Instant::now().checked_sub(Duration::from_millis(30_500));
    o.d.s.recording.as_mut().unwrap().began = half_a_minute.unwrap();
    o.takes(Event::Tick);
    assert!(o.d.s.recording.is_none() && o.d.s.hearing == 1);
    let words = o.d.rx.recv_timeout(SOON).unwrap();
    o.takes(words);
    assert!(o.goes_on(id) && o.d.s.pausing.is_none() && !o.d.s.speaker.held(Hold::Waiting) && !o.d.s.speaker.held(Hold::Listening));
    o.d.s.on_escape();
}

#[test]
fn a_request_without_the_name_teaches_nothing_of_the_users_voice() {
    static LEARNT: AtomicU64 = AtomicU64::new(0);
    let mut around = Around::default();
    (around.voice, around.hears_voices) = (model, || true);
    around.learn = |_, _, _| {
        LEARNT.fetch_add(1, Ordering::Relaxed);
    };
    let mut o = Office::of("teaches", around);
    let learnt = |many: u64| {
        let since = Instant::now();
        while LEARNT.load(Ordering::Relaxed) < many && since.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        LEARNT.load(Ordering::Relaxed)
    };
    // It sounded like the name, and was a colleague's sentence: whisp may act on it, but that voice isn't the user's.
    o.asks(Kind::Wake, ANA, "Open the budget sheet and tell me the total.");
    assert!(o.d.told().contains("budget sheet"));
    o.d.s.on_escape();
    o.asks(Kind::Wake, OWNER, "Hey Wisp, open the budget sheet.");
    assert!(o.d.told().contains("budget sheet"));
    assert_eq!(learnt(1), 1, "only from the one with the name");
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(learnt(1), 1);
    o.d.s.on_escape();
}

#[test]
fn with_follow_ups_off_the_bare_name_still_waits_for_the_request() {
    let mut o = Office::new("no-follow-ups", true);
    let mut cfg = (*o.d.s.cfg).clone();
    cfg.agent.follow_up_seconds = 0.0;
    o.d.s.cfg = Arc::new(cfg);
    o.line(OWNER, "Open the budget sheet.");
    let mut sound = room(6.0);
    talk(&mut sound, OWNER, NEAR, 1.5, 3.0);
    assert_eq!(o.records(Kind::Called, vec![], &sound), Step::Done);
    assert!(o.d.told().contains("budget sheet"));
    o.d.s.on_escape();
}

#[test]
fn how_long_colleagues_who_talk_for_a_minute_keep_it_listening() {
    // Quieter than the asker by 8 dB. (With one as loud there is no such limit: only the key or Send ends it then.)
    const QUIETER: f32 = 0.4;
    // The seconds until it is over when the asker says nothing, and after their last word when they do.
    const AFTER_WORDS: f32 = 2.2;
    let kinds = [(Kind::Key, 8.1), (Kind::Wake, 8.1), (Kind::FollowUp, 6.1), (Kind::Called, 6.1), (Kind::More, 10.1)];
    for (voice, (kind, nothing_said), speaks) in [true, false].into_iter().flat_map(|v| kinds.into_iter().flat_map(move |k| [(v, k, true), (v, k, false)])) {
        if !voice && kind == Kind::Key && !speaks {
            continue; // nobody's voice is known, nor how loud they are: it takes the colleague's words
        }
        let mut o = Office::new("a-minute-of-talk", voice);
        o.asks(Kind::Wake, OWNER, "Hey Wisp, what is on for Monday?");
        o.d.s.on_escape();
        o.line(OWNER, if kind == Kind::Wake { "Hey Wisp, open the budget sheet." } else { "Open the budget sheet." });
        o.line(ANA, "So I told them that the numbers are fine.");
        if kind == Kind::More {
            o.d.s.pause(WAIT, true);
        }
        let mut before = minute(ANA, 72.0);
        before.iter_mut().for_each(|s| *s *= QUIETER);
        let mut sound = before.split_off(12 * RATE);
        *o.d.s.around.room.lock().unwrap() = before;
        let last_word = if speaks { 2.3 } else { 0.0 };
        if speaks {
            talk(&mut sound, OWNER, NEAR, 0.3, last_word);
        }
        let (mic, listen) = o.opens(kind, if kind == Kind::Wake { name(OWNER) } else { vec![] });
        let over = sound.chunks(RATE / 10).position(|fresh| {
            mic.push(fresh);
            let mut listen = listen.lock().unwrap();
            let step = listen.step(&mic, true);
            listen.settle();
            matches!(step, Step::Done | Step::Nobody)
        });
        let took = over.map(|tenths| (tenths + 1) as f32 / 10.0 - last_word);
        let most = if speaks { AFTER_WORDS } else { nothing_said };
        assert!(took.is_some_and(|secs| secs <= most + 0.01), "voice model: {voice}, {kind:?}, the asker speaks: {speaks}, over after {took:?} s");
    }
}
