//! What the computer plays and which programs use sound, from Windows' own sound system (WASAPI).
//! No permission is needed for either.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use wasapi::{AudioClient, DeviceEnumerator, Direction, SampleType, SessionState, StreamMode, WaveFormat};
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

use super::desk::{self, Program};
use crate::audio::SharedBuffer;
use crate::calls::AudioProcess;
use crate::platform::pc::{app_id, by_process, Steady};

const RATE: u32 = 48_000;

/// How often a recording looks whether it was told to stop, at the latest.
const LOOK_EVERY: Duration = Duration::from_millis(200);

/// How long to wait before recording again what stopped being recordable (an output unplugged).
const TRY_AGAIN: Duration = Duration::from_secs(1);

/// The part of a program that shows web pages in Edge's engine. It has the sound of the new Teams
/// and WhatsApp, and says nothing about which of the two it belongs to; its parent does.
const WEBVIEW: &str = "msedgewebview2.exe";

/// Every thread that talks to the sound system has to say so once.
fn ready() {
    thread_local!(static READY: () = {
        // It fails on a thread that is ready already in the other way, which will do too.
        unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
    });
    READY.with(|()| ());
}

/// The program a process belongs to, and that program's process.
fn owner(mut pid: u32, programs: &HashMap<u32, Program>) -> Option<(u32, &str)> {
    // A process can outlive its parent, and the number be given to its own child: not for ever.
    for _ in 0..8 {
        let p = programs.get(&pid)?;
        if !p.name.eq_ignore_ascii_case(WEBVIEW) || !programs.contains_key(&p.parent) {
            return Some((pid, &p.name));
        }
        pid = p.parent;
    }
    None
}

/// Every program using sound, and whether it takes the microphone or plays.
pub fn audio_processes() -> Result<Vec<AudioProcess>> {
    ready();
    let programs = desk::programs();
    let devices = DeviceEnumerator::new()?;
    let mut streams = Vec::new();
    for direction in [Direction::Capture, Direction::Render] {
        let mic = direction == Direction::Capture;
        for device in &devices.get_device_collection(direction)? {
            // A device can go away while it is asked.
            let Ok(sessions) = device.and_then(|d| d.get_iaudiosessionmanager()).and_then(|m| m.get_audiosessionenumerator()) else { continue };
            for session in (&sessions).into_iter().flatten() {
                if !matches!(session.get_state(), Ok(SessionState::Active)) {
                    continue;
                }
                let Some((pid, name)) = session.get_process_id().ok().and_then(|p| owner(p, &programs)) else { continue };
                // Process 0 is Windows' own sounds.
                if pid != 0 && pid != std::process::id() {
                    streams.push(AudioProcess { object: pid, pid: pid as i32, bundle_id: app_id(name), mic, sound: !mic });
                }
            }
        }
    }
    Ok(by_process(streams))
}

/// Records what the computer plays, whichever program plays it and wherever, until dropped.
pub struct AppAudioTap {
    pub buffer: SharedBuffer,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// Everything but whisp's own sounds. Windows can do this since late versions of Windows 10; before
/// that, everything the default output plays.
fn open() -> Result<(AudioClient, WaveFormat)> {
    let format = WaveFormat::new(32, 32, SampleType::Float, RATE as usize, 2, None);
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 200_000 };
    let everything_else = || -> Result<AudioClient> {
        let mut client = AudioClient::new_application_loopback_client(std::process::id(), false).join()?;
        client.initialize_client(&format, Direction::Capture, mode, None)?;
        Ok(client)
    };
    match everything_else() {
        Ok(client) => return Ok((client, format)),
        Err(e) => log::info!("this Windows cannot leave one program out ({e:#}); recording the default output"),
    }
    let speaker = DeviceEnumerator::new()?.get_default_device(Direction::Render).context("no speaker or headphones found")?;
    let mut client = speaker.get_iaudioclient()?;
    client.initialize_client(&format, Direction::Capture, mode, None).context("the output cannot be recorded")?;
    Ok((client, format))
}

/// Records until told to stop (`Ok`) or until it can't (`Err`). `begun` hears when sound can come.
fn record(steady: &mut Steady, stopped: &mpsc::Receiver<()>, begun: &mut Option<mpsc::Sender<Result<()>>>) -> Result<()> {
    let (client, format) = open()?;
    let arrived = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;
    if let Some(begun) = begun.take() {
        let _ = begun.send(Ok(()));
    }
    let frame = format.get_blockalign() as usize;
    let mut bytes = VecDeque::new();
    while stopped.try_recv() == Err(mpsc::TryRecvError::Empty) {
        // Nothing arrives while nothing plays.
        let _ = arrived.wait_for_event(LOOK_EVERY.as_millis() as u32);
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            let silent = capture.read_from_device_to_deque(&mut bytes)?.flags.silent;
            let mono: Vec<f32> = bytes.make_contiguous().chunks_exact(frame).map(|f| if silent { 0.0 } else { middle(f) }).collect();
            bytes.clear();
            steady.push(&mono, Instant::now());
        }
        steady.fill(Instant::now(), 0);
    }
    let _ = client.stop_stream();
    Ok(())
}

/// Both sides of one stereo sample as one.
fn middle(frame: &[u8]) -> f32 {
    let sides = frame.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    sides.sum::<f32>() / 2.0
}

impl AppAudioTap {
    pub fn start_all() -> Result<Self> {
        let buffer = SharedBuffer::new(RATE);
        let mut steady = Steady::new(buffer.clone(), Instant::now());
        let (stop, stopped) = mpsc::channel::<()>();
        let (begun, has_begun) = mpsc::channel();
        let thread = std::thread::Builder::new().name("whisp-tap".into()).spawn(move || {
            ready();
            let mut begun = Some(begun);
            while let Err(e) = record(&mut steady, &stopped, &mut begun) {
                if let Some(begun) = begun.take() {
                    let _ = begun.send(Err(e)); // it never started: say so, and leave it
                    return;
                }
                log::warn!("the computer's sound is not recorded now: {e:#}");
                if stopped.recv_timeout(TRY_AGAIN) != Err(mpsc::RecvTimeoutError::Timeout) {
                    return;
                }
                steady.fill(Instant::now(), 0);
            }
        })?;
        match has_begun.recv() {
            Ok(r) => r?,
            Err(_) => bail!("the recording of the computer's sound ended before it began"),
        }
        log::info!("recording what the computer plays");
        Ok(Self { buffer, stop: Some(stop), thread: Some(thread) })
    }
}

impl Drop for AppAudioTap {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_view_counts_as_the_program_it_is_part_of() {
        let programs: HashMap<u32, Program> = [
            (10, "explorer.exe", 1),
            (20, "ms-teams.exe", 10),
            (21, WEBVIEW, 20),
            (22, WEBVIEW, 21),
            (30, "chrome.exe", 10),
            (31, "chrome.exe", 30),
            (40, WEBVIEW, 99),
            (50, WEBVIEW, 51),
            (51, WEBVIEW, 50),
        ]
        .into_iter()
        .map(|(pid, name, parent)| (pid, Program { name: name.into(), parent }))
        .collect();
        assert_eq!(owner(22, &programs), Some((20, "ms-teams.exe")));
        assert_eq!(owner(31, &programs), Some((31, "chrome.exe")), "a browser's own parts have its name");
        assert_eq!(owner(40, &programs), Some((40, WEBVIEW)), "its parent is gone");
        assert_eq!(owner(50, &programs), None);
        assert_eq!(owner(7, &programs), None);
    }

    #[test]
    fn stereo_is_recorded_as_its_middle() {
        let frame: Vec<u8> = [0.5f32, -0.25].into_iter().flat_map(f32::to_le_bytes).collect();
        assert!((middle(&frame) - 0.125).abs() < 1e-6);
    }
}
