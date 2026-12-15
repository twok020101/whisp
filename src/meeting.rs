//! Meeting recording: your microphone and the calling app's own audio as two tracks, so lines
//! from the microphone are you and lines from the app are the other people. Transcribed in
//! chunks while the call runs; notes are written when it ends.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::audio::{resample, rms, MicRecorder, SharedBuffer, WHISPER_RATE};
use crate::config::Config;
use crate::llm::Provider;
use crate::platform::{self, AppAudioTap};
use crate::stt::{Options, Piece, Transcriber};
use crate::{stats, status};
use crate::transcript::{format_line, note_markdown, safe_file_name, Line, Transcript, OTHERS};

/// A recording in progress. Dropping it without [`Session::stop`] still writes the note.
pub struct Session {
    stop: Arc<AtomicBool>,
    retap: Arc<Mutex<Option<Vec<u32>>>>,
    thread: Option<JoinHandle<Result<PathBuf>>>,
}

impl Session {
    /// Starts recording. `app_objects` are the calling app's CoreAudio process objects; empty
    /// records the microphone only.
    pub fn start(
        cfg: Arc<Config>,
        stt: Arc<Transcriber>,
        llm: Arc<dyn Provider>,
        title: String,
        app_objects: Vec<u32>,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let retap = Arc::new(Mutex::new(None));
        let (s, r) = (stop.clone(), retap.clone());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().name("whisp-meeting".into()).spawn(move || {
            record(cfg, stt, llm, title, app_objects, s, r, ready_tx)
        })?;
        ready_rx.recv().context("meeting recorder ended before starting")??;
        Ok(Self { stop, retap, thread: Some(thread) })
    }

    /// The app started or stopped audio processes: capture these instead.
    pub fn update_app_objects(&self, objects: Vec<u32>) {
        if let Ok(mut slot) = self.retap.lock() {
            *slot = Some(objects);
        }
    }

    /// Ends the recording, writes the note and returns its path.
    pub fn stop(mut self) -> Result<PathBuf> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().expect("joined once").join().map_err(|_| anyhow::anyhow!("meeting thread panicked"))?
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            self.stop.store(true, Ordering::Relaxed);
            let _ = t.join();
        }
    }
}

struct Tracks {
    mic: MicRecorder,
    app: Option<AppAudioTap>,
}

fn open_app_tap(objects: &[u32]) -> Option<AppAudioTap> {
    if objects.is_empty() {
        return None;
    }
    match AppAudioTap::start(objects) {
        Ok(t) => Some(t),
        Err(e) => {
            log::warn!("recording the microphone only; app audio unavailable: {e:#}");
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record(
    cfg: Arc<Config>,
    stt: Arc<Transcriber>,
    llm: Arc<dyn Provider>,
    title: String,
    app_objects: Vec<u32>,
    stop: Arc<AtomicBool>,
    retap: Arc<Mutex<Option<Vec<u32>>>>,
    ready: std::sync::mpsc::Sender<Result<()>>,
) -> Result<PathBuf> {
    let mic = match MicRecorder::start() {
        Ok(m) => m,
        Err(e) => {
            let msg = format!("{e:#}");
            let _ = ready.send(Err(e));
            anyhow::bail!(msg);
        }
    };
    let mut tracks = Tracks { mic, app: open_app_tap(&app_objects) };
    let _ = ready.send(Ok(()));

    let started_wall = chrono::Local::now();
    let started = Instant::now();
    std::fs::create_dir_all(&cfg.meeting.notes_dir)
        .with_context(|| format!("creating {}", cfg.meeting.notes_dir.display()))?;
    let base = format!("{} {}", started_wall.format("%Y-%m-%d %H%M"), safe_file_name(&title));
    let live_path = cfg.meeting.notes_dir.join(format!("{base}.live.txt"));
    let mut live = std::fs::File::create(&live_path)?;
    log::info!("● recording \"{title}\" (live transcript: {})", live_path.display());
    if tracks.app.is_none() {
        log::info!("microphone only: every line will be labelled {}", cfg.meeting.my_name);
    }

    let chunk = Duration::from_secs(u64::from(cfg.meeting.chunk_seconds.max(5)));
    let mut transcript = Transcript::default();
    let mut chunk_start_ms: u64 = 0;
    let mut app_heard_anything = false;
    let mut warned_silent = false;
    // Audio not yet transcribed, at 16 kHz.
    let mut pending_mic: Vec<f32> = Vec::new();
    let mut pending_app: Vec<f32> = Vec::new();
    let (mut conf_sum, mut conf_len) = (0f64, 0f64);
    status::set_meeting(Some(title.clone()));

    loop {
        let deadline = Instant::now() + chunk;
        while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
        }
        let stopping = stop.load(Ordering::Relaxed);

        pending_mic.extend(take(&tracks.mic.buffer));
        if let Some(tap) = &tracks.app {
            pending_app.extend(take(&tap.buffer));
        }
        // Swap the tap if the app's audio processes changed (Teams starts helpers mid-call).
        if let Some(objects) = retap.lock().ok().and_then(|mut s| s.take()) {
            tracks.app = None;
            tracks.app = open_app_tap(&objects);
        }
        // Keep both tracks on one clock: the shorter one is padded, so a line's time is right.
        let len = pending_mic.len().max(pending_app.len());
        if tracks.app.is_some() || !pending_app.is_empty() {
            pending_app.resize(len, 0.0);
        }
        pending_mic.resize(len, 0.0);

        if !app_heard_anything && rms(&pending_app) > 1e-5 {
            app_heard_anything = true;
        }
        if tracks.app.is_some() && !app_heard_anything && !warned_silent && started.elapsed() > Duration::from_secs(90) {
            warned_silent = true;
            log::warn!(
                "no sound from the app yet. If others are talking, allow your terminal under System \
                 Settings → Privacy & Security → Screen & System Audio Recording (System Audio only)."
            );
        }

        let mic_audio = std::mem::take(&mut pending_mic);
        let app_audio = std::mem::take(&mut pending_app);
        let opts = Options { language: &cfg.meeting.language, words: &cfg.dictation.words, vad: true };
        let mic_pieces = stt.transcribe(&mic_audio, &opts);
        let app_pieces = if app_audio.is_empty() { Ok(Vec::new()) } else { stt.transcribe(&app_audio, &opts) };
        for p in mic_pieces.iter().chain(app_pieces.iter()).flatten() {
            conf_sum += f64::from(p.confidence) * p.text.len() as f64;
            conf_len += p.text.len() as f64;
        }
        let mic_lines = lines(mic_pieces, chunk_start_ms, &cfg.meeting.my_name);
        let app_lines = lines(app_pieces, chunk_start_ms, OTHERS);
        for line in transcript.add_chunk(mic_lines, app_lines) {
            let text = format_line(&line);
            log::info!("{text}");
            use std::io::Write;
            let _ = writeln!(live, "{text}");
        }
        chunk_start_ms += (len as u64) * 1000 / u64::from(WHISPER_RATE);
        if stopping {
            break;
        }
    }
    drop(tracks);

    let minutes = started.elapsed().as_secs() / 60;
    let rendered = transcript.render();
    let notes = if transcript.is_empty() {
        None
    } else {
        log::info!("writing notes…");
        match llm.notes(&rendered, &title, &cfg.meeting.my_name) {
            Ok(n) => Some(n),
            Err(e) => {
                log::warn!("notes unavailable: {e:#}");
                None
            }
        }
    };
    let mut langs = std::collections::BTreeMap::new();
    let (mut words_me, mut words_others) = (0u32, 0u32);
    for l in transcript.lines() {
        *langs.entry(l.lang.clone()).or_insert(0u32) += 1;
        let n = l.text.split_whitespace().count() as u32;
        if l.speaker == OTHERS { words_others += n } else { words_me += n }
    }
    stats::record(stats::Event::Meeting {
        at: started_wall,
        minutes: minutes as u32,
        words_me,
        words_others,
        confidence: if conf_len > 0.0 { (conf_sum / conf_len) as f32 } else { 0.0 },
        langs,
        notes: notes.is_some(),
    });
    status::set_meeting(None);
    let note_path = cfg.meeting.notes_dir.join(format!("{base}.md"));
    let md = note_markdown(&title, &started_wall.format("%Y-%m-%d %H:%M").to_string(), minutes, notes.as_deref(), &rendered);
    std::fs::write(&note_path, md).with_context(|| format!("writing {}", note_path.display()))?;
    let _ = std::fs::remove_file(&live_path);
    platform::play_sound("Glass");
    log::info!("■ saved {}", note_path.display());
    Ok(note_path)
}

fn take(buffer: &SharedBuffer) -> Vec<f32> {
    resample(&buffer.drain(), buffer.rate, WHISPER_RATE)
}

fn lines(pieces: Result<Vec<Piece>>, offset_ms: u64, speaker: &str) -> Vec<Line> {
    match pieces {
        Ok(pieces) => pieces
            .into_iter()
            .map(|p| Line { at_ms: offset_ms + p.start_ms, speaker: speaker.to_owned(), lang: p.lang, text: p.text })
            .collect(),
        Err(e) => {
            log::error!("transcribing {speaker}: {e:#}");
            Vec::new()
        }
    }
}

/// A meeting started by hand, with the meeting shortcut or the UI's m key. One at a time, shared
/// by both, so the shortcut can stop what the key started and the other way round.
pub struct Manual {
    cfg: Arc<Config>,
    stt: Arc<Transcriber>,
    llm: Arc<dyn Provider>,
    session: Mutex<Option<Session>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Toggled {
    Started(String),
    /// Stopped: the notes are being written, and `on_saved` gets the result.
    Stopping,
}

impl Manual {
    pub fn new(cfg: Arc<Config>, stt: Arc<Transcriber>, llm: Arc<dyn Provider>) -> Self {
        Self { cfg, stt, llm, session: Mutex::new(None) }
    }

    pub fn recording(&self) -> bool {
        self.session.lock().map(|s| s.is_some()).unwrap_or(false)
    }

    /// Starts a recording, or stops the one in progress (writing its notes on another thread).
    pub fn toggle(&self, on_saved: impl FnOnce(Result<PathBuf>) + Send + 'static) -> Result<Toggled> {
        let mut slot = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = slot.take() {
            std::thread::spawn(move || on_saved(s.stop()));
            return Ok(Toggled::Stopping);
        }
        if status::snapshot().meeting.is_some() {
            anyhow::bail!("a call is already being recorded");
        }
        let objects = platform::call_state(&self.cfg.meeting.apps).map(|s| s.process_objects).unwrap_or_default();
        let title = format!("Meeting {}", chrono::Local::now().format("%H:%M"));
        let s = Session::start(self.cfg.clone(), self.stt.clone(), self.llm.clone(), title.clone(), objects)?;
        *slot = Some(s);
        Ok(Toggled::Started(title))
    }

    /// Stops a recording in progress and waits for its notes (when whisp quits).
    pub fn finish(&self) -> Option<Result<PathBuf>> {
        let s = self.session.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        Some(s.stop())
    }
}

/// Watches the calling apps and records each call from start to end.
pub fn watch_calls(cfg: Arc<Config>, stt: Arc<Transcriber>, llm: Arc<dyn Provider>, quit: Arc<AtomicBool>) {
    let mut session: Option<(Session, Vec<u32>)> = None;
    let mut quiet_since: Option<Instant> = None;
    let end_after = Duration::from_secs(u64::from(cfg.meeting.end_after_seconds));
    let mut warned = false;
    while !quit.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(2));
        let state = match platform::call_state(&cfg.meeting.apps) {
            Ok(s) => s,
            Err(e) => {
                if !warned {
                    log::warn!("call detection unavailable: {e:#}");
                    warned = true;
                }
                continue;
            }
        };
        match (&mut session, state.in_call) {
            (None, true) => {
                let title = format!("Teams call {}", chrono::Local::now().format("%H:%M"));
                match Session::start(cfg.clone(), stt.clone(), llm.clone(), title, state.process_objects.clone()) {
                    Ok(s) => session = Some((s, state.process_objects)),
                    Err(e) => log::error!("could not start recording the call: {e:#}"),
                }
            }
            (Some((s, objects)), true) => {
                quiet_since = None;
                if *objects != state.process_objects && !state.process_objects.is_empty() {
                    s.update_app_objects(state.process_objects.clone());
                    *objects = state.process_objects;
                }
            }
            (Some(_), false) => {
                let since = *quiet_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= end_after {
                    quiet_since = None;
                    if let Some((s, _)) = session.take() {
                        if let Err(e) = s.stop() {
                            log::error!("finishing the call notes: {e:#}");
                        }
                    }
                }
            }
            (None, false) => {}
        }
    }
    if let Some((s, _)) = session {
        let _ = s.stop();
    }
}
