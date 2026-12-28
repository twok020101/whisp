//! Global shortcuts, read with a listen-only CGEventTap (needs Input Monitoring for the terminal
//! app). Listen-only means whisp never swallows a key: the app in front still receives it. Of the
//! mouse it only learns that a button went down, for a click with the key held. `keys` says what
//! each press means.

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

use crate::platform::keys::{Change, KeyChange, Listener};
use crate::platform::Hit;
use crate::shortcut::{self, Shortcuts};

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

/// Runs the key listener on the current thread until the process exits.
pub fn listen_shortcuts(shortcuts: Arc<Shortcuts>, tx: Sender<Hit>) -> Result<()> {
    // Without Input Monitoring macOS still makes the tap, but switched off and blind to key
    // presses, so nothing would ever say why the shortcuts do nothing.
    if !keyboard_allowed(true) {
        shortcuts.set_keyboard_blocked(true);
        return Err(anyhow!(shortcut::keyboard_blocked_help()));
    }
    let blocked = shortcuts.clone();
    let listener = Mutex::new(Listener::new(shortcuts, tx));
    let tap = CGEventTap::new(
        CGEventTapLocation::HID,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::ListenOnly,
        vec![
            CGEventType::FlagsChanged,
            CGEventType::KeyDown,
            CGEventType::KeyUp,
            CGEventType::LeftMouseDown,
            CGEventType::RightMouseDown,
            CGEventType::OtherMouseDown,
        ],
        move |_proxy, event_type, event| {
            if matches!(event_type, CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput) {
                let port = TAP_PORT.load(Ordering::Relaxed);
                if !port.is_null() {
                    unsafe { CGEventTapEnable(port, true) };
                }
                return CallbackResult::Keep;
            }
            let what = match event_type {
                CGEventType::FlagsChanged => Change::Modifier,
                CGEventType::KeyDown => Change::Down,
                CGEventType::KeyUp => Change::Up,
                CGEventType::LeftMouseDown | CGEventType::RightMouseDown | CGEventType::OtherMouseDown => Change::Click,
                _ => return CallbackResult::Keep,
            };
            listener.lock().unwrap_or_else(|e| e.into_inner()).on(KeyChange {
                what,
                code: event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16,
                flags: event.get_flags().bits(),
                repeat: event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0,
            });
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
