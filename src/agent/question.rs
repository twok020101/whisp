//! A yes/no question whisp asks before it does something. It stands on the card until it is
//! answered: out loud, with a button, with the key held, or after whisp's name. Before, two
//! unheard answers were a no, and the task was lost to a noisy minute.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::dictation::TAP;
use crate::platform::KeyEvent;

/// How long a question waits. Then nobody is there, and it counts as a no.
pub const STANDS: Duration = Duration::from_secs(10 * 60);
/// Nobody reads a question this fast: a click was meant for what the card showed before.
const TOO_SOON: Duration = Duration::from_millis(700);
/// "Wisp, yes" is heard twice: by the question's microphone, and as a request a little later.
const TWICE: Duration = Duration::from_secs(4);

#[derive(Debug, Default)]
pub struct Question(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// Since when it stands. None when no question does.
    put: Option<Instant>,
    answer: Option<bool>,
    /// They pressed the key to answer, and are not being listened to yet.
    speak: bool,
    /// The key is down, since then.
    down: Option<Instant>,
    /// They held the key and let go of it: that was the answer.
    said: bool,
    /// The key was part of another shortcut (right command and C), not for the answer.
    dropped: bool,
    /// The last answer, kept after the question is gone.
    last: Option<(bool, Instant)>,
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
        *s = State { last: s.last, ..State::default() };
    }
}

impl Question {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn put(&self) -> Standing<'_> {
        *self.state() = State { put: Some(Instant::now()), ..State::default() };
        Standing(self)
    }

    /// A button on the card.
    pub fn click(&self, yes: bool, at: Instant) {
        let soon = self.state().put.is_some_and(|put| at.saturating_duration_since(put) < TOO_SOON);
        if !(yes && soon) {
            self.answer(Some(yes));
        }
    }

    /// An answer in words: after the question, or after whisp's name. False when no question
    /// stands or these are no answer to it.
    pub fn answer(&self, yes: Option<bool>) -> bool {
        let Some(yes) = yes else { return false };
        let mut s = self.state();
        if s.put.is_none() || s.answer.is_some() {
            return s.last.is_some_and(|(last, at)| last == yes && at.elapsed() < TWICE);
        }
        (s.answer, s.last) = (Some(yes), Some((yes, Instant::now())));
        true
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
            KeyEvent::Chord => (s.speak, s.dropped, s.down) = (false, true, None),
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
        s.said &= !s.speak;
        std::mem::take(&mut s.speak)
    }

    /// The key is down: a pause doesn't end the answer.
    pub fn held(&self) -> bool {
        self.state().down.is_some()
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

/// A yes or a no said after whisp's name. Only when that is all they said: "please open Slack"
/// is the next request, not a yes to this one.
pub fn plain(text: &str) -> Option<bool> {
    const YES: &[&str] = &["yes", "yeah", "yep", "yup", "sure", "ok", "okay", "confirm", "haan", "send", "do", "go"];
    const NO: &[&str] = &["no", "nope", "nah", "don't", "dont", "nahi", "nahin", "not"];
    const AND: &[&str] = &["please", "it", "that", "ahead", "now", "ji", "thanks", "thank", "you"];
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let any = |list: &[&str]| words.iter().any(|w| list.contains(w));
    if text.contains('?') || !words.iter().all(|w| [YES, NO, AND].iter().any(|list| list.contains(w))) {
        return None;
    }
    if any(NO) { Some(false) } else { any(YES).then_some(true) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyEvent::{Chord, Down, Up};

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn it_stands_until_a_button_answers_it() {
        let q = Question::default();
        assert!(!q.answer(Some(true)), "a late click answers nothing");
        let standing = q.put();
        assert!(!q.answer(None), "not a yes and not a no");
        std::thread::scope(|s| {
            let waits = s.spawn(|| q.wait(LONG, &AtomicBool::new(false)));
            std::thread::sleep(Duration::from_millis(60));
            assert!(!waits.is_finished());
            assert!(q.answer(Some(true)));
            assert_eq!(waits.join().unwrap(), Told::Answer(true));
        });
        assert!(!q.answer(Some(false)), "the first answer counts");
        assert_eq!(q.answered(), Some(true));
        drop(standing);
        assert_eq!(q.answered(), None);
        let _next = q.put();
        assert_eq!(q.answered(), None, "the next question starts without an answer");
    }

    #[test]
    fn a_click_meant_for_the_card_before_is_not_a_yes() {
        let q = Question::default();
        let at = Instant::now();
        let _standing = q.put();
        q.click(true, at + Duration::from_millis(200));
        assert_eq!(q.answered(), None, "it was on its way to Stop");
        q.click(true, at + Duration::from_secs(2));
        assert_eq!(q.answered(), Some(true));
        drop(_standing);
        let _standing = q.put();
        q.click(false, at);
        assert_eq!(q.answered(), Some(false), "a no is never too soon");
    }

    #[test]
    fn stopping_or_silence_is_not_a_yes() {
        let q = Question::default();
        let _standing = q.put();
        assert_eq!(q.wait(LONG, &AtomicBool::new(true)), Told::Nothing);
        assert_eq!(q.wait(Duration::ZERO, &AtomicBool::new(false)), Told::Nothing);
    }

    #[test]
    fn gesture_the_key_is_for_the_question_while_it_stands() {
        let q = Question::default();
        let t = Instant::now();
        assert!(!q.key(Down, t), "with no question it starts a request");
        let _standing = q.put();
        assert!(q.key(Down, t));
        assert!(q.wants_to_speak() && q.held());
        assert_eq!(q.wait(LONG, &AtomicBool::new(false)), Told::Speak);
        assert!(!q.wants_to_speak(), "listened to once per press");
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
    fn after_the_name_only_a_plain_yes_or_no_answers() {
        for yes in ["Yes.", "yes please", "Okay, send it.", "Go ahead.", "Haan ji", "do it"] {
            assert_eq!(plain(yes), Some(true), "{yes}");
        }
        for no in ["No.", "no, don't send it", "Not now, thanks."] {
            assert_eq!(plain(no), Some(false), "{no}");
        }
        for other in ["please open Slack", "send Anna the report", "yes?", "please", "", "okay what time is it"] {
            assert_eq!(plain(other), None, "{other}");
        }
    }

    #[test]
    fn an_answer_heard_twice_is_not_a_request() {
        let q = Question::default();
        let standing = q.put();
        assert!(q.answer(Some(true)));
        assert!(q.answer(Some(true)), "\"Wisp, yes\" comes a second time");
        drop(standing);
        assert!(q.answer(Some(true)) && !q.answer(Some(false)));
        assert_eq!(q.answered(), None);
    }

    #[test]
    fn gesture_words_said_before_the_microphone_was_open_are_asked_for_again() {
        let q = Question::default();
        let t = Instant::now();
        let _standing = q.put();
        q.key(Down, t);
        q.key(Up, t + Duration::from_secs(1));
        // Only now it listens: the hold is over, so it waits for them to say it.
        assert!(q.listen());
        assert!(!q.said());
    }
}
