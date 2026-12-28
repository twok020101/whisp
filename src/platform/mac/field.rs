//! The text field you are typing in, read again a little after a dictation went into it, to count
//! the words you changed (see usage.rs). Only while sharing is on.

use accessibility_sys::{AXUIElementCreateSystemWide, AXUIElementSetMessagingTimeout};

use super::ax::{element_one, value_text};
use super::probe::{as_text, copy_attr, Element};

/// How long the app may take to answer.
const TIMEOUT_S: f32 = 0.5;
/// A field with more text than this is left alone: a whole document is slow to read.
const MAX_CHARS: i64 = 20_000;

pub struct Field(Element);
// AXUIElements are CoreFoundation objects that may be used from any thread.
unsafe impl Send for Field {}

/// The field with the caret, or `None` when the app does not say. Never a password field.
pub fn focused_field() -> Option<Field> {
    let system = Element(unsafe { AXUIElementCreateSystemWide() });
    if system.0.is_null() {
        // Nothing to release.
        std::mem::forget(system);
        return None;
    }
    unsafe { AXUIElementSetMessagingTimeout(system.0, TIMEOUT_S) };
    let field = element_one(copy_attr(system.0, "AXFocusedUIElement"))?;
    unsafe { AXUIElementSetMessagingTimeout(field.0, TIMEOUT_S) };
    let secret = copy_attr(field.0, "AXSubrole").as_ref().and_then(as_text).is_some_and(|s| s == "AXSecureTextField");
    (!secret).then_some(Field(field))
}

impl Field {
    /// What it holds now, also when another field has the caret since.
    pub fn text(&self) -> Option<String> {
        let long = copy_attr(self.0 .0, "AXNumberOfCharacters").as_ref().and_then(value_text).and_then(|n| n.parse::<i64>().ok());
        if long.is_some_and(|n| n > MAX_CHARS) {
            return None;
        }
        copy_attr(self.0 .0, "AXValue").as_ref().and_then(as_text)
    }
}
