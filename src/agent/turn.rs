//! When a spoken request has ended.
//!
//! A fixed wait after the last word is always wrong for someone: too long after "next tab",
//! too short after "send Asha a note and…". So whisp reads what was said as soon as the speaker
//! pauses, and the words decide how long it waits for more: hardly at all after a whole
//! command, the usual time after a sentence, longer when it stops on "and" or "um".

use super::instant::{self, Quick};

/// After a command a rule can do by itself: nothing more is coming.
const AFTER_COMMAND_S: f32 = 0.5;
/// After a sentence of four words or more.
const AFTER_SENTENCE_S: f32 = 0.8;
/// After two or three words, which are often the start of something longer.
const AFTER_A_FEW_WORDS_S: f32 = 1.0;
/// After a word that promises more.
const MID_THOUGHT_S: f32 = 2.2;

/// Words a finished request does not end on.
const HANGING: &[&str] = &[
    "and", "then", "to", "the", "a", "an", "of", "for", "with", "in", "on", "at", "from", "about", "but", "or", "so", "that", "is", "my",
    "um", "uh", "uhm", "hmm", "like", "also", "because", "if", "aur", "phir", "ki", "ko", "ka", "ke", "toh", "matlab", "और", "फिर",
];

/// How long a silence ends the request, given what was heard up to the pause. `usual` is the
/// user's own setting, used when the words say nothing either way and never exceeded for a
/// request that looks finished.
pub fn wait_after(heard: &str, usual: f32) -> f32 {
    let lower = heard.trim().to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let Some(last) = words.last() else { return usual };
    let trails_off = lower.ends_with("...") || lower.ends_with('…') || lower.ends_with(',') || lower.ends_with('-');
    if trails_off || HANGING.contains(last) {
        return usual.max(MID_THOUGHT_S);
    }
    let finished = match instant::parse(heard) {
        Some(Quick::Open(_)) | Some(Quick::Keys { .. }) => AFTER_COMMAND_S,
        _ if words.len() >= 4 => AFTER_SENTENCE_S,
        _ if words.len() >= 2 => AFTER_A_FEW_WORDS_S,
        _ => usual,
    };
    finished.min(usual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_decide_the_wait() {
        let usual = 1.4;
        assert_eq!(wait_after("Open Chrome.", usual), AFTER_COMMAND_S);
        assert_eq!(wait_after("next tab", usual), AFTER_COMMAND_S);
        assert_eq!(wait_after("What is on my calendar tomorrow?", usual), AFTER_SENTENCE_S);
        assert_eq!(wait_after("Message Asha.", usual), AFTER_A_FEW_WORDS_S);
        // Not finished: more is coming.
        assert_eq!(wait_after("Open Chrome and", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("Send a message to Asha saying that...", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("Tell the team, um.", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("Asha ko message karo aur", usual), MID_THOUGHT_S);
        // Nothing to go on.
        assert_eq!(wait_after("", usual), usual);
        assert_eq!(wait_after("Okay.", usual), usual);
    }

    #[test]
    fn the_users_own_setting_is_the_ceiling_for_a_finished_request() {
        assert_eq!(wait_after("What is on my calendar tomorrow?", 0.6), 0.6);
        assert_eq!(wait_after("Message Asha.", 0.7), 0.7);
        // Someone who set a long pause keeps it mid-thought.
        assert_eq!(wait_after("Open Chrome and", 3.0), 3.0);
    }
}
