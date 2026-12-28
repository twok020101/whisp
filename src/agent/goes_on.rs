//! The asker goes on after a pause: "Send Anita a message saying ... I'll be ten minutes late." The pause ended the
//! recording and whisp works on the half, but its microphone stays open for a moment (`after.rs` says how long, and
//! who is taken for the asker). While they may be going on, the task's next step and whisp's voice wait. When they do,
//! the whole request takes the place of the half one:
//!
//! * the task that works on the half is told all of it with its next step, so nothing is done twice;
//! * a half that was done already (by rule, or with one step) is asked again as a whole, with a note of what was done;
//! * a half that waits its turn is put right where it waits.
//!
//! Only with a voice model on this Mac: without one nobody is ever surely the asker. Whatever else opens a microphone,
//! talks or asks ends it: the key, the name, Esc, whisp's own voice, a question on the card, a dictation, a call.

use super::after::{letters, Then};
use super::*;

/// "They go on" is told again this often: a task never waits for longer than a while on one word of it.
const TOLD_AGAIN: Duration = Duration::from_secs(10);

/// What the open microphone has to say.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum News {
    /// Somebody talks who may be them. `sure`: it is them.
    Wait { sure: bool },
    /// It was nobody, so far.
    Free,
    /// All of what they asked, both halves.
    Whole(String),
    /// The microphone is closed.
    Over,
}

/// The microphone after a request.
pub(super) enum Mic {
    Own(MicRecorder),
    /// The wake word's: it is open anyway, and looks for the name again.
    Shared(wake::Along),
}

impl Mic {
    pub fn hear(&self) -> SharedBuffer {
        match self {
            Mic::Own(rec) => rec.buffer.clone(),
            Mic::Shared(along) => along.hear(),
        }
    }
}

impl Source {
    /// As `finish`, but the microphone stays open.
    pub(super) fn go_on(self) -> (Vec<f32>, Mic) {
        match self {
            Source::Mic(rec) => (rec.take_from(0), Mic::Own(rec)),
            Source::CutIn(c) => (c.rec.take_from(c.from), Mic::Own(c.rec)),
            Source::Wake(c) => {
                let (heard, along) = c.go_on();
                (heard, Mic::Shared(along))
            }
        }
    }
}

/// Listens on after a request, on the thread that read it. Whatever ends it, the session hears that it is over.
pub(super) struct Ear {
    pub id: u64,
    pub listen: Arc<Mutex<Listen>>,
    pub mic: Mic,
    pub hearing: Hearing,
    pub speaker: Arc<Speaker>,
    pub core: Arc<Core>,
    pub stop: Arc<AtomicBool>,
    /// They dictate: their words go elsewhere.
    pub dictating: fn() -> bool,
    pub tx: Sender<Event>,
    /// What the session was told last (`Wait`, and whether surely), and when.
    pub told: (Option<bool>, Instant),
}

impl Drop for Ear {
    fn drop(&mut self) {
        self.tell(News::Over);
    }
}

impl Ear {
    fn tell(&self, news: News) {
        let _ = self.tx.send(Event::GoesOn(self.id, news));
    }

    pub fn run(mut self) {
        while self.step() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// One look. False once it is over.
    pub fn step(&mut self) -> bool {
        // Over whisp's voice, and for its questions, other microphones listen.
        if self.stop.load(Ordering::Relaxed) || (self.dictating)() || self.speaker.aloud() || self.core.tools.question.waits().is_some() {
            return false;
        }
        let mic = self.mic.hear();
        let mut listen = self.listen.lock().unwrap_or_else(|e| e.into_inner());
        let now = match listen.more(&mic) {
            Then::Closed => return false,
            Then::Whole => {
                let (sound, read) = listen.end(&[], Ended::Itself);
                let text = read.unwrap_or_else(|| self.hearing.words(&sound, Is::Them));
                let text = self.hearing.request(&text).unwrap_or(text);
                listen.go_on(&text);
                drop(listen);
                self.told = (None, Instant::now());
                self.tell(News::Whole(text));
                return true;
            }
            Then::Open => None,
            Then::Maybe => Some(false),
            Then::GoesOn | Then::Read => Some(true),
        };
        drop(listen);
        if now != self.told.0 || (now.is_some() && self.told.1.elapsed() > TOLD_AGAIN) {
            self.told = (now, Instant::now());
            self.tell(now.map_or(News::Free, |sure| News::Wait { sure }));
        }
        true
    }
}

/// The request whisp has begun on with its microphone still open.
pub(super) struct GoingOn {
    id: u64,
    kind: Kind,
    since: Instant,
    /// What they have asked so far. None while it is being read.
    half: Option<String>,
    /// They are talking again, and it is surely them.
    pub sure: bool,
    /// The half was answered while they talked: a reply may come once this is over.
    pub reply: bool,
    /// They may be going on right now.
    waits: bool,
    _ear: MeterStop,
}

/// The name, and words over whisp's voice, are heard on `wake_mic`. Everything else comes from the microphone
/// the Mac is set to, also when the key took over a recording that whisp had opened (`Source::since`).
fn on_the_default_mic(kind: Kind, source: &Source) -> bool {
    kind != Kind::CutIn && !matches!(source, Source::Wake(_))
}

impl Session {
    /// Whether the microphone stays open after a recording that ended by itself.
    pub(super) fn may_go_on(&self, kind: Kind, source: &Source) -> bool {
        // An open microphone keeps a Bluetooth headset at call quality, and it would switch back in the middle of the answer.
        let headset = || on_the_default_mic(kind, source) && audio::input_name(None).is_some_and(|name| audio::is_headset(&name));
        self.call == Call::None && (self.around.hears_voices)() && !headset()
    }

    /// The microphone stays open. Gives what listens to it.
    pub(super) fn listen_on(&mut self, rec: (u64, Kind), mic: Mic, hearing: &Hearing, listen: &Arc<Mutex<Listen>>) -> Ear {
        let ((id, kind), stop, since) = (rec, Arc::new(AtomicBool::new(false)), Instant::now());
        self.goes_on = Some(GoingOn { id, kind, since, half: None, sure: false, reply: false, waits: false, _ear: MeterStop(stop.clone()) });
        let (speaker, core, tx) = (self.speaker.clone(), self.core.clone(), self.tx.clone());
        Ear { id, listen: listen.clone(), mic, hearing: hearing.clone(), speaker, core, stop, dictating: crate::status::dictating, tx, told: (None, since) }
    }

    /// Nothing asks before a step here, so none may run on half a request.
    fn never_asks(&self) -> bool {
        self.core.tools.policy.mode == policy::Mode::Never
    }

    /// Acts on what a recording said. Its microphone stays open only if that was a request, and surely for whisp.
    pub(super) fn half_heard(&mut self, words: Words) {
        if self.goes_on.is_none() || self.hearing > 0 {
            self.close_ear();
            self.on_heard(words);
            return;
        }
        let surely = words.kind.asks() || words.kind == Kind::Called || words.whose == Is::Them;
        let (before, waiting, said) = (self.working.as_ref().map(|w| w.id), self.queue.len(), words.text.clone().unwrap_or_default());
        self.core.tools.meanwhile.listen_on(self.never_asks());
        self.on_heard(words);
        let begun = self.working.as_ref().filter(|w| Some(w.id) != before && !w.doubt).and_then(|w| w.asked.as_ref().map(|(_, text)| text));
        // ("Carry on" begins on what was asked before that, which isn't what they have just said half of.)
        let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let just_said = |half: &&String| one_line(&said).contains(&one_line(half));
        let half = begun.or(self.queue.get(waiting).map(|(_, text, _)| text)).filter(just_said).filter(|_| surely && self.recording.is_none()).cloned();
        match (&mut self.goes_on, half) {
            (Some(on), Some(half)) => {
                on.half = Some(half);
                self.let_go();
            }
            _ => self.close_ear(),
        }
    }

    /// The task that runs is the one for the half.
    fn works_on_half(&self) -> bool {
        let half = self.goes_on.as_ref().and_then(|on| on.half.as_ref());
        half.is_some() && self.working.as_ref().and_then(|w| w.asked.as_ref()).map(|(_, asked)| asked) == half
    }

    /// Task and voice go on. (Where nothing asks first, the task waits for as long as the microphone is open.)
    fn let_go(&mut self) {
        if let Some(on) = &mut self.goes_on {
            on.waits = false;
        }
        self.half_waits();
        self.speaker.release(Hold::GoingOn);
    }

    /// Holds the next step of the task that works on the half, or no step. Also when that task has only just begun,
    /// because the one before it is done.
    pub(super) fn half_waits(&self) {
        let waits = self.goes_on.as_ref().is_some_and(|on| on.waits) || self.never_asks();
        self.core.tools.meanwhile.listen_on(waits && self.works_on_half());
    }

    /// Nobody goes on any more, or something else listens now.
    pub(super) fn close_ear(&mut self) {
        self.goes_on = None;
        self.core.tools.meanwhile.listen_on(false);
        self.speaker.release(Hold::GoingOn);
    }

    pub(super) fn on_news(&mut self, id: u64, news: News) {
        let Some(on) = self.goes_on.as_mut().filter(|on| on.id == id) else { return };
        match news {
            // It has begun to answer: what they say now is said over its voice, and heard as that.
            News::Wait { .. } if self.speaker.aloud() => self.close_ear(),
            News::Wait { sure } => {
                (on.sure, on.waits) = (sure, true);
                self.speaker.hold(Hold::GoingOn);
                self.half_waits();
            }
            News::Free => {
                on.sure = false;
                self.let_go();
            }
            News::Whole(text) => {
                on.sure = false;
                self.whole(text);
            }
            News::Over => {
                let reply = on.reply;
                self.close_ear();
                if reply && self.working.is_none() && self.recording.is_none() && self.hearing == 0 {
                    self.start_recording(Kind::FollowUp, None);
                }
            }
        }
    }

    /// They had only paused, and this is all of it.
    fn whole(&mut self, text: String) {
        let names = &self.cfg.agent.wake_words;
        let text = wake::strip(&text, names).filter(|_| wake::is_called(&text, names)).unwrap_or(text).trim().to_owned();
        let Some((kind, half)) = self.goes_on.as_ref().map(|on| (on.kind, on.half.clone().unwrap_or_default())) else { return };
        let Some(rest) = rest(&half, &text) else {
            self.let_go();
            return;
        };
        let doing = self.doing(kind);
        let meant = meant::meant(&rest, Now { doing, how: How::Unasked(Is::Them), again: false, more: false });
        // "Open the report … thanks."
        if meant == Meant::Nothing {
            self.let_go();
            return;
        }
        if matches!(meant, Meant::Stop | Meant::Instead | Meant::Quiet { .. } | Meant::Wait) {
            // "Open the report … stop." The rest is not for the task: it is about it.
            self.close_ear();
            self.on_heard(Words { kind: Kind::CutIn, text: Some(rest), whose: Is::Them, stops: self.stops });
            return;
        }
        log::info!("agent: they had only paused. All of it: \"{text}\"", text = crate::logfile::private(&text));
        let on_it = self.works_on_half();
        if let Some(on) = &mut self.goes_on {
            note_spoken_to_agent(std::mem::replace(&mut on.since, Instant::now()), Instant::now());
            (on.half, on.reply) = (Some(text.clone()), false);
        }
        if let Some(waits) = self.queue.iter_mut().rev().find(|(_, waits, _)| *waits == half) {
            waits.1 = text;
        } else if on_it && self.core.tools.meanwhile.add_whole(&text) {
            self.core.tools.policy.seen.heard(&text);
            // What it was going to say was about the half.
            self.speaker.stop();
            activity::log().add(activity::Kind::Request, &text, "", false);
            show_work(pill::thinking(&text, &pill::key()));
            if let Some(w) = &mut self.working {
                w.asked = Some((kind, text));
            }
        } else if self.working.is_some() && !on_it {
            self.queue.push_front((kind, text, None));
        } else {
            let mut request = Request::new(kind, text, self.call.note(kind));
            request.goes_on = true;
            self.begin(Input::Heard(request));
        }
        self.let_go();
    }
}

/// Told to the brain with the whole of a request whose half it had, or whisp had done, already.
pub(super) const NOTE: &str = "<went_on>They had only paused in what they asked last, and went on. This is all of it, in place of what you had \
     of it. Do what it asks as a whole. What was done for the first half stays done: don't do it again. They may not have heard what you \
     said to it. If the new part was plainly said to somebody else in the room, do nothing and reply with nothing at all.</went_on>\n";

/// What the whole request has that the half hadn't: what comes after as many letters. None when that is nothing. (Read
/// again in one piece, the half may be written another way, and with a word more or less.)
fn rest(half: &str, whole: &str) -> Option<String> {
    let (had, words) = (letters(half), whole.split_whitespace().collect::<Vec<_>>());
    let mut read = 0;
    let ends = words.iter().map(|word| {
        read += letters(word);
        read
    });
    let from = std::iter::once(0).chain(ends).enumerate().min_by_key(|(_, read)| read.abs_diff(had))?.0;
    Some(words[from..].join(" ")).filter(|rest| letters(rest) > 0)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The open microphones of a test's sessions: the test makes them listen, not the clock.
    static EARS: Mutex<Vec<(usize, Ear)>> = Mutex::new(Vec::new());

    pub fn keep(ear: Ear) -> Option<Ear> {
        EARS.lock().unwrap().push((Arc::as_ptr(&ear.hearing.stt) as usize, ear));
        None
    }

    pub fn ear_of(stt: &Arc<Transcriber>) -> Option<Ear> {
        let mut ears = EARS.lock().unwrap();
        let at = ears.iter().rposition(|(of, _)| *of == Arc::as_ptr(stt) as usize)?;
        Some(ears.remove(at).1)
    }

    #[test]
    fn a_reply_that_the_key_took_over_is_still_on_the_headset() {
        let (closed, _open) = mpsc::channel();
        let mic = || Source::Mic(MicRecorder::of(SharedBuffer::new(audio::WHISPER_RATE), closed.clone()));
        let taken_over = || mic().since(Instant::now());
        assert!(on_the_default_mic(Kind::Key, &mic()) && on_the_default_mic(Kind::Key, &taken_over()));
        assert!(!on_the_default_mic(Kind::CutIn, &taken_over()), "over its voice it listens on `wake_mic`");
        assert!(!on_the_default_mic(Kind::Wake, &Source::Wake(wake::Capture::of(SharedBuffer::new(audio::WHISPER_RATE)))));
    }

    #[test]
    fn the_rest_is_what_the_half_had_not() {
        let r = |half, whole| rest(half, whole);
        assert_eq!(r("Send Anita a message.", "Send Anita a message saying I'm late.").as_deref(), Some("saying I'm late."));
        assert_eq!(r("Open the report.", "Open the report. Stop.").as_deref(), Some("Stop."));
        assert_eq!(r("Open the rapport -", "Open the report, and read it").as_deref(), Some("and read it"), "read another way");
        assert_eq!(r("Send Anita a message.", "Send Anita message. Stop.").as_deref(), Some("Stop."), "a word less");
        assert_eq!(r("Send Anita a message.", "Send an e to message. Stop.").as_deref(), Some("Stop."), "a word more");
        assert_eq!(r("Email Shweta the deck.", "E-mail Sweta the deck. No.").as_deref(), Some("No."));
        assert_eq!(r("Open Chrome.", "open chrome"), None);
        assert_eq!(r("Open Chrome now.", "Open Chrome."), None, "less than there was");
        assert_eq!(r("", "Wait."), Some("Wait.".into()));
        assert_eq!(r("Open Chrome", ""), None);
    }
}
