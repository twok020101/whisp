//! Global shortcuts: what they are, how they are written in the config, and the live set the
//! key listener reads, so a change made in the UI applies at once without a restart.
//!
//! A shortcut is either a right-hand modifier held on its own (`right_option`), or a key with
//! modifiers (`ctrl+option+m`, `f5`). Key codes are macOS virtual key codes (ANSI layout).

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};

use anyhow::{bail, Result};

/// A modifier key that works as a shortcut on its own (held to dictate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    RightOption,
    RightCommand,
    RightControl,
    RightShift,
    Fn,
}

impl Modifier {
    pub const ALL: [Modifier; 5] =
        [Modifier::RightOption, Modifier::RightCommand, Modifier::RightControl, Modifier::RightShift, Modifier::Fn];

    pub fn name(self) -> &'static str {
        match self {
            Modifier::RightOption => "right_option",
            Modifier::RightCommand => "right_command",
            Modifier::RightControl => "right_control",
            Modifier::RightShift => "right_shift",
            Modifier::Fn => "fn",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "right_option" | "right_alt" => Modifier::RightOption,
            "right_command" | "right_cmd" => Modifier::RightCommand,
            "right_control" | "right_ctrl" => Modifier::RightControl,
            "right_shift" => Modifier::RightShift,
            "fn" | "globe" => Modifier::Fn,
            _ => return None,
        })
    }

    /// (virtual key code, device-dependent flag bit that is set while the key is down)
    pub fn key_spec(self) -> (u16, u64) {
        match self {
            Modifier::RightOption => (61, 0x40),
            Modifier::RightCommand => (54, 0x10),
            Modifier::RightControl => (62, 0x2000),
            Modifier::RightShift => (60, 0x04),
            Modifier::Fn => (63, 0x0080_0000),
        }
    }

    /// Its flag among `mods`, which doesn't tell right from left. Fn has none there.
    pub fn flag(self) -> u64 {
        match self {
            Modifier::RightOption => mods::OPTION,
            Modifier::RightCommand => mods::COMMAND,
            Modifier::RightControl => mods::CONTROL,
            Modifier::RightShift => mods::SHIFT,
            Modifier::Fn => 0,
        }
    }

    /// The modifier whose key code this is, if it is one of the right-hand ones.
    pub fn from_keycode(code: u16) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.key_spec().0 == code)
    }
}

/// Modifier flags of a key combination, as CGEventFlags bits.
pub mod mods {
    pub const SHIFT: u64 = 0x0002_0000;
    pub const CONTROL: u64 = 0x0004_0000;
    pub const OPTION: u64 = 0x0008_0000;
    pub const COMMAND: u64 = 0x0010_0000;
    pub const ALL: u64 = SHIFT | CONTROL | OPTION | COMMAND;
}

/// Written order and names of the combination modifiers.
const MOD_NAMES: [(u64, &str); 4] =
    [(mods::CONTROL, "ctrl"), (mods::OPTION, "option"), (mods::SHIFT, "shift"), (mods::COMMAND, "cmd")];

/// Names and macOS virtual key codes of the keys a combination can end in.
const KEYS: &[(&str, u16)] = &[
    ("a", 0), ("s", 1), ("d", 2), ("f", 3), ("h", 4), ("g", 5), ("z", 6), ("x", 7), ("c", 8), ("v", 9),
    ("b", 11), ("q", 12), ("w", 13), ("e", 14), ("r", 15), ("y", 16), ("t", 17), ("1", 18), ("2", 19),
    ("3", 20), ("4", 21), ("6", 22), ("5", 23), ("=", 24), ("9", 25), ("7", 26), ("-", 27), ("8", 28),
    ("0", 29), ("]", 30), ("o", 31), ("u", 32), ("[", 33), ("i", 34), ("p", 35), ("return", 36),
    ("l", 37), ("j", 38), ("'", 39), ("k", 40), (";", 41), ("\\", 42), (",", 43), ("/", 44), ("n", 45),
    ("m", 46), (".", 47), ("tab", 48), ("space", 49), ("`", 50), ("delete", 51), ("escape", 53),
    ("f1", 122), ("f2", 120), ("f3", 99), ("f4", 118), ("f5", 96), ("f6", 97), ("f7", 98), ("f8", 100),
    ("f9", 101), ("f10", 109), ("f11", 103), ("f12", 111), ("f13", 105), ("f14", 107), ("f15", 113),
    ("f16", 106), ("f17", 64), ("f18", 79), ("f19", 80), ("f20", 90),
];

pub const ESCAPE: u16 = 53;

/// The virtual key code of a key by its name ("n", "return", "f5"), for typing shortcuts.
pub(crate) fn key_code(name: &str) -> Option<u16> {
    KEYS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// Every key a shortcut can end in, in order.
#[cfg(test)]
pub(crate) fn key_codes() -> Vec<u16> {
    let mut codes: Vec<u16> = KEYS.iter().map(|(_, c)| *c).collect();
    codes.sort_unstable();
    codes
}

pub(crate) fn key_name(code: u16) -> Option<&'static str> {
    KEYS.iter().find(|(_, c)| *c == code).map(|(n, _)| *n)
}

fn is_function_key(code: u16) -> bool {
    key_name(code).is_some_and(|n| n.len() > 1 && n.starts_with('f') && n[1..].chars().all(|c| c.is_ascii_digit()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    /// A right-hand modifier pressed on its own.
    Hold(Modifier),
    /// A key pressed together with exactly these modifiers (`mods::*` bits).
    Combo { mods: u64, key: u16 },
}

impl Shortcut {
    /// Reads a shortcut as written in the config: `right_option`, `ctrl+option+m`, `f5`.
    pub fn parse(text: &str) -> Result<Self> {
        let t = text.trim().to_lowercase().replace(' ', "");
        if let Some(m) = Modifier::parse(&t) {
            return Ok(Shortcut::Hold(m));
        }
        let parts: Vec<&str> = t.split('+').collect();
        let (key, modifiers) = parts.split_last().filter(|(k, _)| !k.is_empty()).ok_or_else(|| {
            anyhow::anyhow!("\"{text}\" is not a shortcut (examples: right_option, ctrl+option+m, f5)")
        })?;
        let mut bits = 0;
        for m in modifiers {
            bits |= match *m {
                "ctrl" | "control" | "^" => mods::CONTROL,
                "option" | "opt" | "alt" | "⌥" => mods::OPTION,
                "shift" | "⇧" => mods::SHIFT,
                "cmd" | "command" | "⌘" => mods::COMMAND,
                other => bail!("\"{other}\" in \"{text}\" is not a modifier (use ctrl, option, shift, cmd)"),
            };
        }
        let key = match KEYS.iter().find(|(n, _)| n == key) {
            Some((_, code)) => *code,
            None => bail!("\"{key}\" in \"{text}\" is not a key whisp knows (letters, digits, f1-f20, space, …)"),
        };
        Shortcut::combo(bits, key)
    }

    /// A key combination, refused when it would fire while typing (a letter with no modifier,
    /// or with shift alone).
    pub fn combo(mods: u64, key: u16) -> Result<Self> {
        let mods = mods & mods::ALL;
        if key_name(key).is_none() {
            bail!("that key cannot be used in a shortcut (use a letter, digit, f1-f20, space, …)");
        }
        let s = Shortcut::Combo { mods, key };
        if !is_function_key(key) && mods & !mods::SHIFT == 0 {
            bail!("{s} would fire while typing: add ctrl, option or cmd");
        }
        Ok(s)
    }

    pub fn is_hold(&self) -> bool {
        matches!(self, Shortcut::Hold(_))
    }

    /// `⌃⌥M`, `Right ⌥`, `F5` on a Mac; `Ctrl+Alt+M`, `Right Ctrl` elsewhere: a shortcut the way
    /// this system writes it.
    pub fn label(&self) -> String {
        self.label_on(cfg!(target_os = "macos"))
    }

    fn label_on(&self, mac: bool) -> String {
        let names: [(&str, &str); 4] = if mac {
            [("control", "⌃"), ("option", "⌥"), ("shift", "⇧"), ("command", "⌘")]
        } else {
            [("control", "Ctrl"), ("option", "Alt"), ("shift", "Shift"), ("command", if cfg!(windows) { "Win" } else { "Super" })]
        };
        match self {
            Shortcut::Hold(Modifier::Fn) => "fn".into(),
            Shortcut::Hold(m) => {
                let own = m.name().trim_start_matches("right_");
                format!("Right {}", names.iter().find(|(n, _)| *n == own).map_or(own, |(_, l)| l))
            }
            Shortcut::Combo { mods, key } => {
                let bits = [mods::CONTROL, mods::OPTION, mods::SHIFT, mods::COMMAND];
                let mut out = String::new();
                for (bit, (_, name)) in bits.iter().zip(names) {
                    if mods & bit != 0 {
                        out.push_str(name);
                        if !mac {
                            out.push('+');
                        }
                    }
                }
                let mut key = key_name(*key).unwrap_or("?").chars();
                out.extend(key.next().map(|c| c.to_ascii_uppercase()));
                out.push_str(key.as_str());
                out
            }
        }
    }

    /// How the user presses it, for the UI: "hold right option", "press ctrl+option+m".
    pub fn describe(&self) -> String {
        match self {
            Shortcut::Hold(Modifier::Fn) => "fn".into(),
            Shortcut::Hold(m) if cfg!(target_os = "macos") => format!("right-hand {}", m.name().trim_start_matches("right_")),
            Shortcut::Hold(_) => self.label().replace("Right ", "right-hand "),
            Shortcut::Combo { .. } if cfg!(target_os = "macos") => self.to_string(),
            Shortcut::Combo { .. } => self.label(),
        }
    }
}

/// The config spelling, which `parse` reads back.
impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Shortcut::Hold(m) => f.write_str(m.name()),
            Shortcut::Combo { mods, key } => {
                for (bit, name) in MOD_NAMES {
                    if mods & bit != 0 {
                        write!(f, "{name}+")?;
                    }
                }
                f.write_str(key_name(*key).unwrap_or("?"))
            }
        }
    }
}

/// Which shortcut is being set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Dictation,
    Meeting,
    /// Talk to the agent (hold to talk, tap for hands-free), like dictation.
    Agent,
}

impl Action {
    pub const ALL: [Action; 3] = [Action::Dictation, Action::Meeting, Action::Agent];

    pub fn label(self) -> &'static str {
        match self {
            Action::Dictation => "Dictation",
            Action::Meeting => "Meeting",
            Action::Agent => "Agent",
        }
    }

    /// Section of the config file the shortcut is saved in.
    pub fn section(self) -> &'static str {
        match self {
            Action::Dictation => "dictation",
            Action::Meeting => "meeting",
            Action::Agent => "agent",
        }
    }
}

type CaptureFn = Box<dyn FnOnce(Option<Shortcut>) + Send>;

/// The shortcuts in force. The key listener reads them on every key, so changes apply at once.
pub struct Shortcuts {
    dictation: RwLock<Option<Shortcut>>,
    meeting: RwLock<Option<Shortcut>>,
    agent: RwLock<Option<Shortcut>>,
    /// Set while the UI waits for the user to press a new shortcut: the next shortcut-like key
    /// goes here (None for Escape) instead of starting anything.
    capture: Mutex<Option<CaptureFn>>,
    /// Set when macOS gives whisp no key presses (the terminal lacks Input Monitoring).
    keyboard_blocked: AtomicBool,
}

/// What to do when whisp is given no key presses.
pub fn keyboard_blocked_help() -> String {
    if cfg!(target_os = "linux") {
        return "whisp can't see the keyboard here (on Wayland no program can), so its shortcuts do nothing. In your desktop's \
                keyboard settings, give the command `whisp dictate` a shortcut: once starts dictating, again finishes. \
                `whisp record` does the same for a meeting"
            .into();
    }
    if cfg!(windows) {
        return "whisp can't see the keyboard, so shortcuts do nothing. Another program, often a security tool, keeps it from that; \
                `whisp dictate` and `whisp record` still work"
            .into();
    }
    let app = crate::permissions::host_app();
    format!(
        "whisp can't see the keyboard, so shortcuts do nothing. Turn on {app} under System Settings → \
         Privacy & Security → Input Monitoring, then quit it (Cmd+Q) and open it again"
    )
}

impl Shortcuts {
    /// Shortcuts from the config. An empty string (or "off") turns one off. A shortcut that does
    /// not parse is left off and reported, so a typo never stops whisp from starting.
    pub fn from_config(dictation: &str, meeting: &str) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let mut read = |text: &str, what: &str| match text.trim() {
            "" | "off" | "none" => None,
            t => match Shortcut::parse(t) {
                Ok(s) => Some(s),
                Err(e) => {
                    problems.push(format!("{what} shortcut off: {e:#}"));
                    None
                }
            },
        };
        let d = read(dictation, "dictation");
        let m = read(meeting, "meeting");
        (Self { dictation: RwLock::new(d), meeting: RwLock::new(m), agent: RwLock::new(None), capture: Mutex::new(None), keyboard_blocked: AtomicBool::new(false) }, problems)
    }

    /// Adds the agent's shortcut from the config (off when the agent is, or when it is taken).
    pub fn with_agent(self, agent: &str) -> (Self, Option<String>) {
        let problem = match agent.trim() {
            "" | "off" | "none" => None,
            t => match Shortcut::parse(t).and_then(|s| self.set(Action::Agent, Some(s))) {
                Ok(()) => None,
                Err(e) => Some(format!("agent shortcut off: {e:#}")),
            },
        };
        (self, problem)
    }

    fn lock(&self, action: Action) -> &RwLock<Option<Shortcut>> {
        match action {
            Action::Dictation => &self.dictation,
            Action::Meeting => &self.meeting,
            Action::Agent => &self.agent,
        }
    }

    pub fn get(&self, action: Action) -> Option<Shortcut> {
        *self.lock(action).read().unwrap_or_else(|e| e.into_inner())
    }

    /// Sets (or clears) one shortcut. Refuses one the other action already uses.
    pub fn set(&self, action: Action, shortcut: Option<Shortcut>) -> Result<()> {
        if let Some(s) = shortcut {
            if let Some(other) = Action::ALL.into_iter().find(|a| *a != action && self.get(*a) == Some(s)) {
                bail!("{s} is already the {} shortcut", other.label().to_lowercase());
            }
        }
        *self.lock(action).write().unwrap_or_else(|e| e.into_inner()) = shortcut;
        Ok(())
    }

    /// Hands the next pressed shortcut (None if Escape) to `done`, instead of acting on it.
    pub fn start_capture(&self, done: impl FnOnce(Option<Shortcut>) + Send + 'static) {
        *self.capture.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(done));
    }

    pub fn cancel_capture(&self) {
        self.capture.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    /// Whether macOS refuses whisp the keyboard (set by the key listener).
    pub fn keyboard_blocked(&self) -> bool {
        self.keyboard_blocked.load(Ordering::Relaxed)
    }

    pub fn set_keyboard_blocked(&self, blocked: bool) {
        self.keyboard_blocked.store(blocked, Ordering::Relaxed);
    }

    pub fn capturing(&self) -> bool {
        self.capture.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Called by the key listener with what was pressed. Returns true if a capture took it.
    pub fn deliver_capture(&self, pressed: Option<Shortcut>) -> bool {
        let done = self.capture.lock().unwrap_or_else(|e| e.into_inner()).take();
        match done {
            Some(f) => {
                f(pressed);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_spellings_round_trip() {
        for text in ["right_option", "fn", "ctrl+option+m", "cmd+shift+f5", "f5", "ctrl+option+space", "option+cmd+1"] {
            let s = Shortcut::parse(text).unwrap();
            assert_eq!(Shortcut::parse(&s.to_string()).unwrap(), s, "{text}");
        }
        assert_eq!(Shortcut::parse("option+cmd+1").unwrap().to_string(), "option+cmd+1");
        assert_eq!(Shortcut::parse("Cmd + Ctrl + M").unwrap().to_string(), "ctrl+cmd+m");
        assert_eq!(Shortcut::parse("right_alt").unwrap(), Shortcut::Hold(Modifier::RightOption));
    }

    #[test]
    fn each_system_has_its_own_way_to_write_a_shortcut() {
        for (text, mac, pc) in [("ctrl+option+m", "⌃⌥M", "Ctrl+Alt+M"), ("right_control", "Right ⌃", "Right Ctrl"), ("shift+f5", "⇧F5", "Shift+F5"), ("ctrl+space", "⌃Space", "Ctrl+Space"), ("fn", "fn", "fn")] {
            let s = Shortcut::parse(text).unwrap();
            assert_eq!((s.label_on(true).as_str(), s.label_on(false).as_str()), (mac, pc));
        }
    }

    #[test]
    fn shortcuts_that_would_fire_while_typing_are_refused() {
        assert!(Shortcut::parse("m").is_err());
        assert!(Shortcut::parse("shift+m").is_err());
        assert!(Shortcut::parse("ctrl+m").is_ok());
        assert!(Shortcut::parse("shift+f9").is_ok());
        assert!(Shortcut::parse("hyper+m").is_err());
        assert!(Shortcut::parse("ctrl+").is_err());
        assert!(Shortcut::parse("ctrl+banana").is_err());
    }

    #[test]
    fn modifiers_map_to_their_key_codes() {
        assert_eq!(Modifier::from_keycode(61), Some(Modifier::RightOption));
        assert_eq!(Modifier::from_keycode(58), None, "left option is not a dictation key");
    }

    #[test]
    fn bad_config_turns_a_shortcut_off_instead_of_failing() {
        let (s, problems) = Shortcuts::from_config("right_option", "ctrl+banana");
        assert_eq!(s.get(Action::Dictation), Some(Shortcut::Hold(Modifier::RightOption)));
        assert_eq!(s.get(Action::Meeting), None);
        assert_eq!(problems.len(), 1);
        let (s, problems) = Shortcuts::from_config("right_option", "");
        assert_eq!(s.get(Action::Meeting), None);
        assert!(problems.is_empty());
    }

    #[test]
    fn the_same_shortcut_cannot_do_both() {
        let (s, _) = Shortcuts::from_config("ctrl+option+d", "ctrl+option+m");
        let d = Shortcut::parse("ctrl+option+d").unwrap();
        assert!(s.set(Action::Meeting, Some(d)).is_err());
        assert!(s.set(Action::Meeting, None).is_ok());
        assert_eq!(s.get(Action::Meeting), None);
    }

    #[test]
    fn the_agent_shortcut_is_added_unless_taken() {
        let (s, _) = Shortcuts::from_config("right_option", "ctrl+option+m");
        let (s, problem) = s.with_agent("right_command");
        assert_eq!(problem, None);
        assert_eq!(s.get(Action::Agent), Some(Shortcut::Hold(Modifier::RightCommand)));
        let (s, _) = Shortcuts::from_config("right_option", "");
        let (s, problem) = s.with_agent("right_option");
        assert!(problem.unwrap().contains("already the dictation"));
        assert_eq!(s.get(Action::Agent), None);
        let (s, problem) = s.with_agent("off");
        assert_eq!((s.get(Action::Agent), problem), (None, None));
    }

    #[test]
    fn capture_takes_one_key_then_stops() {
        let (s, _) = Shortcuts::from_config("right_option", "");
        let got = std::sync::Arc::new(Mutex::new(None));
        let g = got.clone();
        s.start_capture(move |k| *g.lock().unwrap() = Some(k));
        assert!(s.capturing());
        let f5 = Shortcut::parse("f5").unwrap();
        assert!(s.deliver_capture(Some(f5)));
        assert_eq!(*got.lock().unwrap(), Some(Some(f5)));
        assert!(!s.capturing());
        assert!(!s.deliver_capture(Some(f5)), "nothing waits any more");
    }
}
