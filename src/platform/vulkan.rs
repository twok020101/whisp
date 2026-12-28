//! Speech on the graphics card, on Linux and Windows: finds the card's Vulkan driver while whisp
//! runs. Linked in as usual, whisp would not even start on a computer without one.
//!
//! whisper.cpp calls these three functions by name, and asks the first one for all the others.

use std::ffi::{c_char, c_void, CStr};
use std::sync::OnceLock;

use libloading::Library;

type Function = Option<unsafe extern "system" fn()>;

/// The driver's loader, or None on a computer without one, or with WHISP_GPU=off: the way out
/// when a driver misbehaves.
fn driver() -> Option<&'static Library> {
    static DRIVER: OnceLock<Option<Library>> = OnceLock::new();
    DRIVER.get_or_init(|| if std::env::var("WHISP_GPU").is_ok_and(|v| v == "off") { None } else { open() }).as_ref()
}

#[cfg(target_os = "linux")]
fn open() -> Option<Library> {
    // SAFETY: the system's own Vulkan loader, which has nothing to do before it is asked.
    unsafe { Library::new("libvulkan.so.1") }.ok()
}

#[cfg(windows)]
fn open() -> Option<Library> {
    use libloading::os::windows;
    // Only from Windows' own folder: one lying next to whisp or where it was started is not a driver.
    // SAFETY: the system's own Vulkan loader, which has nothing to do before it is asked.
    unsafe { windows::Library::load_with_flags("vulkan-1.dll", windows::LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok().map(Into::into)
}

/// VK_ERROR_INITIALIZATION_FAILED, on which whisper.cpp goes on without a graphics card.
unsafe extern "system" fn no_driver() -> i32 {
    -3
}

/// # Safety
/// As Vulkan's own: `instance` is null or a live instance, `name` a C string.
#[no_mangle]
pub unsafe extern "system" fn vkGetInstanceProcAddr(instance: *mut c_void, name: *const c_char) -> Function {
    type Get = unsafe extern "system" fn(*mut c_void, *const c_char) -> Function;
    if let Some(get) = driver().and_then(|d| d.get::<Get>(b"vkGetInstanceProcAddr\0").ok()) {
        return get(instance, name);
    }
    // The first thing whisper.cpp asks a driver for is its version. Its one argument is left alone.
    let version = CStr::from_ptr(name) == c"vkEnumerateInstanceVersion";
    version.then_some(std::mem::transmute::<unsafe extern "system" fn() -> i32, unsafe extern "system" fn()>(no_driver))
}

/// # Safety
/// As Vulkan's own. Only called with what a driver handed out, so there is one.
#[no_mangle]
pub unsafe extern "system" fn vkGetPhysicalDeviceFeatures2(card: *mut c_void, features: *mut c_void) {
    type Ask = unsafe extern "system" fn(*mut c_void, *mut c_void);
    if let Some(ask) = driver().and_then(|d| d.get::<Ask>(b"vkGetPhysicalDeviceFeatures2\0").ok()) {
        ask(card, features);
    }
}

/// # Safety
/// As Vulkan's own. Only called with what a driver handed out, so there is one.
#[no_mangle]
pub unsafe extern "system" fn vkCmdCopyBuffer(commands: *mut c_void, from: u64, to: u64, count: u32, regions: *const c_void) {
    type Copy = unsafe extern "system" fn(*mut c_void, u64, u64, u32, *const c_void);
    static COPY: OnceLock<Option<Copy>> = OnceLock::new();
    let copy = COPY.get_or_init(|| driver().and_then(|d| d.get::<Copy>(b"vkCmdCopyBuffer\0").ok().map(|f| *f)));
    if let Some(copy) = copy {
        copy(commands, from, to, count, regions);
    }
}
