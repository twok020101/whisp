//! What the microphone hears without anybody calling whisp: words said over its voice.
//!
//! Three questions, from cheap to dear, and most sound ends at the first or second: is somebody
//! speaking near the Mac (level and pitch), is it the person whose request this is (the voice
//! model, about 15 ms a look), and what did they say (the big Whisper model, once). What the
//! words then may do is not decided here (`meant.rs`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::meant::{meant, Doing, How, Meant, Now};
use super::owner::{Is, Owner, Print};
use crate::audio::{self, WHISPER_RATE};
use crate::focus;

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

/// The owner's voice as this microphone heard it, and how loud it was.
#[derive(Debug, Clone, Default)]
struct Known {
    owner: Owner,
    level: Option<f32>,
}

/// What the session and its listeners tell each other.
#[derive(Default)]
pub struct Around {
    /// Whose request is being worked on.
    known: Mutex<Known>,
    /// The one who just asked for something, until it is clear that it was a request.
    asked: Mutex<Option<Known>>,
    /// A task runs, and nobody is on a call: a "stop" may come any moment.
    pub at_work: AtomicBool,
    /// When words were last heard that may have been a stop, but not surely.
    perhaps: Mutex<Option<Instant>>,
}

/// Said twice within this long, such words count.
const TWICE: Duration = Duration::from_secs(6);

/// This much quieter than the owner's request, a voice comes from further away. People get a
/// good deal quieter without moving, so it only makes a likely owner an unsure one.
const FURTHER: f32 = 0.35;
/// At least this much of the owner's level is about as loud as they were.
const NEAR: f32 = 0.5;

impl Around {
    /// Someone called whisp: `words` are the first ones they said (16 kHz), `prints` what is
    /// known of the user's voice from before.
    pub fn asks(&self, words: &[f32], prints: Option<Vec<Vec<f32>>>) {
        let mut known = Known::default();
        let words = opening(words);
        if let Some(voice) = crate::myvoice::get().and_then(|m| m.voice(words)) {
            known.owner.them.push(Print { voice, speech_s: speech_s(words) });
            known.level = Some(loudness(words));
        }
        // Learnt over many recordings: as good as half a minute of speech.
        known.owner.them.extend(prints.into_iter().flatten().map(|voice| Print { voice, speech_s: 30.0 }));
        *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = Some(known);
    }

    /// What they went on to say after the name: more of their voice, if it is still them.
    pub fn more(&self, words: &[f32]) {
        let words = opening(words);
        let Some(voice) = crate::myvoice::get().and_then(|m| m.voice(words)) else { return };
        if let Some(known) = self.asked.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            known.owner.grow(&voice, speech_s(words));
        }
    }

    /// The next words came without a call: whoever called last, for nothing, isn't their owner.
    pub fn unasked(&self) {
        *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// What they said was a request, and is taken up now: from here on it is theirs.
    pub fn taken_up(&self) {
        if let Some(known) = self.asked.lock().unwrap_or_else(|e| e.into_inner()).take() {
            *self.known.lock().unwrap_or_else(|e| e.into_inner()) = known;
        }
    }

    /// Whether anybody's voice is known to compare with.
    pub fn knows(&self) -> bool {
        !self.known.lock().unwrap_or_else(|e| e.into_inner()).owner.them.is_empty() && crate::myvoice::get().is_some_and(|m| m.available())
    }

    /// Whether words nobody called whisp for are for it all the same, by what it is doing and
    /// whose voice they are in.
    pub fn for_whisp(&self, text: &str, voice: Is, names: &[String]) -> bool {
        if super::wake::strip(text, names).is_some() {
            return true;
        }
        let doing = if self.at_work.load(Ordering::Relaxed) { Doing::Working } else { Doing::Answering };
        let mut perhaps = self.perhaps.lock().unwrap_or_else(|e| e.into_inner());
        let again = perhaps.is_some_and(|at| at.elapsed() < TWICE);
        let what = meant(text, Now { doing, how: How::Unasked(voice), again });
        *perhaps = (what == Meant::Perhaps).then(Instant::now);
        !matches!(what, Meant::Nothing | Meant::NeedsName)
    }

    /// Whether some sound (16 kHz) is the owner's voice. None when nobody's is known.
    pub fn look(&self, sound: &[f32]) -> Option<Look> {
        let known = self.known.lock().unwrap_or_else(|e| e.into_inner()).clone();
        known.compare(crate::myvoice::get()?.voice(sound).as_deref(), sound)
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

/// The first words of a request: from where they start speaking, three seconds at most.
fn opening(words: &[f32]) -> &[f32] {
    let levels = focus::levels_of(&focus::high_passed(words));
    let bar = focus::percentile(&levels, 0.95) - 8.0;
    let from = levels.windows(3).position(|w| w.iter().all(|l| *l >= bar)).unwrap_or(0) * focus::FRAME;
    &words[from..(from + 3 * WHISPER_RATE as usize).min(words.len())]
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whose::tests::talk;

    #[test]
    fn a_likely_owner_from_far_away_is_unsure() {
        let voice = vec![1.0, 0.0];
        let known = Known { owner: Owner { them: vec![Print { voice: voice.clone(), speech_s: 1.5 }], room: vec![] }, level: Some(0.04) };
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
        let print = |x: f32| Known { owner: Owner { them: vec![Print { voice: vec![x], speech_s: 1.0 }], room: vec![] }, level: None };
        *around.asked.lock().unwrap() = Some(print(1.0));
        around.taken_up();
        // A false "hey wisp" from across the room, which came to nothing.
        *around.asked.lock().unwrap() = Some(print(2.0));
        assert_eq!(around.known.lock().unwrap().owner.them[0].voice, [1.0]);
        // "No, do this instead", said over it: the same person goes on.
        around.unasked();
        around.taken_up();
        assert_eq!(around.known.lock().unwrap().owner.them[0].voice, [1.0]);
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
}
