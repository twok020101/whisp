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

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::agent::owner::{likeness, Print};
use crate::voices::normalized;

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

/// How a sample was spoken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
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
    /// Seconds of speech behind it.
    pub speech_s: f32,
    pub voice: Vec<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Samples {
    /// The voice model the numbers come from: another model's can't be compared.
    pub model: String,
    pub samples: Vec<Sample>,
}

pub fn path() -> PathBuf {
    crate::config::data_dir().join("my-voice.json")
}

/// The voice most samples share.
#[derive(Debug, Clone, PartialEq)]
pub struct Shared {
    pub print: Print,
    /// Samples that agree, how many of them after a key press, and on how many occasions.
    pub agree: usize,
    pub by_hand: usize,
    pub occasions: usize,
    /// All the samples there were to choose from.
    pub heard: usize,
}

impl Shared {
    /// Whether this is surely you: most of what was heard, on two occasions or more. A key press
    /// says more than the wake phrase, which a neighbour can say too.
    pub fn trusted(&self) -> bool {
        let most = self.agree >= 3 && self.occasions >= 2 && 2 * self.agree > self.heard && self.print.speech_s >= ENOUGH_S;
        let by_hand = self.agree >= 4 && self.by_hand >= 2;
        let often = self.agree >= 8 && self.occasions >= 3 && 10 * self.agree >= 6 * self.heard;
        most && (by_hand || often)
    }
}

impl Samples {
    /// What is kept, for the voice model in use.
    pub fn load_from(path: &Path, model: &str) -> Self {
        let kept: Option<Self> = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok());
        kept.filter(|s| s.model == model).unwrap_or(Self { model: model.to_owned(), samples: Vec::new() })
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
            let crowded = (0..self.samples.len() - NEWEST).min_by_key(|&i| self.samples[i + 1].at - self.samples[i].at);
            self.samples.remove(crowded.unwrap_or(0));
        }
    }

    /// The voice heard on most occasions, and most often.
    pub fn shared(&self) -> Option<Shared> {
        shared(&self.samples.iter().collect::<Vec<_>>())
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60;

    /// A voice at some angle: two people are 90 degrees apart, one person's samples a few.
    fn said(at: i64, how: How, degrees: f32) -> Sample {
        let (a, b) = (degrees.to_radians().cos(), degrees.to_radians().sin());
        Sample { at, how, speech_s: 4.0, voice: vec![a, b] }
    }

    fn heard(samples: &[(i64, f32)]) -> Samples {
        let mut s = Samples::default();
        for &(at, degrees) in samples {
            s.add(said(at, How::Held, degrees));
        }
        s
    }

    fn degrees(s: &Shared) -> f32 {
        s.print.voice[1].atan2(s.print.voice[0]).to_degrees()
    }

    #[test]
    fn the_voice_most_recordings_share_is_yours() {
        let s = heard(&[(0, 5.0), (DAY, 90.0), (2 * DAY, -5.0), (3 * DAY, 0.0)]).shared().unwrap();
        assert_eq!((s.agree, s.occasions), (3, 3));
        assert!(degrees(&s).abs() < 2.0, "{}", degrees(&s));
    }

    #[test]
    fn someone_trying_whisp_out_once_is_outvoted_by_two_visits_of_yours() {
        let demo = [(0, 90.0), (60, 88.0), (120, 92.0), (180, 90.0)];
        let mut s = heard(&demo);
        s.add(said(DAY, How::Held, 0.0));
        assert!(degrees(&s.shared().unwrap()) > 80.0, "one against four says nothing yet");
        s.add(said(2 * DAY, How::Held, 3.0));
        assert!(degrees(&s.shared().unwrap()) < 10.0);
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
        let s = s.shared().unwrap();
        assert!(degrees(&s) < 10.0, "{}", degrees(&s));
        assert_eq!(s.print.speech_s, PLENTY_S);
    }

    #[test]
    fn samples_survive_a_restart_but_not_another_voice_model() {
        let p = std::env::temp_dir().join(format!("whisp-samples-{}.json", std::process::id()));
        let mut s = Samples { model: "a.onnx".into(), ..Default::default() };
        s.add(said(7, How::Called, 30.0));
        s.save_to(&p).unwrap();
        assert_eq!(Samples::load_from(&p, "a.onnx"), s);
        assert_eq!(Samples::load_from(&p, "b.onnx").samples, []);
        std::fs::write(&p, "{ half a fi").unwrap();
        assert_eq!(Samples::load_from(&p, "a.onnx").samples, []);
        std::fs::remove_file(p).unwrap();
    }
}
