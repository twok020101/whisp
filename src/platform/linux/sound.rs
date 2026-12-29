//! What the computer plays and which programs use sound, from PulseAudio, or from PipeWire, which
//! answers as PulseAudio does. Every output has a "monitor" that gives back what it plays; no
//! permission is needed for it.

use std::ffi::{CStr, CString};
use std::io::{BufReader, Read};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use pulseaudio::protocol::{self, Command, CommandReply, Prop, Props};

use crate::audio::SharedBuffer;
use crate::calls::AudioProcess;
use crate::platform::pc::{app_id, by_process, Steady};

const RATE: u32 = 48_000;

/// How long the sound server may take to answer a question.
const PATIENCE: Duration = Duration::from_secs(3);

/// How often a recording looks whether the call moved to another output (a headset plugged in).
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// A conversation with the sound server: one question, one answer.
struct Server {
    sock: BufReader<UnixStream>,
    version: u16,
    asked: u32,
}

impl Server {
    fn connect() -> Result<Self> {
        let path = pulseaudio::socket_path_from_env().context("no sound server found (PipeWire or PulseAudio)")?;
        let sock = UnixStream::connect(&path).with_context(|| format!("connecting to the sound server at {}", path.display()))?;
        sock.set_read_timeout(Some(PATIENCE))?;
        let mut server = Server { sock: BufReader::new(sock), version: protocol::MAX_VERSION, asked: 0 };
        let cookie = cookie(|name| std::env::var_os(name).map(PathBuf::from));
        let auth: protocol::AuthReply =
            server.ask(&Command::Auth(protocol::AuthParams { version: protocol::MAX_VERSION, supports_shm: false, supports_memfd: false, cookie }))?;
        server.version = protocol::MAX_VERSION.min(auth.version);
        let mut props = Props::new();
        props.set(Prop::ApplicationName, c"whisp");
        props.set(Prop::ApplicationProcessId, CString::new(std::process::id().to_string())?);
        let _: protocol::SetClientNameReply = server.ask(&Command::SetClientName(props))?;
        Ok(server)
    }

    fn ask<T: CommandReply>(&mut self, question: &Command) -> Result<T> {
        self.asked += 1;
        protocol::write_command_message(self.sock.get_mut(), self.asked, question, self.version)?;
        let (_, answer) = protocol::read_reply_message(&mut self.sock, self.version)?;
        Ok(answer)
    }
}

/// The key PulseAudio keeps for a user's own programs, looked for where its library does. It knows
/// the user without one, but hangs up on a key of any other length: then one of zeros goes there.
fn cookie(env: impl Fn(&str) -> Option<PathBuf>) -> Vec<u8> {
    const LENGTH: usize = 256;
    let home = env("HOME");
    let settings = env("XDG_CONFIG_HOME").or_else(|| Some(home.as_ref()?.join(".config")));
    let places = [env("PULSE_COOKIE"), settings.map(|s| s.join("pulse/cookie")), home.map(|h| h.join(".pulse-cookie"))];
    places.into_iter().flatten().filter_map(|p| std::fs::read(p).ok()).find(|c| c.len() == LENGTH).unwrap_or_else(|| vec![0; LENGTH])
}

/// The conversation kept open between questions; a new one after the server restarted.
static SERVER: Mutex<Option<Server>> = Mutex::new(None);

fn with_server<T>(f: impl Fn(&mut Server) -> Result<T>) -> Result<T> {
    let mut slot = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(server) = &mut *slot {
        match f(server) {
            Ok(v) => return Ok(v),
            Err(e) => log::debug!("sound server: {e:#}; connecting again"),
        }
        *slot = None;
    }
    let mut server = Server::connect()?;
    let v = f(&mut server)?;
    *slot = Some(server);
    Ok(v)
}

fn text(props: &Props, prop: Prop) -> Option<String> {
    let bytes = props.get(prop)?;
    let bytes = CStr::from_bytes_until_nul(bytes).map_or(bytes, CStr::to_bytes);
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// The program a stream belongs to. None for whisp's own.
fn owner(props: &Props) -> Option<(i32, String)> {
    let pid: i32 = text(props, Prop::ApplicationProcessId).and_then(|p| p.parse().ok()).unwrap_or(0);
    if pid == std::process::id() as i32 {
        return None;
    }
    let program = text(props, Prop::ApplicationProcessBinary)
        .or_else(|| std::fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.display().to_string()))
        .or_else(|| text(props, Prop::ApplicationName))?;
    Some((pid, app_id(&program)))
}

/// A stream that records or plays: whose it is, and the output or input it is on.
struct Stream {
    pid: i32,
    app: String,
    device: u32,
}

/// Every stream that is running: what plays, and what records a microphone.
fn streams(server: &mut Server) -> Result<(Vec<Stream>, Vec<Stream>)> {
    let sources: protocol::SourceInfoList = server.ask(&Command::GetSourceInfoList)?;
    let inputs: protocol::SinkInputInfoList = server.ask(&Command::GetSinkInputInfoList)?;
    let outputs: protocol::SourceOutputInfoList = server.ask(&Command::GetSourceOutputInfoList)?;
    let stream = |props: &Props, device| owner(props).map(|(pid, app)| Stream { pid, app, device });
    let playing = inputs.iter().filter(|s| !s.corked).filter_map(|s| stream(&s.props, s.sink_index)).collect();
    let recording = outputs
        .iter()
        .filter(|s| !s.corked)
        // Neither what an output plays nor a level meter is somebody's microphone in use.
        .filter(|s| !sources.iter().any(|d| d.index == s.source_index && d.monitor_of_sink_index.is_some()))
        .filter(|s| s.resample_method.as_deref() != Some(c"peaks"))
        .filter_map(|s| stream(&s.props, s.source_index))
        .collect();
    Ok((playing, recording))
}

/// Every program using sound, and whether it takes the microphone or plays.
pub fn audio_processes() -> Result<Vec<AudioProcess>> {
    let (playing, recording) = with_server(streams)?;
    let entry = |s: Stream, mic: bool| AudioProcess { object: s.pid as u32, pid: s.pid, bundle_id: s.app, mic, sound: !mic };
    Ok(by_process(recording.into_iter().map(|s| entry(s, true)).chain(playing.into_iter().map(|s| entry(s, false)))))
}

/// The microphone's name as the sound settings show it. The audio library only knows "default".
pub fn microphone_name() -> Option<String> {
    let name = with_server(|server| {
        let info: protocol::ServerInfo = server.ask(&Command::GetServerInfo)?;
        let sources: protocol::SourceInfoList = server.ask(&Command::GetSourceInfoList)?;
        let source = sources.into_iter().find(|s| Some(&s.name) == info.default_source_name.as_ref());
        Ok(source.map(|s| s.description.unwrap_or(s.name).to_string_lossy().into_owned()))
    });
    name.map_err(|e| log::debug!("microphone name: {e:#}")).ok().flatten()
}

/// The output to listen to: the one a program that also has the microphone plays on (a call may
/// be on a headset while the rest is on the speakers), or else the default.
fn output_of_call(playing: &[Stream], recording: &[Stream], default: Option<u32>) -> Option<u32> {
    playing.iter().find(|p| recording.iter().any(|r| r.app == p.app)).map(|p| p.device).or(default)
}

/// The monitor to record now.
fn wanted_monitor() -> Result<CString> {
    with_server(|server| {
        let info: protocol::ServerInfo = server.ask(&Command::GetServerInfo)?;
        let sources: protocol::SourceInfoList = server.ask(&Command::GetSourceInfoList)?;
        let (playing, recording) = streams(server)?;
        let default = sources.iter().find(|s| s.monitor_of_sink_name == info.default_sink_name).and_then(|s| s.monitor_of_sink_index);
        let output = output_of_call(&playing, &recording, default).context("no speaker or headphones found")?;
        let monitor = sources.into_iter().find(|s| s.monitor_of_sink_index == Some(output));
        Ok(monitor.context("the output cannot be recorded")?.name)
    })
}

/// Records what the computer plays, whichever program plays it, until dropped.
pub struct AppAudioTap {
    pub buffer: SharedBuffer,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// One recording of one monitor.
struct Tap {
    monitor: CString,
    sock: UnixStream,
    /// The server ended it, or the output went away.
    over: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Tap {
    fn open(monitor: CString, into: Arc<Mutex<Steady>>) -> Result<Self> {
        let mut server = Server::connect()?;
        let mut props = Props::new();
        props.set(Prop::MediaName, c"What the computer plays");
        let created: protocol::CreateRecordStreamReply = server.ask(&Command::CreateRecordStream(protocol::RecordStreamParams {
            sample_spec: protocol::SampleSpec { format: protocol::SampleFormat::Float32Le, channels: 1, sample_rate: RATE },
            channel_map: protocol::ChannelMap::mono(),
            source_name: Some(monitor.clone()),
            // A twentieth of a second at a time.
            buffer_attr: protocol::stream::BufferAttr { fragment_size: RATE / 20 * 4, ..Default::default() },
            flags: protocol::stream::StreamFlags { adjust_latency: true, ..Default::default() },
            cvolume: Some(protocol::ChannelVolume::norm(1)),
            props,
            ..Default::default()
        }))?;
        log::info!("recording what the computer plays: {}", monitor.to_string_lossy());
        let mut from = server.sock;
        let sock = from.get_ref().try_clone()?;
        // An output that plays nothing may send nothing for as long as it likes.
        sock.set_read_timeout(None)?;
        let over = Arc::new(AtomicBool::new(false));
        let ended = over.clone();
        let thread = std::thread::Builder::new().name("whisp-computer-sound".into()).spawn(move || {
            let r = read_sound(&mut from, created.channel, &into);
            log::debug!("computer sound: {:?}", r.err());
            ended.store(true, Ordering::Relaxed);
        })?;
        Ok(Tap { monitor, sock, over, thread })
    }

    fn close(self) {
        let _ = self.sock.shutdown(Shutdown::Both);
        let _ = self.thread.join();
    }
}

/// Reads one stream's sound until the connection ends.
fn read_sound(from: &mut impl Read, channel: u32, into: &Mutex<Steady>) -> Result<()> {
    let mut bytes = Vec::new();
    loop {
        let head = protocol::read_descriptor(from)?;
        bytes.resize(head.length as usize, 0);
        from.read_exact(&mut bytes)?;
        if head.channel != channel {
            continue; // a message about the stream (it moved, it was suspended): the sound says enough
        }
        let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        into.lock().unwrap_or_else(|e| e.into_inner()).push(&samples, Instant::now());
    }
}

impl AppAudioTap {
    pub fn start_all() -> Result<Self> {
        let buffer = SharedBuffer::new(RATE);
        let steady = Arc::new(Mutex::new(Steady::new(buffer.clone(), Instant::now())));
        let first = Tap::open(wanted_monitor()?, steady.clone())?;
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new().name("whisp-tap".into()).spawn(move || {
            let mut tap = Some(first);
            while stopped.recv_timeout(LOOK_EVERY) == Err(mpsc::RecvTimeoutError::Timeout) {
                steady.lock().unwrap_or_else(|e| e.into_inner()).fill(Instant::now(), 0);
                let wanted = match wanted_monitor() {
                    Ok(w) => w,
                    Err(e) => {
                        log::debug!("computer sound: {e:#}");
                        continue;
                    }
                };
                if tap.as_ref().is_some_and(|t| t.monitor == wanted && !t.over.load(Ordering::Relaxed)) {
                    continue;
                }
                if let Some(t) = tap.take() {
                    t.close();
                }
                tap = Tap::open(wanted, steady.clone()).map_err(|e| log::warn!("the computer's sound is not recorded now: {e:#}")).ok();
            }
            if let Some(t) = tap {
                t.close();
            }
        })?;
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

    fn on(app: &str, device: u32) -> Stream {
        Stream { pid: 1, app: app.into(), device }
    }

    #[test]
    fn the_call_is_recorded_where_it_plays() {
        let music = on("spotify", 1);
        assert_eq!(output_of_call(&[music, on("us.zoom.xos", 2)], &[on("us.zoom.xos", 9)], Some(1)), Some(2));
        assert_eq!(output_of_call(&[on("spotify", 3)], &[], Some(1)), Some(1), "nobody is on a call: what you hear");
        assert_eq!(output_of_call(&[], &[on("us.zoom.xos", 9)], None), None);
    }
    #[test]
    fn the_sound_servers_key_is_found_where_its_library_keeps_it() {
        let dir = std::env::temp_dir().join(format!("whisp-cookie-{}", std::process::id()));
        let put = |file: &str, key: &[u8]| {
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, key).unwrap();
        };
        let moved = |name: &str| match name {
            "HOME" => Some(dir.clone()),
            "XDG_CONFIG_HOME" => Some(dir.join("settings")),
            _ => None,
        };
        let usual = |name: &str| moved(name).filter(|_| name == "HOME");
        assert_eq!(cookie(moved), vec![0; 256], "none: still as long as one");
        put(".config/pulse/cookie", &[1; 256]);
        assert_eq!(cookie(usual), vec![1; 256]);
        put("settings/pulse/cookie", &[2; 256]);
        assert_eq!(cookie(moved), vec![2; 256]);
        put("settings/pulse/cookie", b"cut short");
        assert_eq!(cookie(moved), vec![0; 256]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
