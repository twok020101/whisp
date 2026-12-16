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

/// Opens System Settings at one Privacy & Security pane, such as "Privacy_ListenEvent".
pub fn open_privacy_pane(anchor: &str) {
    let _ = std::process::Command::new("open")
        .arg(format!("x-apple.systempreferences:com.apple.preference.security?{anchor}"))
        .status();
}
