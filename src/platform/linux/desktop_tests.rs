//! The parts that need a desktop: keys pressed and read by a real X server, sound played and
//! recorded by a real sound server. `tests/linux-desktop.sh` starts both and runs these.

use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;
use crate::platform::KeyEvent;

/// A program that is ended with the test.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(program: &str, args: &[&str]) -> Running {
    Running(Command::new(program).args(args).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap_or_else(|e| panic!("{program}: {e}")))
}

/// A keyboard of its own. Keys go by Linux's numbers.
struct Keyboard(x11rb::rust_connection::RustConnection);

impl Keyboard {
    const RIGHT_CTRL: u8 = 97;
    const LEFT_CTRL: u8 = 29;
    const LEFT_ALT: u8 = 56;

    fn new() -> Self {
        Self(x11rb::connect(None).unwrap().0)
    }

    fn turn(&self, key: u8, down: bool) {
        use x11rb::protocol::xproto::{KEY_PRESS_EVENT, KEY_RELEASE_EVENT};
        use x11rb::protocol::xtest::ConnectionExt;
        let kind = if down { KEY_PRESS_EVENT } else { KEY_RELEASE_EVENT };
        self.0.xtest_fake_input(kind, key + 8, 0, x11rb::NONE, 0, 0, 0).unwrap().check().unwrap();
    }

    /// Down in this order, and up again.
    fn press(&self, keys: &[u8]) {
        keys.iter().for_each(|k| self.turn(*k, true));
        keys.iter().for_each(|k| self.turn(*k, false));
    }
}

fn run(program: &str, args: &[&str]) {
    assert!(Command::new(program).args(args).status().unwrap_or_else(|e| panic!("{program}: {e}")).success(), "{program} {args:?}");
}

/// Waits until something is so. How long it takes is the desktop's business.
fn until<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = look() {
            return v;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{what} never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "needs a desktop: tests/linux-desktop.sh"]
fn desktop_shortcuts_are_seen_beside_the_program_in_front() {
    let (tx, hits) = channel();
    let shortcuts = Arc::new(Shortcuts::from_config("right_control", "ctrl+option+m").0);
    std::thread::spawn(move || listen_shortcuts(shortcuts, tx).unwrap());
    let next = || hits.recv_timeout(Duration::from_secs(20)).expect("a shortcut");
    let keyboard = Keyboard::new();
    // The listener does not say when it is ready: press until it answers.
    until("the first shortcut", || {
        keyboard.turn(Keyboard::RIGHT_CTRL, true);
        let seen = hits.recv_timeout(Duration::from_millis(500)).ok();
        keyboard.turn(Keyboard::RIGHT_CTRL, false);
        seen
    });
    assert_eq!(next(), Hit::Dictation(KeyEvent::Up));
    keyboard.press(&[Keyboard::LEFT_CTRL, Keyboard::LEFT_ALT, 50]); // m
    assert_eq!(next(), Hit::Meeting);
    keyboard.press(&[Keyboard::LEFT_CTRL]);
    keyboard.press(&[30]); // a
    keyboard.press(&[1]);
    assert_eq!(next(), Hit::Escape, "and nothing for the left Ctrl or a letter");
}

#[test]
#[ignore = "needs a desktop: tests/linux-desktop.sh"]
fn desktop_text_is_pasted_and_the_clipboard_comes_back() {
    let typed = std::env::temp_dir().join(format!("whisp-pasted-{}", std::process::id()));
    let _ = std::fs::remove_file(&typed);
    let _terminal = start("xterm", &["-u8", "-title", "Zoom Meeting", "-e", "sh", "-c", &format!("cat > {}", typed.display())]);
    until("the terminal's window", || x11::windows().ok()?.into_iter().find(|(program, title)| program == "XTerm" && title == "Zoom Meeting"));
    until("the prompt", || typed.exists().then_some(()));
    copy_text("what I had copied").unwrap();
    // Letters a layout may not have.
    paste_text("Grüße, नमस्ते from whisp.\n").unwrap();
    let pasted = until("the text", || std::fs::read_to_string(&typed).ok().filter(|t| t.ends_with('\n')));
    assert_eq!(pasted, "Grüße, नमस्ते from whisp.\n");
    assert_eq!(with_clipboard(|c| c.get_text()).unwrap(), "what I had copied");
    let _ = std::fs::remove_file(&typed);
}

/// A second of a tone as a WAV file.
fn tone() -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("whisp-tone-{}.wav", std::process::id()));
    let spec = hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..48_000 {
        w.write_sample(((i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 12_000.0) as i16).unwrap();
    }
    w.finalize().unwrap();
    path
}

fn loudness(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

#[test]
#[ignore = "needs a desktop: tests/linux-desktop.sh"]
fn desktop_what_the_computer_plays_is_recorded_and_keeps_time() {
    let tap = AppAudioTap::start_all().unwrap();
    let started = Instant::now();
    let tone = tone();
    until("some silence", || (tap.buffer.len() > 48_000).then_some(()));
    let quiet = tap.buffer.len();
    run("paplay", &[tone.to_str().unwrap()]);
    until("a second after the tone", || (tap.buffer.len() > quiet + 96_000).then_some(()));
    let behind = started.elapsed().as_secs_f32() - tap.buffer.len() as f32 / 48_000.0;
    assert!(behind.abs() < 0.6, "the recording is {behind:.2} s behind the clock");
    let all = tap.buffer.copy_from(0);
    assert!(loudness(&all[..quiet]) < 0.001, "nothing played yet");
    // 12000 of 32768, as a sine: 0.26.
    let loud = all.windows(4_800).step_by(4_800).filter(|w| (loudness(w) - 0.26).abs() < 0.03).count();
    assert!((8..=11).contains(&loud), "a second of the tone, whole: {loud} tenths");
    let _ = std::fs::remove_file(tone);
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
    assert_eq!(microphone_name().as_deref(), Some("Test microphone"));
}
