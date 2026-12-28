//! What a press of the agent's key means. It is told what is open at that moment and remembers
//! only the press itself. Before, it kept its own idea of whether whisp was listening: after a
//! request that ended by itself that idea was wrong, and the next tap did nothing.

use std::time::Instant;

use crate::dictation::TAP;
use crate::platform::KeyEvent;

/// The recording that is open when the key moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Open {
    /// whisp opened it itself, after an answer: nobody asked it to listen.
    pub by_itself: bool,
    /// Something was said in it already.
    pub spoke: bool,
}

/// What to do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    Nothing,
    /// Open the microphone.
    Listen,
    /// The microphone is open already: from this press on it listens for the key.
    TakeOver,
    /// Act on what was said: they tapped the key.
    Send,
    /// They let go of the key after speaking: every word said while it was down is for whisp.
    SendHeld,
    /// Act on what was said since this moment, not on what came before it.
    SendSince(Instant),
    /// The press belonged to another shortcut: drop what it opened, as if it never happened.
    Drop,
}

/// The press going on.
#[derive(Debug, Clone, Copy)]
struct Press {
    at: Instant,
    /// This press made whisp listen.
    opened: bool,
}

/// The agent's key.
#[derive(Debug, Default)]
pub struct Key {
    press: Option<Press>,
}

impl Key {
    /// `at` is when the key moved, not when whisp got round to it: opening the microphone of a
    /// headset takes up to a second and a half, and a tap must not count as a hold for that.
    pub fn on(&mut self, event: KeyEvent, at: Instant, open: Option<Open>) -> Do {
        match event {
            KeyEvent::Down => {
                let what = match open {
                    None => Do::Listen,
                    Some(Open { by_itself: true, spoke: false }) => Do::TakeOver,
                    // It goes on for as long as the key is down; letting go sends it.
                    Some(_) => Do::Nothing,
                };
                self.press = Some(Press { at, opened: what != Do::Nothing });
                what
            }
            KeyEvent::Up => {
                let Some(press) = self.press.take() else { return Do::Nothing };
                // It ended by itself while the key was down.
                let Some(open) = open else { return Do::Nothing };
                let tap = at.saturating_duration_since(press.at) < TAP;
                match (press.opened, tap) {
                    // Hands-free from here: a pause or the next tap ends it.
                    (true, true) => Do::Nothing,
                    // Held after an answer: what the room said before the press is not the request.
                    (false, false) if open.by_itself => Do::SendSince(press.at),
                    (_, false) => Do::SendHeld,
                    _ => Do::Send,
                }
            }
            // The key was part of a shortcut (right command and C): not for whisp.
            KeyEvent::Chord => match self.press.take() {
                Some(press) if press.opened && open.is_some() => Do::Drop,
                _ => Do::Nothing,
            },
        }
    }

    /// When it went down, while it is down.
    pub fn pressed(&self) -> Option<Instant> {
        self.press.map(|press| press.at)
    }

    /// The key is down: only letting go of it ends the recording.
    pub fn down(&self) -> bool {
        self.press.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use KeyEvent::{Chord, Down, Up};

    /// A session as far as the key can tell: what is open, and what was sent.
    struct Desk {
        key: Key,
        t0: Instant,
        open: Option<Open>,
        sent: u32,
        dropped: u32,
        opened: u32,
    }

    impl Desk {
        fn new() -> Self {
            Desk { key: Key::default(), t0: Instant::now(), open: None, sent: 0, dropped: 0, opened: 0 }
        }

        fn key(&mut self, event: KeyEvent, ms: u64) -> Do {
            let what = self.key.on(event, self.t0 + Duration::from_millis(ms), self.open);
            match what {
                Do::Listen | Do::TakeOver => {
                    self.opened += 1;
                    self.open = Some(Open { by_itself: false, spoke: false });
                }
                Do::Send | Do::SendHeld | Do::SendSince(_) => {
                    self.sent += 1;
                    self.open = None;
                }
                Do::Drop => {
                    self.dropped += 1;
                    self.open = None;
                }
                Do::Nothing => {}
            }
            what
        }

        fn tap(&mut self, ms: u64) {
            self.key(Down, ms);
            self.key(Up, ms + 90);
        }

        fn says_something(&mut self) {
            self.open.as_mut().expect("the microphone is open").spoke = true;
        }

        /// A pause ended it (or it gave up), without the key.
        fn ends_by_itself(&mut self) {
            assert!(self.open.take().is_some());
        }

        /// After an answer whisp listens for a reply.
        fn answers(&mut self) {
            self.open = Some(Open { by_itself: true, spoke: false });
        }
    }

    #[test]
    fn every_tap_listens_when_requests_end_by_themselves() {
        let mut d = Desk::new();
        for n in 1..=6 {
            d.tap(n * 10_000);
            assert_eq!(d.opened, n as u32, "tap {n} did nothing");
            assert!(d.open.is_some() && !d.key.down(), "hands-free");
            d.says_something();
            d.ends_by_itself();
        }
        assert_eq!(d.sent, 0);
    }

    #[test]
    fn a_tap_while_it_listens_sends_what_was_said() {
        for by_itself in [false, true] {
            let mut d = Desk::new();
            d.open = Some(Open { by_itself, spoke: true });
            d.tap(0);
            assert_eq!((d.sent, d.opened), (1, 0), "opened by itself: {by_itself}");
            assert!(d.open.is_none());
        }
    }

    #[test]
    fn a_second_tap_ends_a_tapped_request() {
        let mut d = Desk::new();
        d.tap(0);
        d.says_something();
        d.key(Down, 4_000);
        assert_eq!(d.key(Up, 4_090), Do::Send, "a tap, not a hold: others may have been talking");
        assert_eq!(d.sent, 1);
        // Even one in which nothing was said yet: they changed their mind.
        d.tap(8_000);
        d.tap(8_500);
        assert_eq!((d.sent, d.open), (2, None));
    }

    #[test]
    fn holding_records_until_the_key_is_let_go() {
        let mut d = Desk::new();
        assert_eq!(d.key(Down, 0), Do::Listen);
        assert!(d.key.down());
        assert_eq!(d.key(Up, 2_000), Do::SendHeld);
        assert!(!d.key.down());
    }

    #[test]
    fn holding_after_an_answer_records() {
        let mut d = Desk::new();
        d.answers();
        assert_eq!(d.key(Down, 1_000), Do::TakeOver, "nobody had spoken: it is the key's recording now");
        assert_eq!(d.key(Up, 3_000), Do::SendHeld);
        // A colleague spoke before the press: that is not part of the request.
        d.answers();
        d.says_something();
        assert_eq!(d.key(Down, 11_000), Do::Nothing);
        assert!(d.key.down(), "no pause ends it while the key is held");
        assert_eq!(d.key(Up, 13_000), Do::SendSince(d.t0 + Duration::from_millis(11_000)));
    }

    #[test]
    fn a_tap_after_an_answer_listens_with_no_hurry() {
        let mut d = Desk::new();
        d.answers();
        d.tap(5_900);
        assert_eq!((d.opened, d.sent), (1, 0));
        assert_eq!(d.open, Some(Open { by_itself: false, spoke: false }), "no longer the few seconds after an answer");
    }

    #[test]
    fn holding_during_a_request_keeps_all_of_it() {
        let mut d = Desk::new();
        d.tap(0);
        d.says_something();
        assert_eq!(d.key(Down, 3_000), Do::Nothing, "the words said while holding used to be lost");
        assert_eq!(d.key(Up, 5_000), Do::SendHeld);
    }

    #[test]
    fn a_shortcut_with_the_same_key_changes_nothing() {
        let mut d = Desk::new();
        d.key(Down, 0);
        assert_eq!(d.key(Chord, 80), Do::Drop, "right command and C");
        assert_eq!(d.key(Up, 200), Do::Nothing);
        // While it listens hands-free, it goes on listening.
        d.tap(1_000);
        d.says_something();
        d.key(Down, 2_000);
        assert_eq!(d.key(Chord, 2_050), Do::Nothing);
        assert_eq!(d.key(Up, 2_200), Do::Nothing);
        assert!(d.open.is_some() && !d.key.down());
        d.tap(4_000);
        assert_eq!(d.sent, 1);
    }

    #[test]
    fn a_microphone_that_does_not_open_does_not_spoil_the_next_press() {
        let mut d = Desk::new();
        assert_eq!(d.key(Down, 0), Do::Listen);
        d.open = None;
        assert_eq!(d.key(Up, 100), Do::Nothing);
        assert_eq!(d.key(Down, 1_000), Do::Listen);
    }

    #[test]
    fn a_lost_release_does_not_block_the_next_press() {
        // macOS now and then drops a key event.
        let mut d = Desk::new();
        d.key(Down, 0);
        d.says_something();
        assert_eq!(d.key(Down, 9_000), Do::Nothing);
        assert_eq!(d.key(Up, 9_100), Do::Send);
        d.tap(12_000);
        assert_eq!(d.opened, 2);
    }

    #[test]
    fn escape_while_it_is_held_leaves_nothing_behind() {
        let mut d = Desk::new();
        d.key(Down, 0);
        d.open = None; // Escape
        assert_eq!(d.key(Up, 1_500), Do::Nothing);
        d.tap(3_000);
        assert_eq!(d.opened, 2);
    }
}
