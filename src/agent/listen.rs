//! One recording from its first sound to its last word. It feeds the floor (`floor.rs`), which
//! knows whose words are whose and when their owner has finished, and has Whisper read the
//! owner's words at each pause, because the words say whether more is coming.
//!
//! The microphone's sound may come as it is heard or a few seconds at once (what was said while
//! the name was being checked): the floor gets the same pieces of 100 ms either way.

use std::ops::Range;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Duration;

use super::after::{After, Then};
use super::floor::{Floor, Now, Opened, Start};
use super::overhear::VoiceModel;
use super::owner::{Is, Owner, Print};
use super::{turn, wake};
use crate::audio::{self, SharedBuffer, WHISPER_RATE};
use crate::focus;
use crate::voice::player::Resampler;
use crate::voices::normalized;

const RATE: usize = WHISPER_RATE as usize;
/// What the floor takes at a time.
const PIECE: usize = RATE / 10;
/// So long without a word after the name, or after what they said over whisp, and that is read
/// by itself: it may be all there is.
const ALONE_S: f32 = 1.0;
/// Two sets of words this close (seconds of sound) are the same to read, or to act on.
const SAME_TO_READ_S: f32 = 0.05;
const SAME_TO_ACT_S: f32 = 0.1;
/// A gap in their words that is more than one between two of them; and one that is more than the moment it takes to
/// let go of the key, so that what they said last isn't read twice.
const BREATH: usize = RATE * 3 / 10;
const STOPS_TO_THINK: usize = RATE * 6 / 10;
/// After so many steps (100 ms each) without any sound the microphone is gone; a Bluetooth headset
/// takes a while to give its first.
const GONE: usize = 30;
const SLOW_TO_OPEN: usize = 80;
/// How long it waits for the first word (the floor's own patience).
const PATIENCE_S: f32 = 8.0;
/// How long the end of a recording waits for a reading under way.
const READ_WAIT: Duration = Duration::from_secs(5);

/// What the words in some sound are (16 kHz).
pub type Read = Arc<dyn Fn(&[f32]) -> String + Send + Sync>;
/// What is asked in some words, without whisp's name. None when the name had to be there and isn't.
pub type Request = Box<dyn Fn(&str) -> Option<String> + Send>;

/// How a recording begins.
pub struct Begin {
    pub opened: Opened,
    /// The microphone's rate, and where in its sound listening starts.
    pub rate: u32,
    pub from: usize,
    /// The room before it, and what was said already: the name, or words over whisp's voice (16 kHz).
    pub before: Vec<f32>,
    pub lead: Vec<f32>,
    /// The user's voice as learnt over days, and whose request the one before was.
    pub prints: Vec<Print>,
    pub owner: Option<Owner>,
    pub voice: VoiceModel,
    /// The user's own pause, and whether the words may change it.
    pub wait_s: f32,
    pub by_words: bool,
    /// It gives up after so long without a word. None: as long as the floor thinks right.
    pub patience_s: Option<f32>,
    /// What whisp is called: whoever says that is asking, whoever's turn it was.
    pub names: Vec<String>,
    /// Whisp may begin on what they want before they have finished: their words are read along, also while
    /// the key is held.
    pub early: bool,
}

/// What came of the last moments.
#[derive(Debug, PartialEq)]
pub enum Step {
    Nothing,
    /// What they have asked so far.
    Read(Option<String>),
    /// They have finished.
    Done,
    /// Nobody said anything to whisp.
    Nobody,
}

/// How a recording ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// They had finished.
    Itself,
    /// They tapped the key or pressed Send.
    Sent,
    /// They let go of the key they had held: all that was said while it was down is for whisp.
    Held,
}

/// A reading under way: up to where it had heard, and which stretches it covers.
struct Pass {
    upto: usize,
    of: Vec<Range<usize>>,
    /// The key was held: what it says is no sign of whether they have finished.
    held: bool,
    /// They were in the middle of a sentence, so the last word may be half of one.
    talking: bool,
    text: Receiver<String>,
}

pub struct Listen {
    begin: Begin,
    read: Read,
    request: Request,
    /// Made with the first sound, on the thread that listens: it looks at the room's voices first.
    floor: Option<Floor>,
    /// It was over, and whisp is at it: the floor is in here from then on.
    after: Option<After>,
    /// Where in `sound` the floor began: at 0, or after a noise that was taken for speech.
    anew: usize,
    at: usize,
    to_16k: Resampler,
    /// Heard, but less than a piece.
    rest: Vec<f32>,
    sound: Vec<f32>,
    /// For how many steps the microphone has given nothing.
    dry: usize,
    /// Where in `sound` the key went down that is held now.
    held: Option<usize>,
    pass: Option<Pass>,
    /// A reading had the name in it, so it needn't be read by itself (again).
    named: bool,
    /// So many seconds of their words were read without it. With more of them read the same way it was
    /// a `false_call`.
    unnamed_s: Option<f32>,
    false_call: bool,
    /// Where in `sound` the last reading began.
    looked: usize,
    last: Option<(Vec<Range<usize>>, String)>,
    /// That reading began while they talked.
    talked: bool,
    /// Somebody else said something to somebody else while it waited for them.
    others: bool,
}

impl Listen {
    pub fn new(begin: Begin, read: Read, request: Request) -> Self {
        let (at, to_16k) = (begin.from, Resampler::new(begin.rate, WHISPER_RATE));
        Self { begin, read, request, floor: None, after: None, at, to_16k, rest: vec![], sound: vec![], anew: 0, dry: 0, held: None, pass: None, named: false, unnamed_s: None, false_call: false, looked: 0, last: None, talked: false, others: false }
    }

    /// Takes what the microphone heard since the last time. `free`: nobody holds the key, so it
    /// may read along and say when they have finished.
    pub fn step(&mut self, mic: &SharedBuffer, free: bool) -> Step {
        self.take_in(mic);
        self.held = if free { None } else { self.held.or(Some(self.sound.len())) };
        // A headset that was taken off gives nothing more, not even silence.
        if free && self.dry >= if self.sound.is_empty() { SLOW_TO_OPEN } else { GONE } {
            return if self.spoke() { Step::Done } else { Step::Nobody };
        }
        let mut news = Step::Nothing;
        while self.rest.len() >= PIECE {
            let piece: Vec<f32> = self.rest.drain(..PIECE).collect();
            self.hear(&piece);
            match if free { self.judge() } else { self.read_along() } {
                Step::Nothing => {}
                read @ Step::Read(_) => news = read,
                over => return over,
            }
        }
        news
    }

    fn take_in(&mut self, mic: &SharedBuffer) {
        let fresh = mic.copy_from(self.at);
        self.at += fresh.len();
        self.rest.extend(self.to_16k.process(&fresh));
        self.dry = if fresh.is_empty() { self.dry + 1 } else { 0 };
    }

    /// They had finished, and whisp begins on what they `asked`. They may only have paused: from here on
    /// `more` listens, and `end` gives all of it, both halves.
    pub fn go_on(&mut self, asked: &str) {
        self.pass = None;
        self.after = match self.after.take() {
            Some(after) => Some(after.again()),
            None => self.floor.take().map(|floor| After::new(floor, self.sound.len() - self.anew)),
        };
        if let Some(after) = &mut self.after {
            after.half(asked);
        }
    }

    /// What `step` is until they have finished, this is after `go_on`.
    pub fn more(&mut self, mic: &SharedBuffer) -> Then {
        self.take_in(mic);
        let mut voice = self.begin.voice;
        while self.rest.len() >= PIECE && self.dry < GONE {
            let piece: Vec<f32> = self.rest.drain(..PIECE).collect();
            self.sound.extend_from_slice(&piece);
            let Some(after) = &mut self.after else { break };
            after.hear(&piece, &mut voice);
            if let Some(read) = self.pass.as_ref().map(|p| p.text.try_recv()).filter(|r| *r != Err(mpsc::TryRecvError::Empty)) {
                let pass = self.pass.take();
                if let (Ok(text), Some(pass)) = (read, pass) {
                    // (It was called by its name once: that it is written another way now changes nothing.)
                    after.words(pass.upto.saturating_sub(self.anew), (self.request)(&text).as_deref().unwrap_or(&text));
                    self.last = Some((pass.of, text));
                }
            }
            match after.then() {
                Then::Read => self.start_reading(self.yours()),
                over @ (Then::Whole | Then::Closed) => return over,
                _ => {}
            }
        }
        self.after.as_ref().filter(|_| self.dry < GONE).map_or(Then::Closed, After::then)
    }

    fn hear(&mut self, piece: &[f32]) {
        self.sound.extend_from_slice(piece);
        let Begin { opened, before, lead, prints, owner, voice, wait_s, .. } = &self.begin;
        let mut voice = *voice;
        let start = || Start { opened: *opened, before, wake: lead, prints, owner: owner.clone() };
        self.floor.get_or_insert_with(|| Floor::new(start(), &mut voice).waiting(*wait_s)).hear(piece, &mut voice);
    }

    /// What a reading under way came to, if it is done.
    fn news(&mut self) -> Step {
        match self.pass.as_ref().map(|p| p.text.try_recv()) {
            Some(Ok(text)) => self.has_read(text),
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.pass = None;
                Step::Nothing
            }
            _ => Step::Nothing,
        }
    }

    /// The key is held: only letting go ends it, but what they say is read for an early start.
    fn read_along(&mut self) -> Step {
        let news = self.news();
        if self.begin.early && self.floor.as_ref().is_some_and(|f| !matches!(f.now(), Now::Waiting | Now::Nobody)) {
            // All there is so far, as when they let go, but for the silence at the end.
            let said = self.yours().last().map_or(0, |r| r.end);
            let since = self.held.unwrap_or(0);
            let read = self.last.iter().map(|(of, _)| of).chain(self.pass.iter().map(|p| &p.of)).filter_map(|of| of.last()).map(|r| r.end).max().unwrap_or(0);
            if said > since.max(read) + BREATH && (said + STOPS_TO_THINK <= self.sound.len() || self.talks_on()) {
                self.start_reading(self.held_to(since, said));
            }
        }
        news
    }

    /// The stretches that count when the key went down at `since` in a recording: theirs before that, and all after it.
    fn held_to(&self, since: usize, end: usize) -> Vec<Range<usize>> {
        self.yours().into_iter().filter(|r| r.start < since).map(|r| r.start..r.end.min(since)).chain(std::iter::once(since..end)).collect()
    }

    /// They talk without a pause to read them in, and an early start could do with their words.
    fn talks_on(&self) -> bool {
        const LOOKS_EVERY: usize = RATE * 5 / 2;
        self.begin.early && self.sound.len() - self.looked >= LOOKS_EVERY && self.yours().last().is_some_and(|r| r.end + BREATH > self.sound.len())
    }

    /// They have said nothing since the words that were read last: those may be all.
    pub fn all_read(&self) -> bool {
        // What fades at the end of a word is theirs or not from one moment to the next.
        const FADES: usize = RATE / 5;
        let read = self.last.as_ref().and_then(|(of, _)| of.last()).map_or(0, |r| r.end);
        self.yours().last().is_none_or(|r| r.end <= read + FADES)
    }

    /// The last word that was read may have been cut in two.
    pub fn cuts_a_word(&self) -> bool {
        self.talked && !self.all_read()
    }

    fn judge(&mut self) -> Step {
        let news = self.news();
        // (Not before it would give up without a word: the next reading may have the name after all.)
        if self.false_call && !self.named && self.too_late() {
            return Step::Nobody;
        }
        let Some(floor) = &self.floor else { return news };
        let heard_s = self.sound.len() as f32 / RATE as f32;
        match floor.now() {
            Now::Read => self.start_reading(self.yours()),
            Now::Done if self.only_a_noise() || self.somebody_else() => {}
            Now::Done => return Step::Done,
            // They have paused, and what counts as theirs is no longer what was read (somebody else's last syllable
            // has gone from it): it is read again now, not once they have finished.
            Now::Talking if self.paused() || self.unnamed_so_far() || self.talks_on() => self.start_reading(self.yours()),
            Now::Talking => {}
            now => {
                let alone = self.last.as_ref().filter(|(of, _)| of.is_empty());
                // "Wait, not that one", and they had stopped by the time whisp fell silent.
                if self.begin.opened == Opened::CutIn && alone.is_some_and(|(_, text)| heard_s >= self.wait_after(text)) {
                    return Step::Done;
                }
                if self.too_late() || (now == Now::Nobody && self.begin.patience_s.is_none()) {
                    return Step::Nobody;
                }
                if !self.begin.lead.is_empty() && heard_s >= ALONE_S && (!self.named || self.begin.opened == Opened::CutIn) {
                    self.start_reading(vec![]);
                }
            }
        }
        news
    }

    /// They talk on without a pause to read them in, and nobody has read whisp's name yet.
    fn unnamed_so_far(&self) -> bool {
        const LOOKS_EVERY: usize = 5 * RATE;
        self.begin.opened == Opened::Wake && !self.named && self.sound.len() - self.looked >= LOOKS_EVERY
    }

    /// Their words were read, and whisp's name isn't in them. That may be a slip of Whisper's, once.
    /// Without it in a second or more on top of that, somebody's "they whisper all day" sounded like it:
    /// they may talk on for long, and while whisp listens to that nobody can call it.
    fn has_no_name(&mut self, of: &[Range<usize>], text: &str) {
        const MORE_S: f32 = 1.0;
        // (Clear words may be a request that Whisper left the name out of.)
        if self.begin.opened != Opened::Wake || of.is_empty() || text.trim().is_empty() || wake::nameless(text).is_some() {
            return;
        }
        let read_s = focus::seconds(of);
        self.false_call |= read_s >= *self.unnamed_s.get_or_insert(read_s) + MORE_S;
    }

    /// The time for a first word is over.
    fn too_late(&self) -> bool {
        self.sound.len() as f32 / RATE as f32 > self.begin.patience_s.unwrap_or(PATIENCE_S)
    }

    /// They have finished, but with what? whisp's own chime, a click of the key or a cough is
    /// short, and has no words in it. Then it goes on waiting for the first word, for as long as it
    /// would have. Its reading may still be under way: the end of the recording waits for it too.
    fn only_a_noise(&mut self) -> bool {
        const SHORT_S: f32 = 1.0;
        const SAME_NOISE_S: f32 = 0.3;
        let of = self.yours();
        if self.too_late() || focus::seconds(&of) > SHORT_S {
            return false;
        }
        let same = |read: &[Range<usize>]| differ_s(read, &of) <= SAME_NOISE_S;
        if let Some(pass) = self.pass.as_ref().filter(|p| same(&p.of)) {
            return self.sound.len() - pass.upto < READ_WAIT.as_secs() as usize * RATE;
        }
        let Some((_, text)) = self.last.take_if(|(read, text)| same(read) && (self.request)(text).is_some_and(|asked| asked.is_empty())) else {
            return false;
        };
        self.last = (!self.begin.lead.is_empty()).then(|| (vec![], text));
        self.start_anew(&of);
        true
    }

    /// Whisp waits for a reply to its answer, and somebody else said something to somebody else. That
    /// is no reply, and doesn't use up the time for one. With whisp's name in it, it is for whisp.
    fn somebody_else(&mut self) -> bool {
        // As much of the asker, and of this voice, as it takes to tell them apart. Who has only said
        // the name isn't known so well.
        const KNOWN_S: f32 = 1.5;
        const HEARD_S: f32 = 1.0;
        const SAME_WORDS_S: f32 = 0.3;
        let of = self.yours();
        let known = |o: &&mut Owner| o.them.first().is_some_and(|p| p.speech_s >= KNOWN_S);
        let Some(owner) = self.begin.owner.as_mut().filter(known).filter(|_| self.begin.opened == Opened::FollowUp) else { return false };
        let sound = focus::join(&self.sound, &of);
        let speech_s = sound.len() as f32 / RATE as f32;
        let Some(voice) = Some(speech_s).filter(|s| *s >= HEARD_S).and_then(|_| (self.begin.voice)(&sound)) else { return false };
        if owner.is(&voice, speech_s) != Is::Another {
            return false;
        }
        match self.last.as_ref().filter(|(read, _)| differ_s(read, &of) <= SAME_WORDS_S) {
            Some((_, text)) if wake::is_called(text, &self.begin.names) => return false,
            Some(_) => {}
            // What they said is still being read, and has to be known first.
            None if self.pass.as_ref().is_none_or(|p| self.sound.len() - p.upto < READ_WAIT.as_secs() as usize * RATE) => {
                self.start_reading(of);
                return true;
            }
            None => {}
        }
        // From now on whisp knows them.
        owner.room.push(Print { voice: normalized(&voice), speech_s });
        (self.pass, self.last, self.others) = (None, None, true);
        self.start_anew(&of);
        true
    }

    /// Goes on listening as if the recording had begun after these stretches.
    fn start_anew(&mut self, after: &[Range<usize>]) {
        self.anew = after.last().map_or(self.sound.len(), |r| r.end.min(self.sound.len()));
        self.floor = None;
        for piece in self.sound.split_off(self.anew).chunks(PIECE) {
            self.hear(piece);
        }
    }

    /// The stretches of `sound` with their words.
    fn yours(&self) -> Vec<Range<usize>> {
        let of = self.after.as_ref().map(After::yours).or(self.floor.as_ref().map(Floor::yours)).unwrap_or_default();
        of.into_iter().map(|r| r.start + self.anew..r.end + self.anew).collect()
    }

    /// Read once, and nothing of theirs for half a second.
    fn paused(&self) -> bool {
        let quiet = |r: &Range<usize>| r.end + RATE / 2 <= self.sound.len();
        self.last.as_ref().is_some_and(|(of, _)| !of.is_empty()) && self.yours().last().is_some_and(quiet)
    }

    fn wait_after(&self, text: &str) -> f32 {
        turn::wait_after(if self.begin.by_words { text } else { "" }, self.begin.wait_s)
    }

    fn start_reading(&mut self, of: Vec<Range<usize>>) {
        if self.pass.is_some() || self.last.as_ref().is_some_and(|(before, _)| differ_s(before, &of) <= SAME_TO_READ_S) {
            return;
        }
        let (tell, text) = mpsc::channel();
        let (read, sound) = (self.read.clone(), self.sound_of(&of));
        let started = std::thread::Builder::new().name("whisp-agent-read".into()).spawn(move || {
            let _ = tell.send(read(&sound));
        });
        if started.is_ok() {
            self.looked = self.sound.len();
            let stopped = self.floor.as_ref().is_some_and(|f| f.now() == Now::Read);
            let talking = !stopped && of.last().is_some_and(|r| r.end + BREATH > self.sound.len());
            self.pass = Some(Pass { upto: self.sound.len(), of, held: self.held.is_some(), talking, text });
        }
    }

    /// Waits for what is being read. A test's sound comes in faster than the thread that reads gets a turn.
    #[cfg(test)]
    pub fn settle(&self) {
        while Arc::strong_count(&self.read) > 1 {
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    fn has_read(&mut self, text: String) -> Step {
        let Some(pass) = self.pass.take() else { return Step::Nothing };
        let asked = (self.request)(&text);
        // The name read by itself says nothing about the request: it may have begun, and even ended, meanwhile.
        if let Some(floor) = self.floor.as_mut().filter(|_| !pass.of.is_empty() && !pass.held) {
            floor.words(pass.upto.saturating_sub(self.anew), if self.begin.by_words { asked.as_deref().unwrap_or("") } else { "" });
        }
        self.named |= asked.is_some();
        if !self.named {
            self.has_no_name(&pass.of, &text);
        }
        (self.last, self.talked) = (Some((pass.of, text)), pass.talking);
        Step::Read(asked)
    }

    /// What was said already and these stretches, in one piece where they belong together.
    fn sound_of(&self, stretches: &[Range<usize>]) -> Vec<f32> {
        const NEAR: usize = RATE * 3 / 10;
        let lead = self.begin.lead.len();
        let mut parts = if lead > 0 { vec![0..lead] } else { vec![] };
        for r in stretches {
            match parts.last_mut() {
                Some(p) if r.start + lead <= p.end + NEAR => p.end = r.end + lead,
                _ => parts.push(r.start + lead..r.end + lead),
            }
        }
        focus::join(&[&self.begin.lead[..], &self.sound].concat(), &parts)
    }

    /// The recording is over; `all` is what it heard since `from` (16 kHz). Gives the words'
    /// sound, and what it says when that was read already.
    pub fn end(&mut self, all: &[f32], ended: Ended) -> (Vec<f32>, Option<String>) {
        if ended != Ended::Itself {
            for piece in all[self.sound.len().min(all.len())..].chunks(PIECE) {
                self.hear(piece);
            }
        }
        let of = self.yours();
        let since = self.held.unwrap_or(0);
        // They sent it, so they did speak, whatever it sounds like (a cold, a whisper).
        if (ended == Ended::Held && since == 0) || (ended == Ended::Sent && of.is_empty()) {
            return ([&self.begin.lead, all].concat(), None);
        }
        // Held to go on with a request that was open already: before that, others may have talked.
        if ended == Ended::Held {
            return (self.sound_of(&self.held_to(since, self.sound.len())), None);
        }
        let same = |read: &[Range<usize>]| differ_s(read, &of) <= SAME_TO_ACT_S;
        if self.pass.as_ref().is_some_and(|p| same(&p.of)) && !self.last.as_ref().is_some_and(|(read, _)| same(read)) {
            // It is about to say what the recording holds: starting over would only take longer.
            if let Some(Ok(text)) = self.pass.as_ref().map(|p| p.text.recv_timeout(READ_WAIT)) {
                self.has_read(text);
            }
        }
        // Nothing in it, but they sent it: who it is was in doubt when it was read, and isn't now.
        let counts = |text: &str| ended == Ended::Itself || !text.is_empty();
        (self.sound_of(&of), self.last.take().filter(|(read, text)| same(read) && counts(text)).map(|(_, text)| text))
    }

    pub fn from(&self) -> usize {
        self.begin.from
    }

    pub fn lead(&self) -> &[f32] {
        &self.begin.lead
    }

    /// Whose words these were, as well as it is known by now.
    pub fn owner(&self) -> Owner {
        self.floor.as_ref().map(|f| f.owner().clone()).unwrap_or_default()
    }

    /// Whether that starts with their voice as it was in this very recording. If not, it is one
    /// from before, and nothing new can be learnt from it.
    pub fn has_sample(&self) -> bool {
        self.begin.owner.is_none() && self.owner().them.first().is_some_and(|own| !self.begin.prints.contains(own))
    }

    /// They have said something.
    pub fn spoke(&self) -> bool {
        self.floor.as_ref().is_some_and(|f| !matches!(f.now(), Now::Waiting | Now::Nobody))
    }

    pub fn crowded(&self) -> bool {
        self.floor.as_ref().is_some_and(Floor::crowded)
    }

    /// Somebody else said something in it, from about as close as the one it is for.
    pub fn others(&self) -> bool {
        const A_FEW_WORDS_S: f32 = 0.7;
        self.others || self.floor.as_ref().is_some_and(|f| f.others_s() >= A_FEW_WORDS_S)
    }

    /// How loud it is right now. Other people's talk is a flat line: whisp isn't taking it in.
    pub fn level(&self) -> f32 {
        const LATELY: usize = 4 * PIECE;
        let now = self.sound.len();
        let theirs = || self.yours().last().is_some_and(|r| r.end + LATELY > now);
        if self.spoke() && !theirs() {
            return 0.0;
        }
        audio::rms(&self.sound[now.saturating_sub(PIECE)..])
    }
}

/// How much two sets of stretches differ, in seconds.
fn differ_s(a: &[Range<usize>], b: &[Range<usize>]) -> f32 {
    let both: usize = a.iter().flat_map(|p| b.iter().map(move |q| p.end.min(q.end).saturating_sub(p.start.max(q.start)))).sum();
    // In whole samples: the stretches are in tenths of a second, and 0.3 s must not come out as a little more.
    let samples = |r: &[Range<usize>]| r.iter().map(|r| r.len()).sum::<usize>();
    (samples(a) + samples(b) - 2 * both) as f32 / RATE as f32
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Mutex;

    use super::*;

    // People here are tones, and the pretend voice model knows them by their pitch.
    pub const OWNER: f32 = 300.0;
    pub const ANA: f32 = 500.0;

    pub fn model(sound: &[f32]) -> Option<Vec<f32>> {
        let much = |who: f32| {
            let turn = |i: usize| std::f32::consts::TAU * who * i as f32 / RATE as f32;
            let sum = |wave: fn(f32) -> f32| sound.iter().enumerate().map(|(i, s)| s * wave(turn(i))).sum::<f32>();
            sum(f32::sin).hypot(sum(f32::cos))
        };
        Some(vec![much(OWNER), much(ANA)])
    }

    /// A room with a little noise.
    pub fn room(seconds: f32) -> Vec<f32> {
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 * 0.002 - 0.001
        };
        (0..(seconds * RATE as f32) as usize).map(|_| noise()).collect()
    }

    /// Somebody talks in it, four syllables a second.
    pub fn talk(sound: &mut [f32], who: f32, db: f32, from_s: f32, to_s: f32) {
        let loud = 10f32.powf(db / 20.0) * 1.4;
        let end = ((to_s * RATE as f32) as usize).min(sound.len());
        for (i, s) in sound.iter_mut().enumerate().take(end).skip((from_s * RATE as f32) as usize) {
            let t = i as f32 / RATE as f32;
            let syllable = 0.25 + 0.75 * (std::f32::consts::PI * 4.0 * (t - from_s)).sin().abs();
            *s += loud * syllable * (std::f32::consts::TAU * who * t).sin();
        }
    }

    pub fn begin(opened: Opened) -> Begin {
        Begin { opened, rate: WHISPER_RATE, from: 0, before: room(3.0), lead: vec![], prints: vec![], owner: None, voice: model, wait_s: 1.4, by_words: true, patience_s: None, names: vec!["hey wisp".into()], early: false }
    }

    fn name() -> Vec<f32> {
        let mut name = room(0.7);
        talk(&mut name, OWNER, -20.0, 0.0, 0.7);
        name
    }

    /// Listens to some sound with a Whisper that always reads `says`. Gives what it came to,
    /// after how many seconds, and what was read on the way (seconds of sound).
    pub fn hears(listen: Begin, says: &'static str, sound: &[f32], at_once_s: f32, free: bool) -> (Listen, Step, f32, Vec<f32>) {
        let read = Arc::new(Mutex::new(Vec::new()));
        let seen = read.clone();
        let reads = move |sound: &[f32]| {
            seen.lock().unwrap().push(sound.len() as f32 / RATE as f32);
            says.to_owned()
        };
        let mut listen = Listen::new(listen, Arc::new(reads), Box::new(|text| Some(text.to_owned())));
        let mic = SharedBuffer::new(WHISPER_RATE);
        let (first, later) = sound.split_at((at_once_s * RATE as f32) as usize);
        let mut over = Step::Nothing;
        for fresh in [first].into_iter().chain(later.chunks(PIECE)) {
            mic.push(fresh);
            over = listen.step(&mic, free);
            if matches!(over, Step::Done | Step::Nobody) {
                break;
            }
            listen.settle();
        }
        let (heard_s, read) = (listen.sound.len() as f32 / RATE as f32, read.lock().unwrap().clone());
        (listen, over, heard_s, read)
    }

    #[test]
    fn a_request_said_in_one_breath_with_the_name_is_whole() {
        // All of it was said by the time the name had been checked.
        let mut sound = room(6.0);
        talk(&mut sound, OWNER, -20.0, 0.0, 1.5);
        let (mut listen, over, heard_s, _) = hears(Begin { lead: name(), ..begin(Opened::Wake) }, "Hey Wisp, open Chrome.", &sound, 2.0, true);
        assert_eq!(over, Step::Done);
        assert!(heard_s < 3.2, "acted on {:.1} s after the last word", heard_s - 1.5);
        let (words, read) = listen.end(&sound, Ended::Itself);
        let words_s = words.len() as f32 / RATE as f32;
        assert!((2.2..2.6).contains(&words_s), "the name and the request, in one piece: {words_s:.2} s");
        assert_eq!(read.as_deref(), Some("Hey Wisp, open Chrome."), "not read twice");
        assert!(listen.has_sample());
    }

    #[test]
    fn a_colleague_who_talks_on_does_not_hold_it_open() {
        let mut sound = room(12.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 2.5);
        talk(&mut sound, ANA, -25.0, 2.7, 12.0);
        let (mut listen, over, heard_s, _) = hears(begin(Opened::Key), "Open the notes from the last meeting.", &sound, 0.0, true);
        assert_eq!(over, Step::Done);
        assert!(heard_s < 5.0, "acted on {:.1} s after the last word", heard_s - 2.5);
        let (words, _) = listen.end(&sound, Ended::Itself);
        let words_s = words.len() as f32 / RATE as f32;
        // A voice the room had not heard before, as loud as it takes to be the asker's: a second of it gets in.
        assert!((1.8..3.5).contains(&words_s), "little more than the request is read: {words_s:.2} s");
    }

    #[test]
    fn while_the_key_is_held_only_the_release_ends_it_and_all_of_it_counts() {
        let mut sound = room(9.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
        talk(&mut sound, ANA, -22.0, 6.0, 8.5);
        let (mut listen, over, heard_s, read) = hears(begin(Opened::Key), "Open Chrome.", &sound, 0.0, false);
        assert_eq!((over, heard_s, read.len()), (Step::Nothing, 9.0, 0));
        assert_eq!(listen.end(&sound, Ended::Held), (sound, None));
        assert!(listen.has_sample(), "whose voice it is was heard all the same");
    }

    #[test]
    fn for_an_early_start_words_are_read_while_the_key_is_held() {
        let early = || Begin { early: true, ..begin(Opened::Key) };
        let mut sound = room(7.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
        let (listen, over, _, read) = hears(early(), "Find the budget and", &sound[..RATE * 24 / 10], 0.0, false);
        assert_eq!((over, read), (Step::Nothing, vec![]), "they are about to let go, and then all of it is read");
        assert!(!listen.all_read());
        let (listen, _, _, read) = hears(early(), "Find the budget and", &sound, 0.0, false);
        assert!(read.len() == 1 && listen.all_read() && !listen.cuts_a_word(), "{read:?}");
        // They think for a moment, and go on.
        talk(&mut sound, OWNER, -20.0, 3.5, 5.5);
        let (mut listen, _, _, read) = hears(early(), "Find the budget and", &sound, 0.0, false);
        assert!(read.len() <= 3 && (1.8..2.3).contains(&read[0]) && (5.3..5.8).contains(read.last().unwrap()), "{read:?}");
        assert_eq!(listen.end(&sound, Ended::Held), (sound, None), "what counts is all that was said");
    }

    #[test]
    fn for_an_early_start_words_are_read_every_few_seconds_of_talk() {
        let mut sound = room(12.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 9.0);
        for free in [true, false] {
            let reads = |early| hears(Begin { early, ..begin(Opened::Key) }, "Find the budget and", &sound[..RATE * 9], 0.0, free);
            let ((listen, _, _, read), (.., without)) = (reads(true), reads(false));
            assert!((3..=4).contains(&read.len()) && without.is_empty(), "free: {free}: {read:?}, without an early start {without:?}");
            assert!(!listen.all_read() && listen.cuts_a_word());
        }
        // And it ends no sooner or later for that.
        let ends = |early| {
            let (mut listen, over, heard_s, _) = hears(Begin { early, ..begin(Opened::Key) }, "Find the budget for March.", &sound, 0.0, true);
            (over, heard_s, listen.end(&sound, Ended::Itself))
        };
        assert_eq!(ends(true), ends(false));
    }

    #[test]
    fn the_last_word_before_a_pause_was_heard_whole_even_if_they_go_on_at_once() {
        let mut sound = room(6.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
        talk(&mut sound, OWNER, -20.0, 2.8, 6.0);
        for free in [true, false] {
            let (listen, _, _, read) = hears(Begin { early: true, ..begin(Opened::Key) }, "Find the budget in my mail", &sound[..RATE * 7 / 2], 0.0, free);
            assert!(!read.is_empty() && !listen.all_read() && !listen.cuts_a_word(), "free: {free}: {read:?}");
        }
    }

    #[test]
    fn a_hold_in_an_open_request_adds_all_that_is_said_and_not_what_the_room_said_before() {
        let mut sound = room(11.0);
        talk(&mut sound, OWNER, -20.0, 0.0, 1.5);
        talk(&mut sound, ANA, -28.0, 1.8, 5.5);
        talk(&mut sound, ANA, -34.0, 8.0, 10.0); // a whisper, as far as the floor knows
        let mut listen = Listen::new(Begin { lead: name(), ..begin(Opened::Wake) }, Arc::new(|_| "open the report and".into()), Box::new(|t| Some(t.into())));
        let mic = SharedBuffer::new(WHISPER_RATE);
        for (i, fresh) in sound.chunks(PIECE).enumerate() {
            mic.push(fresh);
            listen.step(&mic, i < 60);
        }
        let words = listen.end(&sound, Ended::Held).0;
        let words_s = words.len() as f32 / RATE as f32;
        assert!((7.0..8.8).contains(&words_s), "the name and the request (2.2 s), and the 5 s it was held: {words_s:.2} s");
        // (Whisper's sound fades in and out for a few milliseconds.)
        assert_eq!(words[words.len() - 4 * RATE..][..3 * RATE], sound[7 * RATE..10 * RATE], "what was said while it was held is all there");
    }

    #[test]
    fn what_is_sent_by_hand_is_never_nothing() {
        let sound = room(2.0);
        let (mut listen, ..) = hears(begin(Opened::Key), "", &sound, 0.0, true);
        assert_eq!(listen.end(&sound, Ended::Sent).0, sound, "a whisper it could not tell from the room");
    }

    #[test]
    fn only_the_name_is_read_by_itself_and_the_request_waited_for() {
        let sound = room(10.0);
        let (_, over, heard_s, read) = hears(Begin { lead: name(), ..begin(Opened::Wake) }, "", &sound, 0.0, true);
        assert_eq!((over, read.len()), (Step::Nobody, 1));
        assert!(heard_s > 7.0 && (0.6..0.8).contains(&read[0]), "{heard_s} {read:?}");
        let (_, over, heard_s, _) = hears(Begin { patience_s: Some(3.0), ..begin(Opened::FollowUp) }, "", &sound, 0.0, true);
        assert_eq!(over, Step::Nobody);
        assert!((3.0..3.3).contains(&heard_s), "{heard_s}");
    }

    #[test]
    fn a_colleagues_sentence_after_an_answer_is_no_reply_and_leaves_the_time_for_one() {
        let owner = || Some(Owner { them: vec![Print { voice: vec![1.0, 0.0], speech_s: 3.0 }], room: vec![], level: Some(-20.0) });
        let waits = |sound: &[f32]| hears(Begin { patience_s: Some(8.0), owner: owner(), ..begin(Opened::FollowUp) }, "And what about Friday?", sound, 0.0, true);
        // As loud and as close as the one who asked.
        let mut sound = room(12.0);
        talk(&mut sound, ANA, -20.0, 0.8, 2.6);
        let (_, over, heard_s, _) = waits(&sound);
        assert_eq!(over, Step::Nobody);
        assert!((8.0..8.3).contains(&heard_s), "{heard_s}");
        talk(&mut sound, OWNER, -20.0, 5.0, 6.5);
        let (mut listen, over, heard_s, _) = waits(&sound);
        assert_eq!(over, Step::Done);
        assert!((6.9..8.4).contains(&heard_s), "{heard_s}");
        let (words, text) = listen.end(&sound, Ended::Itself);
        assert!((1.4..2.2).contains(&(words.len() as f32 / RATE as f32)) && text.is_some(), "{} {text:?}", words.len());
    }

    #[test]
    fn after_an_answer_whisps_name_counts_in_any_voice() {
        let owner = || Some(Owner { them: vec![Print { voice: vec![1.0, 0.0], speech_s: 3.0 }], room: vec![], level: Some(-20.0) });
        let mut sound = room(12.0);
        // A voice between the two: while it talks it may be the asker's, and at the end it isn't.
        talk(&mut sound, 410.0, -20.0, 0.8, 3.8);
        for (says, came_to) in [("And what about Friday?", Step::Nobody), ("Hey Wisp, what about Friday?", Step::Done)] {
            let (listen, over, ..) = hears(Begin { patience_s: Some(6.0), owner: owner(), ..begin(Opened::FollowUp) }, says, &sound, 0.0, true);
            assert_eq!(over, came_to, "{says}");
            assert!(listen.others() == (over == Step::Nobody), "{says}");
        }
    }

    #[test]
    fn a_cough_leaves_the_time_for_the_first_word_as_it_was() {
        for (at, lead) in [(2.0, vec![]), (5.0, vec![]), (5.0, name())] {
            let mut sound = room(20.0);
            talk(&mut sound, OWNER, -20.0, at, at + 0.2);
            let opened = if lead.is_empty() { Opened::Key } else { Opened::Wake };
            let (_, over, heard_s, _) = hears(Begin { lead, ..begin(opened) }, "", &sound, 0.0, true);
            assert_eq!(over, Step::Nobody);
            assert!((8.0..8.3).contains(&heard_s), "{heard_s}");
        }
    }

    #[test]
    fn a_request_said_while_the_name_is_read_by_itself_is_read_when_it_ends() {
        let mut sound = room(6.0);
        talk(&mut sound, OWNER, -20.0, 1.0, 1.2);
        let (mut listen, over, _, read) = hears(Begin { lead: name(), ..begin(Opened::Wake) }, "Hey Wisp, stop.", &sound, 0.0, true);
        assert_eq!(over, Step::Done);
        assert!(listen.end(&sound, Ended::Itself).1.is_some(), "only read by the time it was over: {read:?}");
    }

    #[test]
    fn what_changed_since_it_was_read_is_read_again_in_the_pause_and_not_at_the_end() {
        let mut sound = room(8.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
        talk(&mut sound, ANA, -23.0, 2.2, 2.4);
        let (mut listen, over, _, read) = hears(begin(Opened::Key), "Open the notes from the last meeting and", &sound, 0.0, true);
        assert!(over == Step::Done && read.len() > 1, "{over:?} {read:?}");
        assert!(listen.end(&sound, Ended::Itself).1.is_some(), "its words were not known yet: {read:?}");
    }

    #[test]
    fn words_over_its_voice_can_be_all_there_is() {
        let (mut listen, over, heard_s, _) = hears(Begin { lead: name(), ..begin(Opened::CutIn) }, "No, the other file.", &room(6.0), 0.0, true);
        assert_eq!(over, Step::Done);
        assert!(heard_s < 2.0, "{heard_s}");
        assert_eq!(listen.end(&room(6.0), Ended::Itself).1.as_deref(), Some("No, the other file."));
    }

    #[test]
    fn a_request_that_stops_on_and_is_waited_for() {
        let mut sound = room(8.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
        let ends = |says| hears(begin(Opened::Key), says, &sound, 0.0, true).2 - 2.0;
        let (whole, more) = (ends("Open Chrome."), ends("Open Chrome and"));
        assert!(whole < 1.2 && more > 1.5 && more > whole + 0.6, "{whole:.1} s after a whole command, {more:.1} s after \"and\"");
    }

    struct Later {
        listen: Listen,
        /// When they had finished, as it seemed, and what came after it, moment by moment.
        done_s: f32,
        then: Vec<Then>,
        half: Vec<f32>,
        /// How often sound was read before that, and after.
        read: (usize, usize),
    }

    impl Later {
        fn held_s(&self) -> f32 {
            self.then.iter().filter(|t| !matches!(t, Then::Open | Then::Closed)).count() as f32 / 10.0
        }
    }

    /// They ask for something, and the microphone stays open. Whisper reads more in more of their sound.
    fn later(listen: Begin, sound: &[f32]) -> Later {
        const HALF: &str = "Send Anita a message.";
        const WHOLE: &str = "Send Anita a message. Saying I'll be ten minutes late.";
        let read = Arc::new(Mutex::new((0, f32::MAX)));
        let seen = read.clone();
        let reads = move |sound: &[f32]| {
            let mut seen = seen.lock().unwrap();
            seen.0 += 1;
            (if sound.len() as f32 / RATE as f32 > seen.1 + 0.5 { WHOLE } else { HALF }).to_owned()
        };
        let mut listen = Listen::new(listen, Arc::new(reads), Box::new(|text| Some(text.to_owned())));
        let mic = SharedBuffer::new(WHISPER_RATE);
        let mut pieces = sound.chunks(PIECE).chain(std::iter::repeat_n(&[][..], 2 * GONE));
        loop {
            mic.push(pieces.next().unwrap());
            if listen.step(&mic, true) == Step::Done {
                break;
            }
            listen.settle();
        }
        let (half, text) = listen.end(&[], Ended::Itself);
        let done_s = listen.sound.len() as f32 / RATE as f32;
        let before = {
            let mut read = read.lock().unwrap();
            read.1 = half.len() as f32 / RATE as f32;
            read.0
        };
        listen.go_on(&text.unwrap());
        let mut then = vec![];
        while !matches!(then.last(), Some(Then::Whole | Then::Closed)) {
            mic.push(pieces.next().unwrap());
            then.push(listen.more(&mic));
            listen.settle();
        }
        let after = read.lock().unwrap().0 - before;
        Later { listen, done_s, then, half, read: (before, after) }
    }

    #[test]
    fn what_they_add_after_a_pause_is_read_with_the_first_half_and_only_once() {
        let mut sound = room(12.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
        talk(&mut sound, OWNER, -20.0, 3.6, 5.0);
        let mut l = later(begin(Opened::Key), &sound);
        assert!((2.0..3.4).contains(&l.done_s), "whisp did not wait for it: {}", l.done_s);
        assert_eq!(l.then.last(), Some(&Then::Whole), "{:?}", l.then);
        let (whole, text) = l.listen.end(&[], Ended::Itself);
        assert_eq!(text.as_deref(), Some("Send Anita a message. Saying I'll be ten minutes late."), "read while they paused");
        let more_s = (whole.len() - l.half.len()) as f32 / RATE as f32;
        assert!((1.3..2.2).contains(&more_s) && whole.starts_with(&l.half[..RATE]), "both halves: {more_s:.2} s more");
        assert!(l.read.1 <= 2, "{:?}", l.read);
        // It goes on listening, for as long again.
        l.listen.go_on(&text.unwrap());
        let mic = SharedBuffer::new(WHISPER_RATE);
        mic.push(&vec![0.0; l.listen.at]);
        mic.push(&room(2.3));
        assert_eq!(l.listen.more(&mic), Then::Open);
        mic.push(&room(0.3));
        assert_eq!(l.listen.more(&mic), Then::Closed);
    }

    #[test]
    fn when_nothing_more_comes_it_listens_for_a_moment_and_reads_nothing() {
        let mut sound = room(12.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
        // whisp's own little sound as the microphone would have closed.
        let pop = |t: f32| 0.05 * (-t * 30.0).exp() * (std::f32::consts::TAU * 900.0 * t).sin();
        let l = later(begin(Opened::Key), &sound);
        assert_eq!((l.then.len(), l.held_s(), l.read.1), (25, 0.0, 0), "{:?}", l.then);
        let at = (l.done_s * RATE as f32) as usize;
        sound[at..].iter_mut().take(RATE / 5).enumerate().for_each(|(i, s)| *s += pop(i as f32 / RATE as f32));
        let l = later(begin(Opened::Key), &sound);
        assert_eq!((l.then.last(), l.held_s()), (Some(&Then::Closed), 0.0), "{:?}", l.then);
    }

    #[test]
    fn a_colleague_who_talks_right_after_adds_nothing() {
        for (db, from_s) in [(-20.0, 3.2), (-26.0, 2.8), (-32.0, 4.0)] {
            let mut sound = room(14.0);
            talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
            talk(&mut sound, ANA, db, from_s, 14.0);
            let l = later(begin(Opened::Key), &sound);
            assert_eq!(l.then.last(), Some(&Then::Closed), "{db} dB from {from_s} s: {:?}", l.then);
            assert!(l.held_s() <= 1.5, "{db} dB from {from_s} s: {:?}", l.then);
        }
    }

    #[test]
    fn without_a_voice_model_or_a_microphone_nobody_goes_on() {
        let mut sound = room(9.0);
        talk(&mut sound, OWNER, -20.0, 0.5, 2.0);
        talk(&mut sound, OWNER, -20.0, 3.6, 5.0);
        let l = later(Begin { voice: |_| None, ..begin(Opened::Key) }, &sound);
        assert_eq!(l.then.last(), Some(&Then::Closed), "{:?}", l.then);
        // The headset is taken off in the middle of it.
        let l = later(begin(Opened::Key), &sound[..RATE * 44 / 10]);
        assert_eq!(l.then.last(), Some(&Then::Closed), "{:?}", l.then);
    }

    #[test]
    fn sound_comes_to_the_same_however_it_arrives() {
        let mut heard = room(9.0);
        talk(&mut heard, OWNER, -20.0, 0.0, 9.0);
        // Three seconds at 48 kHz: first a block, then as a microphone gives it.
        let mic = SharedBuffer::new(48_000);
        let mut listen = Listen::new(Begin { rate: 48_000, ..begin(Opened::Key) }, Arc::new(|_| String::new()), Box::new(|_| None));
        let (first, later) = heard.split_at(70_001);
        for fresh in [first].into_iter().chain(later.chunks(4_801)) {
            mic.push(fresh);
            listen.step(&mic, false);
        }
        let whole = audio::resample(&heard, 48_000, WHISPER_RATE);
        assert!(listen.sound.len() + PIECE > whole.len() && listen.sound.len() % PIECE == 0);
        assert!(listen.sound.iter().zip(&whole).all(|(a, b)| (a - b).abs() < 1e-3), "a click at a seam");
    }
}
