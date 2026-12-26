//! What the agent's pill says. Pure, so that the words are tested, and so that both things that
//! draw it (Whisp.app and the terminal's overlay) say the same.

use crate::config;
use crate::overlay::{Phase, State};
use crate::shortcut::Shortcut;

/// The agent's key as it reads inside a sentence ("right ⌘", "⌃⌥M"). Empty when it has none.
pub fn key() -> String {
    key_name(&config::live().map_or_else(|| config::Agent::default().hotkey, |c| c.agent.hotkey.clone()))
}

fn key_name(hotkey: &str) -> String {
    let label = Shortcut::parse(hotkey).map(|s| s.label()).unwrap_or_default();
    label.strip_prefix("Right ").map(|sign| format!("right {sign}")).unwrap_or(label)
}

/// A recording as it is right now.
#[derive(Debug, Default)]
pub struct Listening<'a> {
    pub levels: Vec<f32>,
    pub seconds: f32,
    /// The key is not held: a pause, a tap or the button ends it.
    pub hands_free: bool,
    /// What was understood so far, read at each pause.
    pub words: &'a str,
    /// Other people are talking, so whisp may not notice the pause.
    pub crowded: bool,
    pub key: &'a str,
}

/// The pill while whisp listens. In a quiet room it needs no explaining: a pause sends it, and
/// so does the button. With others talking it says how to be sure.
pub fn listening(l: Listening) -> State {
    let crowded = l.crowded && l.hands_free; // held, letting go sends it whatever the room does
    let hint = match (crowded, l.key) {
        (false, _) => String::new(),
        (true, "") => "Others are talking. Press Send when you are done.".into(),
        (true, key) => format!("Others are talking. Tap {key} to send."),
    };
    State {
        phase: Phase::Listening,
        text: l.words.trim().replace('\n', " "),
        levels: l.levels,
        hands_free: l.hands_free,
        seconds: l.seconds,
        title: "whisp".into(),
        crowded,
        hint,
        ..State::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_reads_well_in_a_sentence() {
        assert_eq!(key_name("right_command"), "right ⌘");
        assert_eq!(key_name("ctrl+option+m"), "⌃⌥M");
        assert_eq!(key_name("fn"), "fn");
        for none in ["", "off", "none", "banana"] {
            assert_eq!(key_name(none), "", "{none}");
        }
    }

    #[test]
    fn in_a_quiet_room_it_only_shows_the_words() {
        let s = listening(Listening { hands_free: true, words: " open Slack\nplease ", key: "right ⌘", ..Default::default() });
        assert_eq!((s.phase, s.text.as_str(), s.hint.as_str(), s.crowded), (Phase::Listening, "open Slack please", "", false));
        assert_eq!(s.title, "whisp", "the app tells it from dictation by this");
    }

    #[test]
    fn with_others_talking_it_says_how_to_send() {
        let crowd = |hands_free, key| listening(Listening { hands_free, key, crowded: true, ..Default::default() });
        assert_eq!(crowd(true, "right ⌘").hint, "Others are talking. Tap right ⌘ to send.");
        assert_eq!(crowd(true, "").hint, "Others are talking. Press Send when you are done.");
        // Letting go of the key sends it, whoever talks.
        assert_eq!((crowd(false, "right ⌘").hint.as_str(), crowd(false, "right ⌘").crowded), ("", false));
    }
}
