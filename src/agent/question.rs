//! A yes/no question, from when it is asked until it has its answer.
//!
//! Silence and unclear words are never a yes: what was asked about is not done, and the question
//! stays open. A yes that comes later, with the key, the name or the button, is good once, and
//! for exactly what was asked.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::meant::Answer;
use super::owner::Is;

/// How long a question that got no clear answer can still get one.
const OPEN_FOR: Duration = Duration::from_secs(600);
/// "Hey Wisp, yes" is heard twice: by the recording for the answer and by the one the name (or
/// the key) started. The second comes this soon after the first.
const HEARD_TWICE: Duration = Duration::from_secs(3);

/// What came back.
pub struct Reply {
    pub answer: Answer,
    /// The words, when there were any: "No, make it Thursday" says more than no.
    pub said: String,
    /// Whether it was proven to be the user's voice.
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

/// The question asked last.
#[derive(Default)]
pub struct Question(Mutex<State>);

#[derive(Default)]
struct State {
    open: Option<Open>,
    /// What was answered last, with what, and when.
    answered: Option<(String, bool, Instant)>,
}

struct Open {
    what: String,
    at: Instant,
    given: Option<bool>,
}

impl Question {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn ask(&self, what: &str) {
        self.state().open = Some(Open { what: what.to_owned(), at: Instant::now(), given: None });
    }

    /// What waits for an answer.
    pub fn open(&self) -> Option<String> {
        self.state().open.as_ref().filter(|q| q.given.is_none() && q.at.elapsed() < OPEN_FOR).map(|q| q.what.clone())
    }

    /// The answer from the key, the name or the button.
    pub fn give(&self, yes: bool) {
        if let Some(q) = self.state().open.as_mut() {
            (q.given, q.at) = (Some(yes), Instant::now());
        }
    }

    pub fn is_given(&self) -> bool {
        self.state().open.as_ref().is_some_and(|q| q.given.is_some())
    }

    /// The answer given to exactly this, which is used up by it.
    pub fn take(&self, what: &str) -> Option<bool> {
        let mut state = self.state();
        let q = state.open.take_if(|q| q.what == what && q.given.is_some() && q.at.elapsed() < OPEN_FOR)?;
        q.given
    }

    /// It has its answer.
    pub fn close(&self, what: &str, yes: bool) {
        *self.state() = State { open: None, answered: Some((what.to_owned(), yes, Instant::now())) };
    }

    /// Nobody wants to know any more.
    pub fn forget(&self) {
        *self.state() = State::default();
    }

    /// What was answered a moment ago, and with what.
    pub fn just_answered(&self) -> Option<(String, bool)> {
        self.state().answered.as_ref().filter(|(_, _, at)| at.elapsed() < HEARD_TWICE).map(|(what, yes, _)| (what.clone(), *yes))
    }
}

/// What the model is told when nobody answered clearly.
pub fn not_answered(what: &str) -> String {
    format!("Not done: no clear answer to \"{what}\". Don't ask again now. Finish what doesn't depend on it, and say that this is waiting for their yes.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_yes_is_good_once_and_for_exactly_that() {
        let q = Question::default();
        assert!(q.open().is_none() && !q.is_given());
        q.ask("press \"Send\" in Mail (send)");
        assert_eq!(q.take("press \"Send\" in Mail (send)"), None, "nobody has answered");
        q.give(true);
        assert!(q.is_given() && q.open().is_none());
        assert_eq!(q.take("press \"Send\" in Slack (send)"), None);
        assert_eq!(q.take("press \"Send\" in Mail (send)"), Some(true));
        assert_eq!(q.take("press \"Send\" in Mail (send)"), None, "used up");
        // Another question takes the place of the yes to the last one.
        q.ask("push to origin");
        q.give(true);
        q.ask("delete files");
        assert_eq!((q.take("push to origin"), q.open().as_deref()), (None, Some("delete files")));
        q.forget();
        q.give(true);
        assert_eq!((q.take("delete files"), q.open()), (None, None));
    }
}
