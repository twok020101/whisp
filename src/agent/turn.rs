//! When a spoken request has ended.
//!
//! A fixed wait after the last word is always wrong for someone: too long after "next tab",
//! too short after "send Asha a note and…". So whisp reads what was said as soon as the speaker
//! pauses, and the words decide how long it waits for more: hardly at all after a whole
//! command, the usual time after a sentence, longer when it stops on "and" or "um".

use super::everyday::Errand;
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
    "um", "uh", "uhm", "hmm", "like", "also", "because", "if", "say", "saying", "says", "called", "named", "titled", "can", "could",
    "would", "will", "should", "you", "i", "we", "they", "he", "she", "are", "was", "were", "be", "by", "into", "as", "when", "where",
    "what", "which", "who", "how", "than", "not", "just", "your", "his", "their", "our", "its", "every", "until", "before", "after",
    "while", "aur", "phir", "ki", "ko", "ka", "ke", "mein", "se", "toh", "matlab", "और", "फिर", "कि", "को", "का", "के", "की", "में",
    "से", "तो",
];
/// "Turn it on", "let me in": after one of these, "on" and "in" end the thought.
const BEFORE_THE_LAST: &[&str] = &["it", "them", "this", "that", "these", "those", "me", "us"];

/// How long a silence ends the request, given what was heard up to the pause. `usual` is the
/// user's own setting, used when the words say nothing either way and never exceeded for a
/// request that looks finished.
pub fn wait_after(heard: &str, usual: f32) -> f32 {
    let words = heard.split(between).filter(|w| !w.is_empty()).count();
    if words == 0 {
        return usual;
    }
    if stops_short(heard) {
        return usual.max(MID_THOUGHT_S);
    }
    let finished = match instant::parse(heard) {
        Some(Quick::Open(_)) | Some(Quick::Keys { .. }) => AFTER_COMMAND_S,
        Some(Quick::Errand(Errand::Player { .. } | Errand::Volume { .. } | Errand::Brightness { .. } | Errand::System { .. } | Errand::Keys { .. })) => AFTER_COMMAND_S,
        _ if words >= 4 => AFTER_SENTENCE_S,
        _ if words >= 2 => AFTER_A_FEW_WORDS_S,
        _ => usual,
    };
    finished.min(usual)
}

fn between(c: char) -> bool {
    !c.is_alphanumeric() && c != '\''
}

/// Whether more has to follow: it stops on "and" or trails off.
pub fn stops_short(heard: &str) -> bool {
    let lower = heard.trim().to_lowercase();
    let words: Vec<&str> = lower.split(between).filter(|w| !w.is_empty()).collect();
    let Some(last) = words.last() else { return true };
    let trails_off = lower.ends_with("...") || lower.ends_with('…') || lower.ends_with(',') || lower.ends_with('-');
    let whole = matches!(*last, "on" | "in") && words.len() >= 2 && BEFORE_THE_LAST.contains(&words[words.len() - 2]);
    trails_off || (HANGING.contains(last) && !whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_decide_the_wait() {
        let usual = 1.4;
        assert_eq!(wait_after("Open Chrome.", usual), AFTER_COMMAND_S);
        assert_eq!(wait_after("next tab", usual), AFTER_COMMAND_S);
        assert_eq!(wait_after("next song", usual), AFTER_COMMAND_S);
        // They may go on: whisp hears that too, and sends nothing without asking.
        assert_eq!(wait_after("message Asha on Teams saying I'm running late", usual), AFTER_SENTENCE_S);
        assert_eq!(wait_after("What is on my calendar tomorrow?", usual), AFTER_SENTENCE_S);
        assert_eq!(wait_after("Message Asha.", usual), AFTER_A_FEW_WORDS_S);
        // Not finished: more is coming.
        assert_eq!(wait_after("Open Chrome and", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("Send a message to Asha saying that...", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("Tell the team, um.", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("Asha ko message karo aur", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("send Anita a message saying", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("Open the file called", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("Um, can you", usual), MID_THOUGHT_S);
        for hindi in ["Client को mail लिखो कि", "Anita को", "कल की", "Slack में", "Anita से", "अगर ऐसा है तो"] {
            assert_eq!(wait_after(hindi, usual), MID_THOUGHT_S, "{hindi}");
        }
        // "on" and "in" end a thought after "it" and the like.
        assert_eq!(wait_after("Turn it on.", usual), AFTER_A_FEW_WORDS_S);
        assert_eq!(wait_after("Okay, let me in", usual), AFTER_SENTENCE_S);
        assert_eq!(wait_after("Turn on", usual), MID_THOUGHT_S);
        assert_eq!(wait_after("Volume थोड़ा कम करो।", usual), AFTER_SENTENCE_S);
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
