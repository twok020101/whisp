//! Whose request it is.
//!
//! In an office the microphone hears colleagues about as well as the person at the Mac, and most
//! people never recorded a voiceprint. But everyone who asks for something says something first:
//! the wake phrase, or the opening words after a key press. That moment is a sample of their
//! voice in this very room, on this very microphone, and what was heard just before it is a
//! sample of who else is talking. `Owner` keeps both for as long as the request and its task last.
//!
//! Short samples compare worse than long ones, for everybody alike: one second against one second
//! of the same person scores about 0.45, ten against ten about 0.9. `expected` is that curve, and
//! a likeness is the score divided by it, so one bar fits every length. The curve and the bars
//! were fitted on 58 people heard through simulated rooms with the CAM++ model whisp uses.
//!
//! Plain arithmetic on what the voice model returns, so it is tested without the model.

use crate::voices::cosine;

/// A likeness from here on is this person.
pub const THEM: f32 = 0.60;
/// Under this it is somebody else. In between nobody can tell yet: listen on.
pub const NOT_THEM: f32 = 0.40;
/// A sample is only added to someone's print when it is this much like it.
pub const GROW: f32 = 0.80;
/// More of a voice than this doesn't make its print any better.
const PLENTY_S: f32 = 30.0;

/// A voice, and how many seconds of speech it was heard for.
#[derive(Debug, Clone, PartialEq)]
pub struct Print {
    pub voice: Vec<f32>,
    pub speech_s: f32,
}

/// Whether some sound is the owner's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Is {
    Them,
    Unsure,
    Another,
}

/// What the same person scores on average, with `a` and `b` seconds of speech compared.
pub fn expected(a: f32, b: f32) -> f32 {
    const LENGTH: f32 = 1.30;
    1.01 / ((1.0 + LENGTH / a.max(0.1)) * (1.0 + LENGTH / b.max(0.1))).sqrt()
}

/// How alike a voice heard for `speech_s` seconds and a print are: about 1 for the same person,
/// about 0 for two people.
pub fn likeness(voice: &[f32], speech_s: f32, print: &Print) -> f32 {
    cosine(voice, &print.voice) / expected(speech_s, print.speech_s)
}

/// Whose request it is, and who else was talking in the room when it began.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Owner {
    /// The owner: this request's own sample first, then prints learnt over days.
    pub them: Vec<Print>,
    /// Other voices heard before the request began.
    pub room: Vec<Print>,
}

impl Owner {
    /// The owner's best likeness, and the best of anyone else in the room.
    pub fn compare(&self, voice: &[f32], speech_s: f32) -> (Option<f32>, Option<f32>) {
        let best = |prints: &[Print]| prints.iter().map(|p| likeness(voice, speech_s, p)).max_by(f32::total_cmp);
        (best(&self.them), best(&self.room))
    }

    /// Whether this voice, heard for `speech_s` seconds, is the owner's.
    pub fn is(&self, voice: &[f32], speech_s: f32) -> Is {
        match self.compare(voice, speech_s) {
            (Some(them), room) if them >= THEM && room.is_none_or(|r| them >= r) => Is::Them,
            (Some(them), _) if them < NOT_THEM => Is::Another,
            _ => Is::Unsure,
        }
    }

    /// Adds a sample to this request's own print when it is surely the same voice.
    pub fn grow(&mut self, voice: &[f32], speech_s: f32) -> bool {
        let Some(own) = self.them.first_mut() else { return false };
        if likeness(voice, speech_s, own) < GROW {
            return false;
        }
        let (a, b) = (own.speech_s, speech_s);
        let unit = |v: &[f32]| crate::voices::normalized(v);
        let (old, new) = (unit(&own.voice), unit(voice));
        own.voice = unit(&old.iter().zip(&new).map(|(o, n)| o * a + n * b).collect::<Vec<_>>());
        own.speech_s = (a + b).min(PLENTY_S);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(degrees: f32) -> Vec<f32> {
        vec![degrees.to_radians().cos(), degrees.to_radians().sin()]
    }

    fn print(degrees: f32, speech_s: f32) -> Print {
        Print { voice: at(degrees), speech_s }
    }

    #[test]
    fn short_samples_are_expected_to_score_lower() {
        assert!((0.40..0.48).contains(&expected(1.0, 1.0)));
        assert!((0.85..0.95).contains(&expected(10.0, 10.0)));
        // The same score means more when less was heard.
        let short = likeness(&at(70.0), 1.0, &print(0.0, 1.5));
        let long = likeness(&at(70.0), 8.0, &print(0.0, 20.0));
        assert!(short > THEM && long < NOT_THEM, "{short} {long}");
    }

    #[test]
    fn someone_heard_before_the_request_is_not_its_owner() {
        let owner = Owner { them: vec![print(0.0, 1.5)], room: vec![print(80.0, 5.0)] };
        assert_eq!(owner.is(&at(10.0), 1.5), Is::Them);
        assert_eq!(owner.is(&at(80.0), 1.5), Is::Another);
        // Something like both is nobody's for sure.
        assert_eq!(owner.is(&at(50.0), 1.5), Is::Unsure);
    }

    #[test]
    fn with_nothing_to_compare_nobody_can_tell() {
        assert_eq!(Owner::default().is(&at(0.0), 2.0), Is::Unsure);
    }

    #[test]
    fn the_print_grows_only_from_the_same_voice() {
        let mut owner = Owner { them: vec![print(0.0, 1.0)], room: vec![] };
        assert!(!owner.grow(&at(75.0), 1.0));
        assert!(owner.grow(&at(20.0), 1.0));
        assert_eq!(owner.them[0].speech_s, 2.0);
        assert!((cosine(&owner.them[0].voice, &at(10.0)) - 1.0).abs() < 1e-4, "half way between");
    }
}
