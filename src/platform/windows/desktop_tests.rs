//! The parts that need a desktop: keys that go through Windows, sound that is really played. Run
//! by CI on a computer with a virtual sound card: `cargo test -- --ignored --test-threads 1 desktop_`.

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::channel;
use std::sync::Arc;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput, SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowTextW, SetForegroundWindow, TranslateMessage, ES_MULTILINE, MSG, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE,
};

use super::*;
use crate::platform::desktop::{shortcuts_are_seen, start, tone, until, what_plays_is_recorded};
use crate::platform::Hit;
use crate::shortcut::Shortcuts;

/// Keys by Windows' numbers.
const RIGHT_CTRL: u8 = 0xa3;
const LEFT_CTRL: u8 = 0xa2;
const LEFT_ALT: u8 = 0xa4;
const ESCAPE: u8 = 0x1b;

/// Moves a key as another program would: without the mark whisp puts on its own.
fn turn(key: u8, down: bool) {
    let flags = if down { 0 } else { KEYEVENTF_KEYUP } | if key == RIGHT_CTRL { KEYEVENTF_EXTENDEDKEY } else { 0 };
    let ki = KEYBDINPUT { wVk: key.into(), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 };
    let input = INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } };
    assert_eq!(unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) }, 1, "{}", std::io::Error::last_os_error());
}

#[test]
#[ignore = "needs a desktop"]
fn desktop_shortcuts_are_seen_beside_the_program_in_front() {
    let (tx, hits) = channel();
    let shortcuts = Arc::new(Shortcuts::from_config("right_control", "ctrl+option+m").0);
    std::thread::spawn(move || listen_shortcuts(shortcuts, tx).unwrap());
    shortcuts_are_seen(&hits, RIGHT_CTRL, turn, &[
        (&[LEFT_CTRL, LEFT_ALT, b'M'], Some(Hit::Meeting)),
        (&[LEFT_CTRL], None),
        (&[b'A'], None),
        (&[ESCAPE], Some(Hit::Escape)),
    ]);
}

/// A window to type in, with a thread that serves it for as long as the tests run.
fn text_window() -> HWND {
    let (tx, window) = channel();
    std::thread::spawn(move || unsafe {
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE | ES_MULTILINE as u32;
        let none = std::ptr::null_mut();
        let w = CreateWindowExW(0, desk::wide("EDIT").as_ptr(), desk::wide("").as_ptr(), style, 50, 50, 500, 300, none, none, none, std::ptr::null());
        SetFocus(w);
        tx.send(w as usize).unwrap();
        let mut message = MSG::default();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    });
    let window = window.recv().unwrap() as HWND;
    assert!(!window.is_null());
    window
}

fn text_of(window: HWND) -> String {
    let mut text = [0u16; 256];
    let len = unsafe { GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32) };
    String::from_utf16_lossy(&text[..len as usize])
}

#[test]
#[ignore = "needs a desktop"]
fn desktop_text_is_pasted_and_the_clipboard_comes_back() {
    let window = text_window();
    until("the window in front", || {
        // Windows gives the front to who was typed at last.
        turn(LEFT_ALT, true);
        unsafe { SetForegroundWindow(window) };
        turn(LEFT_ALT, false);
        (unsafe { GetForegroundWindow() } == window).then_some(())
    });
    copy_text("what I had copied").unwrap();
    paste_text("Grüße, नमस्ते from whisp.").unwrap();
    assert_eq!(until("the text", || Some(text_of(window)).filter(|t| !t.is_empty())), "Grüße, नमस्ते from whisp.");
    assert_eq!(with_clipboard(|c| c.get_text()).unwrap(), "what I had copied");
}

fn powershell(script: &str) -> [&str; 3] {
    ["-NoProfile", "-Command", script]
}

#[test]
#[ignore = "needs a desktop with sound"]
fn desktop_what_the_computer_plays_is_recorded_and_keeps_time() {
    what_plays_is_recorded(|tone| {
        // Started by Windows, not by this program: whisp leaves out what the programs it started play.
        let play = format!(
            "$p = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{CommandLine = \"powershell -NoProfile -Command (New-Object Media.SoundPlayer '{tone}').PlaySync()\"}}; \
             Wait-Process -Id $p.ProcessId"
        );
        assert!(Command::new("powershell").args(powershell(&play)).status().unwrap().success());
    });
}

#[test]
#[ignore = "needs a desktop with sound"]
fn desktop_a_program_with_microphone_and_sound_is_on_a_call() {
    assert!(call_state(&["us.zoom.xos".into()]).unwrap().on_call().is_none());
    // PowerShell under Zoom's name, that plays and records.
    let zoom = std::env::temp_dir().join("Zoom.exe");
    let powershell_exe = Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    std::fs::copy(powershell_exe, &zoom).unwrap();
    let tone = tone("call");
    let call = format!(
        "Add-Type -Name M -Namespace W -MemberDefinition '[DllImport(\"winmm.dll\", CharSet=CharSet.Unicode)] public static extern int mciSendString(string c, IntPtr r, int l, IntPtr h);'; \
         [W.M]::mciSendString('open new type waveaudio alias r', 0, 0, 0); [W.M]::mciSendString('record r', 0, 0, 0); \
         (New-Object Media.SoundPlayer '{}').PlayLooping(); Start-Sleep 60",
        tone.display()
    );
    let running = start(zoom.to_str().unwrap(), &powershell(&call));
    let app = until("the call", || call_state(&["us.zoom.xos".into()]).unwrap().on_call().map(|a| a.app.clone()));
    assert_eq!(app, "Zoom");
    assert!(!call_state(&[]).unwrap().unknown.is_empty(), "an app that is not in the list can still be recorded by hand");
    drop(running);
    until("the end of the call", || call_state(&["us.zoom.xos".into()]).unwrap().on_call().is_none().then_some(()));
    let _ = (std::fs::remove_file(tone), std::fs::remove_file(zoom));
}
