//! What the tests on a real desktop share (`linux/desktop_tests.rs`, `windows/desktop_tests.rs`).

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use super::{AppAudioTap, Hit, KeyEvent};
use crate::audio::{rms, save_wav};

/// A program that is ended with the test.
pub struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn start(program: &str, args: &[&str]) -> Running {
    Running(Command::new(program).args(args).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap_or_else(|e| panic!("{program}: {e}")))
}

/// Waits until something is so. How long it takes is the desktop's business.
pub fn until<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = look() {
            return v;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{what} never happened");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Holds the dictation key until the listener answers (it does not say when it is ready), then
/// presses other keys and expects what each of them means. `turn` moves one key.
pub fn shortcuts_are_seen(hits: &Receiver<Hit>, dictation: u8, turn: impl Fn(u8, bool), others: &[(&[u8], Option<Hit>)]) {
    let next = || hits.recv_timeout(Duration::from_secs(20)).expect("a shortcut");
    let first = until("the first shortcut", || {
        turn(dictation, true);
        let seen = hits.recv_timeout(Duration::from_millis(500)).ok();
        turn(dictation, false);
        seen
    });
    assert_eq!(first, Hit::Dictation(KeyEvent::Down));
    assert_eq!(next(), Hit::Dictation(KeyEvent::Up));
    for (keys, means) in others {
        keys.iter().for_each(|k| turn(*k, true));
        keys.iter().for_each(|k| turn(*k, false));
        if let Some(hit) = means {
            assert_eq!(next(), *hit, "{keys:?}");
        }
    }
}

/// A second of a tone as a WAV file.
pub fn tone(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("whisp-{name}-{}.wav", std::process::id()));
    let wave: Vec<f32> = (0..48_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.36).collect();
    save_wav(&path, 48_000, &wave).unwrap();
    path
}

/// Records what the computer plays: nothing, then the tone, played by another program.
pub fn what_plays_is_recorded(play: impl FnOnce(&str)) {
    let tap = AppAudioTap::start_all().unwrap();
    let started = Instant::now();
    let tone = tone("tone");
    until("some silence", || (tap.buffer.len() > 48_000).then_some(()));
    let quiet = tap.buffer.len();
    play(tone.to_str().unwrap());
    until("a second after the tone", || (tap.buffer.len() > quiet + 96_000).then_some(()));
    let behind = started.elapsed().as_secs_f32() - tap.buffer.len() as f32 / 48_000.0;
    let all = tap.buffer.copy_from(0);
    assert!(rms(&all[..quiet]) < 0.001, "nothing played yet");
    // As a sine: 0.36 / √2.
    let loud = all.chunks_exact(4_800).filter(|w| (rms(w) - 0.255).abs() < 0.03).count();
    assert!((8..=11).contains(&loud), "a second of the tone, whole: {loud} tenths");
    assert!(behind.abs() < 0.6, "the recording is {behind:.2} s behind the clock");
    let _ = std::fs::remove_file(tone);
}
