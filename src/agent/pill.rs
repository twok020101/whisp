//! What the agent's pill and card say. Pure, so that the words are tested, and so that both
//! things that draw them (Whisp.app and the terminal's overlay) say the same.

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

/// Whoever has talked for so long without a pause that ended it is told how to: a colleague may sound just like them.
const LONG_S: f32 = 20.0;

/// The pill while whisp listens. In a quiet room it needs no explaining: a pause sends it, and
/// so does the button. With others talking, or after a long while, it says how to be sure.
pub fn listening(l: Listening) -> State {
    let crowded = l.crowded && l.hands_free; // held, letting go sends it whatever the room does
    let hint = match (crowded, l.hands_free && l.seconds > LONG_S, l.key) {
        (false, false, _) => String::new(),
        (true, _, "") => "Others are talking. Press Send when you are done.".into(),
        (true, _, key) => format!("Others are talking. Tap {key} to send."),
        (false, true, "") => "Press Send when you are done.".into(),
        (false, true, key) => format!("Tap {key} to send."),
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

fn card(phase: Phase, text: &str, hint: String) -> State {
    State { phase, text: text.trim().replace('\n', " "), title: "whisp".into(), hint, ..State::default() }
}

/// Between the end of what was said and the words of it.
pub fn reading() -> State {
    card(Phase::Transcribing, "", String::new())
}

/// whisp works on `asked`. It shows the words as they were heard: a mistake is seen before it
/// is acted on.
pub fn thinking(asked: &str, key: &str) -> State {
    let asked = if asked.is_empty() { String::new() } else { format!("“{asked}”") };
    card(Phase::Thinking, &asked, silent_hint(key))
}

/// What it is doing right now.
pub fn acting(what: &str, key: &str) -> State {
    card(Phase::Acting, what, silent_hint(key))
}

/// Its answer. `aloud`: it is being said too, so it also hears "stop".
pub fn speaking(text: &str, aloud: bool, key: &str) -> State {
    card(Phase::Speaking, text, if aloud { "Say “stop” or press Esc".into() } else { silent_hint(key) })
}

/// While it works without talking it doesn't listen either.
fn silent_hint(key: &str) -> String {
    match key {
        "" => "Press Esc to stop".into(),
        key => format!("Press Esc to stop, or hold {key} to talk"),
    }
}

/// A yes/no question. `say`: what to say, while the microphone is open for it.
pub fn asking(question: &str, say: Option<&str>, key: &str) -> State {
    let hint = match (say, key) {
        (Some(say), _) => say.into(),
        (None, "") => "Press a button to answer".into(),
        (None, key) => format!("Press a button, or hold {key} and answer"),
    };
    State { hands_free: say.is_some(), ..card(Phase::Asking, question, hint) }
}

/// Stopped by the user: it can be gone on with, `how` they like.
pub fn stopped(what: &str, how: &str) -> State {
    card(Phase::Stopped, &format!("“{}”", short(what, 200)), how.into())
}

/// The requests that wait for this one to be done.
pub fn next<'a>(mut waiting: impl ExactSizeIterator<Item = &'a str>) -> String {
    let more = match waiting.len() {
        0 | 1 => String::new(),
        n => format!(" (and {} more)", n - 1),
    };
    waiting.next().map(|first| format!("Next: {}{more}", short(first.trim(), 80))).unwrap_or_default()
}

fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    format!("{}…", text.chars().take(max - 1).collect::<String>().trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_reads_well_in_a_sentence() {
        assert_eq!(key_name("right_shift"), if cfg!(target_os = "macos") { "right ⇧" } else { "right Shift" });
        assert_eq!(key_name("ctrl+option+m"), if cfg!(target_os = "macos") { "⌃⌥M" } else { "Ctrl+Alt+M" });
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

    #[test]
    fn after_a_long_while_it_says_how_to_send_whoever_talks() {
        let after = |seconds, hands_free, key| listening(Listening { hands_free, key, seconds, ..Default::default() });
        assert_eq!(after(19.0, true, "right ⌘").hint, "");
        assert_eq!((after(21.0, true, "right ⌘").hint.as_str(), after(21.0, true, "").hint.as_str()), ("Tap right ⌘ to send.", "Press Send when you are done."));
        assert_eq!((after(21.0, false, "right ⌘").hint.as_str(), after(21.0, true, "right ⌘").crowded), ("", false));
    }

    #[test]
    fn the_card_only_offers_what_works() {
        // "Stop" is heard while it talks. While it works in silence the microphone is closed.
        assert_eq!(speaking("It is two.", true, "right ⌘").hint, "Say “stop” or press Esc");
        for silent in [speaking("It is two.", false, "right ⌘"), acting("open Slack", "right ⌘"), thinking("open Slack", "right ⌘")] {
            assert_eq!(silent.hint, "Press Esc to stop, or hold right ⌘ to talk", "{silent:?}");
        }
        assert_eq!(acting("open Slack", "").hint, "Press Esc to stop");
        assert_eq!(asking("Send it?", Some("Say yes or no"), "right ⌘").hint, "Say yes or no");
        assert_eq!(asking("Send it?", None, "right ⌘").hint, "Press a button, or hold right ⌘ and answer");
        assert_eq!(asking("Send it?", None, "right ⌘").text, "Send it?", "the question stays on the card");
    }

    #[test]
    fn what_was_heard_is_shown_in_quotes() {
        assert_eq!(thinking("open Slack", "").text, "“open Slack”");
        assert_eq!(thinking("", "").text, "", "news of a background task was not said by anyone");
        assert_eq!(stopped("open Slack", "").text, "“open Slack”");
    }

    #[test]
    fn requests_that_wait_are_named() {
        let line = |waiting: &[&str]| next(waiting.iter().copied());
        assert_eq!(line(&[]), "");
        assert_eq!(line(&["and open Slack"]), "Next: and open Slack");
        assert_eq!(line(&["and open Slack", "then mail", "and tea"]), "Next: and open Slack (and 2 more)");
        let long = line(&["word ".repeat(60).as_str()]);
        assert!(long.ends_with("word…") && long.chars().count() < 90, "{long}");
    }
}
