//! Who said what on a Teams call, from Teams' own live captions.
//!
//! With captions on, Teams writes each speaker's name above their words, and whisp can read
//! that panel through Accessibility. The panel has no times and scrolls, so every reading is
//! compared with what was seen before: a caption seen for the first time started about then,
//! and one whose words still grow is still being spoken. A line whisp transcribed from the
//! call's audio then goes to the caption heard at the same time that shares the most words
//! with it.

use std::collections::HashSet;

/// One caption as it was seen across readings.
#[derive(Debug, Clone, PartialEq)]
pub struct Caption {
    /// The speaker as Teams writes it: "asha verma (Design, Acme)".
    pub speaker: String,
    pub text: String,
    /// When it first showed, and when its words last changed (ms since the recording began).
    pub first_ms: u64,
    pub last_ms: u64,
}

#[derive(Debug, Default)]
pub struct Heard {
    captions: Vec<Caption>,
}

/// Teams shows a caption a little after the words are said, and keeps refining it.
const EARLY_MS: u64 = 4_000;
const LATE_MS: u64 = 3_000;
/// Share of a line's words a caption must have to be its speaker's.
const MIN_SHARED: f32 = 0.34;
/// Kept for this long after a caption last changed; lines are named well within it.
const KEEP_MS: u64 = 10 * 60 * 1000;

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// The first words, which Teams rarely changes once shown: how a caption is recognised again.
fn key(speaker: &str, text: &str) -> (String, Vec<String>) {
    (speaker.to_owned(), words(text).into_iter().take(3).collect())
}

impl Heard {
    pub fn is_empty(&self) -> bool {
        self.captions.is_empty()
    }

    /// One reading of the captions panel at `at_ms`, oldest first. The panel keeps its order,
    /// so each caption on screen is looked for after the one matched before it; a caption still
    /// being spoken keeps its first words and grows.
    pub fn observe(&mut self, at_ms: u64, shown: &[(String, String)]) {
        // Only the newest captions can be on screen again.
        let mut pos = self.captions.len().saturating_sub(shown.len() + 5);
        for (speaker, text) in shown {
            if text.trim().is_empty() {
                continue;
            }
            let k = key(speaker, text);
            let same = |c: &Caption| {
                c.speaker == *speaker && (key(&c.speaker, &c.text) == k || text.starts_with(c.text.trim_end_matches(['.', '…', '?', '!'])))
            };
            match (pos..self.captions.len()).find(|&i| same(&self.captions[i])) {
                Some(i) => {
                    let c = &mut self.captions[i];
                    if c.text != *text {
                        c.text = text.clone();
                        c.last_ms = at_ms;
                    }
                    pos = i + 1;
                }
                None => {
                    self.captions.push(Caption { speaker: speaker.clone(), text: text.clone(), first_ms: at_ms, last_ms: at_ms });
                    pos = self.captions.len();
                }
            }
        }
        let cutoff = at_ms.saturating_sub(KEEP_MS);
        self.captions.retain(|c| c.last_ms >= cutoff);
    }

    /// Who said a line heard from the call between `start_ms` and `end_ms`. Lines that match no
    /// caption's words go to the only speaker captioned then, if there was just one.
    pub fn speaker(&self, start_ms: u64, end_ms: u64, text: &str) -> Option<&str> {
        let around: Vec<&Caption> = self
            .captions
            .iter()
            .filter(|c| c.first_ms <= end_ms + EARLY_MS && c.last_ms + LATE_MS >= start_ms)
            .collect();
        let line: Vec<String> = words(text);
        if !line.is_empty() {
            let best = around
                .iter()
                .map(|c| {
                    let theirs: HashSet<String> = words(&c.text).into_iter().collect();
                    let shared = line.iter().filter(|w| theirs.contains(*w)).count() as f32 / line.len() as f32;
                    (shared, *c)
                })
                .max_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((shared, c)) = best {
                if shared >= MIN_SHARED {
                    return Some(&c.speaker);
                }
            }
        }
        let speakers: HashSet<&str> = around.iter().map(|c| c.speaker.as_str()).collect();
        if speakers.len() == 1 {
            return speakers.into_iter().next();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    const ASHA: &str = "asha verma (Design, Acme)";
    const ROHAN: &str = "rohan das (Design, Acme)";

    #[test]
    fn a_growing_caption_is_one_caption() {
        let mut h = Heard::default();
        h.observe(1_000, &shown(&[(ASHA, "Alright, uh")]));
        h.observe(2_000, &shown(&[(ASHA, "Alright, uh, Meera")]));
        h.observe(3_000, &shown(&[(ASHA, "Alright, uh, Meera."), (ROHAN, "Yeah")]));
        h.observe(4_000, &shown(&[(ASHA, "Alright, uh, Meera."), (ROHAN, "Yeah, I'll do it this weekend itself.")]));
        assert_eq!(h.captions.len(), 2);
        assert_eq!((h.captions[0].first_ms, h.captions[0].last_ms), (1_000, 3_000));
        assert_eq!((h.captions[1].first_ms, h.captions[1].last_ms), (3_000, 4_000));
    }

    #[test]
    fn lines_go_to_the_caption_with_their_words() {
        let mut h = Heard::default();
        h.observe(10_000, &shown(&[(ASHA, "Alright, Meera, what's the update?")]));
        h.observe(12_000, &shown(&[(ASHA, "Alright, Meera, what's the update?"), (ROHAN, "Either I'll do it today or over the weekend.")]));
        // Whisper hears it a little differently and times it a bit earlier.
        assert_eq!(h.speaker(9_000, 11_000, "All right Meera, what's the update"), Some(ASHA));
        assert_eq!(h.speaker(10_500, 12_500, "either I will do it today or over the weekend"), Some(ROHAN));
    }

    #[test]
    fn with_no_shared_words_only_a_lone_speaker_is_named() {
        let mut h = Heard::default();
        h.observe(10_000, &shown(&[(ASHA, "Finish. Thank you.")]));
        assert_eq!(h.speaker(9_000, 10_500, "Hmm"), Some(ASHA), "the only one captioned then");
        h.observe(10_500, &shown(&[(ASHA, "Finish. Thank you."), (ROHAN, "Okay.")]));
        assert_eq!(h.speaker(9_000, 10_800, "mm hmm"), None, "two captioned: can't tell");
        assert_eq!(h.speaker(60_000, 62_000, "something else"), None, "nothing captioned then");
    }

    #[test]
    fn the_same_words_said_twice_are_two_captions() {
        let mut h = Heard::default();
        h.observe(1_000, &shown(&[(ASHA, "Okay.")]));
        h.observe(2_000, &shown(&[(ASHA, "Okay."), (ROHAN, "Sure.")]));
        // Scrolled: Asha says "Okay." again much later; the old one has scrolled away.
        h.observe(30_000, &shown(&[(ROHAN, "Sure."), (ASHA, "Okay, thanks Rohan.")]));
        assert_eq!(h.captions.len(), 3, "{:?}", h.captions);
    }
}
