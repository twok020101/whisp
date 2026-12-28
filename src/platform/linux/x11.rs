//! Shortcuts, pasting and window titles on X11. A shortcut is seen as the keyboard's raw events
//! (XInput 2), which reach whisp beside the program in front: nothing is grabbed or swallowed.

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use x11rb::connection::Connection;
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Window, KEY_PRESS_EVENT, KEY_RELEASE_EVENT};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use crate::platform::keys::{Listener, PcKeyboard};
use crate::platform::Hit;
use crate::shortcut::Shortcuts;

/// X's key codes are Linux's own, moved up by this.
const X_KEY_OFFSET: u8 = 8;

/// Keysyms, from X's keysymdef.h.
const SHIFT_L: u32 = 0xffe1;
const INSERT: u32 = 0xff63;

/// The keys that would turn a pasting shortcut into another one: both Ctrl, Shift, Alt and Super.
const MODIFIERS: [u8; 8] = [29, 97, 42, 54, 56, 100, 125, 126];

/// How long pasting waits for a modifier that is still held down.
const LET_GO_WITHIN: Duration = Duration::from_millis(1_500);

fn connect() -> Result<(RustConnection, Window)> {
    let (conn, screen) = RustConnection::connect(None).map_err(|e| anyhow!("no X11 display: {e}"))?;
    let root = conn.setup().roots.get(screen).context("no X11 screen")?.root;
    Ok((conn, root))
}

/// Whether keys can be listened to here.
pub fn listenable() -> Result<()> {
    let (conn, _) = connect()?;
    conn.xinput_xi_query_version(2, 2)?.reply().context("this X11 display has no XInput 2")?;
    Ok(())
}

/// Runs the key listener on the current thread until the display goes away.
pub fn listen_shortcuts(shortcuts: Arc<Shortcuts>, tx: Sender<Hit>) -> Result<()> {
    let (conn, root) = connect()?;
    conn.xinput_xi_query_version(2, 2)?.reply().context("this X11 display has no XInput 2")?;
    let mask = xinput::EventMask {
        deviceid: xinput::Device::ALL_MASTER.into(),
        mask: vec![XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_KEY_RELEASE],
    };
    conn.xinput_xi_select_events(root, &[mask])?.check().context("listening to the keyboard")?;
    let mut keyboard = PcKeyboard::default();
    let mut listener = Listener::new(shortcuts, tx);
    let mut waiting = VecDeque::new();
    loop {
        let event = match waiting.pop_front() {
            Some(e) => e,
            None => conn.wait_for_event()?,
        };
        let (code, down) = match event {
            Event::XinputRawKeyPress(e) => (e.detail, true),
            Event::XinputRawKeyRelease(e) => (e.detail, false),
            _ => continue,
        };
        let Some(key) = u16::try_from(code).ok().and_then(|c| c.checked_sub(X_KEY_OFFSET.into())) else { continue };
        // A key let go while the screen was locked was never seen to go up, and every shortcut
        // after it would have one modifier too many. What moved before the answer comes before it:
        // then the keys are ahead of whisp, and what is down now says nothing about what was.
        if down && keyboard.holds_modifier() && waiting.is_empty() {
            let held = conn.query_keymap()?.reply()?.keys;
            while let Some(e) = conn.poll_for_event()? {
                waiting.push_back(e);
            }
            if waiting.is_empty() {
                keyboard.keep(|k: u16| u8::try_from(k).is_ok_and(|k| is_down(&held, k)));
            }
        }
        listener.on(keyboard.on(key, down));
    }
}

fn is_down(keymap: &[u8; 32], key: u8) -> bool {
    let code = usize::from(key) + usize::from(X_KEY_OFFSET);
    keymap.get(code / 8).is_some_and(|b| b & (1 << (code % 8)) != 0)
}

/// Presses Shift+Insert, which pastes in terminals too (where Ctrl+V does not) and is the same
/// key on every layout.
pub fn press_paste() -> Result<()> {
    let (conn, root) = connect()?;
    conn.xtest_get_version(2, 2)?.reply().context("this X11 display does not let programs press keys")?;
    let asked = Instant::now();
    while MODIFIERS.iter().any(|m| conn.query_keymap().is_ok_and(|c| c.reply().is_ok_and(|r| is_down(&r.keys, *m)))) {
        if asked.elapsed() > LET_GO_WITHIN {
            anyhow::bail!("a modifier key is still held down");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let (shift, insert) = (keycode(&conn, SHIFT_L)?, keycode(&conn, INSERT)?);
    for (kind, key) in [(KEY_PRESS_EVENT, shift), (KEY_PRESS_EVENT, insert), (KEY_RELEASE_EVENT, insert), (KEY_RELEASE_EVENT, shift)] {
        conn.xtest_fake_input(kind, key, x11rb::CURRENT_TIME, root, 0, 0, 0)?.check()?;
    }
    Ok(())
}

/// The key that gives a keysym on this keyboard.
fn keycode(conn: &RustConnection, keysym: u32) -> Result<u8> {
    let (first, last) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let map = conn.get_keyboard_mapping(first, last - first + 1)?.reply()?;
    let per_key = usize::from(map.keysyms_per_keycode).max(1);
    let at = map.keysyms.chunks(per_key).position(|k| k.contains(&keysym)).context("the keyboard has no such key")?;
    Ok(first + at as u8)
}

/// Every window on the desktop: the program it belongs to, by the class it gives itself, and its
/// title.
pub fn windows() -> Result<Vec<(String, String)>> {
    listed("_NET_CLIENT_LIST")
}

/// The same for the window that has the keyboard.
#[cfg(test)]
pub fn in_front() -> Option<(String, String)> {
    listed("_NET_ACTIVE_WINDOW").ok()?.pop()
}

fn listed(list: &str) -> Result<Vec<(String, String)>> {
    let (conn, root) = connect()?;
    let atom = |name: &str| -> Result<u32> { Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom) };
    let (list, name, utf8) = (atom(list)?, atom("_NET_WM_NAME")?, atom("UTF8_STRING")?);
    let ids = conn.get_property(false, root, list, AtomEnum::WINDOW, 0, 4096)?.reply()?;
    let mut all = Vec::new();
    for id in ids.value32().into_iter().flatten() {
        let text = |property: u32, kind: u32| -> Option<String> {
            let r = conn.get_property(false, id, property, kind, 0, 1024).ok()?.reply().ok()?;
            Some(String::from_utf8_lossy(&r.value).into_owned())
        };
        // Two names, each ended by a zero: the window's own, and the program's.
        let class = text(AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into()).unwrap_or_default();
        let program = class.split('\0').filter(|c| !c.is_empty()).next_back().unwrap_or_default().to_owned();
        let title = text(name, utf8).filter(|t| !t.is_empty()).or_else(|| text(AtomEnum::WM_NAME.into(), AtomEnum::STRING.into()));
        all.push((program, title.unwrap_or_default()));
    }
    Ok(all)
}
