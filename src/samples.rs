//! What whisp has heard of your voice, and what it makes of it.
//!
//! Whoever speaks into this Mac is nearly always you, but not every time: a colleague tries it,
//! or talks louder than you while your key is down. So no single recording decides. Each
//! finished one leaves one sample (numbers describing a voice, never audio), and your print is
//! the voice most samples share, heard on more than one occasion. Whoever drops in once is
//! outvoted, and a wrong start puts itself right.
//!
//! The samples are kept in my-voice.json; the print is worked out from them each time, so there
//! is no old verdict to undo. Plain arithmetic, tested without the voice model.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::agent::owner::{likeness, Print, NOT_THEM};
use crate::voices::{normalized, Voice, Voices};

/// Two samples at least this alike (`owner::likeness`) are one person's. Of 104 people in
/// simulated offices, 1 pair of samples in 5 from the same person fell under it, and 1 in 200
/// from two people reached it.
const AGREE: f32 = 0.70;
/// Samples within this many seconds of the first are one occasion: someone trying whisp out at
/// your desk is one, however often they speak.
const OCCASION_S: i64 = 30 * 60;
/// More from one occasion says nothing new.
const PER_OCCASION: usize = 4;
/// Samples kept.
const MOST: usize = 24;
/// The newest are always kept, so a change shows.
const NEWEST: usize = 4;
/// One long dictation doesn't outweigh the rest of a print.
const WEIGHT_S: f32 = 6.0;
/// A print needs this much speech in all, and more than the second doesn't make it any better.
const ENOUGH_S: f32 = 8.0;
const PLENTY_S: f32 = 30.0;

/// Samples an older whisp needs to see before it trusts a print in voices.json, and what a print
/// given to it counts for there: trusted, and not swept away by the next few dictations.
const OLDER_TRUSTS: u32 = 3;
const GIVEN_SAMPLES: u32 = 10;

/// A microphone that hears you at least this much like the others do needs no print of its own.
/// A headset on a line of telephone quality does: it changes a voice so much (0.6 against the
/// Mac's own microphone, where a good headset has 0.9) that a print from elsewhere misses it.
const SAME_MIC: f32 = 0.85;

/// How sure whisp is of your voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum State {
    /// Nothing heard yet.
    #[default]
    None,
    /// Heard, but not often enough to say which voice is yours.
    Learning,
    /// Probably yours. Good for telling that someone is you, never that they aren't.
    Likely,
    /// Yours: read aloud, or heard often enough. Only now may other voices be dropped.
    Sure,
}

/// What whisp knows of your voice.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Known {
    pub state: State,
    /// Your prints, none before `Likely`. A voice is yours when it is like any of them.
    pub prints: Vec<Print>,
    /// Recordings that agree, of all that were heard.
    pub agree: usize,
    pub heard: usize,
    /// The microphones they were heard on.
    pub mics: Vec<String>,
}

impl Known {
    /// How sure whisp is on one microphone: on one that never heard you, likely at best. An
    /// empty name is any microphone.
    pub fn on(&self, mic: &str) -> State {
        let heard_here = mic.is_empty() || self.mics.iter().any(|m| m.is_empty() || m == mic);
        if heard_here { self.state } else { self.state.min(State::Likely) }
    }
}

/// How a sample was spoken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// Reading aloud to teach whisp.
    Read,
    /// The print an older whisp had learnt, by looser rules: one sample among the others.
    Older,
    /// While holding the key: whoever holds it is speaking.
    Held,
    /// The opening words after a tap.
    Tapped,
    /// The opening words after the wake phrase, which a neighbour can say too.
    Called,
}

/// One recording's voice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// When, in seconds since 1970.
    pub at: i64,
    pub how: How,
    /// The microphone's name, empty when it isn't known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mic: String,
    /// Seconds of speech behind it.
    pub speech_s: f32,
    pub voice: Vec<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Samples {
    /// The voice model the numbers come from: another model's can't be compared.
    pub model: String,
    pub samples: Vec<Sample>,
    /// The prints last seen in voices.json, where older versions look for them. Others there
    /// mean an older whisp has been at work since.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub given: Vec<Vec<f32>>,
}

pub fn path() -> PathBuf {
    crate::config::data_dir().join("my-voice.json")
}

/// The voice most samples share.
#[derive(Debug, Clone, PartialEq)]
pub struct Shared {
    pub print: Print,
    /// Samples that agree, how many of them with the key held, and on how many occasions.
    pub agree: usize,
    pub by_hand: usize,
    pub occasions: usize,
    /// All the samples there were to choose from.
    pub heard: usize,
    pub mics: Vec<String>,
}

impl Shared {
    /// Whether this is you: most of what was heard, on two occasions or more. A held key says
    /// more than the wake phrase, which a neighbour can say too.
    pub fn state(&self) -> State {
        let most = self.agree >= 3 && self.occasions >= 2 && 2 * self.agree > self.heard && self.print.speech_s >= ENOUGH_S;
        let by_hand = self.agree >= 4 && self.by_hand >= 2;
        let often = self.agree >= 8 && self.occasions >= 3 && 10 * self.agree >= 6 * self.heard;
        match most {
            false => State::Learning,
            true if by_hand || often => State::Sure,
            true => State::Likely,
        }
    }
}

impl Samples {
    /// What is kept, for the voice model in use (None: whichever it was).
    pub fn load_from(path: &Path, model: Option<&str>) -> Self {
        let kept: Option<Self> = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok());
        kept.filter(|s| model.is_none_or(|m| m == s.model)).unwrap_or(Self { model: model.unwrap_or_default().to_owned(), ..Default::default() })
    }

    /// Written beside the old file and moved over it, so a crash never leaves half a file.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let new = path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_string(self)?).with_context(|| format!("writing {}", new.display()))?;
        std::fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))
    }

    /// Takes in what an older whisp left in voices.json: before this version came, or after a
    /// while back on the older one. Its print may be a colleague's, so it gets one vote, unless
    /// it was read aloud to it.
    pub fn take_in(&mut self, voices: &Voices) {
        let Some(me) = &voices.me else {
            if !self.given.is_empty() {
                // The older one was told to forget it.
                *self = Self { model: std::mem::take(&mut self.model), ..Default::default() };
            }
            return;
        };
        let there: Vec<Vec<f32>> = std::iter::once(me).chain(&voices.me_more).map(|v| v.embedding.clone()).collect();
        if me.samples < OLDER_TRUSTS || there == self.given {
            return;
        }
        // Nothing but reading aloud gave an older whisp a print for a second microphone.
        let taught = there.len() > 1 && there.get(1..) != self.given.get(1..);
        let how = if taught { How::Read } else { How::Older };
        self.samples.retain(|s| s.how != how);
        for voice in there.iter().take(if taught { there.len() } else { 1 }) {
            self.add(Sample { at: 0, how, mic: String::new(), speech_s: PLENTY_S, voice: voice.clone() });
        }
        self.given = there;
    }

    /// Puts your print where an older whisp finds it, once it is surely yours. Until then what
    /// it had there stays.
    pub fn give(&mut self, voices: &mut Voices) -> bool {
        let known = self.known();
        if known.state != State::Sure {
            return false;
        }
        self.given = known.prints.into_iter().map(|p| p.voice).collect();
        let mut prints = self.given.iter().map(|p| Voice { embedding: p.clone(), samples: GIVEN_SAMPLES });
        voices.me = prints.next();
        voices.me_more = prints.collect();
        true
    }

    /// What all of it says.
    pub fn known(&self) -> Known {
        let (read, heard): (Vec<&Sample>, Vec<&Sample>) = self.samples.iter().partition(|s| s.how == How::Read);
        // One vote over every microphone, and one for each, in case it hears you differently.
        let mut votes: Vec<Shared> = shared(&heard).into_iter().collect();
        let mics: BTreeSet<&str> = heard.iter().map(|s| s.mic.as_str()).collect();
        if mics.len() > 1 {
            votes.extend(mics.iter().filter_map(|m| shared(&heard.iter().copied().filter(|s| s.mic == **m).collect::<Vec<_>>())));
        }
        votes.sort_by_key(|v| std::cmp::Reverse((v.state(), v.agree)));

        let mut known = Known { state: votes.first().map_or(State::None, Shared::state), heard: heard.len(), ..Default::default() };
        known.agree = votes.first().map_or(0, |v| v.agree);
        for s in read {
            known.state = State::Sure;
            known.prints.push(Print { voice: s.voice.clone(), speech_s: s.speech_s });
            known.mics.push(s.mic.clone());
        }
        for v in votes.into_iter().filter(|v| v.state() >= State::Likely) {
            let alike = known.prints.iter().map(|p| likeness(&v.print.voice, v.print.speech_s, p)).max_by(f32::total_cmp);
            if alike.is_some_and(|a| a < NOT_THEM) {
                continue; // somebody else, at another microphone
            }
            known.mics.extend(v.mics);
            if alike.is_none_or(|a| a < SAME_MIC) {
                known.prints.push(v.print);
            }
        }
        known
    }

    /// Whether another sample at this moment would add anything.
    pub fn wants(&self, at: i64) -> bool {
        self.samples.iter().filter(|s| (0..OCCASION_S).contains(&(at - s.at))).count() < PER_OCCASION
    }

    /// Adds a sample. When there are too many, of the two closest in time the older one goes: a
    /// burst thins out first and the past stays spread over days.
    pub fn add(&mut self, sample: Sample) {
        self.samples.push(Sample { voice: normalized(&sample.voice), ..sample });
        self.samples.sort_by_key(|s| s.at);
        while self.samples.len() > MOST {
            let spare = |i: &usize| !matches!(self.samples[*i].how, How::Read | How::Older);
            let crowded = (0..self.samples.len() - NEWEST).filter(spare).min_by_key(|&i| self.samples[i + 1].at - self.samples[i].at);
            self.samples.remove(crowded.unwrap_or(0));
        }
    }
}

fn occasions(samples: &[&Sample]) -> usize {
    let mut at: Vec<i64> = samples.iter().map(|s| s.at).collect();
    at.sort_unstable();
    let mut first = None;
    at.iter()
        .filter(|&&t| {
            let new = first.is_none_or(|f| t - f > OCCASION_S);
            if new {
                first = Some(t);
            }
            new
        })
        .count()
}

/// The middle of some samples.
fn print_of(samples: &[&Sample]) -> Print {
    let mut sum = vec![0.0; samples.first().map_or(0, |s| s.voice.len())];
    for s in samples {
        for (a, b) in sum.iter_mut().zip(&s.voice) {
            *a += b * s.speech_s.min(WEIGHT_S);
        }
    }
    Print { voice: normalized(&sum), speech_s: samples.iter().map(|s| s.speech_s).sum::<f32>().min(PLENTY_S) }
}

/// The voice heard on most occasions, and most often.
fn shared(all: &[&Sample]) -> Option<Shared> {
    let like = |p: &Print| all.iter().copied().filter(|s| likeness(&s.voice, s.speech_s, p) >= AGREE).collect::<Vec<_>>();
    let mut group = all
        .iter()
        .map(|s| like(&Print { voice: s.voice.clone(), speech_s: s.speech_s }))
        .max_by_key(|g| (occasions(g), g.len()))?;
    // The one it was found from may lie at the edge: look again from the middle.
    for _ in 0..2 {
        let again = like(&print_of(&group));
        if again.is_empty() {
            break;
        }
        group = again;
    }
    (!group.is_empty()).then(|| Shared {
        print: print_of(&group),
        agree: group.len(),
        by_hand: group.iter().filter(|s| s.how == How::Held).count(),
        occasions: occasions(&group),
        heard: all.len(),
        mics: group.iter().filter(|s| s.how != How::Older).map(|s| s.mic.clone()).collect::<BTreeSet<_>>().into_iter().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60;

    /// A voice at some angle: two people are 90 degrees apart, one person's samples a few.
    fn said(at: i64, how: How, degrees: f32) -> Sample {
        let (a, b) = (degrees.to_radians().cos(), degrees.to_radians().sin());
        Sample { at, how, mic: "Mac".into(), speech_s: 4.0, voice: vec![a, b] }
    }

    fn heard(samples: &[(i64, f32)]) -> Samples {
        let mut s = Samples::default();
        for &(at, degrees) in samples {
            s.add(said(at, How::Held, degrees));
        }
        s
    }

    /// Where the first print points; none while it is still learning.
    fn yours(s: &Samples) -> Option<f32> {
        let known = s.known();
        assert_eq!(known.prints.is_empty(), known.state < State::Likely);
        known.prints.first().map(|p| p.voice[1].atan2(p.voice[0]).to_degrees())
    }

    #[test]
    fn the_voice_most_recordings_share_is_yours() {
        let mut s = heard(&[(0, 5.0), (60, -5.0), (120, 0.0), (180, 0.0)]);
        assert_eq!((s.known().state, yours(&s)), (State::Learning, None), "one occasion could be anyone");
        s.add(said(DAY, How::Held, 90.0));
        assert_eq!(s.known().state, State::Learning);
        s.add(said(DAY + 60, How::Held, 0.0));
        assert_eq!((s.known().state, s.known().agree, s.known().heard), (State::Sure, 5, 6));
        assert!(yours(&s).unwrap().abs() < 2.0);
    }

    #[test]
    fn a_colleague_trying_whisp_out_once_is_outvoted() {
        let mut s = heard(&[(0, 90.0), (60, 88.0), (120, 92.0), (180, 90.0)]);
        for i in 1..6 {
            s.add(said(i * DAY, How::Held, 0.0));
            assert!(yours(&s).is_none_or(|d| d < 10.0), "never the colleague's, day {i}");
        }
        assert_eq!(s.known().state, State::Sure);
    }

    #[test]
    fn the_wake_phrase_alone_takes_longer_to_be_sure() {
        let mut s = Samples::default();
        assert_eq!(s.known(), Known::default());
        let states: Vec<State> = (0..8)
            .map(|i| {
                s.add(said(i * DAY, How::Called, 0.0));
                s.known().state
            })
            .collect();
        assert_eq!((states[1], states[2], states[6], states[7]), (State::Learning, State::Likely, State::Likely, State::Sure));
    }

    fn older(degrees: f32, samples: u32) -> Voices {
        Voices { me: Some(Voice { embedding: said(0, How::Older, degrees).voice, samples }), ..Default::default() }
    }

    #[test]
    fn a_print_from_an_older_whisp_is_believed_once_recordings_agree() {
        let mut s = Samples::default();
        s.take_in(&older(0.0, 40));
        assert_eq!(s.known().state, State::Learning);
        for (i, state) in [State::Learning, State::Likely, State::Sure].into_iter().enumerate() {
            s.add(said(DAY + i as i64, How::Held, 5.0));
            assert_eq!(s.known().state, state, "after {} dictations", i + 1);
        }
    }

    #[test]
    fn a_colleagues_print_from_an_older_whisp_never_counts_as_you() {
        let mut s = Samples::default();
        s.take_in(&older(90.0, 40));
        for i in 1..6 {
            s.add(said(i * DAY, How::Held, 0.0));
            assert!(yours(&s).is_none_or(|d| d < 10.0), "day {i}");
        }
        assert_eq!(s.known().state, State::Sure);
    }

    #[test]
    fn a_voice_read_aloud_to_an_older_whisp_stays_sure() {
        let mut s = Samples::default();
        s.take_in(&Voices { me_more: vec![Voice { embedding: said(0, How::Read, 20.0).voice, samples: 10 }], ..older(0.0, 12) });
        assert_eq!((s.known().state, s.known().prints.len()), (State::Sure, 2));
        // Two prints given by this whisp are not a reading, even once the older one has changed the first.
        let mut s = heard(&[(0, 0.0), (DAY, 0.0), (2 * DAY, 0.0), (3 * DAY, 0.0)]);
        for i in 4..8 {
            s.add(Sample { mic: "Headset".into(), ..said(i * DAY, How::Held, 65.0) });
        }
        let mut voices = Voices::default();
        assert!(s.give(&mut voices) && voices.me_more.len() == 1);
        voices.me = older(12.0, 11).me;
        s.take_in(&voices);
        let count = |how: How| s.samples.iter().filter(|s| s.how == how).count();
        assert_eq!((count(How::Read), count(How::Older)), (0, 1));
    }

    #[test]
    fn going_back_a_version_loses_nothing() {
        let mut voices = older(90.0, 40);
        voices.learn("Asha", &[0.6, 0.8]);
        let mut s = Samples::default();
        s.take_in(&voices);
        assert!(!s.give(&mut voices), "still learning: the older print stays where it was");
        for i in 1..6 {
            s.add(said(i * DAY, How::Held, 0.0));
        }
        assert!(s.give(&mut voices));
        let me = voices.me.clone().unwrap();
        assert!(me.embedding[0] > 0.99 && me.samples >= OLDER_TRUSTS && voices.voices.contains_key("Asha"));
        // Seen again it is nothing new; changed by an older whisp it is one voice among ours.
        let before = s.clone();
        s.take_in(&voices);
        assert_eq!(s, before);
        s.take_in(&older(80.0, 11));
        assert_eq!((s.samples.len(), s.known().state), (before.samples.len(), State::Sure));
        assert!(yours(&s).unwrap() < 10.0);
        // An older whisp told to forget your voice means this one too.
        s.take_in(&Voices::default());
        assert_eq!(s.known(), Known::default());
    }

    #[test]
    fn a_voice_read_aloud_is_sure_at_once_and_stays() {
        let mut s = Samples::default();
        s.add(said(0, How::Read, 0.0));
        assert_eq!((s.known().state, s.known().prints.len()), (State::Sure, 1));
        for i in 1..30 {
            s.add(said(i * DAY, How::Held, 60.0));
        }
        assert_eq!((s.known().state, s.known().prints.len(), s.samples[0].how), (State::Sure, 2, How::Read), "both ways of speaking are you");
    }

    #[test]
    fn a_microphone_that_hears_you_differently_gets_its_own_print() {
        let headset = |at: i64, degrees: f32| Sample { mic: "Headset".into(), ..said(at, How::Held, degrees) };
        let mut s = heard(&[(0, 0.0), (DAY, 0.0), (2 * DAY, 0.0), (3 * DAY, 0.0)]);
        assert_eq!((s.known().on("Mac"), s.known().on("Headset"), s.known().on("")), (State::Sure, State::Likely, State::Sure));
        for i in 4..8 {
            s.add(headset(i * DAY, 65.0));
        }
        // Half and half: neither has most of all recordings, each has most of its microphone's.
        let known = s.known();
        assert_eq!((known.on("Mac"), known.on("Headset"), known.prints.len()), (State::Sure, State::Sure, 2));
        // One as good as the Mac's own needs none, and somebody else's headset gets none.
        let mut same = heard(&[(0, 0.0), (DAY, 0.0), (2 * DAY, 0.0), (3 * DAY, 0.0), (4 * DAY, 0.0)]);
        let mut other = same.clone();
        for i in 5..9 {
            same.add(headset(i * DAY, 10.0));
            other.add(headset(i * DAY, 90.0));
        }
        assert_eq!((same.known().on("Headset"), same.known().prints.len()), (State::Sure, 1));
        assert_eq!((other.known().on("Headset"), other.known().prints.len()), (State::Likely, 1));
    }

    #[test]
    fn one_occasion_gives_only_a_few_samples() {
        let s = heard(&[(0, 0.0), (60, 0.0), (120, 0.0), (180, 0.0)]);
        assert!(!s.wants(240) && s.wants(OCCASION_S));
    }

    #[test]
    fn too_many_thin_out_where_they_are_closest_together() {
        let mut s = heard(&(0..MOST as i64).map(|i| (i * DAY, 0.0)).collect::<Vec<_>>());
        for i in 0..4 {
            s.add(said(30 * DAY + i * 60, How::Held, 90.0));
        }
        assert_eq!(s.samples.len(), MOST);
        for i in 1..5 {
            s.add(said((30 + i) * DAY, How::Held, 0.0));
        }
        let burst = s.samples.iter().filter(|s| (30 * DAY..31 * DAY).contains(&s.at)).count();
        assert!(s.samples.len() == MOST && burst <= 1, "{burst}");
        assert!(s.samples[0].at < 7 * DAY, "the past stays");
    }

    #[test]
    fn a_print_is_the_middle_of_its_samples_and_a_long_one_counts_like_the_rest() {
        let mut s = heard(&[(0, 0.0), (DAY, 0.0)]);
        s.add(Sample { speech_s: 60.0, ..said(2 * DAY, How::Held, 20.0) });
        let shared = shared(&s.samples.iter().collect::<Vec<_>>()).unwrap();
        let degrees = shared.print.voice[1].atan2(shared.print.voice[0]).to_degrees();
        assert!(degrees < 10.0, "{degrees}");
        assert_eq!(shared.print.speech_s, PLENTY_S);
    }

    #[test]
    fn samples_survive_a_restart_but_not_another_voice_model() {
        let p = std::env::temp_dir().join(format!("whisp-samples-{}.json", std::process::id()));
        let mut s = Samples { model: "a.onnx".into(), ..Default::default() };
        s.add(said(7, How::Called, 30.0));
        s.save_to(&p).unwrap();
        assert_eq!(Samples::load_from(&p, Some("a.onnx")), s);
        assert_eq!(Samples::load_from(&p, None), s, "asked without the voice model at hand");
        assert_eq!(Samples::load_from(&p, Some("b.onnx")).samples, []);
        std::fs::write(&p, "{ half a fi").unwrap();
        assert_eq!(Samples::load_from(&p, Some("a.onnx")).samples, []);
        std::fs::remove_file(p).unwrap();
    }
}
