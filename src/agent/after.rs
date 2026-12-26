//! What comes after `Done`: whisp starts on the request, and keeps an ear open a moment longer.
//!
//! "Send Anita a message saying ... I'll be ten minutes late." In that pause nobody can tell that
//! more is coming, and to wait for it would slow every request for the sake of one in six. So
//! whisp acts at once, and puts it right when the user goes on:
//!
//! * **Maybe.** Someone talks who may be them. The task's next step and whisp's voice wait. That
//!   costs next to nothing, as the model thinks for a second or more before its first step, so
//!   what `Floor` believes is reason enough. A colleague holds the task up for `DOUBT` at most.
//! * **They go on.** A second of it sounds like them. All waits until they have finished. Then the
//!   whole request, both halves read in one go, takes the place of the half one.
//! * **Not a word more.** After `WINDOW` the microphone closes, and nobody noticed a thing.
//!
//! Without a voice model nobody is ever surely them: a colleague's words got into every fourth
//! request when a second of talk was taken for proof. Then the session closes the microphone at
//! `Done`, as it always did.
//!
//! As in `floor.rs` there is no clock here: time is the amount of sound heard.

use std::ops::Range;

use super::floor::{Floor, Now, Voice};
use super::owner::Owner;
use crate::audio::WHISPER_RATE;

const RATE: usize = WHISPER_RATE as usize;
/// How long after `Done` they may go on. Whoever thinks for longer calls whisp again.
const WINDOW: usize = RATE * 5 / 2;
/// How long the task waits for somebody who may be them, all in all.
const DOUBT: usize = RATE * 3 / 2;
/// They go on for sure once a second sounds this much more like them than like anyone else here.
const THEIRS: f32 = 0.2;
/// While they go on the words are read at least this often: a fan can sound like a whisper, but
/// it says nothing.
const UNREAD: usize = 2 * RATE;
/// They may have begun to go on this long before `Done`.
const LEAD: usize = RATE * 4 / 10;

/// What it means for the task that has begun.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Then {
    /// Nobody goes on. The task works as if nobody listened.
    Open,
    /// They may be going on: no new step, not a word from whisp.
    Maybe,
    /// They go on. As `Maybe`, and it may be shown.
    GoesOn,
    /// As `GoesOn`, and time to read `yours()`: they have probably finished.
    Read,
    /// `yours()` is the whole request: it takes the place of the half one. They may go on once
    /// more, so listen on with `again()`.
    Whole,
    /// That was all: close the microphone.
    Closed,
}

pub struct After {
    floor: Floor,
    /// The request at `Done`, and how many letters it has.
    half: Vec<Range<usize>>,
    letters: usize,
    /// Samples of the recording: at `Done`, up to where Whisper has read, up to where it found
    /// not a word more, and all.
    done: usize,
    read: usize,
    empty: usize,
    heard: usize,
    /// Somebody may be going on; it is surely them.
    maybe: bool,
    theirs: bool,
    /// Samples left to listen, and to wait for somebody who may not be them.
    open: usize,
    doubt: usize,
}

impl After {
    /// From a `Floor` that is `Done`, when its recording was `heard` samples long.
    pub fn new(floor: Floor, heard: usize) -> Self {
        let half = floor.yours();
        Self::from(floor, half, heard)
    }

    /// The same once more, after a `Whole`.
    pub fn again(self) -> Self {
        let half = self.yours();
        Self::from(self.floor, half, self.heard)
    }

    fn from(floor: Floor, half: Vec<Range<usize>>, heard: usize) -> Self {
        let (maybe, theirs) = (false, false);
        let (done, read, empty) = (heard, heard, heard);
        Self { floor, half, letters: 0, done, read, empty, heard, maybe, theirs, open: WINDOW, doubt: DOUBT }
    }

    /// The words of the request at `Done`, as soon as they are read.
    pub fn half(&mut self, text: &str) {
        self.letters = letters(text);
    }

    /// The next 100 ms of the recording.
    pub fn hear(&mut self, piece: &[f32], voice: Voice) {
        self.floor.hear(piece, voice);
        self.heard += piece.len();
        self.open = self.open.saturating_sub(piece.len());
        self.weigh();
        let theirs = self.floor.sounds_theirs().is_some_and(|by| by >= THEIRS);
        // Once the time is up nobody begins to go on, whatever the room sounds like.
        if self.maybe && theirs && !self.theirs && self.open > 0 {
            self.theirs = true;
            self.read = self.heard;
        }
        if self.maybe && !self.theirs {
            self.doubt = self.doubt.saturating_sub(piece.len());
        }
    }

    /// Whisper has read `yours()` as it was when the recording was `upto` samples long.
    pub fn words(&mut self, upto: usize, text: &str) {
        self.floor.words(upto, text);
        self.read = self.read.max(upto);
        if letters(text) <= self.letters {
            // Not a word more: what sounded like them was the room (a fan under a whisper), or
            // they have only just begun. The task has waited enough for a maybe.
            self.empty = self.empty.max(upto);
            self.theirs = false;
            self.doubt = 0;
        }
        self.weigh();
    }

    pub fn then(&self) -> Then {
        match self.floor.now() {
            Now::Done if self.theirs => Then::Whole,
            Now::Read if self.theirs => Then::Read,
            _ if self.theirs && self.heard - self.read >= UNREAD => Then::Read,
            _ if self.theirs => Then::GoesOn,
            _ if self.maybe && self.doubt > 0 => Then::Maybe,
            _ if self.open == 0 => Then::Closed,
            _ => Then::Open,
        }
    }

    /// The whole request: the first half as it was at `Done`, and what they said since. What
    /// lies between is not weighed again. Once they go on, `Floor` takes a colleague's words in
    /// their pause for theirs.
    pub fn yours(&self) -> Vec<Range<usize>> {
        let mut whole = self.half.clone();
        for r in self.since(self.done - LEAD.min(self.done)) {
            match whole.last_mut() {
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ => whole.push(r),
            }
        }
        whole
    }

    pub fn owner(&self) -> &Owner {
        self.floor.owner()
    }

    /// The stretches believed theirs from this sample on.
    fn since(&self, from: usize) -> impl Iterator<Item = Range<usize>> {
        self.floor.yours().into_iter().filter(move |r| r.end > from).map(move |r| r.start.max(from)..r.end)
    }

    /// How much they said that is new, as far as is believed.
    fn more(&self) -> usize {
        self.since(self.empty).map(|r| r.len()).sum()
    }

    fn weigh(&mut self) {
        let more = self.more() > 0;
        self.maybe = more && self.floor.now() != Now::Done;
        // What was taken for them, and then turned out not to be, doesn't count.
        self.theirs &= more;
    }
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

#[cfg(test)]
mod tests {
    use super::super::floor::{Opened, Start};
    use super::*;

    /// People here are tones, as in `floor.rs`: the pretend voice model tells them by the pitch.
    const OWNER: f32 = 300.0;
    const ANA: f32 = 500.0;
    const PIECE: usize = RATE / 10;
    /// Where the pause begins, and where `Done` comes in it, give or take a colleague.
    const PAUSE_S: f32 = 2.0;
    const DONE_S: f32 = 3.0;

    fn sound(seconds: f32, talk: &[(f32, f32, f32, f32)]) -> Vec<f32> {
        let mut seed = 7u32;
        let mut out: Vec<f32> = (0..(seconds * RATE as f32) as usize)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1 << 24) as f32 * 0.002 - 0.001
            })
            .collect();
        for &(who, db, from_s, to_s) in talk {
            let loud = 10f32.powf(db / 20.0) * 1.4;
            for i in (from_s * RATE as f32) as usize..((to_s * RATE as f32) as usize).min(out.len()) {
                let t = i as f32 / RATE as f32;
                let syllable = 0.25 + 0.75 * (std::f32::consts::PI * 4.0 * (t - from_s)).sin().abs();
                out[i] += loud * syllable * (std::f32::consts::TAU * who * t).sin();
            }
        }
        out
    }

    fn model(sound: &[f32]) -> Option<Vec<f32>> {
        let much = |who: f32| {
            let turn = |i: usize| std::f32::consts::TAU * who * i as f32 / RATE as f32;
            let (a, b) = sound.iter().enumerate().fold((0.0, 0.0), |(a, b), (i, s)| (a + s * turn(i).sin(), b + s * turn(i).cos()));
            f32::hypot(a, b)
        };
        Some(vec![much(OWNER), much(ANA)])
    }

    fn no_model(_: &[f32]) -> Option<Vec<f32>> {
        None
    }

    struct Played {
        /// What it meant for the task, moment by moment since `Done`.
        then: Vec<Then>,
        after: After,
    }

    /// "Send Asha a note", and then `more` is said by whoever. Whisper reads "that I'm late" only
    /// where the owner said so.
    fn play(more: &[(f32, f32, f32, f32)], model: fn(&[f32]) -> Option<Vec<f32>>) -> Played {
        let (before, wake) = (sound(10.0, &[(ANA, -42.0, 1.0, 6.0)]), sound(0.7, &[(OWNER, -30.0, 0.0, 0.7)]));
        let mic = sound(14.0, &[&[(OWNER, -30.0, 0.3, PAUSE_S)][..], more].concat());
        let went_on = more.iter().filter(|m| m.0 == OWNER && m.1 > -50.0).map(|m| m.2).fold(f32::MAX, f32::min);
        let text = |upto: usize| if upto as f32 / RATE as f32 > went_on + 0.5 { "send Asha a note that I'm late" } else { "send Asha a note" };
        let mut voice = model;
        let mut floor = Floor::new(Start { opened: Opened::Wake, before: &before, wake: &wake, prints: &[], owner: None }, &mut voice);
        let mut pieces = mic.chunks(PIECE);
        let mut heard = 0;
        while floor.now() != Now::Done {
            floor.hear(pieces.next().expect("never done"), &mut voice);
            heard += PIECE;
            if floor.now() == Now::Read {
                floor.words(heard, text(heard));
            }
        }
        assert!((heard as f32 / RATE as f32 - DONE_S).abs() < 0.6, "done at {heard}");
        let mut after = After::new(floor, heard);
        after.half(text(heard));
        let mut then = vec![];
        for piece in pieces {
            after.hear(piece, &mut voice);
            heard += PIECE;
            then.push(after.then());
            match after.then() {
                Then::Read => after.words(heard, text(heard)),
                Then::Whole | Then::Closed => break,
                _ => {}
            }
        }
        Played { then, after }
    }

    /// Seconds until the first moment like this.
    fn first(p: &Played, then: &[Then]) -> Option<f32> {
        p.then.iter().position(|t| then.contains(t)).map(|i| (i + 1) as f32 / 10.0)
    }

    fn held_s(p: &Played) -> f32 {
        p.then.iter().filter(|t| !matches!(t, Then::Open | Then::Closed)).count() as f32 / 10.0
    }

    /// Seconds of this stretch that belong to the request.
    fn kept(p: &Played, from_s: f32, to_s: f32) -> f32 {
        let (a, b) = ((from_s * RATE as f32) as usize, (to_s * RATE as f32) as usize);
        p.after.yours().iter().map(|r| r.end.min(b).saturating_sub(r.start.max(a))).sum::<usize>() as f32 / RATE as f32
    }

    #[test]
    fn nobody_notices_when_that_was_all() {
        let p = play(&[], model);
        assert_eq!((first(&p, &[Then::Closed]), held_s(&p)), (Some(2.5), 0.0));
    }

    #[test]
    fn what_they_add_after_a_pause_joins_the_request() {
        let p = play(&[(OWNER, -30.0, 3.6, 4.8)], model);
        assert!(first(&p, &[Then::Maybe, Then::GoesOn]).unwrap() < 3.6 - DONE_S + 1.0, "{:?}", p.then);
        assert!(first(&p, &[Then::Whole]).unwrap() < 4.8 - DONE_S + 2.0, "{:?}", p.then);
        assert!(kept(&p, 0.3, PAUSE_S) > 1.6 && kept(&p, 3.6, 4.8) > 1.0, "{:?}", p.after.yours());
    }

    #[test]
    fn a_colleague_in_their_pause_stays_out_of_it() {
        let p = play(&[(ANA, -36.0, 2.3, 3.4), (OWNER, -30.0, 3.7, 4.9)], model);
        assert_eq!(p.then.last(), Some(&Then::Whole), "{:?}", p.then);
        assert!(kept(&p, 2.3, 3.4) < 0.5 && kept(&p, 3.7, 4.9) > 1.0, "{:?}", p.after.yours());
    }

    #[test]
    fn a_colleague_as_loud_as_they_are_holds_the_task_up_for_a_moment_at_most() {
        for from_s in [2.5, 3.2, 4.0] {
            let p = play(&[(ANA, -30.0, from_s, 14.0)], model);
            assert_eq!(p.then.last(), Some(&Then::Closed), "{:?}", p.then);
            assert!(held_s(&p) <= 1.5, "{:?}", p.then);
        }
    }

    #[test]
    fn a_sound_like_their_voice_is_nothing_without_words() {
        // Whisper reads nothing in what is as soft as this.
        let p = play(&[(OWNER, -51.0, 3.0, 14.0)], model);
        assert_eq!(p.then.last(), Some(&Then::Closed), "{:?}", p.then);
        assert!(held_s(&p) < 5.5, "{:?}", p.then);
    }

    #[test]
    fn without_a_voice_model_nobody_is_surely_them() {
        let p = play(&[(OWNER, -30.0, 3.6, 5.1)], no_model);
        assert_eq!(p.then.last(), Some(&Then::Closed), "{:?}", p.then);
        assert!(held_s(&p) <= 1.5, "{:?}", p.then);
    }

    #[test]
    fn they_may_go_on_twice() {
        let mut p = play(&[(OWNER, -30.0, 3.6, 4.8)], model);
        p.after = p.after.again();
        assert_eq!(p.after.then(), Then::Open);
        let more = sound(6.0, &[(OWNER, -30.0, 0.5, 1.5)]);
        let mut then = vec![];
        for piece in more.chunks(PIECE) {
            p.after.hear(piece, &mut |s| model(s));
            then.push(p.after.then());
            if p.after.then() == Then::Whole {
                break;
            }
        }
        assert_eq!(then.last(), Some(&Then::Whole), "{then:?}");
        assert_eq!(p.after.yours().len(), 3, "{:?}", p.after.yours());
    }
}
