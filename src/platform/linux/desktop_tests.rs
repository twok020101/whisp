//! The parts that need a desktop: keys pressed and read by a real X server, sound played and
//! recorded by a real sound server. `tests/linux-desktop.sh` starts both and runs these.

use std::process::Command;
use std::sync::mpsc::channel;
use std::sync::Arc;

use super::*;
use crate::platform::desktop::{shortcuts_are_seen, start, until, what_plays_is_recorded};

/// Keys by Linux's numbers.
const RIGHT_CTRL: u8 = 97;
const LEFT_CTRL: u8 = 29;
const LEFT_ALT: u8 = 56;
const M: u8 = 50;
const A: u8 = 30;
const ESCAPE: u8 = 1;

#[test]
#[ignore = "needs a desktop: tests/linux-desktop.sh"]
fn desktop_shortcuts_are_seen_beside_the_program_in_front() {
    use x11rb::protocol::xproto::{KEY_PRESS_EVENT, KEY_RELEASE_EVENT};
    use x11rb::protocol::xtest::ConnectionExt;
    let (tx, hits) = channel();
    let shortcuts = Arc::new(Shortcuts::from_config("right_control", "ctrl+option+m").0);
    std::thread::spawn(move || listen_shortcuts(shortcuts, tx).unwrap());
    let keyboard = x11rb::connect(None).unwrap().0;
    let turn = |key: u8, down| {
        let kind = if down { KEY_PRESS_EVENT } else { KEY_RELEASE_EVENT };
        keyboard.xtest_fake_input(kind, key + 8, 0, x11rb::NONE, 0, 0, 0).unwrap().check().unwrap();
    };
    shortcuts_are_seen(&hits, RIGHT_CTRL, turn, &[
        (&[LEFT_CTRL, LEFT_ALT, M], Some(Hit::Meeting)),
        (&[LEFT_CTRL], None),
        (&[A], None),
        (&[ESCAPE], Some(Hit::Escape)),
    ]);
}

#[test]
#[ignore = "needs a desktop: tests/linux-desktop.sh"]
fn desktop_text_is_pasted_and_the_clipboard_comes_back() {
    let typed = std::env::temp_dir().join(format!("whisp-pasted-{}", std::process::id()));
    let _ = std::fs::remove_file(&typed);
    let _terminal = start("xterm", &["-u8", "-title", "Zoom Meeting", "-e", "sh", "-c", &format!("cat > {}", typed.display())]);
    until("the terminal's window", || x11::windows().ok()?.into_iter().find(|(program, title)| program == "XTerm" && title == "Zoom Meeting"));
    until("the terminal in front", || x11::in_front().filter(|(program, _)| program == "XTerm"));
    until("the prompt", || typed.exists().then_some(()));
    copy_text("what I had copied").unwrap();
    // Letters a layout may not have.
    paste_text("Grüße, नमस्ते from whisp.\n").unwrap();
    let pasted = until("the text", || std::fs::read_to_string(&typed).ok().filter(|t| t.ends_with('\n')));
    assert_eq!(pasted, "Grüße, नमस्ते from whisp.\n");
    assert_eq!(with_clipboard(|c| c.get_text()).unwrap(), "what I had copied");
    let _ = std::fs::remove_file(&typed);
}

#[test]
#[ignore = "needs a desktop: tests/linux-desktop.sh"]
fn desktop_what_the_computer_plays_is_recorded_and_keeps_time() {
    what_plays_is_recorded(|tone| assert!(Command::new("paplay").arg(tone).status().unwrap().success()));
}

#[test]
#[ignore = "needs a desktop: tests/linux-desktop.sh"]
fn desktop_a_program_with_microphone_and_sound_is_on_a_call() {
    assert!(call_state(&["us.zoom.xos".into()]).unwrap().on_call().is_none());
    let property = "--property=application.process.binary=zoom";
    let _mic = start("parecord", &[property, "--device=whisp_mic", "/dev/null", "--file-format=wav"]);
    let silence = "head -c 40000000 /dev/zero | exec pacat --playback --property=application.process.binary=zoom";
    let _speaker = start("sh", &["-c", silence]);
    let app = until("the call", || call_state(&["us.zoom.xos".into()]).unwrap().on_call().map(|a| a.app.clone()));
    assert_eq!(app, "Zoom");
    assert!(!call_state(&[]).unwrap().unknown.is_empty(), "an app that is not in the list can still be recorded by hand");
    assert_eq!(microphone_name().as_deref(), Some("Microphone"));
}
