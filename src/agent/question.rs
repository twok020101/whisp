//! A yes/no question whisp asks before it does something. It stands on the card until it is
//! answered: out loud, with a button, with the key held, or after whisp's name. Silence and
//! unclear words are never a yes, and not a no either. Before, two unheard answers were a no, and
//! the task was lost to a noisy minute.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::meant::Answer;
use super::owner::Is;
use crate::dictation::TAP;
use crate::platform::KeyEvent;

/// How long a question waits. Then nobody is there, and it counts as a no.
pub const STANDS: Duration = Duration::from_secs(10 * 60);
/// Nobody reads a question this fast: a click was meant for what the card showed before.
const TOO_SOON: Duration = Duration::from_millis(700);
/// "Wisp, yes" is heard twice: by the question's microphone, and as a request a little later.
const TWICE: Duration = Duration::from_secs(4);

/// What came back.
pub struct Reply {
    pub answer: Answer,
    /// The words, when there were any: "No, make it Thursday" says more than no.
    pub said: String,
    /// Whose voice it was, as far as that can be told.
    pub whose: Is,
}

impl Reply {
    pub fn unclear() -> Self {
        Self { answer: Answer::Unclear, said: String::new(), whose: Is::Unsure }
    }

    /// With the key, the name, the button or the keyboard: theirs for sure.
    pub fn given(yes: bool) -> Self {
        Self { answer: if yes { Answer::Yes } else { Answer::No }, said: String::new(), whose: Is::Them }
    }
}

/// The question that stands, if one does.
#[derive(Debug, Default)]
pub struct Question(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// What is asked, and since when it stands. None when no question does.
    put: Option<(String, Instant)>,
    answer: Option<bool>,
    /// They pressed the key to answer, and are not being listened to yet.
    speak: bool,
    /// They pressed it for the answer that is being heard.
    pressed: bool,
    /// The key is down, since then.
    down: Option<Instant>,
    /// They held the key and let go of it: that was the answer.
    said: bool,
    /// The key was part of another shortcut (right command and C), not for the answer.
    dropped: bool,
    /// The last question and its answer, kept after it is gone.
    last: Option<(String, bool, Instant)>,
    /// How often `listen` was called.
    #[cfg(test)]
    looks: usize,
}

/// What ended the wait for an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    Answer(bool),
    /// They pressed the key, to answer out loud.
    Speak,
    /// whisp was stopped, or nobody answered for so long.
    Nothing,
}

/// The question stands for as long as this lives.
pub struct Standing<'a>(&'a Question);

impl Drop for Standing<'_> {
    fn drop(&mut self) {
        let mut s = self.0.state();
        *s = State { last: s.last.take(), ..State::default() };
    }
}

impl Question {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn put(&self, what: &str) -> Standing<'_> {
        let mut s = self.state();
        *s = State { put: Some((what.to_owned(), Instant::now())), last: s.last.take(), ..State::default() };
        drop(s);
        Standing(self)
    }

    /// What waits for an answer.
    pub fn waits(&self) -> Option<String> {
        let s = self.state();
        s.put.as_ref().filter(|_| s.answer.is_none()).map(|(what, _)| what.clone())
    }

    /// A button on the card.
    pub fn click(&self, yes: bool, at: Instant) {
        let soon = self.state().put.as_ref().is_some_and(|(_, put)| at.saturating_duration_since(*put) < TOO_SOON);
        if !(yes && soon) {
            self.answer(yes);
        }
    }

    /// The first answer counts.
    pub fn answer(&self, yes: bool) {
        let mut s = self.state();
        if let (Some((what, _)), None) = (s.put.clone(), s.answer) {
            (s.answer, s.last) = (Some(yes), Some((what, yes, Instant::now())));
        }
    }

    /// What was answered a moment ago, and with what.
    pub fn just_answered(&self) -> Option<(String, bool)> {
        self.state().last.as_ref().filter(|(_, _, at)| at.elapsed() < TWICE).map(|(what, yes, _)| (what.clone(), *yes))
    }

    pub fn answered(&self) -> Option<bool> {
        self.state().answer
    }

    /// The key moved. While a question stands it is there to answer it; false when none does.
    pub fn key(&self, event: KeyEvent, at: Instant) -> bool {
        let mut s = self.state();
        if s.put.is_none() {
            return false;
        }
        match event {
            KeyEvent::Down => (s.speak, s.said, s.dropped, s.down) = (true, false, false, Some(at)),
            // After a tap it listens until they pause.
            KeyEvent::Up => s.said = s.down.take().is_some_and(|down| at.saturating_duration_since(down) >= TAP),
            KeyEvent::Chord => (s.speak, s.pressed, s.dropped, s.down) = (false, false, true, None),
        }
        true
    }

    /// They want to speak: whisp falls silent.
    pub fn wants_to_speak(&self) -> bool {
        self.state().speak
    }

    /// From here on they are listened to. True when the key asked for it since the last time.
    pub fn listen(&self) -> bool {
        let mut s = self.state();
        #[cfg(test)]
        {
            s.looks += 1;
        }
        s.said &= !s.speak;
        s.pressed |= s.speak;
        std::mem::take(&mut s.speak)
    }

    /// Goes up each time whisp looks at what the microphone heard while it listens for the answer.
    #[cfg(test)]
    pub fn looks(&self) -> usize {
        self.state().looks
    }

    /// The key is down: a pause doesn't end the answer.
    pub fn held(&self) -> bool {
        self.state().down.is_some()
    }

    /// Whether what is being heard now is said with the key.
    pub fn by_key(&self) -> bool {
        self.state().pressed
    }

    /// Whether what was just heard was said with the key, so it is them.
    pub fn pressed(&self) -> bool {
        std::mem::take(&mut self.state().pressed)
    }

    /// Whether they let go of the key after speaking.
    pub fn said(&self) -> bool {
        std::mem::take(&mut self.state().said)
    }

    /// The last press was another shortcut's: nobody is answering.
    pub fn dropped(&self) -> bool {
        self.state().dropped
    }

    /// Waits for a button, the key, or whisp's name with a yes or no.
    pub fn wait(&self, limit: Duration, cancel: &AtomicBool) -> Told {
        let started = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Told::Nothing;
            }
            if let Some(yes) = self.answered() {
                return Told::Answer(yes);
            }
            if self.wants_to_speak() {
                self.listen();
                return Told::Speak;
            }
            if started.elapsed() > limit {
                return Told::Nothing;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

/// What the model is told when nobody answered.
pub fn not_answered(what: &str) -> String {
    format!("Not done: nobody answered \"{what}\". Don't ask again now. Finish what doesn't depend on it, and say that this is left to do.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyEvent::{Chord, Down, Up};

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn it_stands_until_a_button_answers_it() {
        let q = Question::default();
        q.answer(true);
        assert_eq!((q.answered(), q.just_answered()), (None, None), "a late click answers nothing");
        let standing = q.put("send it");
        assert_eq!(q.waits().as_deref(), Some("send it"));
        std::thread::scope(|s| {
            let waits = s.spawn(|| q.wait(LONG, &AtomicBool::new(false)));
            std::thread::sleep(Duration::from_millis(60));
            assert!(!waits.is_finished());
            q.answer(true);
            assert_eq!(waits.join().unwrap(), Told::Answer(true));
        });
        q.answer(false);
        assert_eq!((q.answered(), q.waits()), (Some(true), None), "the first answer counts");
        drop(standing);
        assert_eq!(q.answered(), None);
        let _next = q.put("send it");
        assert_eq!(q.answered(), None, "the next question starts without an answer");
    }

    #[test]
    fn a_click_meant_for_the_card_before_is_not_a_yes() {
        let q = Question::default();
        let at = Instant::now();
        let _standing = q.put("send it");
        q.click(true, at + Duration::from_millis(200));
        assert_eq!(q.answered(), None, "it was on its way to Stop");
        q.click(true, at + Duration::from_secs(2));
        assert_eq!(q.answered(), Some(true));
        drop(_standing);
        let _standing = q.put("send it");
        q.click(false, at);
        assert_eq!(q.answered(), Some(false), "a no is never too soon");
    }

    #[test]
    fn stopping_or_silence_is_not_a_yes() {
        let q = Question::default();
        let _standing = q.put("send it");
        assert_eq!(q.wait(LONG, &AtomicBool::new(true)), Told::Nothing);
        assert_eq!(q.wait(Duration::ZERO, &AtomicBool::new(false)), Told::Nothing);
    }

    #[test]
    fn gesture_the_key_is_for_the_question_while_it_stands() {
        let q = Question::default();
        let t = Instant::now();
        assert!(!q.key(Down, t), "with no question it starts a request");
        let _standing = q.put("send it");
        assert!(q.key(Down, t));
        assert!(q.wants_to_speak() && q.held());
        assert_eq!(q.wait(LONG, &AtomicBool::new(false)), Told::Speak);
        assert!(!q.wants_to_speak() && q.by_key(), "listened to once per press, as theirs");
        // Held: letting go ends the answer. Tapped: a pause does.
        assert!(q.key(Up, t + Duration::from_secs(1)));
        assert!(q.said() && !q.said() && !q.held());
        q.key(Down, t);
        q.key(Up, t + Duration::from_millis(90));
        assert!(!q.said() && q.wants_to_speak());
        // Right command and C is not an answer.
        q.key(Down, t);
        q.key(Chord, t);
        assert!(!q.wants_to_speak() && !q.held() && q.dropped());
        q.key(Down, t);
        assert!(!q.dropped());
    }

    #[test]
    fn an_answer_heard_twice_is_known_for_what_it_was() {
        let q = Question::default();
        let standing = q.put("send it");
        q.answer(true);
        drop(standing);
        // "Wisp, yes" comes a second time, and is not for whatever is asked next.
        let _next = q.put("delete it");
        assert_eq!((q.just_answered(), q.answered()), (Some(("send it".into(), true)), None));
    }

    #[test]
    fn gesture_words_said_before_the_microphone_was_open_are_asked_for_again() {
        let q = Question::default();
        let t = Instant::now();
        let _standing = q.put("send it");
        q.key(Down, t);
        q.key(Up, t + Duration::from_secs(1));
        // Only now it listens: the hold is over, so it waits for them to say it.
        assert!(q.listen());
        assert!(!q.said());
    }
}
