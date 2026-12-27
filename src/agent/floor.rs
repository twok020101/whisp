//! When the person who asked has finished, and which words in the recording are theirs.
//!
//! In a room full of talk neither silence nor a voice check can say that. Silence never comes. A
//! second of sound goes to the wrong person about one time in four, and a colleague at the next
//! desk is now and then as loud as the user. So no sign decides anything here by itself. The one
//! who asked (the owner) is at any moment in one of four states: not begun, speaking, pausing or
//! done. `Floor` keeps how likely each is, and a sign only moves that belief, by as much as it is
//! likelier when the owner speaks than when they don't:
//!
//! * **Level.** The owner sits closest. Speech near their own level is likely theirs, speech 5 dB
//!   under it says nothing, less is someone further off.
//! * **Voice.** Whether half a second sounds like the owner, like the owner with someone over them,
//!   like a voice heard here before, or like somebody new. Short looks, often: a long one smears
//!   the moment where the speaker changes.
//! * **Rises and falls.** People start and stop at once: where the sound neither rises nor falls,
//!   nobody took over. This is what separates a colleague who begins as the owner ends.
//! * **Words.** Once Whisper has read them: "and" promises more, a whole command doesn't.
//!
//! Every 100 ms the whole recording is weighed again, forwards for what is true now and backwards
//! for what was true then. The owner's level and voice are taken from what is believed to be
//! theirs, so a request gets clearer as it goes on, and an early mistake is put right later.
//!
//! In doubt it ends: however much talk goes on, `Done` comes at most `LIMIT` after the last moment
//! that was surely the owner's.
//!
//! The numbers were fitted on simulated rooms with real and synthetic voices. Pitch, and how
//! voiced a moment is, were tried and told nothing the level and the voice didn't. The voice model
//! comes in as a function and may be missing; the rest is plain arithmetic on levels.

use std::ops::Range;

use super::owner::{likeness, Owner, Print, NOT_THEM, THEM};
use super::turn;
use crate::audio::WHISPER_RATE;
use crate::focus;
use crate::voices::normalized;

const RATE: usize = WHISPER_RATE as usize;
/// The belief moves by moments of 100 ms. Times below are counted in them.
const MOMENT: usize = RATE / 10;

// Signs, in nats: ln of how much likelier one is when the owner speaks than when they don't.

/// What the level says: per dB, where it says nothing (dB from the owner's level), and the most it
/// may say against the owner and for them. A colleague can lean over, the owner can turn away.
struct Level {
    per_db: f32,
    even_db: f32,
    least: f32,
    most: f32,
}
const LEVEL: Level = Level { per_db: 0.35, even_db: -5.0, least: -2.0, most: 1.0 };
/// The same when no voice was ever looked at (no model on this Mac): with nothing else to go by,
/// soft words would be lost.
const LEVEL_ALONE: Level = Level { per_db: 0.234, even_db: -7.0, least: -1.56, most: 1.56 };
/// So much louder than the owner is known to be says nothing any more, and more than that is
/// somebody closer: nobody goes from a whisper to full voice.
const LEVEL_LOUDER_DB: f32 = 14.0;
/// The most a voice may say against the owner, and for them.
const VOICE_LEAST: f32 = -4.0;
const VOICE_MOST: f32 = 2.0;
/// Where someone else talks over the owner in so many looks at them, and a voice that isn't the
/// owner's is one heard before in so many.
const TALKED_OVER: f32 = 0.35;
const HEARD_BEFORE: f32 = 0.92;
/// An unknown owner may have been taught on another day. Less like that than this says nothing.
const TAUGHT: f32 = 0.6;
/// How much sound of any kind says in a room where nobody talks: `QUIET_ROOM` times the ln of how
/// much less than usual (`USUALLY_BUSY` of the time) anyone did, down to `HARDLY_BUSY`.
const QUIET_ROOM: f32 = 0.35;
const USUALLY_BUSY: f32 = 0.87;
const HARDLY_BUSY: f32 = 0.4;
/// Moments in a row say much the same thing. This is what one of them adds to its neighbours.
const NEWS: f32 = 0.32;
/// How much likelier a fall of so many dB is where the owner stops than while they go on, and a
/// rise where they start than while others talk.
const FALL: &[(f32, f32)] = &[(0.0, -1.7), (4.5, -0.7), (7.5, 0.0), (10.5, 0.8), (14.0, 1.8), (18.0, 2.8)];
const RISE: &[(f32, f32)] = &[(-3.0, -3.5), (1.5, -2.0), (4.5, -0.8), (7.5, 1.0), (11.0, 1.5), (14.0, 2.4), (20.0, 4.0)];
/// A rise or fall from here on is a seam: what is on its other side may be someone else.
const SEAM_DB: f32 = 7.5;
/// The words' odds that this was all: none if they ask for a wait of 1.6 s. With these numbers a
/// silence is believed to be the end just when `turn::wait_after` says so.
const WORDS_PER_S: f32 = 1.7;
const WORDS_EVEN_S: f32 = 1.63;
/// The wait after words that say nothing either way, unless the user set their own.
const USUAL_WAIT_S: f32 = 1.4;
// How often things happen, per moment, before any sign.

/// The owner pauses, or stops for good, while speaking; goes on after a pause; comes back when done.
const PAUSES: f32 = 0.030;
const STOPS: f32 = 0.025;
const GOES_ON: f32 = 0.17;
const COMES_BACK: f32 = 0.003;

// When it acts.

/// Believed done from here on.
const SURELY_DONE: f32 = 0.93;
/// The longest wait after the last moment that was surely the owner's. Shorter once the words
/// sound finished: what they ask for and `GRACE_S`.
const LIMIT: usize = 22;
const GRACE_S: f32 = 0.5;
/// Who seems to have gone on just when that is over gets this much longer.
const GOING_ON: usize = 8;
/// So long without a sure moment, and the words are read, whoever else is talking.
const READ_AFTER: usize = 7;
/// A last word more unsure than the rest counts up to so long after the last sure moment.
const UNSURE_END: usize = 5;
/// Nobody asked for anything after so long.
const PATIENCE: usize = 80;
const PATIENCE_FOLLOW_UP: usize = 60;

// Looks at the voice: 600 ms long, every 300 ms, if half of it is sound. Longer ones know the
// voice better and where it changes worse; these cost the model no more than a second each half second.
const LOOK: usize = 6;
const LOOK_EVERY: usize = 3;
const LOOK_SOUND: usize = 3;
/// A look believed to be the owner's this surely joins their print, one this surely not joins the
/// others'. More than `PLENTY_S` of the owner makes the print no better.
const THEIRS: f32 = 0.7;
const OTHERS: f32 = 0.1;
const PLENTY_S: f32 = 6.0;
/// A look that says so much against the owner (nats) teaches nothing about them, whatever is
/// believed: somebody as loud who follows without a gap would else become them.
const NOT_AT_ALL: f32 = -1.0;
/// What the likeness to somebody never heard is taken for, and to an owner never heard.
const STRANGER: f32 = 0.3;
const UNKNOWN: f32 = 0.57;

/// How the listening began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    Wake,
    Key,
    FollowUp,
    CutIn,
}

pub struct Start<'a> {
    pub opened: Opened,
    /// 16 kHz sound of the room before the request (for `Wake`: up to where the wake phrase begins).
    pub before: &'a [f32],
    /// The wake phrase itself (`Wake`), or what the user said over whisp's voice (`CutIn`). Else empty.
    pub wake: &'a [f32],
    /// Prints learnt on earlier days. Often none. Sometimes they are not the user's.
    pub prints: &'a [Print],
    /// The owner so far: a follow-up or cut-in belongs to the owner of the request before it.
    pub owner: Option<Owner>,
}

/// The voice model: an embedding of this sound, None if too short or no model on this Mac.
pub type Voice<'v> = &'v mut dyn FnMut(&[f32]) -> Option<Vec<f32>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Now {
    /// Not a word from the owner yet.
    Waiting,
    Talking,
    /// Probably finished: read the words now, and go on listening.
    Read,
    /// Act on it.
    Done,
    /// Give up: nobody asked for anything.
    Nobody,
}

/// How likely each state of the owner is: not begun, speaking, pausing, done.
type Belief = [f32; 4];
const SPEAKING: usize = 1;

/// How loud the room was before the request.
struct Room {
    /// Its quiet moments, and its loud ones, in dB.
    quiet: f32,
    loud: f32,
    /// The share of time someone was talking, and how often a second someone began.
    busy: f32,
    starts: f32,
}

/// One look at the voice.
struct Look {
    at: Range<usize>,
    speech_s: f32,
    voice: Vec<f32>,
    /// Likeness to the owner over likeness to anyone else.
    contrast: f32,
    /// What that likeness says, in nats.
    says: f32,
}

/// What Whisper read: up to which moment, and how long a wait its words ask for.
struct Reading {
    at: usize,
    wait_s: f32,
}

pub struct Floor {
    opened: Opened,
    room: Room,
    /// The levels of the wake phrase.
    wake: Vec<f32>,
    /// The owner's voice before a word of this request, prints from earlier days that may be
    /// theirs, and the voices heard before.
    sample: Option<Print>,
    taught: Vec<Print>,
    voices: Vec<Print>,
    /// Looks at what came after this teach nothing about the owner's voice.
    learnt: usize,
    sound: Vec<f32>,
    /// Per moment: its level, how far it rises over the last three (dB, negative is a fall), what
    /// the signs say, and how likely the owner was speaking.
    levels: Vec<f32>,
    rises: Vec<f32>,
    signs: Vec<f32>,
    speaking: Vec<f32>,
    looks: Vec<Look>,
    own_level: f32,
    /// Moments that level was measured on. None: it is a guess.
    own_heard: usize,
    /// The owner's level in the request before this one.
    was_level: Option<f32>,
    /// For how many moments nobody had said a word when it began.
    silent: usize,
    owner: Owner,
    reading: Option<Reading>,
    belief: Belief,
    /// Up to here the recording was surely the owner's.
    sure: usize,
    usual_wait_s: f32,
}

impl Floor {
    pub fn new(start: Start, voice: Voice) -> Self {
        let before = levels(start.before, 0);
        let wake = levels(start.wake, 0);
        let room = Room::of(&before);
        let silent = before.iter().rev().take_while(|&&l| l < room.quiet + 6.0).count();
        let (mut sample, mut taught, mut voices, mut was_level) = (None, start.prints.to_vec(), vec![], None);
        if let Some(owner) = start.owner {
            // The room before a follow-up holds the owner's own request, so no voices are taken from it.
            let mut them = owner.them.into_iter();
            sample = them.next();
            taught.extend(them);
            voices = owner.room;
            was_level = owner.level;
        } else {
            const WINDOW: usize = 15;
            for at in (0..(before.len() + 1).saturating_sub(WINDOW)).step_by(WINDOW) {
                let window = &before[at..at + WINDOW];
                if window.iter().filter(|&&l| l > room.quiet + 8.0).count() > WINDOW / 2 {
                    let end = ((at + WINDOW) * MOMENT).min(start.before.len());
                    if let Some(v) = heard(voice(&start.before[at * MOMENT..end])) {
                        meet(&mut voices, &v, speech_s(window));
                    }
                }
            }
        }
        if sample.is_none() && start.wake.len() > RATE * 3 / 10 {
            sample = heard(voice(start.wake)).map(|v| Print { voice: normalized(&v), speech_s: speech_s(&wake) });
        }
        // Prints from earlier days are not always the user's: whoever asks now decides.
        if let Some(s) = &sample {
            taught.retain(|p| likeness(&s.voice, s.speech_s, p) >= NOT_THEM);
        }
        let (opened, belief) = (start.opened, [1.0, 0.0, 0.0, 0.0]);
        let (sound, levels, rises, signs, speaking, looks) = (vec![], vec![], vec![], vec![], vec![], vec![]);
        let (own_level, own_heard, owner, reading, sure, usual_wait_s) = (0.0, 0, Owner::default(), None, 0, USUAL_WAIT_S);
        let mut floor = Self {
            opened, room, wake, sample, taught, voices, learnt: usize::MAX, sound, levels, rises, signs, speaking, looks, own_level, own_heard, was_level, silent,
            owner, reading, belief, sure, usual_wait_s,
        };
        floor.know();
        floor.weigh();
        floor.believe();
        floor
    }

    /// The user's own setting for the wait after words that say nothing either way.
    pub fn waiting(mut self, usual_wait_s: f32) -> Self {
        if usual_wait_s.is_finite() {
            self.usual_wait_s = usual_wait_s.clamp(0.3, 10.0);
        }
        self
    }

    /// The next 100 ms of the recording (1,600 samples; the last piece may be shorter).
    pub fn hear(&mut self, piece: &[f32], voice: Voice) {
        for moment in piece.chunks(MOMENT) {
            let from = self.sound.len();
            // A sample that is no number is silence.
            self.sound.extend(moment.iter().map(|s| if s.is_finite() { *s } else { 0.0 }));
            self.levels.extend(levels(&self.sound, from));
            let n = self.levels.len();
            let at = n.saturating_sub(LOOK)..n;
            if n % LOOK_EVERY == 0 && n >= LOOK && at.clone().filter(|&i| !self.is_quiet(i)).count() >= LOOK_SOUND {
                if let Some(v) = heard(voice(&self.sound[at.start * MOMENT..])) {
                    let speech_s = speech_s(&self.levels[at.clone()]);
                    self.looks.push(Look { at, speech_s, voice: normalized(&v), contrast: 0.0, says: 0.0 });
                    self.know();
                }
            }
        }
        self.weigh();
        self.believe();
    }

    /// Whisper has read `yours()` as it was when the recording was `upto` samples long.
    pub fn words(&mut self, upto: usize, text: &str) {
        let wait_s = self.wait_after(text);
        // The last syllable may still have been fading when Whisper began.
        self.reading = Some(Reading { at: upto / MOMENT + 2, wait_s });
        self.believe();
    }

    /// The wait these words ask for. The last of them may be a colleague's, and hide that the
    /// owner stopped on "saying". Whisper ends a sentence where the voice changes, so every
    /// sentence that ends among the words after the last sure moment is tried as the last one.
    fn wait_after(&self, text: &str) -> f32 {
        let said: Vec<&str> = text.split_whitespace().collect();
        let yours = self.yours();
        let after = |from: usize, r: &Range<usize>| (r.end / MOMENT).saturating_sub((r.start / MOMENT).max(from));
        let moments = |from: usize| yours.iter().map(|r| after(from, r)).sum::<usize>();
        // As many words as fit into what is unsure, half as many again, and one.
        let unsure = (said.len() * moments(self.sure) * 3).div_ceil(moments(0).max(1) * 2) + 1;
        let mark = |c: char| !c.is_alphanumeric();
        (1..=unsure.min(said.len().saturating_sub(1)))
            .filter(|&k| said[said.len() - k - 1].ends_with(mark))
            .map(|k| turn::wait_after(said[..said.len() - k].join(" ").trim_end_matches(mark), self.usual_wait_s))
            .fold(turn::wait_after(text, self.usual_wait_s), f32::max)
    }

    pub fn now(&self) -> Now {
        let [waiting, speaking, _, done] = self.belief;
        let (heard, end) = (self.levels.len(), self.end());
        if waiting > 0.5 || end == 0 {
            let patience = if self.opened == Opened::FollowUp { PATIENCE_FOLLOW_UP } else { PATIENCE };
            return if heard > patience { Now::Nobody } else { Now::Waiting };
        }
        let read = self.reading.as_ref().filter(|r| r.at + 1 >= end);
        // Someone who set a longer wait than the built-in one gets it in the noise as well.
        let most = LIMIT.max(((self.usual_wait_s + GRACE_S) * 10.0).round() as usize);
        let limit = read.map_or(most, |r| (((r.wait_s + GRACE_S) * 10.0).round() as usize).min(most));
        // Not at the very moment they seem to go on: a few syllables show whether it is them.
        let began = speaking > 0.5 && self.rises[heard.saturating_sub(GOING_ON)..].iter().any(|&r| r > SEAM_DB);
        let limit = limit + if began { GOING_ON } else { 0 };
        let unsure = heard - self.sure.min(heard);
        if done > SURELY_DONE || unsure > limit {
            Now::Done
        } else if read.is_some() || (speaking > 0.5 && unsure < READ_AFTER) {
            Now::Talking
        } else {
            Now::Read
        }
    }

    /// From here on others are held against the owner's voice as it is known by now. Somebody as loud
    /// who is taken for them would else become them, a second later.
    pub fn has_learnt(&mut self) {
        self.learnt = self.levels.len();
    }

    /// The stretches of the recording (after the wake phrase) that are the owner's words, for Whisper.
    pub fn yours(&self) -> Vec<Range<usize>> {
        const GAP: usize = 5;
        const FADE: usize = 3;
        const LEAD: usize = 1;
        const TAIL: usize = 1;
        // A word's first and last sounds are its softest: next to what is theirs, up to 400 ms
        // stay that are nearly as likely theirs as not.
        const EDGE: f32 = 0.4;
        const EDGE_MOST: usize = 4;
        let n = self.levels.len();
        let mut out: Vec<Range<usize>> = vec![];
        for i in (0..self.end()).filter(|&i| self.speaking[i] >= 0.5) {
            match out.last_mut() {
                Some(r) if i <= r.end + GAP => r.end = i + 1,
                _ => out.push(i..i + 1),
            }
        }
        // The last syllable fades: soft sound right after stays theirs, unless somebody begins.
        let fades = |i: usize| {
            let level = self.levels[i];
            level > self.room.quiet + 4.0 && level < self.own_level - 10.0 && self.rises[i] < 4.0 && self.signs[i] > -0.4
        };
        let whole = |r: Range<usize>| {
            let faded = (r.end..n.min(r.end + FADE)).take_while(|&i| fades(i)).count();
            let after = (r.end..n.min(r.end + EDGE_MOST)).take_while(|&i| self.speaking[i] >= EDGE).count();
            let before = (r.start.saturating_sub(EDGE_MOST)..r.start).rev().take_while(|&i| self.speaking[i] >= EDGE).count();
            let end = r.end + faded.max(after);
            (r.start - before.max(LEAD.min(r.start))) * MOMENT..((end + TAIL) * MOMENT).min(self.sound.len())
        };
        out.into_iter().map(whole).collect()
    }

    /// The owner as known at the end, kept for the task and the follow-up.
    pub fn owner(&self) -> &Owner {
        &self.owner
    }

    /// How much more the last look at the voice sounds like the owner than like anyone else heard
    /// here. None when there was nothing to compare just now, and always without a voice model.
    pub fn sounds_theirs(&self) -> Option<f32> {
        self.looks.last().filter(|l| l.at.end == self.levels.len()).map(|l| l.contrast)
    }

    /// Someone else is talking so much that the app should say "Others are talking, press the key to send".
    pub fn crowded(&self) -> bool {
        const LATELY: usize = 30;
        let n = self.levels.len();
        n >= LATELY && (n - LATELY..n).filter(|&i| !self.is_quiet(i) && self.speaking[i] < 0.2).count() > LATELY * 3 / 5
    }

    /// For how long somebody else talked in this recording about as loud as the owner, so at the same
    /// desk and maybe to them (seconds).
    pub fn others_s(&self) -> f32 {
        let near = (self.room.quiet + 8.0).max(self.own_level - 14.0);
        self.levels.iter().zip(&self.speaking).filter(|(level, theirs)| **level > near && **theirs < 0.2).count() as f32 / 10.0
    }

    fn is_quiet(&self, i: usize) -> bool {
        self.levels[i] < self.room.quiet + 6.0 && self.levels[i] < self.own_level - 14.0
    }

    /// Where the owner's words end, as far as is known.
    fn end(&self) -> usize {
        let to = (self.sure + UNSURE_END).min(self.speaking.len());
        self.speaking[..to].iter().rposition(|&s| s >= 0.5).map_or(0, |i| i + 1)
    }

    /// Learns the owner's voice and the others' from the looks that are surely one or the other,
    /// and compares every look with both.
    fn know(&mut self) {
        let mut own = Blend::default();
        if let Some(s) = &self.sample {
            own.add(&s.voice, s.speech_s);
        }
        let mut others = self.voices.clone();
        // What each look brought to the owner's print, in seconds, and whether it joined the others'.
        let mut brought = vec![0.0; self.looks.len()];
        let mut joined = vec![false; self.looks.len()];
        for (k, look) in self.looks.iter().enumerate() {
            let theirs = self.belongs(look);
            if theirs >= THEIRS && look.says > NOT_AT_ALL && look.at.end <= self.learnt && brought.iter().sum::<f32>() < PLENTY_S {
                // Looks overlap by half.
                brought[k] = look.speech_s * LOOK_EVERY as f32 / LOOK as f32;
                own.add(&look.voice, brought[k]);
            } else if theirs <= OTHERS && look.at.start >= 3 && k % 2 == 0 {
                meet(&mut others, &look.voice, look.speech_s);
                joined[k] = true;
            }
        }
        for k in 0..self.looks.len() {
            let look = &self.looks[k];
            // A look in the print, or one that overlaps it, would only prove itself.
            let mut rest = own.clone();
            for (other, &s) in self.looks.iter().zip(&brought) {
                if s > 0.0 && other.at.start < look.at.end && look.at.start < other.at.end {
                    rest.add(&other.voice, -s);
                }
            }
            let like = |prints: &[Print]| prints.iter().map(|p| likeness(&look.voice, look.speech_s, p)).max_by(f32::total_cmp);
            let known = rest.print();
            let unknown = if known.is_some() { f32::MIN } else { UNKNOWN };
            let mine = like(known.as_slice()).into_iter().chain(like(&self.taught)).fold(unknown, f32::max);
            let theirs = like(if joined[k] { &self.voices } else { &others });
            let best = known.iter().chain(&self.taught).map(|p| (likeness(&look.voice, look.speech_s, p), p.speech_s)).max_by(|a, b| a.0.total_cmp(&b.0));
            let says = voice_says(best.filter(|b| known.is_some() || b.0 >= TAUGHT), theirs);
            self.looks[k].contrast = (mine.min(1.5) - theirs.unwrap_or(0.0).max(STRANGER)).clamp(-1.0, 1.0);
            self.looks[k].says = says;
        }
        self.owner = Owner { them: own.print().into_iter().chain(self.taught.iter().cloned()).collect(), room: others, level: self.owner.level };
    }

    /// How surely this look is the owner's: what is believed of its louder moments, which carry the voice.
    fn belongs(&self, look: &Look) -> f32 {
        // Looked at before anything was believed of it: nobody's yet.
        let Some(speaking) = self.speaking.get(look.at.clone()) else { return 0.5 };
        let levels = &self.levels[look.at.clone()];
        let top = levels.iter().copied().fold(f32::MIN, f32::max);
        let loud: Vec<f32> = levels.iter().zip(speaking).filter(|(l, _)| **l > top - 14.0).map(|(_, s)| *s).collect();
        loud.iter().sum::<f32>() / loud.len().max(1) as f32
    }

    /// What the signs say of each moment.
    fn weigh(&mut self) {
        let n = self.levels.len();
        (self.own_level, self.own_heard) = self.level_of_owner();
        self.owner.level = if self.own_heard > 0 { Some(self.own_level) } else { self.was_level };
        let top = |r: Range<usize>| self.levels[r].iter().copied().fold(self.room.quiet + 3.0, f32::max);
        self.rises = (0..n).map(|i| if i == 0 { 0.0 } else { top(i..(i + 2).min(n)) - top(i.saturating_sub(3)..i) }).collect();

        // Speech is quiet in 13 moments of 100. The quieter the room, the less a quiet one says that
        // the owner paused; the closer they are to the room's noise, the less it says at all.
        const KNOWN: usize = 8;
        let clear = ((self.own_level - self.room.quiet) / 30.0).clamp(0.3, 1.0);
        let quiet = (0.5 * (0.13 / (1.0 - self.room.busy)).ln()).clamp(-1.0, -0.4) * clear;
        // What the looks over each moment say, added up, and how many they are.
        let mut looked = vec![(0.0, 0.0); n];
        for look in &self.looks {
            looked[look.at.clone()].iter_mut().for_each(|v| *v = (v.0 + look.says, v.1 + 1.0));
        }
        let alone = QUIET_ROOM * (USUALLY_BUSY / self.room.busy.max(HARDLY_BUSY)).ln();
        let (scale, alone) = if self.looks.is_empty() { (LEVEL_ALONE, 0.0) } else { (LEVEL, alone) };
        self.signs = (0..n)
            .map(|i| {
                if self.is_quiet(i) {
                    return quiet;
                }
                let louder = self.loudest_near(i) - self.own_level;
                let mut level = scale.per_db * (louder - scale.even_db);
                if self.own_heard >= KNOWN {
                    level = level.min(scale.per_db * (LEVEL_LOUDER_DB - louder));
                }
                let (said, looks) = looked[i];
                let voice = if looks == 0.0 { 0.0 } else { said / looks };
                NEWS * (alone + level.clamp(scale.least, scale.most) + voice.clamp(VOICE_LEAST, VOICE_MOST))
            })
            .collect();
    }

    /// The level of the owner's louder syllables, from the wake phrase and all that is surely theirs
    /// since, and on how many moments that was measured.
    fn level_of_owner(&self) -> (f32, usize) {
        let surely = self.levels.iter().zip(&self.speaking).filter(|(_, s)| **s >= 0.8).map(|(l, _)| *l);
        let own: Vec<f32> = self.wake.iter().copied().chain(surely).filter(|&l| l > self.room.quiet + 6.0).collect();
        // Before a word of theirs: closer than anyone in the room, or a whisper over its noise.
        // Worth half a second of speech.
        let closest = (self.room.loud + 4.0).max(self.room.quiet + 12.0);
        let guess = self.was_level.or_else(|| self.alone().map(|l| l.min(closest))).unwrap_or(closest);
        let guesses = if self.wake.is_empty() || own.is_empty() { 5.0 } else { 0.0 };
        let measured = if own.is_empty() { 0.0 } else { focus::percentile(&own, 0.85) };
        ((guess * guesses + measured * own.len() as f32) / (guesses + own.len() as f32), own.len())
    }

    /// The level of the voice that broke the silence after a key press. However loud others were
    /// before, that is the one who pressed it.
    fn alone(&self) -> Option<f32> {
        const SILENCE: usize = 5;
        let is_sound = |l: f32| l > self.room.quiet + 6.0;
        let first = self.levels.iter().position(|&l| is_sound(l))?;
        let silent = self.silent + first;
        (self.opened == Opened::Key && silent >= SILENCE).then(|| {
            let heard: Vec<f32> = self.levels.iter().copied().filter(|&l| is_sound(l)).collect();
            focus::percentile(&heard, 0.85)
        })
    }

    /// The loudest moment within 300 ms, on this side of any seam: speech is loud a few times a
    /// second, not all the time.
    fn loudest_near(&self, i: usize) -> f32 {
        const NEAR: usize = 3;
        let mut top = self.levels[i];
        for j in (i.saturating_sub(NEAR)..i).rev() {
            if self.rises[j + 1] < -SEAM_DB {
                break;
            }
            top = top.max(self.levels[j]);
            if self.rises[j] > SEAM_DB {
                break;
            }
        }
        for j in i + 1..(i + NEAR + 1).min(self.levels.len()) {
            if self.rises[j].abs() > SEAM_DB {
                break;
            }
            top = top.max(self.levels[j]);
        }
        top
    }

    /// Weighs the whole recording: forwards for what is true now, and back again for what was
    /// true at every moment, knowing what came after.
    fn believe(&mut self) {
        let n = self.levels.len();
        let mut belief: Belief = match self.opened {
            Opened::Wake => [0.85, 0.15, 0.0, 0.0],
            Opened::Key => [0.9, 0.1, 0.0, 0.0],
            Opened::FollowUp => [1.0, 0.0, 0.0, 0.0],
            Opened::CutIn => [0.0, 0.7, 0.15, 0.15],
        };
        let weights: Vec<Belief> = (0..n).map(|i| self.weight(i)).collect();
        let steps: Vec<[Belief; 4]> = (0..n).map(|i| self.step(i)).collect();
        let mut ahead = Vec::with_capacity(n);
        for (step, weight) in steps.iter().zip(&weights) {
            let next: Belief = std::array::from_fn(|to| (0..4).map(|from| belief[from] * step[from][to]).sum::<f32>() * weight[to]);
            let all: f32 = next.iter().sum();
            belief = next.map(|b| b / all);
            ahead.push(belief);
        }
        self.belief = belief;

        self.speaking = vec![0.0; n];
        let mut behind: Belief = [1.0; 4];
        for i in (0..n).rev() {
            let both: Belief = std::array::from_fn(|k| ahead[i][k] * behind[k]);
            self.speaking[i] = both[SPEAKING] / both.iter().sum::<f32>();
            let earlier: Belief = std::array::from_fn(|from| (0..4).map(|to| steps[i][from][to] * weights[i][to] * behind[to]).sum());
            let top = earlier.iter().copied().fold(1e-20, f32::max);
            behind = earlier.map(|b| b / top);
        }
        self.sure = self.last_sure();
    }

    /// How much likelier each state makes what was heard at this moment.
    fn weight(&self, i: usize) -> Belief {
        // The words were read once, so they count once: where Whisper stopped reading.
        let words = match &self.reading {
            Some(r) if r.at.min(self.levels.len() - 1) == i => WORDS_PER_S * (WORDS_EVEN_S - r.wait_s),
            _ => 0.0,
        };
        [1.0, self.signs[i].exp(), 1.0, words.exp()]
    }

    /// How likely each state leads to each other at this moment, `[from][to]`.
    fn step(&self, i: usize) -> [Belief; 4] {
        if i == 0 {
            return [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        }
        // Where people keep starting to talk, a rise says less.
        let most = (0.8 / (self.room.starts * 0.3 + 0.01)).ln();
        let begins = curve(RISE, self.rises[i]).min(most).exp();
        let ends = curve(FALL, -self.rises[i]).exp();
        // A follow-up may never come; a wake phrase or a key press is followed by a request.
        let start = if self.opened == Opened::FollowUp { 0.02 } else { 0.07 };
        let goes_on = 1.0 - PAUSES - STOPS;
        // What rings on from the wake phrase is not a request yet.
        let (back, pauses, stops) =
            if self.opened == Opened::Wake && i < 4 { (PAUSES + STOPS, 0.0, 0.0) } else { (0.0, PAUSES, STOPS) };
        [
            [1.0 - start, start * begins, 0.0, 0.0],
            [back * ends, goes_on, pauses * ends, stops * ends],
            [0.0, GOES_ON * begins, 1.0 - GOES_ON, 0.0],
            [0.0, COMES_BACK * begins, 0.0, 1.0 - COMES_BACK],
        ]
    }

    /// The last moment that was surely the owner's: believed so, by signs about as strong as at
    /// the start of their request. A colleague taken for the owner is seldom as clear.
    fn last_sure(&self) -> usize {
        let strength = |i: usize| {
            let half_second = &self.signs[i.saturating_sub(4)..=i];
            half_second.iter().sum::<f32>() / half_second.len() as f32
        };
        let mut first: Vec<f32> = (0..self.speaking.len()).filter(|&i| self.speaking[i] >= 0.9).map(strength).take(20).collect();
        first.sort_by(f32::total_cmp);
        let bar = (0.6 * first.get(first.len() / 2).copied().unwrap_or(0.0)).max(0.05);
        let last = |bar: f32| self.speaking.iter().enumerate().rposition(|(i, &s)| s >= 0.5 && strength(i) >= bar);
        last(bar).or_else(|| last(f32::MIN)).map_or(0, |i| i + 1)
    }
}

impl Room {
    fn of(before: &[f32]) -> Self {
        let level = |share: f32, unknown: f32| if before.is_empty() { unknown } else { focus::percentile(before, share) };
        let (quiet, loud) = (level(0.1, -60.0), level(0.9, -45.0));
        let talk = before.iter().filter(|&&l| l > quiet + 6.0).count() as f32;
        let earlier = |i: usize| before[i - 3..i].iter().copied().fold(quiet + 3.0, f32::max);
        let begun = (3..before.len()).filter(|&i| before[i] > quiet + 6.0 && before[i] > earlier(i) + SEAM_DB).count() as f32;
        let n = before.len() as f32;
        Self { quiet, loud, busy: (talk + 1.0) / (n + 4.0), starts: begun / (n / 10.0 + 2.0) }
    }
}

/// A print in the making: voices added up by how long each was heard.
#[derive(Clone, Default)]
struct Blend {
    sum: Vec<f32>,
    speech_s: f32,
}

impl Blend {
    fn add(&mut self, voice: &[f32], speech_s: f32) {
        self.sum.resize(voice.len(), 0.0);
        self.sum.iter_mut().zip(voice).for_each(|(s, v)| *s += v * speech_s);
        self.speech_s += speech_s;
    }

    /// None when too little was heard to compare with.
    fn print(&self) -> Option<Print> {
        (self.speech_s > 0.2).then(|| Print { voice: normalized(&self.sum), speech_s: self.speech_s })
    }
}

/// What the voice model said, unless it is no voice at all.
fn heard(voice: Option<Vec<f32>>) -> Option<Vec<f32>> {
    voice.filter(|v| v.iter().all(|x| x.is_finite()) && v.iter().any(|x| *x != 0.0))
}

/// Adds a voice to those heard: to the one it is, or as somebody new. More than `MOST_VOICES`
/// are not told apart: a long recording must not cost more and more.
fn meet(voices: &mut Vec<Print>, voice: &[f32], speech_s: f32) {
    const MOST_VOICES: usize = 8;
    let full = voices.len() >= MOST_VOICES;
    let known = voices.iter_mut().map(|p| (likeness(voice, speech_s, p), p)).max_by(|a, b| a.0.total_cmp(&b.0));
    match known {
        Some((alike, print)) if alike >= THEM || full => {
            let mut blend = Blend::default();
            blend.add(&normalized(&print.voice), print.speech_s);
            blend.add(&normalized(voice), speech_s);
            *print = Print { voice: normalized(&blend.sum), speech_s: blend.speech_s.min(30.0) };
        }
        _ => voices.push(Print { voice: normalized(voice), speech_s }),
    }
}

/// The level of each moment of `sound` from `from` on, in dB, without the rumble below voices.
fn levels(sound: &[f32], from: usize) -> Vec<f32> {
    // The filter needs a moment of sound to settle.
    let lead = from.min(640);
    let clean = focus::high_passed(&sound[from - lead..]);
    let level = |m: &[f32]| 10.0 * (m.iter().map(|s| s * s).sum::<f32>() / m.len() as f32).max(1e-10).log10();
    clean[lead.min(clean.len())..].chunks(MOMENT).map(level).collect()
}

/// What a look at the voice says, in nats, from its likeness to the owner's print (and the seconds
/// that print holds) and to whoever else heard here is closest. Each bell is the middle and the
/// spread measured on 4,700 looks in simulated rooms. The less was heard of the owner, the less
/// alike even their own voice is. With nobody else heard yet, a voice as unlike the owner's as
/// strangers' are still says it isn't them: that is how somebody new is told.
fn voice_says(owner: Option<(f32, f32)>, others: Option<f32>) -> f32 {
    // Nothing is so unlike that it settles it.
    let bell = |x: f32, middle: f32, spread: f32| (-0.5 * ((x - middle) / spread).powi(2)).exp() / spread + 0.02;
    let (mut alone, mut talked_over, mut before, mut new) = (1.0, 1.0, 1.0, 1.0);
    if let Some((x, print_s)) = owner {
        let print_s = print_s.max(0.3);
        alone *= bell(x.min(1.07), 1.07, 0.27 + 0.07 / print_s);
        talked_over *= bell(x.min(1.07), 0.7, 0.38);
        let not_them = bell(x.max(0.33), 0.33, 0.2 + 0.06 / print_s);
        before *= not_them;
        new *= not_them;
    }
    if let Some(x) = others {
        alone *= bell(x, 0.3, 0.23);
        talked_over *= bell(x, 0.45, 0.28);
        before *= bell(x.min(1.0), 1.0, 0.33);
        new *= bell(x, 0.35, 0.25);
    }
    let known = if others.is_some() { HEARD_BEFORE } else { 0.0 };
    let owners = (1.0 - TALKED_OVER) * alone + TALKED_OVER * talked_over;
    (owners / (known * before + (1.0 - known) * new)).ln()
}

/// Seconds of speech in these moments: those within 14 dB of the loudest.
fn speech_s(levels: &[f32]) -> f32 {
    let top = levels.iter().copied().fold(f32::MIN, f32::max);
    levels.iter().filter(|&&l| l > top - 14.0).count() as f32 / 10.0
}

/// A line through these points, flat beyond its ends.
fn curve(points: &[(f32, f32)], x: f32) -> f32 {
    let after = points.partition_point(|p| p.0 < x);
    if after == 0 || after == points.len() {
        return points[after.min(points.len() - 1)].1;
    }
    let ((x0, y0), (x1, y1)) = (points[after - 1], points[after]);
    y0 + (y1 - y0) * (x - x0) / (x1 - x0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// People here are tones: the pretend voice model hears who is who by the pitch.
    const OWNER: f32 = 300.0;
    const ANA: f32 = 500.0;
    const BEN: f32 = 700.0;

    /// Talk as levels go: four syllables a second, dips between them, over a little noise.
    fn talk(sound: &mut [f32], who: f32, db: f32, from_s: f32, to_s: f32) {
        let loud = 10f32.powf(db / 20.0) * 1.4;
        for i in (from_s * RATE as f32) as usize..((to_s * RATE as f32) as usize).min(sound.len()) {
            let t = i as f32 / RATE as f32;
            let syllable = 0.25 + 0.75 * (std::f32::consts::PI * 4.0 * (t - from_s)).sin().abs();
            sound[i] += loud * syllable * (std::f32::consts::TAU * who * t).sin();
        }
    }

    fn room(seconds: f32) -> Vec<f32> {
        let mut seed = 7u32;
        (0..(seconds * RATE as f32) as usize)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1 << 24) as f32 * 0.002 - 0.001
            })
            .collect()
    }

    fn model(sound: &[f32]) -> Option<Vec<f32>> {
        let much = |who: f32| {
            let (mut a, mut b) = (0.0f32, 0.0f32);
            for (i, s) in sound.iter().enumerate() {
                let turn = std::f32::consts::TAU * who * i as f32 / RATE as f32;
                (a, b) = (a + s * turn.sin(), b + s * turn.cos());
            }
            a.hypot(b)
        };
        Some(vec![much(OWNER), much(ANA), much(BEN)])
    }

    fn no_model(_: &[f32]) -> Option<Vec<f32>> {
        None
    }

    struct Played {
        /// When it said `Done` or `Nobody`, and which.
        ended: Option<(f32, Now)>,
        floor: Floor,
    }

    /// Plays a recording as whisp would, reading `text(when)` in 600 ms each time it is asked to.
    fn play(start: Start, sound: &[f32], text: impl Fn(f32) -> &'static str, model: fn(&[f32]) -> Option<Vec<f32>>) -> Played {
        let mut voice = model;
        let mut floor = Floor::new(start, &mut voice);
        let mut reading: Option<usize> = None;
        for (i, piece) in sound.chunks(MOMENT).enumerate() {
            floor.hear(piece, &mut voice);
            if let Some(upto) = reading.filter(|upto| (i + 1) * MOMENT >= upto + RATE * 6 / 10) {
                floor.words(upto, text(upto as f32 / RATE as f32));
                reading = None;
            }
            match floor.now() {
                Now::Read if reading.is_none() => reading = Some((i + 1) * MOMENT),
                now @ (Now::Done | Now::Nobody) => return Played { ended: Some(((i + 1) as f32 / 10.0, now)), floor },
                _ => {}
            }
        }
        Played { ended: None, floor }
    }

    fn done_at(p: &Played) -> f32 {
        match p.ended {
            Some((s, Now::Done)) => s,
            other => panic!("not done: {other:?}"),
        }
    }

    /// Seconds of this stretch that went to Whisper.
    fn kept(p: &Played, from_s: f32, to_s: f32) -> f32 {
        let (a, b) = ((from_s * RATE as f32) as usize, (to_s * RATE as f32) as usize);
        p.floor.yours().iter().map(|r| r.end.min(b).saturating_sub(r.start.max(a))).sum::<usize>() as f32 / RATE as f32
    }

    /// Ten seconds of Ana and Ben talking, 12 dB under the owner, then the owner's wake phrase.
    fn office() -> (Vec<f32>, Vec<f32>) {
        let (mut before, mut wake) = (room(10.0), room(0.7));
        talk(&mut before, ANA, -42.0, 1.0, 4.0);
        talk(&mut before, BEN, -42.0, 5.0, 8.5);
        talk(&mut wake, OWNER, -30.0, 0.0, 0.7);
        (before, wake)
    }

    fn woken<'a>(before: &'a [f32], wake: &'a [f32]) -> Start<'a> {
        Start { opened: Opened::Wake, before, wake, prints: &[], owner: None }
    }

    #[test]
    fn one_word_in_a_quiet_room_is_done_at_once() {
        let (before, mut wake, mut sound) = (room(10.0), room(0.7), room(6.0));
        talk(&mut wake, OWNER, -30.0, 0.0, 0.7);
        talk(&mut sound, OWNER, -30.0, 0.8, 1.2);
        let p = play(woken(&before, &wake), &sound, |_| "next tab", model);
        assert!((1.6..2.4).contains(&done_at(&p)), "{:?}", p.ended);
        assert!(kept(&p, 0.8, 1.2) > 0.38, "{:?}", p.floor.yours());
    }

    #[test]
    fn a_request_in_one_breath_with_the_wake_phrase_keeps_its_first_word() {
        let (before, wake) = office();
        let mut sound = room(6.0);
        talk(&mut sound, OWNER, -30.0, 0.0, 1.5);
        let p = play(woken(&before, &wake), &sound, |_| "what is on my calendar", model);
        assert!(done_at(&p) < 3.2, "{:?}", p.ended);
        assert!(kept(&p, 0.0, 1.5) > 1.4, "{:?}", p.floor.yours());
    }

    #[test]
    fn a_colleague_talking_into_a_thinking_pause_neither_ends_the_request_nor_joins_it() {
        let (before, wake) = office();
        let mut sound = room(10.0);
        talk(&mut sound, OWNER, -30.0, 0.3, 2.0);
        talk(&mut sound, ANA, -42.0, 2.1, 3.4);
        talk(&mut sound, OWNER, -30.0, 3.5, 5.0);
        let text = |s: f32| if s < 4.0 { "send Asha a note saying" } else { "send Asha a note saying I am late" };
        let p = play(woken(&before, &wake), &sound, text, model);
        assert!((5.3..7.0).contains(&done_at(&p)), "{:?}", p.ended);
        assert!(kept(&p, 0.3, 2.0) > 1.6 && kept(&p, 3.5, 5.0) > 1.4, "{:?}", p.floor.yours());
        assert!(kept(&p, 2.3, 3.3) < 0.5, "{:?}", p.floor.yours());
    }

    #[test]
    fn it_doesnt_end_just_as_the_owner_goes_on() {
        let (before, wake) = office();
        for pause in [1.9, 2.0, 2.1] {
            let mut sound = room(10.0);
            talk(&mut sound, OWNER, -30.0, 0.3, 2.0);
            talk(&mut sound, OWNER, -30.0, 2.0 + pause, 4.0 + pause);
            let text = |s: f32| if s < 4.0 { "send Asha a note saying" } else { "send Asha a note saying I am late" };
            let p = play(woken(&before, &wake), &sound, text, model);
            assert!(done_at(&p) > 4.0 + pause, "{pause} s: {:?}", p.ended);
        }
    }

    #[test]
    fn a_colleagues_words_dont_hide_that_the_owner_stopped_on_a_hanging_word() {
        let (before, wake) = office();
        let mut sound = room(10.0);
        talk(&mut sound, OWNER, -30.0, 0.3, 2.0);
        talk(&mut sound, ANA, -33.0, 2.4, 3.3);
        talk(&mut sound, OWNER, -30.0, 3.7, 5.0);
        let text = |s: f32| match s {
            s if s < 2.6 => "send Asha a note saying",
            s if s < 3.9 => "send Asha a note saying. Yes, the same address.",
            _ => "send Asha a note saying. Yes, the same address. I am late",
        };
        // No voice model: Ana, nearly as loud, is half believed.
        let p = play(woken(&before, &wake), &sound, text, no_model);
        assert!(done_at(&p) > 5.0, "{:?}", p.ended);
        assert!(kept(&p, 3.7, 5.0) > 1.2, "{:?}", p.floor.yours());
    }

    #[test]
    fn broken_sound_breaks_nothing() {
        let nothing = vec![0.0; RATE * 2];
        let mut broken = room(3.0);
        broken[5_000..9_000].fill(f32::NAN);
        broken[20_000] = f32::INFINITY;
        let mut mad = |_: &[f32]| Some(vec![f32::NAN; 3]);
        for (before, wake) in [(&nothing[..], &nothing[..RATE / 2]), (&broken[..], &broken[..RATE]), (&[][..], &[][..])] {
            for opened in [Opened::Wake, Opened::Key, Opened::FollowUp, Opened::CutIn] {
                let mut floor = Floor::new(Start { opened, before, wake, prints: &[], owner: None }, &mut mad).waiting(f32::NAN);
                floor.words(0, "");
                assert!(floor.yours().is_empty() && !floor.crowded());
                // Pieces of any length, the empty one too.
                for piece in [&broken[..], &nothing[..], &broken[..1], &[][..], &broken[..MOMENT + 7]] {
                    floor.hear(piece, &mut mad);
                    floor.words(floor.sound.len() * 2, "send it to");
                    assert!(floor.belief.iter().all(|b| b.is_finite()), "{:?}", floor.belief);
                    assert!(floor.yours().iter().all(|r| r.start <= r.end && r.end <= floor.sound.len()));
                }
            }
        }
        // Digital silence is nobody.
        let mut floor = Floor::new(Start { opened: Opened::Key, before: &nothing, wake: &[], prints: &[], owner: None }, &mut mad);
        for _ in 0..5 {
            assert_eq!(floor.now(), Now::Waiting);
            floor.hear(&nothing, &mut mad);
        }
        assert_eq!(floor.now(), Now::Nobody);
    }

    #[test]
    fn five_minutes_cost_little_more_than_one() {
        let (before, wake) = office();
        let mut sound = room(300.0);
        for turn in 0..100 {
            let (who, db) = [(OWNER, -30.0), (ANA, -36.0), (BEN, -40.0)][turn % 3];
            talk(&mut sound, who + (turn / 3) as f32 * 40.0, db, turn as f32 * 3.0, turn as f32 * 3.0 + 2.5);
        }
        let mut voice = model;
        let mut floor = Floor::new(woken(&before, &wake), &mut voice);
        let mut took = Vec::new();
        let mut calls = 0.0f32;
        for piece in sound.chunks(MOMENT) {
            let at = std::time::Instant::now();
            // A voice model for which every look is somebody new.
            calls += 1.0;
            floor.hear(piece, &mut |_| Some(vec![f32::sin(calls), f32::cos(calls * 1.7), f32::sin(calls * 0.3)]));
            let _ = (floor.now(), floor.yours(), floor.crowded());
            took.push(at.elapsed());
        }
        assert!(floor.owner().room.len() <= 8);
        // Measured: 1 to 3 ms for the slowest 100 ms, 0.7 s for it all. It has 100 ms. The usual one
        // of the last ten seconds counts: a busy machine can stop any single one for a second.
        let mut last = took.split_off(took.len() - 100);
        last.sort();
        assert!(last[50].as_millis() < 60, "{:?}", last[50]);
    }

    /// Ana starts the instant the owner stops, and never stops.
    fn talked_over(model: fn(&[f32]) -> Option<Vec<f32>>) -> Played {
        let (before, wake) = office();
        let mut sound = room(12.0);
        talk(&mut sound, OWNER, -30.0, 0.3, 2.5);
        talk(&mut sound, ANA, -40.0, 2.5, 12.0);
        play(woken(&before, &wake), &sound, |_| "what is on my calendar tomorrow", model)
    }

    #[test]
    fn talk_that_never_stops_doesnt_keep_it_waiting() {
        for model in [model, no_model as fn(&[f32]) -> _] {
            let p = talked_over(model);
            assert!(done_at(&p) < 4.7, "{:?}", p.ended);
            assert!(kept(&p, 0.3, 2.5) > 2.1 && kept(&p, 3.3, 12.0) == 0.0, "{:?}", p.floor.yours());
        }
    }

    /// Voices as they are: everybody's is somewhat like everybody else's.
    fn real_model(sound: &[f32]) -> Option<Vec<f32>> {
        let mut voice = model(sound)?;
        voice.push(0.4 * voice.iter().sum::<f32>());
        Some(voice)
    }

    #[test]
    fn somebody_as_loud_who_begins_as_the_owner_ends_doesnt_become_them() {
        // The next desk, silent until then: nobody knows this voice, only that it isn't the owner's.
        // With no gap and no change of level that takes a second to tell.
        let (before, mut wake) = (room(10.0), room(0.7));
        talk(&mut wake, OWNER, -30.0, 0.0, 0.7);
        for opened in [Opened::Wake, Opened::Key] {
            let mut sound = room(14.0);
            talk(&mut sound, OWNER, -30.0, 0.3, 3.0);
            talk(&mut sound, ANA, -30.0, 3.1, 14.0);
            let start = if opened == Opened::Wake { woken(&before, &wake) } else { pressed(&before) };
            let p = play(start, &sound, |_| "what is on my calendar tomorrow", real_model);
            assert!(done_at(&p) < 5.6, "{opened:?}: {:?}", p.ended);
            assert!(kept(&p, 0.3, 3.0) > 2.5 && kept(&p, 3.4, 14.0) < 1.1, "{opened:?}: {:?}", p.floor.yours());
        }
    }

    #[test]
    fn it_says_when_others_talk_so_much_that_a_key_is_quicker() {
        let mut p = talked_over(model);
        assert!(!p.floor.crowded());
        let mut more = room(4.0);
        talk(&mut more, ANA, -40.0, 0.0, 4.0);
        more.chunks(MOMENT).for_each(|piece| p.floor.hear(piece, &mut |s| model(s)));
        assert!(p.floor.crowded());
    }

    #[test]
    fn a_wake_phrase_with_a_colleague_talking_over_it_is_still_the_owners() {
        let (before, mut wake) = office();
        talk(&mut wake, ANA, -34.0, 0.0, 0.7);
        let mut sound = room(10.0);
        talk(&mut sound, OWNER, -30.0, 0.3, 2.5);
        talk(&mut sound, ANA, -40.0, 2.6, 10.0);
        let p = play(woken(&before, &wake), &sound, |_| "what is on my calendar tomorrow", model);
        assert!(done_at(&p) < 4.7, "{:?}", p.ended);
        assert!(kept(&p, 0.3, 2.5) > 2.1, "{:?}", p.floor.yours());
    }

    #[test]
    fn a_whisper_after_a_key_press_is_heard_without_a_voice_model() {
        let (before, mut sound) = (room(10.0), room(8.0));
        talk(&mut sound, OWNER, -54.0, 0.8, 2.4);
        let start = Start { opened: Opened::Key, before: &before, wake: &[], prints: &[], owner: None };
        let p = play(start, &sound, |_| "remind me to call the bank", no_model);
        assert!(done_at(&p) < 4.2, "{:?}", p.ended);
        assert!(kept(&p, 0.8, 2.4) > 1.4, "{:?}", p.floor.yours());
    }

    #[test]
    fn without_a_voice_model_a_request_softer_than_the_wake_phrase_is_still_heard() {
        let (before, wake) = office();
        let mut sound = room(6.0);
        talk(&mut sound, OWNER, -36.0, 0.3, 2.0);
        let p = play(woken(&before, &wake), &sound, |_| "what is on my calendar tomorrow", no_model);
        assert!(done_at(&p) < 3.9, "{:?}", p.ended);
        assert!(kept(&p, 0.3, 2.0) > 1.4, "{:?}", p.floor.yours());
    }

    #[test]
    fn nobody_asked_for_anything() {
        let (before, wake) = office();
        let mut sound = room(12.0);
        talk(&mut sound, BEN, -42.0, 1.0, 5.0);
        let p = play(woken(&before, &wake), &sound, |_| "see you tomorrow", model);
        assert_eq!(p.ended.map(|e| e.1), Some(Now::Nobody), "{:?}", p.floor.yours());
    }

    #[test]
    fn a_follow_up_belongs_to_the_one_who_asked() {
        let owner = talked_over(model).floor.owner().clone();
        assert!(owner.them[0].speech_s > 1.0 && !owner.room.is_empty());
        let (before, _) = office();
        let follow = |who: f32, db: f32| {
            let mut sound = room(9.0);
            talk(&mut sound, who, db, 1.0, 2.5);
            let start = Start { opened: Opened::FollowUp, before: &before, wake: &[], prints: &[], owner: Some(owner.clone()) };
            play(start, &sound, |_| "and what about Friday", model).ended.map(|e| e.1)
        };
        assert_eq!(follow(OWNER, -30.0), Some(Now::Done));
        assert_eq!(follow(ANA, -42.0), Some(Now::Nobody));
    }

    /// Presses the key in this room.
    fn pressed(before: &[f32]) -> Start<'_> {
        Start { opened: Opened::Key, before, wake: &[], prints: &[], owner: None }
    }

    #[test]
    fn a_key_press_once_a_louder_voice_has_stopped_hears_the_one_who_pressed() {
        // A video, or somebody leaning over; then it is quiet, and the owner is 8 to 14 dB softer.
        let (mut before, sound) = (room(10.0), room(9.0));
        talk(&mut before, ANA, -18.0, 1.0, 8.6);
        for model in [model, no_model as fn(&[f32]) -> _] {
            for db in [-20.0, -26.0, -32.0] {
                let mut sound = sound.clone();
                talk(&mut sound, OWNER, db, 0.8, 2.8);
                let p = play(pressed(&before), &sound, |_| "what is on my calendar tomorrow", model);
                assert!(done_at(&p) < 4.7, "{db} dB: {:?}", p.ended);
                assert!(kept(&p, 0.8, 2.8) > 1.7, "{db} dB: {:?}", p.floor.yours());
            }
        }
    }

    #[test]
    fn a_whisper_after_a_key_press_is_heard_once_the_talk_beside_it_has_stopped() {
        let (mut before, mut sound) = (room(10.0), room(9.0));
        talk(&mut before, ANA, -36.0, 1.0, 8.0);
        talk(&mut sound, OWNER, -54.0, 0.8, 2.8);
        for model in [model, no_model as fn(&[f32]) -> _] {
            let p = play(pressed(&before), &sound, |_| "remind me to call the bank", model);
            assert!(done_at(&p) < 4.7, "{:?}", p.ended);
            assert!(kept(&p, 0.8, 2.8) > 1.7, "{:?}", p.floor.yours());
        }
    }

    #[test]
    fn a_louder_colleague_after_a_whispered_request_neither_joins_it_nor_keeps_it_open() {
        let (before, mut sound) = (room(10.0), room(14.0));
        talk(&mut sound, OWNER, -54.0, 0.8, 2.8);
        talk(&mut sound, ANA, -34.0, 3.2, 14.0);
        for model in [model, no_model as fn(&[f32]) -> _] {
            let p = play(pressed(&before), &sound, |_| "remind me to call the bank", model);
            assert!(done_at(&p) < 5.3, "{:?}", p.ended);
            assert!(kept(&p, 0.8, 2.8) > 1.7 && kept(&p, 3.4, 14.0) < 0.3, "{:?}", p.floor.yours());
        }
    }

    #[test]
    fn a_colleague_further_off_doesnt_use_up_the_time_for_a_follow_up() {
        for model in [model, no_model as fn(&[f32]) -> _] {
            // Asked in a room where nobody had said a word.
            let (before, mut wake, mut asked) = (room(10.0), room(0.7), room(6.0));
            talk(&mut wake, OWNER, -30.0, 0.0, 0.7);
            talk(&mut asked, OWNER, -30.0, 0.3, 2.5);
            let owner = play(woken(&before, &wake), &asked, |_| "what is on my calendar tomorrow", model).floor.owner().clone();
            let follow = |reply: bool| {
                let mut sound = room(9.0);
                talk(&mut sound, ANA, -42.0, 0.8, 2.6);
                if reply {
                    talk(&mut sound, OWNER, -30.0, 4.0, 5.5);
                }
                let start = Start { opened: Opened::FollowUp, before: &before, wake: &[], prints: &[], owner: Some(owner.clone()) };
                play(start, &sound, |_| "and what about Friday", model)
            };
            assert_eq!(follow(false).ended.map(|e| e.1), Some(Now::Nobody));
            let p = follow(true);
            assert!((5.8..7.5).contains(&done_at(&p)), "{:?}", p.ended);
            assert!(kept(&p, 4.0, 5.5) > 1.3 && kept(&p, 0.0, 3.0) == 0.0, "{:?}", p.floor.yours());
        }
    }

    #[test]
    fn somebody_elses_print_from_an_earlier_day_is_not_believed() {
        let ana = [Print { voice: vec![0.0, 1.0, 0.0], speech_s: 30.0 }];
        let (before, wake) = office();
        let start = Start { prints: &ana, ..woken(&before, &wake) };
        assert!(Floor::new(start, &mut |s| model(s)).taught.is_empty());
    }
}
