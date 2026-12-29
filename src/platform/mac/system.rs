//! What the Mac knows about itself and has no public way to say: the keys the user has for its
//! own shortcuts, and how bright the screens are.
//!
//! Both come from Apple's private frameworks, the ones System Settings and the brightness keys
//! go through. Each function is looked up at run time, so whisp carries on without it if a
//! later macOS takes it away.

use std::ffi::{c_char, c_void, CStr};
use std::sync::OnceLock;

use anyhow::{bail, Result};
use core_graphics::display::CGDisplay;

use crate::agent::uiplan::OwnKeys;

extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const RTLD_NOW: i32 = 2;

struct Framework(OnceLock<usize>, &'static CStr);

impl Framework {
    fn find(&self, symbol: &CStr) -> Option<*mut c_void> {
        let handle = *self.0.get_or_init(|| unsafe { dlopen(self.1.as_ptr(), RTLD_NOW) } as usize);
        if handle == 0 {
            return None;
        }
        let f = unsafe { dlsym(handle as *mut c_void, symbol.as_ptr()) };
        (!f.is_null()).then_some(f)
    }
}

static WINDOW_SERVER: Framework = Framework(OnceLock::new(), c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight");
static DISPLAYS: Framework = Framework(OnceLock::new(), c"/System/Library/PrivateFrameworks/DisplayServices.framework/DisplayServices");

/// The keys for one of the system's own shortcuts, as set under Keyboard Shortcuts, by the
/// number macOS has for it. `None`: this macOS has no such shortcut, or it has no keys.
pub fn own_keys(id: i32) -> Option<OwnKeys> {
    type Value = unsafe extern "C" fn(i32, *mut u16, *mut u16, *mut u64) -> i32;
    type Enabled = unsafe extern "C" fn(i32) -> bool;
    let value: Value = unsafe { std::mem::transmute(WINDOW_SERVER.find(c"CGSGetSymbolicHotKeyValue")?) };
    let enabled: Enabled = unsafe { std::mem::transmute(WINDOW_SERVER.find(c"CGSIsSymbolicHotKeyEnabled")?) };
    let (mut letter, mut code, mut flags) = (0u16, 0u16, 0u64);
    if unsafe { value(id, &mut letter, &mut code, &mut flags) } != 0 || code == u16::MAX {
        return None;
    }
    Some(OwnKeys { code, flags, on: unsafe { enabled(id) } })
}

/// Changes the brightness of every screen that lets the Mac do so, and says what it is now, from
/// 0 to 1. Empty: no screen does.
pub fn change_brightness(change: &dyn Fn(f32) -> f32) -> Result<Vec<f32>> {
    type Can = unsafe extern "C" fn(u32) -> bool;
    type Get = unsafe extern "C" fn(u32, *mut f32) -> i32;
    type Set = unsafe extern "C" fn(u32, f32) -> i32;
    let (Some(can), Some(get), Some(set)) =
        (DISPLAYS.find(c"DisplayServicesCanChangeBrightness"), DISPLAYS.find(c"DisplayServicesGetBrightness"), DISPLAYS.find(c"DisplayServicesSetBrightness"))
    else {
        return Ok(Vec::new());
    };
    let (can, get, set): (Can, Get, Set) = unsafe { (std::mem::transmute(can), std::mem::transmute(get), std::mem::transmute(set)) };
    let mut now = Vec::new();
    for id in CGDisplay::active_displays().unwrap_or_default() {
        let mut level = 0f32;
        if !unsafe { can(id) } || unsafe { get(id, &mut level) } != 0 {
            continue;
        }
        let to = change(level).clamp(0.0, 1.0);
        let err = unsafe { set(id, to) };
        if err != 0 {
            bail!("macOS did not change the brightness (error {err})");
        }
        now.push(to);
    }
    Ok(now)
}
