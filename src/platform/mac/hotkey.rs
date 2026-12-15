//! Global push-to-talk key, read with a listen-only CGEventTap (needs Input Monitoring for the
//! terminal app). Only modifier keys are offered, so holding one never types anything.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::mpsc::Sender;

use anyhow::{anyhow, bail, Result};
use core_foundation::base::TCFType;
use core_foundation::runloop::{kCFRunLoopCommonModes, CFRunLoop};
use core_graphics::event::{
    CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CallbackResult, EventField,
};

use crate::platform::KeyEvent;

/// (virtual keycode, device-dependent flag bit that is set while that key is down)
fn key_spec(name: &str) -> Result<(i64, u64)> {
    Ok(match name {
        "right_option" | "right_alt" => (61, 0x40),
        "right_command" | "right_cmd" => (54, 0x10),
        "right_control" | "right_ctrl" => (62, 0x2000),
        "right_shift" => (60, 0x04),
        "fn" | "globe" => (63, 0x0080_0000),
        other => bail!(
            "unknown hotkey \"{other}\" (use right_option, right_command, right_control, right_shift or fn)"
        ),
    })
}

extern "C" {
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
}

static TAP_PORT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Runs the key listener on the current thread until the process exits.
pub fn listen_hotkey(key: &str, tx: Sender<KeyEvent>) -> Result<()> {
    let (keycode, flag_bit) = key_spec(key)?;
    let held = AtomicBool::new(false);
    let tap = CGEventTap::new(
        CGEventTapLocation::HID,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::ListenOnly,
        vec![CGEventType::FlagsChanged, CGEventType::KeyDown],
        move |_proxy, event_type, event| {
            match event_type {
                CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
                    let port = TAP_PORT.load(Ordering::Relaxed);
                    if !port.is_null() {
                        unsafe { CGEventTapEnable(port, true) };
                    }
                }
                CGEventType::FlagsChanged => {
                    let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE);
                    if code == keycode {
                        let down = event.get_flags().bits() & flag_bit != 0;
                        if down != held.swap(down, Ordering::Relaxed) {
                            let _ = tx.send(if down { KeyEvent::Down } else { KeyEvent::Up });
                        }
                    } else if held.load(Ordering::Relaxed) {
                        let _ = tx.send(KeyEvent::Chord);
                    }
                }
                CGEventType::KeyDown => {
                    if held.load(Ordering::Relaxed) {
                        let _ = tx.send(KeyEvent::Chord);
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
