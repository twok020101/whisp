//! Pastes text at the caret: puts it on the clipboard, posts ⌘V, then puts the user's own
//! clipboard back. Needs Accessibility permission for the terminal app.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use arboard::SetExtApple;
use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;
use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

const KEY_V: u16 = 9;
/// Time the target app gets to read the clipboard before it is restored.
const RESTORE_AFTER: Duration = Duration::from_millis(500);

/// Whether this process may post keystrokes. With `prompt`, macOS shows its permission dialog.
pub fn accessibility_trusted(prompt: bool) -> bool {
    unsafe {
        if !prompt {
            return accessibility_sys::AXIsProcessTrusted();
        }
        let key = CFString::wrap_under_get_rule(accessibility_sys::kAXTrustedCheckOptionPrompt);
        let options = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), CFBoolean::true_value().as_CFType())]);
        accessibility_sys::AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef() as _)
    }
}

/// Puts text on the clipboard (no paste).
pub fn copy_text(text: &str) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| anyhow!("clipboard: {e}"))?;
    clipboard.set_text(text.to_owned()).map_err(|e| anyhow!("clipboard: {e}"))
}

/// Puts text on the clipboard for a moment, marked so that clipboard managers don't keep it
/// (http://nspasteboard.org). What was there before is put back the same way: it may be a password
/// whose own mark was lost when it was read, and a manager that may keep it has it already.
fn lend(clipboard: &mut arboard::Clipboard, text: String) -> Result<()> {
    clipboard.set().exclude_from_history().text(text).map_err(|e| anyhow!("clipboard: {e}"))
}

pub fn paste_text(text: &str) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| anyhow!("clipboard: {e}"))?;
    let saved = clipboard.get_text().ok();
    lend(&mut clipboard, text.to_owned())?;
    if !accessibility_trusted(false) {
        bail!(
            "copied to the clipboard but not pasted: allow your terminal app under System Settings → \
             Privacy & Security → Accessibility"
        );
    }
    post_cmd_v()?;
    std::thread::sleep(RESTORE_AFTER);
    // Put the user's clipboard back, unless they copied something new in the meantime.
    if let Some(old) = saved {
        if clipboard.get_text().ok().as_deref() == Some(text) {
            let _ = lend(&mut clipboard, old);
        }
    }
    Ok(())
}

fn post_cmd_v() -> Result<()> {
    let source = || {
        CGEventSource::new(CGEventSourceStateID::HIDSystemState)
            .map_err(|_| anyhow!("could not create a keyboard event source"))
    };
    let down = CGEvent::new_keyboard_event(source()?, KEY_V, true)
        .map_err(|_| anyhow!("could not create ⌘V"))?;
    down.set_flags(CGEventFlags::CGEventFlagCommand);
    let up = CGEvent::new_keyboard_event(source()?, KEY_V, false)
        .map_err(|_| anyhow!("could not create ⌘V"))?;
    up.set_flags(CGEventFlags::CGEventFlagCommand);
    down.post(CGEventTapLocation::HID);
    std::thread::sleep(Duration::from_millis(15));
    up.post(CGEventTapLocation::HID);
    Ok(())
}
