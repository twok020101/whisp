//! What key presses mean for the shortcuts, the same on every system. Each system's listener turns
//! what it sees into a `KeyChange`; from there on a shortcut works alike everywhere.
//!
//! The shortcuts are read from `Shortcuts` on every change, so an edit in the UI applies at once.
//! While the UI is recording a new shortcut, the next one pressed goes to it instead.

use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Hit, KeyEvent};
use crate::shortcut::{self, mods, Action, Modifier, Shortcut, Shortcuts};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// A modifier went down or up: `flags` say which are down now.
    Modifier,
    Down,
    Up,
    /// A mouse button went down. Only the Mac's listener says so.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    Click,
}

/// One change of the keyboard, in macOS terms: virtual key codes, and CGEventFlags bits for the
/// modifiers that are down after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChange {
    pub what: Change,
    pub code: u16,
    pub flags: u64,
    /// The key was down already and repeats.
    pub repeat: bool,
}

/// A click this soon after the key went down belongs to it (right command and a click opens a link
/// in a new tab). Later they are speaking, and may click where the words are to go.
const CLICK: Duration = Duration::from_secs(1);

/// One hold-to-talk shortcut (dictation, the agent) and whether its key is down.
#[derive(Default)]
struct Held {
    shortcut: Option<Shortcut>,
    held: bool,
    /// When it went down.
    since: Option<Instant>,
}

impl Held {
    /// A shortcut changed in the UI starts from "not held".
    fn sync(&mut self, now: Option<Shortcut>) {
        if self.shortcut != now {
            *self = Held { shortcut: now, ..Held::default() };
        }
    }

    /// What a change means for this shortcut: up to two events (a chord, then a press).
    fn on(&mut self, k: KeyChange, now: Instant) -> [Option<KeyEvent>; 2] {
        let mut out = [None, None];
        match k.what {
            Change::Modifier => {
                if let Some(Shortcut::Hold(m)) = self.shortcut {
                    let (key, bit) = m.key_spec();
                    if k.code == key {
                        let down = k.flags & bit != 0;
                        // Pressed while Shift or another one is down, it is the next key of a
                        // shortcut (shift, right command and 4) and not for whisp.
                        let joins = down && k.flags & mods::ALL & !m.flag() != 0;
                        if down != self.held && !joins {
                            (self.held, self.since) = (down, Some(now));
                            out[0] = Some(if down { KeyEvent::Down } else { KeyEvent::Up });
                        }
                    } else if self.held {
                        out[0] = Some(KeyEvent::Chord);
                    }
                }
            }
            Change::Down => {
                if matches!(self.shortcut, Some(Shortcut::Hold(_))) && self.held {
                    // Option+e and the like: the key is being used as a modifier.
                    out[0] = Some(KeyEvent::Chord);
                }
                if !k.repeat && self.shortcut == Some(Shortcut::Combo { mods: k.flags & mods::ALL, key: k.code }) && !self.held {
                    self.held = true;
                    out[1] = Some(KeyEvent::Down);
                }
            }
            Change::Up => {
                if let Some(Shortcut::Combo { key, .. }) = self.shortcut {
                    // Released modifiers first or the key first: either way the key's up ends it.
                    if k.code == key && self.held {
                        self.held = false;
                        out[0] = Some(KeyEvent::Up);
                    }
                }
            }
            Change::Click => {
                let fresh = self.since.is_some_and(|since| now.saturating_duration_since(since) < CLICK);
                if matches!(self.shortcut, Some(Shortcut::Hold(_))) && self.held && fresh {
                    out[0] = Some(KeyEvent::Chord);
                }
            }
        }
        out
    }
}

/// Follows the keyboard and sends what the shortcuts say.
pub struct Listener {
    shortcuts: Arc<Shortcuts>,
    tx: Sender<Hit>,
    dictation: Held,
    agent: Held,
    /// While recording a shortcut: a right-hand modifier pressed with nothing else yet.
    capture_mod: Option<Modifier>,
}

impl Listener {
    pub fn new(shortcuts: Arc<Shortcuts>, tx: Sender<Hit>) -> Self {
        Self { shortcuts, tx, dictation: Held::default(), agent: Held::default(), capture_mod: None }
    }

    pub fn on(&mut self, k: KeyChange) {
        self.dictation.sync(self.shortcuts.get(Action::Dictation));
        self.agent.sync(self.shortcuts.get(Action::Agent));
        if self.shortcuts.capturing() {
            self.capture(k);
            return;
        }
        let send = |hit: Hit| {
            let _ = self.tx.send(hit);
        };
        let now = Instant::now();
        self.dictation.on(k, now).into_iter().flatten().for_each(|e| send(Hit::Dictation(e)));
        self.agent.on(k, now).into_iter().flatten().for_each(|e| send(Hit::Agent(e)));
        if k.what == Change::Down && !k.repeat {
            let pressed = Shortcut::Combo { mods: k.flags & mods::ALL, key: k.code };
            if self.shortcuts.get(Action::Meeting) == Some(pressed) {
                send(Hit::Meeting);
            }
            if k.code == shortcut::ESCAPE && k.flags & mods::ALL == 0 {
                send(Hit::Escape);
            }
        }
    }

    /// Recording a new shortcut: a right-hand modifier pressed and released alone, or a key with
    /// modifiers. Escape cancels. A plain letter is ignored (it would fire while typing).
    fn capture(&mut self, k: KeyChange) {
        match k.what {
            Change::Modifier => match Modifier::from_keycode(k.code) {
                Some(m) if k.flags & m.key_spec().1 != 0 => self.capture_mod = Some(m),
                Some(m) if self.capture_mod == Some(m) => {
                    self.capture_mod = None;
                    self.shortcuts.deliver_capture(Some(Shortcut::Hold(m)));
                }
                // Another modifier joined: a combination is on its way.
                _ => self.capture_mod = None,
            },
            Change::Down if !k.repeat => {
                self.capture_mod = None;
                let mods = k.flags & mods::ALL;
                if k.code == shortcut::ESCAPE && mods == 0 {
                    self.shortcuts.deliver_capture(None);
                } else if let Ok(s) = Shortcut::combo(mods, k.code) {
                    self.shortcuts.deliver_capture(Some(s));
                }
            }
            _ => {}
        }
    }
}

/// The keyboard of a PC, whose keys Linux and Windows number alike (`KEY_*` in Linux's
/// input-event-codes.h; for most keys, the keyboard's own scan code).
#[cfg(any(not(target_os = "macos"), test))]
#[derive(Default)]
pub struct PcKeyboard {
    down: std::collections::BTreeSet<u16>,
}

/// The Mac's virtual key code of each PC key, by position: Alt is Option, the Windows key Command.
#[cfg(any(not(target_os = "macos"), test))]
const PC_KEYS: &[(u16, u16)] = &[
    (1, 53),
    // 1 to =
    (2, 18), (3, 19), (4, 20), (5, 21), (6, 23), (7, 22), (8, 26), (9, 28), (10, 25), (11, 29), (12, 27), (13, 24),
    // Backspace, Tab, q to ]
    (14, 51), (15, 48), (16, 12), (17, 13), (18, 14), (19, 15), (20, 17), (21, 16), (22, 32), (23, 34), (24, 31), (25, 35), (26, 33), (27, 30),
    // Enter, a to `, \
    (28, 36), (30, 0), (31, 1), (32, 2), (33, 3), (34, 5), (35, 4), (36, 38), (37, 40), (38, 37), (39, 41), (40, 39), (41, 50), (43, 42),
    // z to /, Space
    (44, 6), (45, 7), (46, 8), (47, 9), (48, 11), (49, 45), (50, 46), (51, 43), (52, 47), (53, 44), (57, 49),
    // F1 to F12, F13 to F20
    (59, 122), (60, 120), (61, 99), (62, 118), (63, 96), (64, 97), (65, 98), (66, 100), (67, 101), (68, 109), (87, 103), (88, 111),
    (183, 105), (184, 107), (185, 113), (186, 106), (187, 64), (188, 79), (189, 80), (190, 90),
];

/// The modifiers: PC key, Mac key code, and the flags it sets while down.
#[cfg(any(not(target_os = "macos"), test))]
const PC_MODIFIERS: &[(u16, u16, u64)] = &[
    (29, 59, mods::CONTROL),
    (97, 62, mods::CONTROL | 0x2000),
    (42, 56, mods::SHIFT),
    (54, 60, mods::SHIFT | 0x04),
    (56, 58, mods::OPTION),
    (100, 61, mods::OPTION | 0x40),
    (125, 55, mods::COMMAND),
    (126, 54, mods::COMMAND | 0x10),
];

#[cfg(any(not(target_os = "macos"), test))]
impl PcKeyboard {
    /// A key of the keyboard went down or up. A key no shortcut can use still counts as one: it
    /// makes a held modifier a chord.
    pub fn on(&mut self, key: u16, down: bool) -> KeyChange {
        let repeat = if down { !self.down.insert(key) } else { !self.down.remove(&key) };
        let flags = PC_MODIFIERS.iter().filter(|(k, ..)| self.down.contains(k)).fold(0, |f, (_, _, bits)| f | bits);
        if let Some((_, code, _)) = PC_MODIFIERS.iter().find(|(k, ..)| *k == key) {
            return KeyChange { what: Change::Modifier, code: *code, flags, repeat };
        }
        let code = PC_KEYS.iter().find(|(k, _)| *k == key).map_or(u16::MAX, |(_, c)| *c);
        KeyChange { what: if down { Change::Down } else { Change::Up }, code, flags, repeat }
    }

    /// Forgets keys that are no longer down: their release went unseen (the screen was locked).
    pub fn keep(&mut self, is_down: impl Fn(u16) -> bool) {
        self.down.retain(|k| is_down(*k));
    }

    pub fn holds_modifier(&self) -> bool {
        PC_MODIFIERS.iter().any(|(k, ..)| self.down.contains(k))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{channel, Receiver};

    use super::*;

    const RIGHT_CTRL: u16 = 97;
    const LEFT_CTRL: u16 = 29;
    const LEFT_ALT: u16 = 56;
    const D: u16 = 32;
    const M: u16 = 50;

    struct Desk {
        keyboard: PcKeyboard,
        listener: Listener,
        hits: Receiver<Hit>,
    }

    impl Desk {
        fn new(dictation: &str) -> Self {
            let (tx, hits) = channel();
            let shortcuts = Arc::new(Shortcuts::from_config(dictation, "ctrl+option+m").0);
            Desk { keyboard: PcKeyboard::default(), listener: Listener::new(shortcuts, tx), hits }
        }
        fn press(&mut self, keys: &[(u16, bool)]) -> Vec<Hit> {
            for (key, down) in keys {
                let k = self.keyboard.on(*key, *down);
                self.listener.on(k);
            }
            self.hits.try_iter().collect()
        }
    }

    #[test]
    fn a_right_hand_key_held_alone_dictates() {
        let mut d = Desk::new("right_control");
        assert_eq!(d.press(&[(RIGHT_CTRL, true)]), [Hit::Dictation(KeyEvent::Down)]);
        assert_eq!(d.press(&[(RIGHT_CTRL, true)]), [], "a held key repeats");
        assert_eq!(d.press(&[(RIGHT_CTRL, false)]), [Hit::Dictation(KeyEvent::Up)]);
        assert_eq!(d.press(&[(LEFT_CTRL, true), (LEFT_CTRL, false)]), [], "the left one is not it");
        assert_eq!(d.press(&[(RIGHT_CTRL, true), (D, true)]), [Hit::Dictation(KeyEvent::Down), Hit::Dictation(KeyEvent::Chord)], "Ctrl+D is Ctrl+D");
    }

    #[test]
    fn a_combination_needs_its_own_modifiers_and_no_others() {
        let mut d = Desk::new("ctrl+option+d");
        assert_eq!(d.press(&[(LEFT_CTRL, true), (D, true), (D, false)]), []);
        assert_eq!(d.press(&[(LEFT_ALT, true), (D, true)]), [Hit::Dictation(KeyEvent::Down)]);
        assert_eq!(d.press(&[(LEFT_CTRL, false), (LEFT_ALT, false), (D, false)]), [Hit::Dictation(KeyEvent::Up)]);
        assert_eq!(d.press(&[(LEFT_CTRL, true), (LEFT_ALT, true), (M, true), (M, true)]), [Hit::Meeting]);
        d.keyboard.keep(|_| false);
        assert!(!d.keyboard.holds_modifier());
        assert_eq!(d.press(&[(1, true)]), [Hit::Escape]);
    }

    #[test]
    fn every_key_a_shortcut_can_use_is_on_a_pc_keyboard_once() {
        let mut codes: Vec<u16> = PC_KEYS.iter().map(|(_, c)| *c).collect();
        codes.sort_unstable();
        assert_eq!(codes, shortcut::key_codes(), "the same keys as src/shortcut.rs");
    }

    /// The agent's key as it comes: right command, which is one flag for the key itself and one
    /// for "a command key".
    struct Keys {
        held: Held,
        t0: Instant,
    }

    const RIGHT: u16 = 54;
    const RIGHT_COMMAND: u64 = mods::COMMAND | 0x10;

    impl Keys {
        fn new() -> Self {
            Keys { held: Held { shortcut: Some(Shortcut::Hold(Modifier::RightCommand)), ..Held::default() }, t0: Instant::now() }
        }

        fn on(&mut self, ms: u64, what: Change, code: u16, flags: u64) -> Vec<KeyEvent> {
            let out = self.held.on(KeyChange { what, code, flags, repeat: false }, self.t0 + Duration::from_millis(ms));
            out.into_iter().flatten().collect()
        }
    }

    #[test]
    fn a_click_with_the_key_is_not_for_whisp() {
        let mut k = Keys::new();
        assert_eq!(k.on(0, Change::Modifier, RIGHT, RIGHT_COMMAND), [KeyEvent::Down]);
        assert_eq!(k.on(180, Change::Click, 0, RIGHT_COMMAND), [KeyEvent::Chord], "it opens a link in a new tab");
        assert_eq!(k.on(240, Change::Modifier, RIGHT, 0), [KeyEvent::Up]);
        assert_eq!(k.on(900, Change::Click, 0, 0), [], "the key is up");
        // Speaking, they click where the words are to go.
        assert_eq!(k.on(5_000, Change::Modifier, RIGHT, RIGHT_COMMAND), [KeyEvent::Down]);
        assert_eq!(k.on(8_000, Change::Click, 0, RIGHT_COMMAND), []);
        assert_eq!(k.on(9_000, Change::Modifier, RIGHT, 0), [KeyEvent::Up]);
    }

    #[test]
    fn the_key_of_a_shortcut_begun_with_another_is_not_for_whisp() {
        // Shift, right command and 4: a screenshot.
        let mut k = Keys::new();
        assert_eq!(k.on(0, Change::Modifier, 56, mods::SHIFT), []);
        assert_eq!(k.on(90, Change::Modifier, RIGHT, mods::SHIFT | RIGHT_COMMAND), []);
        assert_eq!(k.on(200, Change::Down, 21, mods::SHIFT | RIGHT_COMMAND), []);
        assert_eq!(k.on(260, Change::Up, 21, mods::SHIFT | RIGHT_COMMAND), []);
        assert_eq!(k.on(300, Change::Modifier, 56, RIGHT_COMMAND), []);
        assert_eq!(k.on(350, Change::Modifier, RIGHT, 0), []);
        // The other way round it is only known afterwards.
        assert_eq!(k.on(2_000, Change::Modifier, RIGHT, RIGHT_COMMAND), [KeyEvent::Down]);
        assert_eq!(k.on(2_090, Change::Modifier, 56, mods::SHIFT | RIGHT_COMMAND), [KeyEvent::Chord]);
        assert_eq!(k.on(2_300, Change::Modifier, RIGHT, mods::SHIFT), [KeyEvent::Up]);
        // And alone it is theirs again.
        assert_eq!(k.on(4_000, Change::Modifier, RIGHT, RIGHT_COMMAND), [KeyEvent::Down]);
        assert_eq!(k.on(4_100, Change::Down, 8, RIGHT_COMMAND), [KeyEvent::Chord]);
    }
}
