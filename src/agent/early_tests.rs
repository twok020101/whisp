//! Requests that are worked on while they are said. The test says what they said so far, as the meter does, and what
//! the model does about it.

use super::tests::{Desk, Order};
use super::*;

const RECORDING: u64 = 100;

/// What it asks for: a look, and a file that only a change makes.
struct Early {
    d: Desk,
    file: PathBuf,
}

impl Early {
    fn new(name: &str) -> Self {
        let file = std::env::temp_dir().join(format!("whisp-early-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut early = Self { d: Desk::idle(&format!("early-{name}"), Around::default()), file };
        early.listens(Kind::Key);
        early
    }

    fn listens(&mut self, kind: Kind) {
        wiring_tests::open(&mut self.d.s, &SharedBuffer::new(audio::WHISPER_RATE), RECORDING, kind);
    }

    fn so_far(&mut self, text: &str) {
        self.d.s.so_far(RECORDING, text, true);
        self.d.s.settle_early();
    }

    /// They have finished, and this is what the recording says.
    fn finish(&mut self, text: &str) {
        let kind = self.d.s.recording.take().unwrap().kind;
        self.d.hears(kind, text, Is::Them);
        self.d.s.settle_early();
    }

    fn looks(&self) -> String {
        self.d.order(Order::Step("echo found it"));
        self.d.told()
    }

    /// The model wants to change something.
    fn changes(&self) {
        self.d.order(Order::Step(Box::leak(format!("touch {}", self.file.display()).into_boxed_str())));
    }

    fn changed(&self) -> bool {
        self.file.exists()
    }

    fn began(&self) -> bool {
        self.d.s.early.is_some()
    }

    /// What it has for the voice.
    fn says(&self) -> String {
        self.d.s.speaker.left().join(" ")
    }

    fn done(&self) {
        while !matches!(self.d.rx.recv_timeout(tests::SOON).unwrap(), Event::Done(..)) {}
    }
}

impl Drop for Early {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

#[test]
#[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
fn it_looks_while_they_speak_and_changes_nothing_before_they_have_finished() {
    let mut e = Early::new("holds");
    e.so_far("save the notes from today");
    let asked = e.d.told();
    assert!(asked.contains("<speaking>save the notes from today</speaking>") && asked.contains("They are still speaking"), "{asked}");
    assert_eq!(e.looks(), "step: found it");
    e.changes();
    e.d.told_nothing();
    let said = |e: &Early| e.d.s.core.tools.policy.seen.named("notes");
    assert!(!e.changed() && !said(&e));
    e.finish("Save the notes from today.");
    assert!(said(&e), "the safety rules know what they asked for");
    let step = e.d.told();
    assert!(step.contains("They have finished: what you have is all they asked"), "{step}");
    assert!(e.changed() && !e.began());
    // From here on it is a request as any other.
    let working = e.d.s.working.as_ref().unwrap();
    assert_eq!(working.asked.as_ref().map(|(_, text)| text.as_str()), Some("Save the notes from today."));
    e.d.hears(Kind::Key, "no, on Friday", Is::Them);
    assert!(e.looks().contains("The user just said: \"no, on Friday\""));
}

#[test]
#[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
fn a_change_decided_before_the_last_words_is_not_made() {
    let mut e = Early::new("changes");
    e.so_far("delete the notes from today");
    e.d.told();
    e.changes();
    e.d.told_nothing();
    e.finish("delete the notes from today's draft folder only");
    let step = e.d.told();
    assert!(step.contains("draft folder only") && step.contains("This step was not run"), "{step}");
    assert!(!e.changed());
    e.changes();
    e.d.told();
    assert!(e.changed(), "decided on all of it");
}

#[test]
#[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
fn more_words_end_the_thinking_and_it_begins_again_on_all_of_them() {
    let mut e = Early::new("more");
    e.so_far("find the budget for March");
    assert!(e.d.told().contains("<context>"));
    e.so_far("find the budget for March and the one for April");
    let more = e.d.told();
    assert!(more.contains("<speaking>find the budget for March and the one for April</speaking>") && !more.contains("<context>"), "{more}");
    e.finish("find the budget for March and the one for April and compare them");
    let all = e.d.told();
    assert!(all.starts_with("asked: <heard>find the budget for March and the one for April and compare them</heard>"), "{all}");
    e.changes();
    e.d.told();
    assert!(e.changed());
}

#[test]
fn nothing_is_said_before_they_have_finished_and_then_at_once() {
    let mut e = Early::new("says");
    e.so_far("what is on my calendar today");
    e.d.told();
    e.d.order(Order::Say("You have two meetings. "));
    e.d.order(Order::Finish);
    e.d.told_nothing();
    assert!(!e.d.s.speaker.speaking());
    e.finish("What is on my calendar today?");
    let since = Instant::now();
    while !e.says().contains("two meetings") {
        assert!(since.elapsed() < tests::SOON);
        std::thread::sleep(Duration::from_millis(5));
    }
    e.d.told_nothing();
}

#[test]
fn an_answer_to_half_the_question_is_never_heard() {
    let mut e = Early::new("half");
    e.so_far("what is on my calendar today");
    e.d.told();
    e.d.order(Order::Say("You have two meetings. "));
    e.d.order(Order::Finish);
    e.d.told_nothing();
    e.finish("what is on my calendar today after five");
    assert!(e.d.told().contains("after five"));
    e.d.order(Order::Say("Nothing after five. "));
    e.d.order(Order::Finish);
    let since = Instant::now();
    while !e.says().contains("Nothing after five") {
        assert!(since.elapsed() < tests::SOON && !e.says().contains("two meetings"));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_model_that_waited_for_more_is_told_that_there_is_no_more() {
    let mut e = Early::new("waited");
    e.so_far("tidy up my notes");
    e.d.told();
    e.d.order(Order::Finish);
    e.d.told_nothing();
    e.finish("tidy up my notes");
    let asked = e.d.told();
    assert!(asked.contains("<heard>tidy up my notes</heard> They have finished"), "{asked}");
    // Silent again: it is done, and isn't asked for ever.
    e.d.order(Order::Finish);
    e.done();
}

#[test]
#[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
fn thrown_away_it_never_happened() {
    let ways: [(&str, fn(&mut Early)); 4] = [
        ("esc", |e| e.d.s.on_escape()),
        ("discard", |e| e.d.s.discard()),
        ("nothing", |e| {
            e.d.s.recording = None;
            e.d.s.settle_early();
        }),
        ("stop", |e| e.finish("stop")),
    ];
    for (way, throw) in ways {
        let mut e = Early::new(way);
        e.so_far("save the notes from today");
        e.d.told();
        e.changes();
        e.d.told_nothing();
        throw(&mut e);
        assert_eq!(e.d.told(), "step: stopped by the user", "{way}");
        e.done();
        assert!(!e.changed() && !e.began() && e.d.s.working.is_none(), "{way}");
        assert!(e.d.s.stopped.is_none(), "{way}: nothing to carry on with");
        // The next one knows, and nothing of the old one is in its way.
        e.d.s.begin(Input::Heard(Request::new(Kind::Key, "make a note".into(), None)));
        let asked = e.d.told();
        assert!(asked.contains("let go of the unfinished request") && asked.contains("<heard>make a note</heard>"), "{way}: {asked}");
        e.changes();
        e.d.told();
        assert!(e.changed(), "{way}");
    }
}

#[test]
fn half_a_word_is_left_out() {
    assert_eq!(super::early::whole_words("show me the dev"), "show me the");
    assert_eq!(super::early::whole_words(" find "), "");
}

#[test]
fn it_begins_only_on_what_is_surely_a_request_and_enough_of_one() {
    for (said, paused, begins) in [
        ("find the budget", true, true),
        ("find the budget", false, false),
        ("find the budget for March and", true, false),
        ("find the budget for March in my mail and", true, true),
        ("find the budget for March in", false, false),
        ("find the budget for March in my", false, false),
        ("find the budget for March in my mail", false, true),
        ("find the", true, false),
        ("open Chrome", true, false),
        ("next tab please", true, false),
        ("stop", true, false),
        ("wait", true, false),
    ] {
        let mut e = Early::new("enough");
        e.d.s.so_far(RECORDING, said, paused);
        assert_eq!(e.began(), begins, "{said:?}, paused: {paused}");
        e.d.s.shut_down();
    }
    // Nor on words that may be for somebody else, or about what whisp is at.
    for kind in [Kind::FollowUp, Kind::CutIn, Kind::More] {
        let mut e = Early::new("kinds");
        e.listens(kind);
        e.so_far("find the budget for March");
        assert!(!e.began(), "{kind:?}");
    }
    let mut e = Early::new("busy");
    e.d.s.begin(Input::Heard(Request::new(Kind::Key, "make a note".into(), None)));
    e.so_far("find the budget for March");
    assert!(!e.began());
    let mut e = Early::new("another");
    e.d.s.so_far(RECORDING + 1, "find the budget for March", true);
    assert!(!e.began(), "that recording is over");
    let mut e = Early::new("off");
    let mut cfg = (*e.d.s.cfg).clone();
    cfg.agent.early_start = false;
    e.d.s.cfg = Arc::new(cfg);
    e.so_far("find the budget for March");
    assert!(!e.began());
}

#[test]
#[cfg_attr(windows, ignore = "the agent is not on Windows yet")]
fn a_model_that_fails_early_is_asked_again_when_they_have_finished() {
    let mut e = Early::new("fails");
    e.so_far("save the notes from today");
    e.d.told();
    e.d.order(Order::Fail);
    e.done();
    assert!(e.d.s.speaker.left().is_empty(), "nobody hears of it");
    e.finish("save the notes from today");
    assert!(e.d.told().contains("<heard>save the notes from today</heard>"));
    e.changes();
    e.d.told();
    assert!(e.changed());
}
