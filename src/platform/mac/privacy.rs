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
