//! What the microphone hears without anybody calling whisp: words said over its voice, and
//! "stop" or "no, the other file" said while it works in silence.
//!
//! Three questions, from cheap to dear, and most sound ends at the first or second: is somebody
//! speaking near the Mac (level and pitch), is it the person whose request this is (the voice
//! model, about 15 ms a look), and what did they say (the big Whisper model, once). What the
//! words then may do is not decided here (`meant.rs`).
//!
//! Plain arithmetic on samples, so it is tested without a microphone; `wake.rs` feeds it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::meant::{self, Doing, How, Meant, Now};
use super::owner::{Is, Owner, Print};
use crate::audio::{self, WHISPER_RATE};
use crate::{focus, samples, whose};

/// Words nobody called whisp for, and whose voice they are in as far as it can be told.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    /// 16 kHz.
    pub sound: Vec<f32>,
    pub voice: Is,
    /// They have fallen silent again: this is all of it.
    pub over: bool,
}

/// How a voice compares with the owner's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub is: Is,
    /// About 1 for the owner, about 0 for others.
    pub like: f32,
    /// About as loud as the owner was when they asked, so it doesn't come from the next desk.
    pub near: bool,
}

/// Reads some words: what was said, if it is for whisp.
pub type Reader = Arc<dyn Fn(&Said) -> Option<String> + Send + Sync>;

/// The voice of whoever asked for something as this microphone heard it, and how loud it was. It
/// goes with their request: into the queue, through a stop and "carry on".
#[derive(Debug, Clone, Default)]
pub struct Known {
    owner: Owner,
    level: Option<f32>,
    /// How they asked and on which microphone: what whisp learns of the user's voice by.
    by: Option<(samples::How, String)>,
}

/// The voice model: what this sound's voice is like. None when it is too short or there is no
/// model on this Mac.
pub type VoiceModel = fn(&[f32]) -> Option<Vec<f32>>;

/// What the session and its listeners tell each other.
pub struct Around {
    pub voice: VoiceModel,
    /// Whether this Mac has it.
    pub hears_voices: fn() -> bool,
    /// Learns the user's voice from a request's.
    pub learn: fn(&Print, samples::How, &str),
    /// The room as it was before the last request (16 kHz), without whisp's own voice.
    pub room: Mutex<Vec<f32>>,
    /// Whose request is being worked on.
    known: Mutex<Known>,
    /// The one who just called it, until the session has their words.
    asked: Mutex<Option<Known>>,
    /// A task runs, and nobody is on a call: a "stop" may come any moment.
    pub at_work: AtomicBool,
    /// The last words that weren't sure enough to count, and when they were said.
    doubted: Mutex<Option<(Instant, String)>>,
}

/// Said again within this long, such words count.
const AGAIN: Duration = Duration::from_secs(6);

/// This much quieter than the owner's request, a voice comes from further away. People get a
/// good deal quieter without moving, so it only makes a likely owner an unsure one.
const FURTHER: f32 = 0.35;
/// At least this much of the owner's level is about as loud as they were.
const NEAR: f32 = 0.5;

impl Around {
    /// Someone asked for something, in these words (16 kHz, as loud as they were).
    pub fn asks(&self, owner: Owner, words: &[f32], by: Option<(samples::How, String)>) {
        *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = Some(Known { owner, level: Some(loudness(words)), by });
    }

    /// They had only said the name, and went on.
    pub fn goes_on(&self, owner: Owner) {
        if let Some(asked) = self.asked.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            asked.owner = owner;
        }
    }

    /// Whose turn it is: the owner of the request before, or whoever `called` just now.
    fn theirs(&self, called: bool) -> Known {
        let asked = if called { self.asked.lock().unwrap_or_else(|e| e.into_inner()).clone() } else { None };
        asked.unwrap_or_else(|| self.known.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    pub fn owner(&self, called: bool) -> Option<Owner> {
        Some(self.theirs(called).owner).filter(|o| !o.them.is_empty() || o.level.is_some())
    }

    /// Whoever called it with the words that have just been read.
    pub fn who_asked(&self) -> Option<Known> {
        self.asked.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// They only said the name, and what they say next is theirs too.
    pub fn still_asks(&self, who: Option<Known>) {
        *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = who;
    }

    /// Whose request is being worked on.
    pub fn whose(&self) -> Known {
        self.known.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// A request that was stopped goes on: it is still whose it was.
    pub fn belongs_to(&self, known: Known) {
        *self.known.lock().unwrap_or_else(|e| e.into_inner()) = known;
    }

    /// A request is taken up: from here on it is about the one who asked `by` calling. Whoever only
    /// called, for nothing or to change something, never gets here. None: the same person goes on.
    pub fn taken_up(&self, by: Option<Known>) {
        if let Some(known) = by {
            // Once per request, and only what this one brought: `by` is there when its own sample is.
            if let (Some((how, mic)), Some(print)) = (known.by.clone(), known.owner.them.first().cloned()) {
                let learn = self.learn;
                std::thread::spawn(move || learn(&print, how, &mic));
            }
            *self.known.lock().unwrap_or_else(|e| e.into_inner()) = known;
        }
    }

    /// Whether anybody's voice is known to compare with.
    pub fn knows(&self) -> bool {
        !self.known.lock().unwrap_or_else(|e| e.into_inner()).owner.them.is_empty() && (self.hears_voices)()
    }

    /// Whether words nobody called whisp for are for it all the same, by what it is doing and
    /// whose voice they are in.
    pub fn for_whisp(&self, text: &str, voice: Is, names: &[String]) -> bool {
        if super::wake::strip(text, names).is_some() {
            return true;
        }
        let doing = if self.at_work.load(Ordering::Relaxed) { Doing::Working } else { Doing::Answering };
        let how = How::Unasked(voice);
        let what = meant::meant(text, Now { doing, how, again: self.again(text), more: false });
        let counts = !matches!(what, Meant::Nothing | Meant::NeedsName);
        if !counts {
            self.doubt(text);
        }
        counts
    }

    /// Whether the same words were said moments ago, and weren't sure enough to count.
    pub fn again(&self, text: &str) -> bool {
        let doubted = self.doubted.lock().unwrap_or_else(|e| e.into_inner());
        doubted.as_ref().is_some_and(|(at, before)| at.elapsed() < AGAIN && meant::repeats(text, before))
    }

    /// Words that count only when they are said again.
    pub fn doubt(&self, text: &str) {
        *self.doubted.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), text.to_owned()));
    }

    /// Whether some sound (16 kHz) is the owner's voice. None when nobody's is known.
    pub fn look(&self, sound: &[f32]) -> Option<Look> {
        self.look_at(sound, false)
    }

    /// `look`, for a recording: `called` when only the name was said before it.
    pub fn look_at(&self, sound: &[f32], called: bool) -> Option<Look> {
        self.theirs(called).compare((self.voice)(sound).as_deref(), sound)
    }
}

impl Default for Around {
    fn default() -> Self {
        let voice = |sound: &[f32]| crate::myvoice::get()?.voice(sound);
        let hears_voices = || crate::myvoice::get().is_some_and(|m| m.available());
        // Tests share one process: a voice made up for one would be the user's in the next.
        let learn: fn(&Print, samples::How, &str) = if cfg!(test) { |_, _, _| {} } else { |print, how, mic| crate::myvoice::learn_print(print, how, mic, chrono::Local::now().timestamp()) };
        Self { voice, hears_voices, learn, room: Mutex::default(), known: Mutex::default(), asked: Mutex::default(), at_work: AtomicBool::default(), doubted: Mutex::default() }
    }
}

impl Known {
    /// `voice` is None when there is too little of it to compare: then only its level tells.
    fn compare(&self, voice: Option<&[f32]>, sound: &[f32]) -> Option<Look> {
        if self.owner.them.is_empty() {
            return None;
        }
        let heard_s = speech_s(sound);
        let loud = self.level.map(|l| loudness(sound) / l);
        let near = loud.is_some_and(|l| l >= NEAR);
        let Some(voice) = voice else { return Some(Look { is: Is::Unsure, like: 0.0, near }) };
        let is = match self.owner.is(voice, heard_s) {
            Is::Them if loud.is_some_and(|l| l < FURTHER) => Is::Unsure,
            is => is,
        };
        Some(Look { is, like: self.owner.compare(voice, heard_s).0?, near })
    }
}

/// How long somebody has been speaking in some sound that starts when they do. `owner.rs` expects
/// this much, with the short gaps between words in it.
fn speech_s(sound: &[f32]) -> f32 {
    sound.len() as f32 / WHISPER_RATE as f32
}

/// How loud a voice is while it speaks (RMS of its louder moments).
fn loudness(sound: &[f32]) -> f32 {
    let mut levels: Vec<f32> = sound.chunks(focus::FRAME).map(audio::rms).collect();
    levels.sort_by(f32::total_cmp);
    let loud = &levels[levels.len() * 3 / 4..];
    (loud.iter().map(|l| l * l).sum::<f32>() / loud.len().max(1) as f32).sqrt()
}

/// Frames of 100 ms.
const PER_S: usize = 10;
/// Quieter than this (RMS) is nobody at this Mac, unless the owner asked more quietly.
const LEAST: f32 = 0.003;
/// Speech stands this many times above the room's quiet moments.
const ABOVE_ROOM: f32 = 2.5;
/// Somebody nearer starts talking over somebody else: this much louder than the last second.
const RISE: f32 = 2.0;
/// The words are over after this many quiet frames, or as many this far under their loudest (in
/// an office it never gets quiet). "No, … the other file" stays in one piece.
const ENDED: usize = 5;
const FALLEN: f32 = 0.4;
/// Whose voice it is, asked after this many frames of it, and when the words are over. Less of
/// a real voice is hardly like itself.
const LOOKS: [usize; 3] = [8, 12, 18];
/// From here on "somebody else" is settled. A shorter word from close by may be the owner's all
/// the same.
const SURE: usize = 10;
/// The first look settles it for a voice this unlike the owner's.
const NOTHING_LIKE: f32 = 0.1;
/// Longer than this is a conversation, not a word to whisp.
const LONGEST: usize = 4 * PER_S;
/// Words that may be anybody's are read at most this often (frames).
const REST: usize = 3 * PER_S;
/// Kept from before the words, so their first sound is whole.
const BEFORE: usize = 3;
/// A frame whose sound repeats itself this well has a pitch, and a voice has it this often.
const VOICED_PEAK: f32 = 0.6;
const VOICED: f32 = 0.3;

/// Listens for the owner's few words while whisp works in silence.
pub struct Overhear {
    rate: u32,
    sound: VecDeque<f32>,
    levels: VecDeque<f32>,
    voice: Option<Voice>,
    rested: usize,
}

struct Voice {
    frames: usize,
    loudest: f32,
    low: usize,
    looks: usize,
    is: Is,
    near: bool,
    /// Somebody else's, or no voice at all.
    left: bool,
}

impl Overhear {
    pub fn new(rate: u32) -> Self {
        Self { rate: rate.max(1), sound: VecDeque::new(), levels: VecDeque::new(), voice: None, rested: REST }
    }

    /// Forgets what was heard.
    pub fn reset(&mut self) {
        self.sound.clear();
        self.levels.clear();
        self.voice = None;
    }

    /// Takes the next 100 ms at the microphone's rate. Gives the words once they are over, when
    /// they are short and may be the owner's.
    pub fn push(&mut self, frame: &[f32], who: &mut dyn FnMut(&[f32]) -> Option<Look>) -> Option<Said> {
        let level = audio::rms(frame);
        let (bar, before) = (self.bar(), self.last_second());
        self.rested += 1;
        self.levels.push_back(level);
        self.sound.extend(frame);
        let keep = LONGEST + 2 * PER_S;
        if self.levels.len() > keep {
            self.levels.pop_front();
            self.sound.drain(..frame.len().min(self.sound.len()));
        }
        // Somebody nearer than whoever is talking.
        let nearer = level > before * RISE && self.voice.as_ref().is_none_or(|v| v.left);
        if level > bar && (self.voice.is_none() || nearer) {
            self.voice = Some(Voice { frames: 0, loudest: 0.0, low: 0, looks: 0, is: Is::Unsure, near: false, left: false });
        }
        let v = self.voice.as_mut()?;
        v.frames += 1;
        v.loudest = v.loudest.max(level);
        v.low = if level <= bar || level < v.loudest * FALLEN { v.low + 1 } else { 0 };
        let (over, heard) = (v.low >= ENDED, v.frames - v.low);
        if !v.left && (LOOKS.get(v.looks).is_some_and(|at| heard >= *at && v.low == 0) || (over && heard >= 2)) {
            v.looks += 1;
            let (frames, low) = (v.frames, v.low);
            let sound = self.last(frames, low);
            let look = if has_pitch(&sound) { who(&sound) } else { None };
            let v = self.voice.as_mut()?;
            v.near = look.is_some_and(|l| l.near);
            match look {
                Some(l) if l.is == Is::Another && over && heard < LOOKS[0] && l.near => v.is = Is::Unsure,
                Some(l) if l.like < NOTHING_LIKE || (l.is == Is::Another && (heard >= SURE || over)) => v.left = true,
                Some(l) => v.is = l.is,
                None => v.left = true,
            }
        }
        let v = self.voice.as_ref()?;
        if !over {
            return None;
        }
        let (left, voice, near, frames, low) = (v.left, v.is, v.near, v.frames, v.low);
        self.voice = None;
        // Unsure words cost a reading only when they come from close by, and now and then.
        let worth_it = voice == Is::Them || (near && self.rested >= REST);
        if left || heard < 2 || heard > LONGEST || !worth_it {
            return None;
        }
        self.rested = 0;
        Some(Said { sound: self.last(frames + BEFORE, low - 1), voice, over: true })
    }

    /// The last `frames` without the `quiet` ones at their end (16 kHz).
    fn last(&self, frames: usize, quiet: usize) -> Vec<f32> {
        let n = self.rate as usize / PER_S;
        let end = self.sound.len().saturating_sub(quiet * n);
        let sound: Vec<f32> = self.sound.range(self.sound.len().saturating_sub(frames * n).min(end)..end).copied().collect();
        audio::resample(&sound, self.rate, WHISPER_RATE)
    }

    fn bar(&self) -> f32 {
        let mut l: Vec<f32> = self.levels.iter().rev().take(3 * PER_S).copied().collect();
        if l.is_empty() {
            return LEAST;
        }
        l.sort_by(f32::total_cmp);
        (l[l.len() / 10] * ABOVE_ROOM).max(LEAST)
    }

    /// How loud the last second was.
    fn last_second(&self) -> f32 {
        let l: Vec<f32> = self.levels.iter().rev().take(PER_S).map(|l| l * l).collect();
        (l.iter().sum::<f32>() / l.len().max(1) as f32).sqrt()
    }
}

/// Whether somebody speaks in it with a voice: no keyboard, door or breath. Only its louder
/// moments count, as between two keys a fan may hum.
fn has_pitch(sound: &[f32]) -> bool {
    let clean = focus::high_passed(sound);
    let levels = focus::levels_of(&clean);
    let bar = focus::percentile(&levels, 0.95) - 12.0;
    let loud: Vec<f32> = whose::voicing(&clean).into_iter().zip(levels).filter(|(_, l)| *l >= bar).map(|(v, _)| v).collect();
    loud.iter().filter(|v| **v > VOICED_PEAK).count() as f32 >= VOICED * loud.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whose::tests::talk;

    const RATE: usize = WHISPER_RATE as usize;

    /// What comes out of some sound, with when (seconds), and how often the voice was looked at.
    fn hears(sound: &[f32], who: impl Fn(&[f32]) -> Option<Look>) -> (Vec<(f32, Said)>, usize) {
        let (mut o, mut looks) = (Overhear::new(WHISPER_RATE), 0);
        let mut out = Vec::new();
        for (i, f) in sound.chunks_exact(RATE / PER_S).enumerate() {
            let said = o.push(f, &mut |s| {
                looks += 1;
                who(s)
            });
            out.extend(said.map(|s| ((i + 1) as f32 / PER_S as f32, s)));
        }
        (out, looks)
    }

    fn quiet(secs: f32) -> Vec<f32> {
        (0..(secs * RATE as f32) as usize).map(|i| if i % 7 < 3 { 0.0005 } else { -0.0005 }).collect()
    }

    fn then(parts: &[Vec<f32>]) -> Vec<f32> {
        parts.concat()
    }

    fn look(is: Is) -> Option<Look> {
        Some(Look { is, like: match is { Is::Them => 0.9, Is::Unsure => 0.5, Is::Another => 0.1 }, near: true })
    }

    #[test]
    fn a_word_from_the_owner_comes_out_as_soon_as_it_is_over() {
        let sound = then(&[quiet(2.0), talk(0.6, 0.06, 120.0), quiet(2.0)]);
        for is in [Is::Them, Is::Unsure] {
            let (said, _) = hears(&sound, |_| look(is));
            assert_eq!(said.len(), 1, "once");
            let (at, said) = &said[0];
            assert!(*at < 3.25, "half a second after the word: {at}");
            let secs = said.sound.len() as f32 / RATE as f32;
            assert!((0.6..1.3).contains(&secs) && said.voice == is, "{secs} s");
        }
    }

    #[test]
    fn a_colleague_costs_a_few_looks_and_no_reading() {
        let sound = then(&[quiet(1.0), talk(9.0, 0.03, 180.0), quiet(1.0)]);
        let (said, looks) = hears(&sound, |_| look(Is::Another));
        assert!(said.is_empty());
        assert!(looks <= 12, "{looks} looks at 9 s of talk");
    }

    #[test]
    fn a_stop_over_a_colleague_who_goes_on_is_heard() {
        let mut sound = then(&[quiet(1.0), talk(7.0, 0.012, 180.0)]);
        for (s, w) in sound[4 * RATE..].iter_mut().zip(talk(0.6, 0.08, 120.0)) {
            *s += w;
        }
        let (said, _) = hears(&sound, |s| look(if loudness(s) > 0.015 { Is::Them } else { Is::Another }));
        assert_eq!(said.len(), 1);
        assert!((4.6..5.2).contains(&said[0].0), "{}", said[0].0);
    }

    #[test]
    fn a_conversation_is_no_word_to_whisp() {
        // The owner themselves, talking to someone for longer than a correction takes.
        let long: Vec<f32> = talk(1.2, 0.06, 120.0).into_iter().cycle().take(6 * RATE).collect();
        assert!(hears(&then(&[quiet(1.0), long, quiet(1.0)]), |_| look(Is::Them)).0.is_empty());
    }

    #[test]
    fn keys_and_doors_never_reach_the_voice_model() {
        let mut sound = quiet(6.0);
        let mut seed = 7u32;
        for k in 0..20 {
            for s in &mut sound[RATE + k * 4_000..][..900] {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *s = ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.3;
            }
        }
        let (said, looks) = hears(&sound, |_| look(Is::Them));
        assert!(said.is_empty() && looks == 0, "{looks}");
    }

    #[test]
    fn with_nothing_to_compare_it_stays_out() {
        let sound = then(&[quiet(1.0), talk(0.6, 0.06, 120.0), quiet(1.0)]);
        assert!(hears(&sound, |_| None).0.is_empty());
    }

    #[test]
    fn a_likely_owner_from_far_away_is_unsure() {
        let voice = vec![1.0, 0.0];
        let known = Known { owner: Owner { them: vec![Print { voice: voice.clone(), speech_s: 1.5 }], room: vec![], level: None }, level: Some(0.04), by: None };
        let near = talk(1.0, 0.08, 120.0);
        let far: Vec<f32> = near.iter().map(|x| x * 0.1).collect();
        let look = |voice: Option<&[f32]>, sound: &[f32]| known.compare(voice, sound).map(|l| (l.is, l.near));
        assert_eq!(look(Some(&voice), &near), Some((Is::Them, true)));
        assert_eq!(look(Some(&voice), &far), Some((Is::Unsure, false)));
        // A scrap too short to compare: by its level alone.
        assert_eq!((look(None, &near), look(None, &far)), (Some((Is::Unsure, true)), Some((Is::Unsure, false))));
        assert!(Known::default().compare(Some(&voice), &near).is_none(), "nobody to compare with");
    }

    #[test]
    fn the_owner_changes_only_when_a_request_is_taken_up() {
        let around = Around::default();
        let print = |x: f32| Some(Known { owner: Owner { them: vec![Print { voice: vec![x], speech_s: 1.0 }], room: vec![], level: None }, level: None, by: None });
        let owner = || around.whose().owner.them[0].voice[0];
        around.taken_up(print(1.0));
        // A false "hey wisp" from across the room, which came to nothing.
        around.still_asks(print(2.0));
        assert_eq!(owner(), 1.0);
        // "No, do this instead", said over it: the same person goes on.
        around.taken_up(None);
        assert_eq!(owner(), 1.0);
        let before = around.whose();
        around.taken_up(around.who_asked());
        assert_eq!(owner(), 2.0);
        around.belongs_to(before);
        assert_eq!(owner(), 1.0);
    }

    #[test]
    fn a_request_teaches_the_voice_it_was_asked_in_once() {
        static LEARNT: Mutex<Vec<(f32, String)>> = Mutex::new(Vec::new());
        let mut around = Around::default();
        around.learn = |print, _, mic| LEARNT.lock().unwrap().push((print.voice[0], mic.to_owned()));
        let asker = |x: f32, by| Some(Known { owner: Owner { them: vec![Print { voice: vec![x], speech_s: 1.0 }], room: vec![], level: None }, level: None, by });
        // Without a sample of its own (a yes, a tap in the middle) it teaches nothing.
        around.taken_up(asker(1.0, None));
        around.taken_up(asker(2.0, Some((samples::How::Called, "desk".to_owned()))));
        // The same request goes on after a stop.
        around.taken_up(None);
        around.belongs_to(around.whose());
        let soon = Instant::now() + Duration::from_secs(5);
        while LEARNT.lock().unwrap().is_empty() && Instant::now() < soon {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*LEARNT.lock().unwrap(), [(2.0, "desk".to_owned())]);
    }

    #[test]
    fn words_count_by_whose_they_are() {
        let around = Around::default();
        around.at_work.store(true, Ordering::Relaxed);
        let names = ["wisp".to_owned()];
        let counts = |text: &str, voice: Is| around.for_whisp(text, voice, &names);
        assert!(counts("Stop.", Is::Unsure) && counts("Ruko.", Is::Them));
        assert!(counts("No, the other file.", Is::Them));
        assert!(!counts("Did you see the match yesterday?", Is::Them));
        assert!(!counts("Stop.", Is::Another));
        assert!(counts("Wisp, what's the time?", Is::Unsure));
    }

    #[test]
    fn unsure_words_count_when_the_same_are_said_again() {
        let around = Around::default();
        around.at_work.store(true, Ordering::Relaxed);
        let names = ["hey wisp".to_owned()];
        // The voice check may be wrong about its own user.
        assert!(!around.for_whisp("Stop.", Is::Another, &names));
        assert!(!around.for_whisp("No.", Is::Another, &names), "other words are not the same said again");
        assert!(!around.for_whisp("Stop.", Is::Another, &names));
        assert!(around.for_whisp("Stop, stop.", Is::Another, &names));
    }
}
