//! Working on a request while it is still being said.
//!
//! whisp reads what they say at every breath (`listen.rs`). As soon as that is enough to begin on, a model
//! gets it, and looks up what the request will need while they go on. What it may not do is anything they would
//! notice: a step that changes something, and every word it says, waits until they have finished (`meanwhile.rs`).
//! Then there are three ways it can go:
//!
//! * They said no more than the model knew. What waited goes ahead at once.
//! * They said more. The model is told all of it, keeps what it found, and thinks again about what to do.
//! * It was no request, or one for a rule ("open Chrome"), or they threw it away. Then nothing was done, and the
//!   model hears that with the next request.
//!
//! It only begins on what is surely a request to whisp and only when whisp has nothing else at hand. So a
//! correction, a reply to an answer and words in a call wait for their end, as they always did.

use super::meanwhile::{finished, more_of_it, Kept, Stands};
use super::*;

/// Words that are enough to begin on when they pause after them, and in the middle of a sentence.
const PAUSED: usize = 3;
const MID_SENTENCE: usize = 6;
/// So often a model begins again on more words. After that it waits for all of them.
const TURNS: usize = 5;

const NOTE: &str = "<note>From whisp, not the user. They are still speaking: this is what they have said so far, as it was heard, and \
more may come. Begin on it now, so that less is left when they finish: look up what it will take (files, windows, people, what is on \
screen). Steps that change, open or send something are held until they have finished, and so is everything you say. So never wait \
for the rest, never ask for it and never mention it. If this is a whole request already, carry it out and answer as always. If it is \
too little to know what to look up, reply with nothing at all. What they say next comes with the result of a step or as the next \
message.</note>";

/// The request that is worked on before it is whole.
pub(super) struct Early {
    /// Its number, and that of the recording it is said in.
    id: u64,
    recording: u64,
    began: Instant,
    hushed: Arc<AtomicBool>,
}

/// All but the last word, which was cut in two ("the dev" of "the development plan"): Whisper makes something else of
/// half a word.
pub(super) fn whole_words(text: &str) -> &str {
    text.trim().rsplit_once(char::is_whitespace).map_or("", |(whole, _)| whole.trim_end())
}

/// Whether these words are enough to begin on.
fn enough(text: &str, paused: bool) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    if !turn::stops_short(text) {
        return words.len() >= if paused { PAUSED } else { MID_SENTENCE };
    }
    // "… and tell me the": what comes before that may do.
    let whole = (1..words.len()).rev().find(|&n| !turn::stops_short(words[..n].join(" ").trim_end_matches([',', '-', '.', '…'])));
    whole.is_some_and(|n| n >= MID_SENTENCE)
}

impl Session {
    /// What they have said so far in a recording. `paused`: and nothing since.
    pub(super) fn so_far(&mut self, recording: u64, text: &str, paused: bool) {
        if let Some(early) = self.early.as_ref().filter(|e| e.recording == recording) {
            self.core.tools.meanwhile.so_far(early.id, text, paused);
            return;
        }
        let Some(kind) = self.recording.as_ref().filter(|r| r.id == recording).map(|r| r.kind) else { return };
        if !self.cfg.agent.early_start || !enough(text, paused) || !self.surely_asks(kind, text) {
            return;
        }
        let id = self.next_id();
        log::info!("agent: begins on \"{}\" while you speak", crate::logfile::private(&text));
        self.current.store(id, Ordering::SeqCst);
        self.core.tools.meanwhile.begin_early(id, text);
        let work = self.worker(id);
        self.early = Some(Early { id, recording, began: Instant::now(), hushed: work.hushed.clone() });
        std::thread::Builder::new().name("whisp-agent-early".into()).spawn(move || work.run(|w| w.handle_early())).ok();
    }

    /// Whether it is a request for whisp, whatever else they say, and nothing else is going on.
    fn surely_asks(&self, kind: Kind, text: &str) -> bool {
        let how = match kind {
            Kind::Key | Kind::App => How::Key,
            Kind::Wake | Kind::Called => How::Name,
            Kind::FollowUp | Kind::CutIn | Kind::More => return false,
        };
        let idle = self.working.is_none() && self.hearing == 0 && self.queue.is_empty() && self.pausing.is_none() && self.call == Call::None;
        let silent = self.cut_off.is_none() && !self.speaker.speaking() && self.core.tools.question.waits().is_none();
        let meant = || meant::meant(text, Now { doing: self.doing(kind), how, again: false, more: false });
        idle && silent && !self.by_rule(text) && matches!(meant(), Meant::Request { sure: true })
    }

    /// "Open Chrome", "next tab", "play Tum Hi Ho": no model is needed, nor any time.
    fn by_rule(&self, text: &str) -> bool {
        self.cfg.agent.instant && matches!(instant::parse(text), Some(instant::Quick::Open(_) | instant::Quick::Keys { .. } | instant::Quick::Errand(_)))
    }

    /// They have finished, and this is what comes of it. None: that is what whisp works on already.
    pub(super) fn take_up_early(&mut self, mut input: Input) -> Option<Input> {
        let Some(early) = self.early.take() else { return Some(input) };
        if let Input::Heard(Request { kind, text, call: None, over: None, doubt: None, resumes: None, goes_on: false, by }) = &mut input {
            // (What waits is judged by what they said.)
            self.core.tools.policy.seen.heard(text);
            let taken = !self.by_rule(text)
                && self.core.tools.meanwhile.all_said(early.id, text, |kept| {
                    log::info!("agent: had begun on it {:.1} s ago, {} looked up", early.began.elapsed().as_secs_f32(), kept.len());
                    activity::log().begin(kind.source(), text);
                    for Kept { what, detail, failed } in kept {
                        activity::log().add(activity::Kind::Step, &what, &detail, failed);
                    }
                });
            if taken {
                self.around.taken_up(by.take());
                self.last_active = Instant::now();
                self.fresh = false;
                self.cut_off = None;
                self.speaker.release(Hold::Listening);
                show_work(pill::thinking(text, &pill::key()));
                self.working = Some(Working { id: early.id, cancel: self.cancel.clone(), asked: Some((*kind, text.clone())), doubts: 0, hushed: early.hushed, doubt: false });
                return None;
            }
        }
        self.early = Some(early);
        self.drop_early();
        Some(input)
    }

    /// Lets go of what was begun early once nothing can come of it any more.
    pub(super) fn settle_early(&mut self) {
        let recording = self.recording.as_ref().map(|r| r.id);
        if self.hearing == 0 && self.early.as_ref().is_some_and(|e| Some(e.recording) != recording) {
            self.drop_early();
            self.pass_on_notes();
        }
    }

    pub(super) fn drop_early(&mut self) {
        let Some(early) = self.early.take() else { return };
        // (Its model may have given up, or never have begun.)
        if !self.core.tools.meanwhile.is_open() {
            return;
        }
        log::info!("agent: lets go of what it began {:.1} s ago", early.began.elapsed().as_secs_f32());
        self.current.store(0, Ordering::SeqCst);
        self.cancel.store(true, Ordering::Relaxed);
        self.core.tools.meanwhile.end();
        self.core.did.lock().unwrap_or_else(|e| e.into_inner()).push("let go of the unfinished request you had begun on (only what comes with this message is asked)".into());
    }
}

/// What a model says, until it is known whether they may hear it.
#[derive(Default)]
struct Held {
    /// The words it is about.
    about: String,
    text: String,
    /// What they did hear.
    heard: String,
}

impl Held {
    /// The model says something `about` these words. They hear it, and what was held, if the words are `whole`.
    fn say(&mut self, piece: &str, about: Option<(String, Option<Instant>)>, asked_at: &Cell<Instant>, out: &mut dyn FnMut(&str)) {
        let Some((about, whole)) = about else { return };
        if about != self.about {
            self.text.clear();
            self.about = about;
        }
        self.text.push_str(piece);
        if let Some(at) = whole {
            asked_at.set(at);
            if !self.text.is_empty() {
                out(&self.text);
                self.heard.push_str(&std::mem::take(&mut self.text));
            }
        }
    }

    fn silent(&self) -> bool {
        self.text.trim().is_empty() && self.heard.trim().is_empty()
    }
}

impl Worker {
    /// Runs a request that is still being said. True when whisp should listen for a reply afterwards.
    pub(super) fn handle_early(&self) -> Result<bool> {
        let meanwhile = &self.core.tools.meanwhile;
        if !self.my_turn() {
            return Ok(false);
        }
        // A menu command: a rule does it once they have finished. (If they have by now, the model does it.)
        let menu = |text: &str| !asks_for_answer(text) && instant::knows(text, &self.core.tools);
        if self.cfg.agent.instant && meanwhile.words(self.id).is_some_and(|text| menu(&text)) && meanwhile.give_up(self.id) {
            return Ok(false);
        }
        self.answer(false, false, |out, asked_at| {
            let context = self.core.context();
            let mut held = Held::default();
            // Turns it was given, and those of them after they had finished.
            let (mut turns, mut whole) = (0, 0);
            // What the request is about may only be clear from more of its words. It goes along once.
            let mut ready = None;
            while let Some((text, over, cut)) = meanwhile.next_turn(self.id) {
                let ready = if ready.is_none() {
                    ready = everyday::head_start(&text, &self.core.tools);
                    ready.as_deref().unwrap_or_default()
                } else {
                    ""
                };
                let message = match (turns, over) {
                    (0, false) => format!("{context}{ready}<speaking>{text}</speaking>\n{NOTE}"),
                    (0, true) => format!("{context}{ready}<heard>{text}</heard>"),
                    (_, false) => format!("{ready}{}", more_of_it(&text)),
                    (_, true) => format!("{ready}{}", finished(&text)),
                };
                turns += 1;
                whole += usize::from(over);
                let turn = self.core.turn(&message, &mut |piece| held.say(piece, meanwhile.reply_to(self.id), asked_at, out), &cut);
                if let Err(e) = turn {
                    // While they still speak nobody has to know: it is tried again as any request.
                    if meanwhile.give_up(self.id) || meanwhile.stands(self.id, false) == Stands::Gone {
                        log::warn!("agent: could not begin early: {e:#}");
                        break;
                    }
                    return Err(e);
                }
                loop {
                    held.say("", meanwhile.reply_to(self.id), asked_at, out);
                    match meanwhile.stands(self.id, held.silent()) {
                        Stands::Gone => return Ok(None),
                        Stands::Untold { over: true } if whole < 2 => break,
                        Stands::Untold { over: false } if turns < TURNS => break,
                        Stands::Whole | Stands::Untold { over: true } => return Ok(Some((held.heard, asks_for_answer(&text)))),
                        _ => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
            }
            Ok(None)
        })
    }
}
