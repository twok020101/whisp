//! What is said to a task that is running.
//!
//! "No, the other file" used to cancel the task and start a new one from those four words. The
//! model at work knows best what they change, so now they go to it. Both brains do everything
//! through `Toolbox::call`, and what a step returns is what a model reads halfway through its
//! turn. So a step carries the words: the one under way brings them back with its result, or
//! the next one comes back un-run, with the words instead. That costs no extra question to a
//! model, and nothing that was done is lost. (Claude Code also takes a message during a turn,
//! but reads it only after the steps it has already decided on: "no, not that one" would come
//! after the send.)

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// "Wait" never holds a step longer than this, whatever happens to the one who should let go.
pub const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// Steps kept for "carry on".
const STEPS_KEPT: usize = 20;

/// The running task, as far as words from outside reach it, and until when its next step waits
/// for somebody who goes on with what they asked (whichever task works on it by then).
#[derive(Default)]
pub struct Meanwhile(Mutex<Task>, Mutex<Option<Instant>>);

#[derive(Default)]
struct Task {
    /// Which request it is. 0: its model has finished, or none runs.
    id: u64,
    /// Said, and not handed over yet: what the model will be told.
    words: Vec<String>,
    /// The model was told something in this reply. Its other steps were decided before that, so
    /// they come back too.
    told: bool,
    /// Something was begun and not finished ("Wait."): no step starts before this.
    waits_until: Option<Instant>,
    /// What it has done so far.
    steps: Vec<String>,
}

impl Meanwhile {
    fn task(&self) -> std::sync::MutexGuard<'_, Task> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A request goes to the model: from now on words can be handed to it. `steps`: what was done
    /// for it before, when it was stopped and goes on.
    pub fn open(&self, id: u64, steps: Vec<String>) {
        *self.task() = Task { id, steps, ..Task::default() };
    }

    /// Whether a model is at work that words can still reach.
    pub fn is_open(&self) -> bool {
        self.task().id != 0
    }

    /// Hands words to the running task. False when its model has just finished: they need a turn
    /// of their own then. `sure`: they are surely for whisp.
    pub fn add(&self, text: &str, sure: bool) -> bool {
        self.tell(note(text, sure))
    }

    /// The same for what was said after "Hey Wisp, wait" or "no", when it can't tell by whom.
    pub fn add_rest(&self, text: &str) -> bool {
        self.tell(rest(text))
    }

    /// All of the request the task works on: they had only paused in it.
    pub fn add_whole(&self, text: &str) -> bool {
        self.tell(whole(text))
    }

    fn tell(&self, note: String) -> bool {
        let mut task = self.task();
        if task.id == 0 {
            return false;
        }
        task.words.push(note);
        true
    }

    /// The model has finished. Words that no step carried any more come back, for one more turn;
    /// without any, the task takes no more.
    pub fn close(&self, id: u64) -> Option<String> {
        let mut task = self.task();
        if task.id != id {
            return None;
        }
        let left = task.note();
        if left.is_none() {
            task.id = 0;
        }
        left
    }

    /// The task is over, whatever was still to be said to it.
    pub fn end(&self) {
        let mut task = self.task();
        *task = Task { steps: std::mem::take(&mut task.steps), ..Task::default() };
    }

    /// The model begins its next message: it has read what it was told.
    pub fn new_reply(&self) {
        self.task().told = false;
    }

    /// No step starts until `let_go`: they are still saying what they want.
    pub fn wait(&self) {
        self.task().waits_until = Some(Instant::now() + LONGEST_WAIT);
    }

    pub fn let_go(&self) {
        self.task().waits_until = None;
    }

    /// No step starts while they go on with what they asked.
    pub fn listen_on(&self, on: bool) {
        *self.1.lock().unwrap_or_else(|e| e.into_inner()) = on.then(|| Instant::now() + LONGEST_WAIT);
    }

    fn waits(&self) -> bool {
        let on = |until: Option<Instant>| until.is_some_and(|until| Instant::now() < until);
        on(self.task().waits_until) || on(*self.1.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Called before a step. `Some`: it must not run, and this is what the model gets instead.
    pub fn before_step(&self, cancel: &AtomicBool) -> Option<String> {
        while self.waits() && !cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(30));
        }
        let mut task = self.task();
        match task.note() {
            Some(note) => {
                task.told = true;
                Some(format!("{note}\n{NOT_RUN}"))
            }
            None => task.told.then(|| NOT_RUN_EITHER.to_owned()),
        }
    }

    /// Called after a step. `Some`: words said while it ran, to go back with its result.
    pub fn after_step(&self, step: &str) -> Option<String> {
        let mut task = self.task();
        if task.steps.len() < STEPS_KEPT && !step.is_empty() {
            task.steps.push(step.to_owned());
        }
        let note = task.note()?;
        task.told = true;
        Some(note)
    }

    /// What the task did, for picking it up again.
    pub fn steps(&self) -> Vec<String> {
        self.task().steps.clone()
    }
}

impl Task {
    /// The words waiting, as the model is told them.
    fn note(&mut self) -> Option<String> {
        if self.words.is_empty() {
            return None;
        }
        Some(format!("<meanwhile>{}</meanwhile>", std::mem::take(&mut self.words).join("\n")))
    }
}

fn note(text: &str, sure: bool) -> String {
    if sure {
        format!("The user just said: \"{text}\". Change course accordingly. What is done stays done unless they want it undone.")
    } else {
        format!(
            "Said near the Mac while you work: \"{text}\". It may be meant for someone else in the room. If it plainly changes \
             or ends this task, follow it. Otherwise go on as if you had not heard it, and don't mention it."
        )
    }
}

fn rest(text: &str) -> String {
    format!(
        "The user told you to hold on, and then this was said near the Mac: \"{text}\". Most likely it is the rest of what they \
         want: change course accordingly. But others talk in this room. If it makes no sense for this task it was for one of \
         them: go on as if you had not heard it, and don't mention it."
    )
}

fn whole(text: &str) -> String {
    format!(
        "The user had only paused, and went on. This is all of the request you are working on: \"{text}\". Do all it asks, in \
         place of what you had heard of it. What is done stays done: don't do it again. If the new part was plainly said to \
         somebody else in the room, do what you were doing as if you had not heard it, and don't mention it."
    )
}

const NOT_RUN: &str = "This step was not run. If nothing changes, call it again.";
const NOT_RUN_EITHER: &str = "This step was not run either, because of what was just said. If nothing changes, call it again.";

#[cfg(test)]
mod tests {
    use super::*;

    static GO: AtomicBool = AtomicBool::new(false);

    #[test]
    fn the_next_step_comes_back_with_the_words_and_the_rest_of_that_reply_too() {
        let m = Meanwhile::default();
        assert!(!m.add("no, the other file", true), "nothing runs");
        m.open(1, Vec::new());
        assert_eq!(m.before_step(&GO), None);
        assert!(m.add("no, the other file", true));
        let told = m.before_step(&GO).unwrap();
        assert!(told.contains("The user just said: \"no, the other file\"") && told.ends_with(NOT_RUN), "{told}");
        assert_eq!(m.before_step(&GO).as_deref(), Some(NOT_RUN_EITHER), "decided before it heard them");
        m.new_reply();
        assert_eq!(m.before_step(&GO), None, "said once");
    }

    #[test]
    fn words_said_during_a_step_ride_on_its_result() {
        let m = Meanwhile::default();
        m.open(1, Vec::new());
        m.add("no, on Friday", false);
        let told = m.after_step("Opened Mail").unwrap();
        assert!(told.contains("may be meant for someone else") && !told.contains("not run"), "{told}");
        assert_eq!(m.steps(), ["Opened Mail"]);
    }

    #[test]
    fn words_that_no_step_carried_get_a_turn_of_their_own() {
        let m = Meanwhile::default();
        m.open(1, Vec::new());
        m.add("no, the March one", true);
        assert_eq!(m.close(2), None, "an older request closes nothing");
        assert!(m.is_open());
        assert!(m.close(1).unwrap().contains("the March one"));
        assert!(m.is_open(), "that turn takes words too");
        assert_eq!(m.close(1), None);
        assert!(!m.is_open() && !m.add("and this", true));
    }

    #[test]
    fn wait_holds_the_next_step_until_they_have_finished() {
        let m = std::sync::Arc::new(Meanwhile::default());
        m.open(1, Vec::new());
        m.wait();
        let step = {
            let m = m.clone();
            std::thread::spawn(move || m.before_step(&GO))
        };
        std::thread::sleep(Duration::from_millis(80));
        assert!(!step.is_finished());
        m.add("the March one", true);
        m.let_go();
        assert!(step.join().unwrap().unwrap().contains("the March one"));
        // A stop doesn't wait for it.
        m.wait();
        m.new_reply();
        assert_eq!(m.before_step(&AtomicBool::new(true)), None);
    }
}
