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
//!
//! The same way a model can begin on a request that is still being said (`early.rs`). What it only
//! looks up runs at once. A step that changes something waits until they have finished, and runs
//! only if all they said by then is what the model had been told as it decided on that step.
//! Otherwise it comes back un-run, with the rest of the words.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// "Wait" never holds a step longer than this, whatever happens to the one who should let go.
pub const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// Steps kept for "carry on".
const STEPS_KEPT: usize = 20;

/// The running task, as far as words from outside reach it, and until when its next step waits
/// for somebody who goes on with what they asked (whichever task works on it by then).
#[derive(Default)]
pub struct Meanwhile {
    task: Mutex<Task>,
    listens_until: Mutex<Option<Instant>>,
    /// Steps under way, those that wait included: as long as there is one, no model is thinking.
    steps_at: AtomicUsize,
}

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
    /// It was begun before all of it was said.
    speaking: Option<Speaking>,
}

/// A request that is worked on while it is being said.
struct Speaking {
    /// What they have said so far, and whether that is all of it.
    newest: String,
    over: Option<Instant>,
    /// What the model was told last, and what it had been told as it began its reply: what it does
    /// and says in there is decided on that.
    told: (String, bool),
    knew: (String, bool),
    /// What it looked up, for the activity once this is a request.
    kept: Vec<Kept>,
    cut: Cut,
}

/// Ends the model's turn: it works on words that are no longer what they said. Also when the task is
/// over or another takes its place.
struct Cut(Arc<AtomicBool>);

impl Drop for Cut {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// A step done before the request was whole.
#[derive(Debug, PartialEq)]
pub struct Kept {
    pub what: String,
    pub detail: String,
    pub failed: bool,
}

/// Where a request that was begun early stands when its model has come to an end.
#[derive(Debug, PartialEq)]
pub enum Stands {
    /// Nobody waits for it any more.
    Gone,
    /// They are still speaking, and have said nothing the model doesn't know.
    Waits,
    /// The model has something to be told. `over`: and they have finished.
    Untold { over: bool },
    /// They have finished, and it worked on all they said.
    Whole,
}

/// A step under way, until it is dropped.
pub struct Step<'a>(&'a AtomicUsize);

impl Drop for Step<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Meanwhile {
    fn task(&self) -> std::sync::MutexGuard<'_, Task> {
        self.task.lock().unwrap_or_else(|e| e.into_inner())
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
        let mut task = self.task();
        task.told = false;
        if let Some(s) = &mut task.speaking {
            s.knew = s.told.clone();
        }
    }

    /// A model is about to begin on words that are not all of the request yet.
    pub fn begin_early(&self, id: u64, text: &str) {
        let speaking = Speaking { newest: text.to_owned(), over: None, told: Default::default(), knew: Default::default(), kept: vec![], cut: Cut(Default::default()) };
        *self.task() = Task { id, speaking: Some(speaking), ..Task::default() };
    }

    /// What they have said of it so far.
    pub fn words(&self, id: u64) -> Option<String> {
        self.task().early(id).map(|s| s.newest.clone())
    }

    /// They have said more of it. `paused`: and stopped, so these may be all their words.
    pub fn so_far(&self, id: u64, text: &str, paused: bool) {
        if let Some(s) = self.task().early(id).filter(|s| s.over.is_none()) {
            // (In the middle of it the last word is left out, and may be known already.)
            let known = same(&s.newest, text) || (!paused && plain(&s.newest).starts_with(&plain(text)));
            if !known {
                s.newest = text.to_owned();
            }
            if paused {
                self.cut_short(s);
            }
        }
    }

    /// They have finished, and this is the request. False when nothing works on it any more. `begin` gets what was
    /// looked up for it, before anything else is done.
    pub fn all_said(&self, id: u64, text: &str, begin: impl FnOnce(Vec<Kept>)) -> bool {
        let mut task = self.task();
        let Some(s) = task.early(id) else { return false };
        (s.newest, s.over) = (text.to_owned(), Some(Instant::now()));
        begin(std::mem::take(&mut s.kept));
        self.cut_short(s);
        true
    }

    /// The model thinks about words that are not theirs any more: it is stopped, and told the new ones.
    fn cut_short(&self, s: &Speaking) {
        if !same(&s.told.0, &s.newest) && self.steps_at.load(Ordering::SeqCst) == 0 {
            s.cut.0.store(true, Ordering::Relaxed);
        }
    }

    /// The model gets a turn, on these words. The flag ends it. (What it does counts as decided on them once it begins
    /// its reply: a step may still be on its way from a turn that was cut short.)
    pub fn next_turn(&self, id: u64) -> Option<(String, bool, Arc<AtomicBool>)> {
        let mut task = self.task();
        let s = task.early(id)?;
        s.told = (s.newest.clone(), s.over.is_some());
        s.cut.0.store(false, Ordering::Relaxed);
        Some((s.newest.clone(), s.over.is_some(), s.cut.0.clone()))
    }

    /// The model's turn has come to an end. `silent`: it had nothing to say. If it didn't know that they had finished
    /// then, it may have thought there was too little to go on.
    pub fn stands(&self, id: u64, silent: bool) -> Stands {
        let mut task = self.task();
        let Some(s) = task.early(id) else { return Stands::Gone };
        let over = s.over.is_some();
        if !same(&s.knew.0, &s.newest) || (silent && over && !s.knew.1) {
            Stands::Untold { over }
        } else if over {
            Stands::Whole
        } else {
            Stands::Waits
        }
    }

    /// Which words the model's reply is about, and since when they are all of the request, so that the reply may be heard.
    pub fn reply_to(&self, id: u64) -> Option<(String, Option<Instant>)> {
        self.task().early(id).map(|s| (s.knew.0.clone(), s.over.filter(|_| same(&s.knew.0, &s.newest))))
    }

    /// The model failed. True when they are still speaking: then nobody needs to know.
    pub fn give_up(&self, id: u64) -> bool {
        let mut task = self.task();
        if task.early(id).is_none_or(|s| s.over.is_some()) {
            return false;
        }
        *task = Task::default();
        true
    }

    /// Keeps what was done for later when it isn't a request yet. Gives it back when it is.
    pub fn keep(&self, done: Kept) -> Option<Kept> {
        match self.task().speaking.as_mut().filter(|s| s.over.is_none()) {
            Some(s) => s.kept.push(done),
            None => return Some(done),
        }
        None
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
        *self.listens_until.lock().unwrap_or_else(|e| e.into_inner()) = on.then(|| Instant::now() + LONGEST_WAIT);
    }

    fn waits(&self) -> bool {
        let on = |until: Option<Instant>| until.is_some_and(|until| Instant::now() < until);
        on(self.task().waits_until) || on(*self.listens_until.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// A step begins: called before anything else about it.
    pub fn step(&self) -> Step<'_> {
        self.steps_at.fetch_add(1, Ordering::SeqCst);
        Step(&self.steps_at)
    }

    /// Called before a step. `Some`: it must not run, and this is what the model gets instead.
    /// `looks`: it changes nothing, so it may run while they are still speaking.
    pub fn before_step(&self, cancel: &AtomicBool, looks: bool) -> Option<String> {
        let since = Instant::now();
        while !cancel.load(Ordering::Relaxed) {
            if !self.waits() {
                let mut task = self.task();
                if let Some(note) = task.note() {
                    task.told = true;
                    return Some(format!("{note}\n{NOT_RUN}"));
                }
                if task.told {
                    return Some(NOT_RUN_EITHER.to_owned());
                }
                match task.speaking.as_mut().filter(|_| !looks) {
                    Some(s) if !same(&s.knew.0, &s.newest) => return Some(s.news().map_or(NOT_RUN_EITHER.to_owned(), |news| format!("{news}\n{NOT_RUN}"))),
                    Some(s) if s.over.is_none() && since.elapsed() > LONGEST_WAIT => return Some(STILL_SPEAKING.to_owned()),
                    Some(s) if s.over.is_none() => {}
                    _ => return None,
                }
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        None
    }

    /// Called after a step. `Some`: words said while it ran, to go back with its result.
    pub fn after_step(&self, step: &str) -> Option<String> {
        let mut task = self.task();
        if task.steps.len() < STEPS_KEPT && !step.is_empty() {
            task.steps.push(step.to_owned());
        }
        let note = task.note();
        task.told |= note.is_some();
        let news = task.speaking.as_mut().and_then(Speaking::news);
        match (news, note) {
            (Some(news), Some(note)) => Some(format!("{news}\n{note}")),
            (news, note) => news.or(note),
        }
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

    /// The request with this id, if it was begun before it was whole.
    fn early(&mut self, id: u64) -> Option<&mut Speaking> {
        self.speaking.as_mut().filter(|_| self.id == id)
    }
}

impl Speaking {
    /// What they said that the model hasn't been told. It is told now.
    fn news(&mut self) -> Option<String> {
        let (more, over) = (!same(&self.told.0, &self.newest), self.over.is_some());
        if !more && self.told.1 == over {
            return None;
        }
        self.told = (self.newest.clone(), over);
        Some(match (over, more) {
            (true, true) => finished(&self.newest),
            (true, false) => FINISHED_THE_SAME.to_owned(),
            (false, _) => more_of_it(&self.newest),
        })
    }
}

/// Whether two readings are the same words.
pub fn same(a: &str, b: &str) -> bool {
    plain(a) == plain(b)
}

/// The words alone: Whisper sets commas and capitals one way in the middle of a sentence and another at its end.
fn plain(text: &str) -> Vec<String> {
    let bare = |w: &str| w.trim_matches(|c: char| ".,!?;:…।\"'“”‘’".contains(c)).to_lowercase();
    text.split_whitespace().map(bare).filter(|w| !w.is_empty()).collect()
}

/// The rest of a request, and they are still at it.
pub fn more_of_it(text: &str) -> String {
    format!("<speaking>{text}</speaking> They are still speaking. This is what they have said so far, in place of what you had of it.")
}

/// All of a request the model had begun on.
pub fn finished(text: &str) -> String {
    format!(
        "<heard>{text}</heard> They have finished: this is all they asked, in place of what you had of it. Do it now. What you \
         looked up still counts, but they have heard nothing of what you said."
    )
}

const FINISHED_THE_SAME: &str = "They have finished: what you have is all they asked.";
const STILL_SPEAKING: &str = "This step was not run: they are still speaking. Call it again.";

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
        assert_eq!(m.before_step(&GO, false), None);
        assert!(m.add("no, the other file", true));
        let told = m.before_step(&GO, false).unwrap();
        assert!(told.contains("The user just said: \"no, the other file\"") && told.ends_with(NOT_RUN), "{told}");
        assert_eq!(m.before_step(&GO, false).as_deref(), Some(NOT_RUN_EITHER), "decided before it heard them");
        m.new_reply();
        assert_eq!(m.before_step(&GO, false), None, "said once");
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

    /// A model that has begun its reply to these words, which aren't all of the request.
    fn begun(text: &str) -> Meanwhile {
        let m = Meanwhile::default();
        m.begin_early(1, text);
        assert_eq!(m.next_turn(1).map(|(text, over, _)| (text, over)), Some((text.to_owned(), false)));
        m.new_reply();
        m
    }

    #[test]
    fn a_change_waits_until_they_have_finished_and_a_look_does_not() {
        let m = std::sync::Arc::new(begun("mail the budget to Asha"));
        assert_eq!(m.before_step(&GO, true), None);
        let send = {
            let m = m.clone();
            std::thread::spawn(move || m.before_step(&GO, false))
        };
        std::thread::sleep(Duration::from_millis(80));
        m.so_far(1, "Mail the budget to Asha.", true);
        std::thread::sleep(Duration::from_millis(80));
        assert!(!send.is_finished(), "a pause is no end");
        assert!(m.all_said(1, "Mail the budget to Asha.", |_| {}));
        assert_eq!(send.join().unwrap(), None);
        assert_eq!(m.after_step("Sent it").as_deref(), Some(FINISHED_THE_SAME));
        assert_eq!(m.after_step("Closed it"), None, "said once");
    }

    #[test]
    fn a_change_decided_on_half_the_words_never_happens() {
        for over in [false, true] {
            let m = begun("mail the budget to Asha");
            let rest = "mail the budget to Asha tomorrow";
            if over {
                assert!(m.all_said(1, rest, |_| {}));
            } else {
                m.so_far(1, rest, false);
            }
            let told = m.before_step(&GO, false).unwrap();
            assert!(told.contains(rest) && told.ends_with(NOT_RUN) && told.contains("They have finished") == over, "{told}");
            assert_eq!(m.before_step(&GO, false).as_deref(), Some(NOT_RUN_EITHER), "the rest of that reply too");
            m.new_reply();
            assert!(m.all_said(1, rest, |_| {}));
            assert_eq!(m.before_step(&GO, false), None);
        }
    }

    #[test]
    fn a_step_from_a_turn_that_was_cut_short_is_not_taken_for_one_of_the_next() {
        let m = begun("mail the budget to Asha");
        assert!(m.all_said(1, "mail the budget to Asha tomorrow", |_| {}));
        assert!(m.next_turn(1).is_some());
        assert!(m.before_step(&GO, false).unwrap().contains("not run"));
        m.new_reply();
        assert_eq!(m.before_step(&GO, false), None);
    }

    #[test]
    fn new_words_end_a_turn_at_a_pause_but_never_a_step() {
        let m = begun("mail the budget");
        let (.., cut) = m.next_turn(1).unwrap();
        let cut = || cut.load(Ordering::Relaxed);
        m.so_far(1, "Mail the budget…", true);
        assert!(!cut(), "the same words");
        m.so_far(1, "mail the", false);
        assert_eq!(m.words(1).unwrap(), "mail the budget", "nothing new");
        m.so_far(1, "mail the budget to", false);
        assert!(!cut(), "they are in the middle of it");
        let step = m.step();
        m.so_far(1, "mail the budget to Asha", true);
        assert!(!cut(), "the step takes them along");
        drop(step);
        assert!(m.after_step("Read it").unwrap().contains("mail the budget to Asha"));
        m.so_far(1, "mail the budget to Asha", true);
        assert!(!cut(), "it knows");
        m.all_said(1, "mail the budget to Asha and Ravi", |_| {});
        assert!(cut());
    }

    #[test]
    fn a_turn_ends_when_nobody_wants_the_request_any_more() {
        let ways: [fn(&Meanwhile); 4] = [|m| m.end(), |m| m.open(2, vec![]), |m| m.begin_early(2, "open"), |m| assert!(m.give_up(1))];
        for over in ways {
            let m = begun("mail the budget");
            let (.., cut) = m.next_turn(1).unwrap();
            over(&m);
            assert!(cut.load(Ordering::Relaxed));
            assert_eq!((m.stands(1, false), m.reply_to(1), m.next_turn(1).is_none()), (Stands::Gone, None, true));
            assert!(!m.all_said(1, "mail the budget", |_| panic!("nothing was begun")));
        }
    }

    #[test]
    fn what_it_says_is_heard_once_it_knew_all_they_said() {
        let m = begun("what is on today");
        assert!(matches!(m.reply_to(1), Some((_, None))));
        assert_eq!(m.stands(1, false), Stands::Waits);
        m.so_far(1, "what is on today after five", true);
        assert_eq!(m.stands(1, false), Stands::Untold { over: false });
        m.next_turn(1);
        m.new_reply();
        assert!(m.all_said(1, "What is on today, after five?", |_| {}));
        assert!(matches!(m.reply_to(1), Some((_, Some(_)))));
        assert_eq!(m.stands(1, false), Stands::Whole);
        assert_eq!(m.stands(1, true), Stands::Untold { over: true }, "silent, it may have waited for more");
    }

    #[test]
    fn what_was_looked_up_is_kept_until_it_is_a_request() {
        let m = begun("what is on today");
        let look = || Kept { what: "Looked".into(), detail: String::new(), failed: false };
        assert_eq!(m.keep(look()), None);
        let mut kept = vec![];
        m.all_said(1, "what is on today", |k| kept = k);
        assert_eq!((kept, m.keep(look())), (vec![look()], Some(look())));
    }

    #[test]
    fn wait_holds_the_next_step_until_they_have_finished() {
        let m = std::sync::Arc::new(Meanwhile::default());
        m.open(1, Vec::new());
        m.wait();
        let step = {
            let m = m.clone();
            std::thread::spawn(move || m.before_step(&GO, false))
        };
        std::thread::sleep(Duration::from_millis(80));
        assert!(!step.is_finished());
        m.add("the March one", true);
        m.let_go();
        assert!(step.join().unwrap().unwrap().contains("the March one"));
        // A stop doesn't wait for it.
        m.wait();
        m.new_reply();
        assert_eq!(m.before_step(&AtomicBool::new(true), false), None);
    }
}
