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
}

static TAP_PORT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

#[derive(Default)]
struct State {
    /// The dictation shortcut the flags below belong to; a change resets them.
    dictation: Option<Shortcut>,
    /// The dictation key (modifier or combination) is down.
    held: bool,
    /// While recording a shortcut: a right-hand modifier pressed with nothing else yet.
    capture_mod: Option<Modifier>,
}

/// Runs the key listener on the current thread until the process exits.
pub fn listen_shortcuts(shortcuts: Arc<Shortcuts>, tx: Sender<Hit>) -> Result<()> {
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
            let dictation = shortcuts.get(Action::Dictation);
            if st.dictation != dictation {
                *st = State { dictation, ..State::default() };
            }
            let send = |hit: Hit| {
                let _ = tx.send(hit);
            };

            if shortcuts.capturing() {
                capture(&shortcuts, &mut st, event_type, code, flags, repeat);
                return CallbackResult::Keep;
            }

            match event_type {
                CGEventType::FlagsChanged => {
                    if let Some(Shortcut::Hold(m)) = dictation {
                        let (key, bit) = m.key_spec();
                        if code == key {
                            let down = flags & bit != 0;
                            if down != st.held {
                                st.held = down;
                                send(Hit::Dictation(if down { KeyEvent::Down } else { KeyEvent::Up }));
                            }
                        } else if st.held {
                            send(Hit::Dictation(KeyEvent::Chord));
                        }
                    }
                }
                CGEventType::KeyDown => {
                    if matches!(dictation, Some(Shortcut::Hold(_))) && st.held {
                        // Option+e and the like: the key is being used as a modifier.
                        send(Hit::Dictation(KeyEvent::Chord));
                    }
                    if repeat {
                        return CallbackResult::Keep;
                    }
                    let pressed = Shortcut::Combo { mods: flags & mods::ALL, key: code };
                    if dictation == Some(pressed) && !st.held {
                        st.held = true;
                        send(Hit::Dictation(KeyEvent::Down));
                    }
                    if shortcuts.get(Action::Meeting) == Some(pressed) {
                        send(Hit::Meeting);
                    }
                }
                CGEventType::KeyUp => {
                    if let Some(Shortcut::Combo { key, .. }) = dictation {
                        // Released modifiers first or the key first: either way the key's up ends it.
                        if code == key && st.held {
                            st.held = false;
                            send(Hit::Dictation(KeyEvent::Up));
                        }
                    }
                }
                _ => {}
            }
            CallbackResult::Keep
        },
    )
    .map_err(|_| {
        anyhow!(
            "could not watch the keyboard. Allow your terminal app under System Settings → \
             Privacy & Security → Input Monitoring, then restart it."
        )
    })?;
    TAP_PORT.store(tap.mach_port().as_concrete_TypeRef() as *mut c_void, Ordering::Relaxed);
    let source = tap
        .mach_port()
        .create_runloop_source(0)
        .map_err(|_| anyhow!("could not create the keyboard run loop source"))?;
    unsafe { CFRunLoop::get_current().add_source(&source, kCFRunLoopCommonModes) };
    tap.enable();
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
