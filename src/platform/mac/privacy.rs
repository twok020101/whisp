//! What macOS lets whisp do, and asking for it. macOS gives these permissions to the app whisp
//! runs in (Warp, Terminal, iTerm…), never to whisp itself.

use objc2::msg_send;
use objc2::runtime::AnyClass;
use objc2_foundation::NSString;

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {
    static AVMediaTypeAudio: &'static NSString;
}

/// Microphone: Some(true) allowed, Some(false) refused, None not asked yet.
pub fn mic_allowed() -> Option<bool> {
    let Some(class) = AnyClass::get(c"AVCaptureDevice") else {
        return None;
    };
    // AVAuthorizationStatus: 0 not determined, 1 restricted, 2 denied, 3 authorized.
    let status: isize = unsafe { msg_send![class, authorizationStatusForMediaType: AVMediaTypeAudio] };
    match status {
        0 => None,
        3 => Some(true),
        _ => Some(false),
    }
}

#[repr(C)]
struct AEDesc {
    descriptor_type: u32,
    data_handle: *mut std::ffi::c_void,
}

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn AECreateDesc(type_code: u32, data: *const std::ffi::c_void, size: isize, result: *mut AEDesc) -> i16;
    fn AEDisposeDesc(desc: *mut AEDesc) -> i16;
    fn AEDeterminePermissionToAutomateTarget(target: *const AEDesc, class: u32, id: u32, ask: u8) -> i32;
}

const fn four(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

/// Whether whisp may control the app with this bundle id through AppleScript, asking now
/// (macOS shows its "wants to control" prompt) when `ask` and macOS has not asked yet.
/// None when the app is not running (macOS can only ask about a running app) or on errors.
pub fn automation_allowed(bundle_id: &str, ask: bool) -> Option<bool> {
    let mut desc = AEDesc { descriptor_type: 0, data_handle: std::ptr::null_mut() };
    let bytes = bundle_id.as_bytes();
    let made = unsafe { AECreateDesc(four(b"bund"), bytes.as_ptr().cast(), bytes.len() as isize, &mut desc) };
    if made != 0 {
        return None;
    }
    let wild = four(b"****");
    let status = unsafe { AEDeterminePermissionToAutomateTarget(&desc, wild, wild, u8::from(ask)) };
    unsafe { AEDisposeDesc(&mut desc) };
    match status {
        0 => Some(true),
        // errAEEventNotPermitted
        -1743 => Some(false),
        // errAEEventWouldRequireUserConsent (not asked yet), procNotFound (-600) and the rest.
        _ => None,
    }
}

/// Opens System Settings at one Privacy & Security pane, such as "Privacy_ListenEvent".
pub fn open_privacy_pane(anchor: &str) {
    let _ = std::process::Command::new("open")
        .arg(format!("x-apple.systempreferences:com.apple.preference.security?{anchor}"))
        .status();
}

// System Audio Recording has no public API to read or ask for it, only the side effect of
// starting a tap (which says nothing when refused: the tap just hands over silence). The TCC
// framework's own two calls answer and ask, as AudioCap and other recorders use them. They are
// private, so each is looked up at run time and whisp carries on without them if they go away.
extern "C" {
    fn dlopen(path: *const std::ffi::c_char, mode: i32) -> *mut std::ffi::c_void;
    fn dlsym(handle: *mut std::ffi::c_void, symbol: *const std::ffi::c_char) -> *mut std::ffi::c_void;
}

const RTLD_NOW: i32 = 2;
const AUDIO_CAPTURE: &str = "kTCCServiceAudioCapture";

fn tcc(symbol: &std::ffi::CStr) -> Option<*mut std::ffi::c_void> {
    static HANDLE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let handle = *HANDLE.get_or_init(|| unsafe { dlopen(c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC".as_ptr(), RTLD_NOW) } as usize);
    if handle == 0 {
        return None;
    }
    let f = unsafe { dlsym(handle as *mut _, symbol.as_ptr()) };
    (!f.is_null()).then_some(f)
}

/// System Audio Recording (the other people on a call): Some(true) allowed, Some(false)
/// refused, None not asked yet or unknown.
pub fn system_audio_allowed() -> Option<bool> {
    type Preflight = unsafe extern "C" fn(*const NSString, *const std::ffi::c_void) -> i32;
    let f = tcc(c"TCCAccessPreflight")?;
    let preflight: Preflight = unsafe { std::mem::transmute(f) };
    let service = NSString::from_str(AUDIO_CAPTURE);
    match unsafe { preflight(&*service, std::ptr::null()) } {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

/// Shows macOS's System Audio Recording prompt if it has not been answered yet. Returns at
/// once; the answer comes later. False when the request could not be made.
pub fn ask_system_audio() -> bool {
    type Request = unsafe extern "C" fn(*const NSString, *const std::ffi::c_void, &block2::Block<dyn Fn(objc2::runtime::Bool)>);
    let Some(f) = tcc(c"TCCAccessRequest") else { return false };
    let request: Request = unsafe { std::mem::transmute(f) };
    let service = NSString::from_str(AUDIO_CAPTURE);
    let done = block2::RcBlock::new(|_granted: objc2::runtime::Bool| {});
    unsafe { request(&*service, std::ptr::null(), &done) };
    true
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

/// Screen Recording (the agent's screenshots). With `ask`, shows macOS's prompt the first time
/// and puts the app in the list.
pub fn screen_recording_allowed(ask: bool) -> bool {
    unsafe {
        if CGPreflightScreenCaptureAccess() {
            return true;
        }
        ask && CGRequestScreenCaptureAccess()
    }
}
