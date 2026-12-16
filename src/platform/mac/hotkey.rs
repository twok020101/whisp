//! Global shortcuts, read with a listen-only CGEventTap (needs Input Monitoring for the terminal
//! app). Listen-only means whisp never swallows a key: the app in front still receives it.
//!
//! The shortcuts are read from `Shortcuts` on every event, so a change in the UI applies at once.
//! While the UI is recording a new shortcut, the next one pressed goes to it instead.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use core_foundation::base::TCFType;
use core_foundation::runloop::{kCFRunLoopCommonModes, CFRunLoop};
use core_graphics::event::{
    CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CallbackResult, EventField,
};

use crate::platform::{Hit, KeyEvent};
use crate::shortcut::{self, mods, Action, Modifier, Shortcut, Shortcuts};

extern "C" {
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventTapIsEnabled(tap: *mut c_void) -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

/// Whether macOS lets this terminal (and so whisp) see key presses: Input Monitoring. With
/// `ask`, macOS also puts the terminal in that list and shows its prompt the first time.
pub fn keyboard_allowed(ask: bool) -> bool {
    unsafe {
        if CGPreflightListenEventAccess() {
            return true;
        }
        ask && CGRequestListenEventAccess()
    }
}

static TAP_PORT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// One hold-to-talk shortcut (dictation, the agent) and whether its key is down.
#[derive(Default)]
struct Held {
    shortcut: Option<Shortcut>,
    held: bool,
}

impl Held {
    /// A shortcut changed in the UI starts from "not held".
    fn sync(&mut self, now: Option<Shortcut>) {
        if self.shortcut != now {
            *self = Held { shortcut: now, held: false };
        }
    }

    /// What a key event means for this shortcut: up to two changes (a chord, then a press).
    fn on(&mut self, event_type: CGEventType, code: u16, flags: u64, repeat: bool) -> [Option<KeyEvent>; 2] {
        let mut out = [None, None];
        match event_type {
            CGEventType::FlagsChanged => {
                if let Some(Shortcut::Hold(m)) = self.shortcut {
                    let (key, bit) = m.key_spec();
                    if code == key {
                        let down = flags & bit != 0;
                        if down != self.held {
                            self.held = down;
                            out[0] = Some(if down { KeyEvent::Down } else { KeyEvent::Up });
                        }
                    } else if self.held {
                        out[0] = Some(KeyEvent::Chord);
                    }
                }
            }
            CGEventType::KeyDown => {
                if matches!(self.shortcut, Some(Shortcut::Hold(_))) && self.held {
                    // Option+e and the like: the key is being used as a modifier.
                    out[0] = Some(KeyEvent::Chord);
                }
                if !repeat && self.shortcut == Some(Shortcut::Combo { mods: flags & mods::ALL, key: code }) && !self.held {
                    self.held = true;
                    out[1] = Some(KeyEvent::Down);
                }
            }
            CGEventType::KeyUp => {
                if let Some(Shortcut::Combo { key, .. }) = self.shortcut {
                    // Released modifiers first or the key first: either way the key's up ends it.
                    if code == key && self.held {
                        self.held = false;
                        out[0] = Some(KeyEvent::Up);
                    }
                }
            }
            _ => {}
        }
        out
    }
}

#[derive(Default)]
struct State {
    dictation: Held,
    agent: Held,
    /// While recording a shortcut: a right-hand modifier pressed with nothing else yet.
    capture_mod: Option<Modifier>,
}

/// Runs the key listener on the current thread until the process exits.
pub fn listen_shortcuts(shortcuts: Arc<Shortcuts>, tx: Sender<Hit>) -> Result<()> {
    // Without Input Monitoring macOS still makes the tap, but switched off and blind to key
    // presses, so nothing would ever say why the shortcuts do nothing.
    if !keyboard_allowed(true) {
        shortcuts.set_keyboard_blocked(true);
        return Err(anyhow!(shortcut::keyboard_blocked_help()));
    }
    let blocked = shortcuts.clone();
    let state = Mutex::new(State::default());
    let tap = CGEventTap::new(
        CGEventTapLocation::HID,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::ListenOnly,
        vec![CGEventType::FlagsChanged, CGEventType::KeyDown, CGEventType::KeyUp],
        move |_proxy, event_type, event| {
            if matches!(event_type, CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput) {
                let port = TAP_PORT.load(Ordering::Relaxed);
                if !port.is_null() {
                    unsafe { CGEventTapEnable(port, true) };
                }
                return CallbackResult::Keep;
            }
            let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
            let flags = event.get_flags().bits();
            let repeat = event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0;
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.dictation.sync(shortcuts.get(Action::Dictation));
            st.agent.sync(shortcuts.get(Action::Agent));
            let send = |hit: Hit| {
                let _ = tx.send(hit);
            };

            if shortcuts.capturing() {
                capture(&shortcuts, &mut st, event_type, code, flags, repeat);
                return CallbackResult::Keep;
            }

            for k in st.dictation.on(event_type, code, flags, repeat).into_iter().flatten() {
                send(Hit::Dictation(k));
            }
            for k in st.agent.on(event_type, code, flags, repeat).into_iter().flatten() {
                send(Hit::Agent(k));
            }
            if matches!(event_type, CGEventType::KeyDown) && !repeat {
                let pressed = Shortcut::Combo { mods: flags & mods::ALL, key: code };
                if shortcuts.get(Action::Meeting) == Some(pressed) {
                    send(Hit::Meeting);
                }
                if code == shortcut::ESCAPE && flags & mods::ALL == 0 {
                    send(Hit::Escape);
                }
            }
            CallbackResult::Keep
        },
    )
    .map_err(|_| {
        blocked.set_keyboard_blocked(true);
        anyhow!(shortcut::keyboard_blocked_help())
    })?;
    let port = tap.mach_port().as_concrete_TypeRef() as *mut c_void;
    TAP_PORT.store(port, Ordering::Relaxed);
    let source = tap
        .mach_port()
        .create_runloop_source(0)
        .map_err(|_| anyhow!("could not create the keyboard run loop source"))?;
    unsafe { CFRunLoop::get_current().add_source(&source, kCFRunLoopCommonModes) };
    tap.enable();
    if !unsafe { CGEventTapIsEnabled(port) } {
        blocked.set_keyboard_blocked(true);
        return Err(anyhow!(shortcut::keyboard_blocked_help()));
    }
    CFRunLoop::run_current();
    Ok(())
}

/// Recording a new shortcut: a right-hand modifier pressed and released alone, or a key with
/// modifiers. Escape cancels. A plain letter is ignored (it would fire while typing).
fn capture(shortcuts: &Shortcuts, st: &mut State, event_type: CGEventType, code: u16, flags: u64, repeat: bool) {
    match event_type {
        CGEventType::FlagsChanged => match Modifier::from_keycode(code) {
            Some(m) if flags & m.key_spec().1 != 0 => st.capture_mod = Some(m),
            Some(m) if st.capture_mod == Some(m) => {
                st.capture_mod = None;
                shortcuts.deliver_capture(Some(Shortcut::Hold(m)));
            }
            // Another modifier joined: a combination is on its way.
            _ => st.capture_mod = None,
        },
        CGEventType::KeyDown if !repeat => {
            st.capture_mod = None;
            let mods = flags & mods::ALL;
            if code == shortcut::ESCAPE && mods == 0 {
                shortcuts.deliver_capture(None);
            } else if let Ok(s) = Shortcut::combo(mods, code) {
                shortcuts.deliver_capture(Some(s));
            }
        }
        _ => {}
    }
}
