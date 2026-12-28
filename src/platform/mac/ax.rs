//! The agent's screen on the Mac: apps read and driven through Accessibility, by name.
//!
//! A snapshot walks an app's windows (or its menus, or its menu-bar icon) and keeps every
//! element it read, so a later step can press element 12 without searching again. Each element
//! is read with one call for all its attributes, which keeps a full window to a few hundred
//! milliseconds even in Chrome. Keys and typed text go to the app in front as keyboard events.

use std::collections::HashMap;
use std::ffi::c_void;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use accessibility_sys::{
    kAXErrorActionUnsupported, kAXErrorCannotComplete, kAXErrorInvalidUIElement, kAXValueTypeCGPoint,
    kAXValueTypeCGSize, AXUIElementCopyMultipleAttributeValues, AXUIElementCreateApplication,
    AXUIElementGetTypeID, AXUIElementPerformAction, AXUIElementSetAttributeValue,
    AXUIElementSetMessagingTimeout, AXValueGetValue, AXValueRef,
};
use anyhow::{anyhow, bail, Result};
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFGetTypeID, CFRetain, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::{CGPoint, CGSize};

use super::probe::{as_text, copy_attr, enable_tree, Element};
use crate::agent::uiplan::{parse_keys, Act, Node, OwnKeys, Scope, Screen};

const MAX_NODES: usize = 4000;
const MAX_DEPTH: usize = 40;
/// Windows read per snapshot, front first.
const MAX_WINDOWS: usize = 4;
/// How long one Accessibility call may take before the app counts as busy.
const AX_TIMEOUT_S: f32 = 1.0;
/// A window with fewer elements than this may be a web view that is still building its tree.
const THIN_TREE: usize = 40;
const TREE_WAIT: Duration = Duration::from_millis(2_400);
/// How much of a text area (a terminal, an editor, a draft) is kept, from its end.
const TEXT_AREA_CHARS: usize = 8_000;
/// Roles that carry content. A window with none of them has only its frame to show so far.
const CONTENT_ROLES: [&str; 6] = ["WebArea", "StaticText", "TextArea", "Cell", "Row", "Heading"];
const TREE_POLL: Duration = Duration::from_millis(300);
/// Text longer than this is pasted instead of typed.
const PASTE_OVER: usize = 300;
/// Characters per typed key event (macOS takes at most 20 UTF-16 units).
const TYPE_CHUNK: usize = 20;
const KEY_RETURN: u16 = 36;
const KEY_TAB: u16 = 48;
const KEY_COMMAND: u16 = 55;
const ATTRS: [&str; 7] = ["AXRole", "AXTitle", "AXDescription", "AXValue", "AXIdentifier", "AXDOMIdentifier", "AXChildren"];

/// The elements of an app's latest snapshot, in node order.
struct Held(Vec<Element>);
// AXUIElements are CoreFoundation objects that may be used from any thread.
unsafe impl Send for Held {}

#[derive(Default)]
pub struct MacScreen {
    latest: Mutex<HashMap<String, Held>>,
    /// Apps already asked to build their accessibility tree (by process id).
    woken: Mutex<std::collections::HashSet<i32>>,
}

impl Screen for MacScreen {
    fn frontmost(&self) -> Result<String> {
        let asn = run("lsappinfo", &["front"])?;
        let asn = asn.trim();
        if asn.is_empty() {
            bail!("no app is in front");
        }
        let info = run("lsappinfo", &["info", "-only", "name", asn])?;
        info_name(&info).ok_or_else(|| anyhow!("could not tell which app is in front"))
    }

    fn activate(&self, app: &str) -> Result<()> {
        if self.frontmost().map(|f| same_app(&f, app)).unwrap_or(false) {
            return Ok(());
        }
        let out = Command::new("open").args(["-a", app]).output()?;
        if !out.status.success() {
            bail!("could not open {app}: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if self.frontmost().map(|f| same_app(&f, app)).unwrap_or(false) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        bail!("{app} opened but did not come to the front")
    }

    fn snapshot(&self, app: &str, scope: Scope) -> Result<Vec<Node>> {
        if !super::accessibility_trusted(false) {
            bail!(
                "whisp may not read apps yet: allow your terminal app under System Settings → Privacy & \
                 Security → Accessibility"
            );
        }
        let pid = pid_of(app)?;
        let root = Element(unsafe { AXUIElementCreateApplication(pid) });
        if root.0.is_null() {
            bail!("could not reach {app}");
        }
        unsafe { AXUIElementSetMessagingTimeout(root.0, AX_TIMEOUT_S) };
        enable_tree(root.0);
        let (attr, what) = match scope {
            Scope::Window => ("AXWindows", "window"),
            Scope::Menubar => ("AXMenuBar", "menu bar"),
            Scope::Status => ("AXExtrasMenuBar", "menu-bar icon"),
        };
        let (value, code) = copy_attr_code(root.0, attr);
        let mut roots = match scope {
            Scope::Window => element_list(value),
            _ => element_one(value).into_iter().collect(),
        };
        if roots.is_empty() && scope == Scope::Window {
            // Some apps list no windows but still answer for the one in focus.
            for single in ["AXFocusedWindow", "AXMainWindow"] {
                if let Some(w) = element_one(copy_attr(root.0, single)) {
                    roots.push(w);
                    break;
                }
            }
        }
        roots.truncate(MAX_WINDOWS);
        if roots.is_empty() {
            self.latest.lock().unwrap().remove(&key(app));
            if code != 0 {
                bail!("{app} did not show its {what} ({})", ax_code(code));
            }
            return Ok(Vec::new());
        }
        let mut walk = Walk::new();
        for r in &roots {
            walk.visit(retained(r), 0);
        }
        // Web-based apps (Teams, Slack, anything Electron) build their tree only once asked, and
        // take a moment: the first look after `enable_tree` sees an empty page.
        // A browser shows its tabs and toolbar at once and the page a moment later, so a window
        // with no content at all is waited for too, once per app.
        let frame_only = |nodes: &[Node]| !nodes.iter().any(|n| CONTENT_ROLES.contains(&n.role.as_str()));
        let first_look = self.woken.lock().unwrap().insert(pid);
        let mut waited = Duration::ZERO;
        while scope == Scope::Window
            && (walk.nodes.len() < THIN_TREE || (first_look && frame_only(&walk.nodes)))
            && waited < TREE_WAIT
        {
            std::thread::sleep(TREE_POLL);
            waited += TREE_POLL;
            let mut again = Walk::new();
            for r in &roots {
                again.visit(retained(r), 0);
            }
            if again.nodes.len() > walk.nodes.len() {
                walk = again;
            }
        }
        let nodes = walk.nodes;
        self.latest.lock().unwrap().insert(key(app), Held(walk.held));
        Ok(nodes)
    }

    fn perform(&self, app: &str, id: usize, act: &Act) -> Result<()> {
        let latest = self.latest.lock().unwrap();
        let el = latest
            .get(&key(app))
            .and_then(|h| h.0.get(id))
            .ok_or_else(|| anyhow!("element {id} is not in the latest look at {app}; look again"))?;
        let el = el.0;
        match act {
            Act::Press => {
                let err = unsafe { AXUIElementPerformAction(el, CFString::new("AXPress").as_concrete_TypeRef()) };
                match err {
                    0 => Ok(()),
                    // Some elements (web links, list rows) ignore Press but take a real click.
                    e if e == kAXErrorActionUnsupported || e == kAXErrorCannotComplete => click(el),
                    e => Err(ax_error(e, "press")),
                }
            }
            Act::Focus => set(el, "AXFocused", CFBoolean::true_value().as_CFTypeRef(), "focus"),
            Act::Set(text) => {
                let value = CFString::new(text);
                set(el, "AXValue", value.as_CFTypeRef(), "set the value of")
            }
            Act::Click => click(el),
            Act::Scroll(lines) => scroll(el, *lines),
        }
    }

    fn keys(&self, combo: &str) -> Result<()> {
        let (flags, code) = parse_keys(combo)?;
        key_press(code, CGEventFlags::from_bits_truncate(flags))
    }

    fn own_keys(&self, id: i32) -> Option<OwnKeys> {
        super::system::own_keys(id)
    }

    fn press_own(&self, keys: OwnKeys) -> Result<()> {
        if !super::accessibility_trusted(false) {
            bail!("whisp may not press keys yet: allow it under System Settings → Privacy & Security → Accessibility");
        }
        let flags = CGEventFlags::from_bits_truncate(keys.flags);
        // The app switcher goes to the other app when Command is let go of, so that key has to
        // go down and up like the rest.
        let held = (keys.code == KEY_TAB && flags.contains(CGEventFlags::CGEventFlagCommand)).then_some(KEY_COMMAND);
        if let Some(key) = held {
            key_event(key, flags, true)?;
        }
        let pressed = key_press(keys.code, flags);
        if let Some(key) = held {
            key_event(key, CGEventFlags::empty(), false)?;
        }
        pressed
    }

    fn change_brightness(&self, change: &dyn Fn(f32) -> f32) -> Result<Vec<f32>> {
        super::system::change_brightness(change)
    }

    fn type_text(&self, text: &str) -> Result<()> {
        if text.chars().count() > PASTE_OVER {
            return super::paste_text(text);
        }
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                key_press(KEY_RETURN, CGEventFlags::empty())?;
            }
            for chunk in utf16_chunks(line, TYPE_CHUNK) {
                for down in [true, false] {
                    let ev = CGEvent::new_keyboard_event(source()?, 0, down)
                        .map_err(|_| anyhow!("could not create a key event"))?;
                    ev.set_string_from_utf16_unchecked(&chunk);
                    ev.post(CGEventTapLocation::HID);
                }
                std::thread::sleep(Duration::from_millis(4));
            }
        }
        Ok(())
    }
}

struct Walk {
    nodes: Vec<Node>,
    held: Vec<Element>,
    attrs: CFArray<CFString>,
}

impl Walk {
    fn new() -> Self {
        let names: Vec<CFString> = ATTRS.iter().map(|a| CFString::new(a)).collect();
        Self { nodes: Vec::new(), held: Vec::new(), attrs: CFArray::from_CFTypes(&names) }
    }

    fn visit(&mut self, el: Element, depth: usize) {
        if self.nodes.len() >= MAX_NODES || depth > MAX_DEPTH {
            return;
        }
        let mut raw: CFArrayRef = std::ptr::null();
        let err = unsafe {
            AXUIElementCopyMultipleAttributeValues(el.0, self.attrs.as_concrete_TypeRef(), 0, &mut raw)
        };
        if err != 0 || raw.is_null() {
            return;
        }
        let values: CFArray<*const c_void> = unsafe { CFArray::wrap_under_create_rule(raw) };
        let get = |i: usize| -> Option<CFType> {
            let item = values.get(i as isize)?;
            let ptr = *item;
            (!ptr.is_null()).then(|| unsafe { CFType::wrap_under_get_rule(ptr) })
        };
        let text = |i: usize| get(i).as_ref().and_then(value_text).unwrap_or_default();
        let role = text(0);
        let title = Some(text(1)).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| text(2));
        let value = text(3);
        let value: String = if role == "AXTextArea" {
            // A terminal or an editor is one long text: the end is where the news is.
            let skip = value.chars().count().saturating_sub(TEXT_AREA_CHARS);
            value.chars().skip(skip).collect()
        } else {
            value.chars().take(300).collect()
        };
        let ident = Some(text(4)).filter(|t| !t.is_empty()).unwrap_or_else(|| text(5));
        let kids = element_list(get(6));
        self.nodes.push(Node {
            id: self.nodes.len(),
            depth,
            role: role.trim_start_matches("AX").to_string(),
            title: title.trim().to_string(),
            value: value.trim().to_string(),
            ident,
        });
        self.held.push(el);
        for kid in kids {
            self.visit(kid, depth + 1);
        }
    }
}

/// A second owner of the same element.
pub(super) fn retained(el: &Element) -> Element {
    unsafe { CFRetain(el.0 as CFTypeRef) };
    Element(el.0)
}

/// Text of a string, boolean or number attribute (a checkbox's value is 0 or 1).
pub(super) fn value_text(v: &CFType) -> Option<String> {
    if let Some(t) = as_text(v) {
        return Some(t);
    }
    if v.instance_of::<CFNumber>() {
        let n = unsafe { CFNumber::wrap_under_get_rule(v.as_CFTypeRef() as _) };
        if let Some(i) = n.to_i64() {
            return Some(i.to_string());
        }
        return n.to_f64().map(|f| format!("{f:.2}"));
    }
    None
}

/// The AXUIElements an array attribute holds.
pub(super) fn element_list(value: Option<CFType>) -> Vec<Element> {
    let Some(value) = value else { return Vec::new() };
    if !value.instance_of::<CFArray>() {
        return Vec::new();
    }
    let array: CFArray<*const c_void> = unsafe { CFArray::wrap_under_get_rule(value.as_CFTypeRef() as CFArrayRef) };
    let ax_type = unsafe { AXUIElementGetTypeID() };
    array
        .iter()
        .filter_map(|item| {
            let ptr = *item;
            if ptr.is_null() || unsafe { CFGetTypeID(ptr) } != ax_type {
                return None;
            }
            unsafe { CFRetain(ptr) };
            Some(Element(ptr as _))
        })
        .collect()
}

/// The AXUIElement a single-element attribute holds (the menu bar).
pub(super) fn element_one(value: Option<CFType>) -> Option<Element> {
    let value = value?;
    let ptr = value.as_CFTypeRef();
    if unsafe { CFGetTypeID(ptr) } != unsafe { AXUIElementGetTypeID() } {
        return None;
    }
    unsafe { CFRetain(ptr) };
    Some(Element(ptr as _))
}

fn set(el: accessibility_sys::AXUIElementRef, attr: &str, value: CFTypeRef, what: &str) -> Result<()> {
    let err = unsafe { AXUIElementSetAttributeValue(el, CFString::new(attr).as_concrete_TypeRef(), value) };
    if err == 0 {
        Ok(())
    } else {
        Err(ax_error(err, what))
    }
}

/// An attribute's value and the Accessibility error code that came with it (0 is success).
fn copy_attr_code(el: accessibility_sys::AXUIElementRef, name: &str) -> (Option<CFType>, i32) {
    let key = CFString::new(name);
    let mut value: CFTypeRef = std::ptr::null();
    let err = unsafe { accessibility_sys::AXUIElementCopyAttributeValue(el, key.as_concrete_TypeRef(), &mut value) };
    if err != 0 || value.is_null() {
        return (None, err);
    }
    (Some(unsafe { CFType::wrap_under_create_rule(value) }), 0)
}

fn ax_code(code: i32) -> String {
    match code {
        -25204 => "the app did not answer; it may be busy or still starting".into(),
        -25211 => "Accessibility is off for whisp: allow your terminal under System Settings → Privacy & Security → Accessibility".into(),
        -25212 | -25205 => "it has none right now".into(),
        c => format!("Accessibility error {c}"),
    }
}

fn ax_error(code: i32, what: &str) -> anyhow::Error {
    match code {
        c if c == kAXErrorInvalidUIElement => anyhow!("could not {what} it: the element is gone; look again"),
        c if c == kAXErrorCannotComplete => anyhow!("could not {what} it: the app did not answer in time"),
        c if c == kAXErrorActionUnsupported => anyhow!("could not {what} it: it does not take that"),
        c => anyhow!("could not {what} it (Accessibility error {c})"),
    }
}

/// A real left click at the element's centre.
fn click(el: accessibility_sys::AXUIElementRef) -> Result<()> {
    let at = centre(el, "click")?;
    for (kind, pause) in [(CGEventType::MouseMoved, 20), (CGEventType::LeftMouseDown, 30), (CGEventType::LeftMouseUp, 0)] {
        let ev = CGEvent::new_mouse_event(source()?, kind, at, CGMouseButton::Left)
            .map_err(|_| anyhow!("could not create a mouse event"))?;
        ev.post(CGEventTapLocation::HID);
        std::thread::sleep(Duration::from_millis(pause));
    }
    Ok(())
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventCreateScrollWheelEvent2(source: *const c_void, units: u32, wheel_count: u32, wheel1: i32, wheel2: i32, wheel3: i32) -> *mut c_void;
    fn CGEventSetLocation(event: *mut c_void, location: CGPoint);
    fn CGEventPost(tap: u32, event: *mut c_void);
}

/// Turns the scroll wheel over an element, `lines` down (up when negative). Nothing is selected.
fn scroll(el: accessibility_sys::AXUIElementRef, lines: i32) -> Result<()> {
    let at = centre(el, "scroll")?;
    // The wheel goes to whatever is under the pointer.
    let moved = CGEvent::new_mouse_event(source()?, CGEventType::MouseMoved, at, CGMouseButton::Left).map_err(|_| anyhow!("could not create a mouse event"))?;
    moved.post(CGEventTapLocation::HID);
    std::thread::sleep(Duration::from_millis(40));
    // In steps, as a hand would: one large jump is ignored by some lists.
    let step = if lines < 0 { 3 } else { -3 };
    for _ in 0..(lines.unsigned_abs().div_ceil(3)) {
        // Unit 1 is lines; a positive wheel value scrolls up.
        let ev = unsafe { CGEventCreateScrollWheelEvent2(std::ptr::null(), 1, 1, step, 0, 0) };
        if ev.is_null() {
            bail!("could not create a scroll event");
        }
        unsafe {
            CGEventSetLocation(ev, at);
            CGEventPost(0, ev);
            core_foundation::base::CFRelease(ev as *const c_void);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

/// The middle of an element on screen.
fn centre(el: accessibility_sys::AXUIElementRef, what: &str) -> Result<CGPoint> {
    let mut pos = CGPoint::new(0.0, 0.0);
    let mut size = CGSize::new(0.0, 0.0);
    let read = |attr: &str, kind: u32, out: *mut c_void| -> bool {
        copy_attr(el, attr)
            .map(|v| unsafe { AXValueGetValue(v.as_CFTypeRef() as AXValueRef, kind, out) })
            .unwrap_or(false)
    };
    if !read("AXPosition", kAXValueTypeCGPoint, &mut pos as *mut _ as *mut c_void)
        || !read("AXSize", kAXValueTypeCGSize, &mut size as *mut _ as *mut c_void)
    {
        bail!("could not {what} it: it has no place on screen");
    }
    if size.width < 1.0 || size.height < 1.0 {
        bail!("could not {what} it: it is not visible");
    }
    Ok(CGPoint::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0))
}

fn key_press(code: u16, flags: CGEventFlags) -> Result<()> {
    key_event(code, flags, true)?;
    key_event(code, flags, false)
}

fn key_event(code: u16, flags: CGEventFlags, down: bool) -> Result<()> {
    let ev = CGEvent::new_keyboard_event(source()?, code, down).map_err(|_| anyhow!("could not create a key event"))?;
    ev.set_flags(flags);
    ev.post(CGEventTapLocation::HID);
    std::thread::sleep(Duration::from_millis(12));
    Ok(())
}

fn source() -> Result<CGEventSource> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState).map_err(|_| anyhow!("could not create an event source"))
}

fn run(cmd: &str, args: &[&str]) -> Result<String> {
    let out = Command::new(cmd).args(args).output()?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn key(app: &str) -> String {
    app.trim().to_lowercase()
}

fn same_app(a: &str, b: &str) -> bool {
    key(a) == key(b) || key(a).trim_end_matches(".app") == key(b).trim_end_matches(".app")
}

/// The process of a running app, by the name it shows ("Safari", "YouTube Music").
fn pid_of(app: &str) -> Result<i32> {
    let name = app.trim().trim_end_matches(".app");
    if let Some(pid) = run("lsappinfo", &["info", "-only", "pid", name]).ok().as_deref().and_then(info_pid) {
        return Ok(pid);
    }
    // Chrome app windows and helpers: match the bundle in the executable's path.
    let ps = run("ps", &["-axo", "pid=,comm="])?;
    pid_in_ps(&ps, name).ok_or_else(|| anyhow!("{app} is not running; open it first"))
}

fn pid_in_ps(ps: &str, name: &str) -> Option<i32> {
    let needle = format!("/{}.app/contents/macos/", name.to_lowercase());
    ps.lines().find_map(|l| {
        let (pid, comm) = l.trim().split_once(' ')?;
        comm.to_lowercase().contains(&needle).then(|| pid.trim().parse().ok()).flatten()
    })
}

/// The app's name in what `lsappinfo info` prints. Older systems answer `"LSDisplayName"="Notes"`;
/// macOS 27 prints the whole block, which starts `"Notes" ASN:0x0-0x1:`.
fn info_name(info: &str) -> Option<String> {
    const KEY: &str = "\"LSDisplayName\"=";
    if let Some(at) = info.find(KEY) {
        let v = info[at + KEY.len()..].lines().next()?.trim().trim_matches('"');
        return (!v.is_empty() && !v.contains("NULL")).then(|| v.to_string());
    }
    let first = info.lines().map(str::trim).find(|l| !l.is_empty())?;
    let rest = first.strip_prefix('"')?;
    let name = &rest[..rest.find('"')?];
    (!name.is_empty()).then(|| name.to_string())
}

/// The process id in what `lsappinfo info` prints: `"pid"=812` or, in the block, `pid = 812`.
fn info_pid(info: &str) -> Option<i32> {
    let mut rest = info;
    while let Some(at) = rest.find("pid") {
        rest = &rest[at + 3..];
        let after = rest.trim_start_matches('"').trim_start();
        if let Some(number) = after.strip_prefix('=') {
            let digits: String = number.trim_start().chars().take_while(char::is_ascii_digit).collect();
            if let Some(pid) = digits.parse::<i32>().ok().filter(|p| *p > 0) {
                return Some(pid);
            }
        }
    }
    None
}

/// UTF-16 pieces of at most `max` units that never split a character.
fn utf16_chunks(text: &str, max: usize) -> Vec<Vec<u16>> {
    let mut out: Vec<Vec<u16>> = Vec::new();
    let mut cur: Vec<u16> = Vec::new();
    let mut buf = [0u16; 2];
    for c in text.chars() {
        let units = c.encode_utf16(&mut buf);
        if cur.len() + units.len() > max {
            out.push(std::mem::take(&mut cur));
        }
        cur.extend_from_slice(units);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As printed on macOS 27.0.1 (the fields are empty for a caller without the permission).
    const BLOCK: &str = "\"YouTube Music\" ASN:0x0-0xb24723c: (in front) \n    bundleID=[ NULL ]\n    bundle path=[ NULL ]\n    executable path=[ NULL ]\n    pid = 15421 !cgsConnection !signalled type=[ NULL ]  flavor=[ NULL ]  Version=[ NULL ]  Arch=!!none \n";

    #[test]
    fn lsappinfo_names_in_both_spellings() {
        assert_eq!(info_name("\"LSDisplayName\"=\"YouTube Music\"\n").as_deref(), Some("YouTube Music"));
        assert_eq!(info_name(BLOCK).as_deref(), Some("YouTube Music"));
        assert_eq!(info_name("[ NULL ]  [ NULL ] \n    bundleID=[ NULL ]\n"), None);
        assert_eq!(info_name(""), None);
    }

    #[test]
    fn lsappinfo_pids_in_both_spellings() {
        assert_eq!(info_pid("\"pid\"=812\n"), Some(812));
        assert_eq!(info_pid(BLOCK), Some(15421));
        assert_eq!(info_pid("[ NULL ]  [ NULL ] \n    bundleID=[ NULL ]\n    pid = 633 !cgsConnection"), Some(633));
        assert_eq!(info_pid(""), None, "an app that is not running prints nothing");
        assert_eq!(info_pid("bundle path=[ NULL ]"), None);
    }

    #[test]
    fn app_in_ps() {
        let ps = " 101 /Applications/Safari.app/Contents/MacOS/Safari\n 202 /Users/k/Applications/Chrome Apps.localized/YouTube Music.app/Contents/MacOS/app_mode_loader\n";
        assert_eq!(pid_in_ps(ps, "YouTube Music"), Some(202));
        assert_eq!(pid_in_ps(ps, "safari"), Some(101));
        assert_eq!(pid_in_ps(ps, "Notes"), None);
    }

    #[test]
    fn chunks_keep_characters_whole() {
        let chunks = utf16_chunks("ab😀cd", 3);
        assert!(chunks.iter().all(|c| c.len() <= 3));
        let back: String = chunks.iter().map(|c| String::from_utf16(c).unwrap()).collect();
        assert_eq!(back, "ab😀cd");
    }

    /// Drives a real app by hand: WHISP_LIVE_APP names it, WHISP_LIVE_PRESS lists button titles
    /// ("1;Add;2;Equals"). Presses each, then prints what the window shows. Needs Accessibility.
    #[test]
    #[ignore]
    fn live_press() {
        use crate::agent::uiplan::{render, Find};
        let (Ok(app), Ok(press)) = (std::env::var("WHISP_LIVE_APP"), std::env::var("WHISP_LIVE_PRESS")) else { return };
        let screen = MacScreen::default();
        for title in press.split(';').filter(|t| !t.is_empty()) {
            let nodes = screen.snapshot(&app, Scope::Window).unwrap();
            let find = Find { role: "Button".into(), title: title.into(), ..Default::default() };
            let node = nodes.iter().find(|n| find.fits(n)).unwrap_or_else(|| panic!("no button \"{title}\""));
            let started = Instant::now();
            screen.perform(&app, node.id, &Act::Press).unwrap();
            println!("LIVE pressed {title} in {} ms", started.elapsed().as_millis());
            std::thread::sleep(Duration::from_millis(150));
        }
        let nodes = screen.snapshot(&app, Scope::Window).unwrap();
        println!("LIVE window now:\n{}", render(&nodes, &Find::default(), 200));
    }

    #[test]
    fn names_match_loosely() {
        assert!(same_app("Notes", "notes.app"));
        assert!(!same_app("Notes", "Mail"));
    }
}
