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
use crate::overlay;
use crate::config::Config;
use crate::llm::Provider;
use crate::platform::{self, AppAudioTap};
use crate::echo::Echo;
use crate::heard::Heard;
use crate::focus::{self, Focus};
use crate::stt::{self, Options, Piece, Transcriber};
use crate::diarize::{Diarizer, TrackFile};
use crate::voices::{self, Voices};
use crate::profiles::Profiles;
use crate::calls::{Source, TEAMS};
use crate::watch::{Action, Watches};
use crate::roster::{self, Basis, Clues, Timeline, TEAMS_SURE_MS};
use crate::ringing::Ringing;
use crate::room::{self, ROOM};
use crate::{mention, recover, stats, status, title};
use crate::transcript::{format_line, note_markdown, safe_file_name, Line, Transcript, OTHERS};

/// A recording in progress. Dropping it without [`Session::stop`] still writes the note.
pub struct Session {
    stop: Arc<AtomicBool>,
    retap: Arc<Mutex<Option<Vec<u32>>>>,
    room: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Option<PathBuf>>>>,
}

impl Session {
    /// Starts recording. `source` is the call to capture; without one, only the microphone is
    /// recorded. `room`: see [`Session::hear_room`].
    pub fn start(
        cfg: Arc<Config>,
        stt: Arc<Transcriber>,
        llm: Arc<dyn Provider>,
        title: String,
        source: Source,
        room: bool,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let retap = Arc::new(Mutex::new(None));
        let room = Arc::new(AtomicBool::new(room));
        let (s, r, in_room) = (stop.clone(), retap.clone(), room.clone());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().name("whisp-meeting".into()).spawn(move || {
            record(cfg, stt, llm, title, source, s, r, in_room, ready_tx)
        })?;
        ready_rx.recv().context("meeting recorder ended before starting")??;
        Ok(Self { stop, retap, room, thread: Some(thread) })
    }

    /// People are sitting around the laptop: from now on keep everyone the microphone hears, not
    /// only you, along with whatever the Mac plays (a call in any app or the browser).
    pub fn hear_room(&self) {
        self.room.store(true, Ordering::Relaxed);
    }

    pub fn hears_room(&self) -> bool {
        self.room.load(Ordering::Relaxed)
    }

    /// The app started or stopped audio processes: capture these instead.
    pub fn update_app_objects(&self, objects: Vec<u32>) {
        if let Ok(mut slot) = self.retap.lock() {
            *slot = Some(objects);
        }
    }

    /// Ends the recording, writes the note and returns its path: `None` for a call nobody answered,
    /// which leaves nothing.
    pub fn stop(mut self) -> Result<Option<PathBuf>> {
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

/// The call's audio: everything the Mac plays except whisp, once the calling app uses audio.
/// Without a calling app (a meeting in the room), only the microphone is recorded.
/// What to do when whisp gets no sound from the call.
const NO_CALL_SOUND: &str = "whisp hears no sound from the call, so everyone the microphone picks up is \
    labelled as you. Allow your terminal app under System Settings → Privacy & Security → Screen & \
    System Audio Recording, in \"System Audio Recording Only\", quit the terminal (⌘Q) and start whisp again.";

fn open_app_tap(objects: &[u32]) -> Option<AppAudioTap> {
    if objects.is_empty() {
        return None;
    }
    match AppAudioTap::start_all() {
        Ok(t) => Some(t),
        Err(e) => {
            log::warn!("recording the microphone only; app audio unavailable: {e:#}");
            status::push_alert("Can't record the call's sound".to_owned(), format!("{NO_CALL_SOUND} ({e:#})"));
            None
        }
    }
}

/// What to do when a room meeting can't hear what the laptop plays.
const ROOM_ONLY: &str = "whisp hears the people in the room, but not a call or anything else this Mac \
    plays. Allow whisp (or your terminal app) under System Settings → Privacy & Security → Screen & \
    System Audio Recording, in \"System Audio Recording Only\", then start the recording again.";

/// What the Mac plays during a room meeting, whether or not whisp sees a call: people may be on
/// one in an app it doesn't know, or join later.
fn open_room_tap() -> Option<AppAudioTap> {
    // Without the permission macOS hands over silence, not an error.
    let tap = if platform::system_audio_allowed() == Some(false) {
        Err(anyhow::anyhow!("System Audio Recording is not allowed"))
    } else {
        AppAudioTap::start_all()
    };
    tap.map_err(|e| {
        log::warn!("recording the room only; the Mac's sound is unavailable: {e:#}");
        status::push_alert("Only the room is being recorded".to_owned(), ROOM_ONLY.to_owned());
    })
    .ok()
}

fn open_room_mic() -> Result<MicRecorder> {
    let default = crate::audio::input_name(None);
    let wanted = room::microphone(default.as_deref());
    if wanted.is_some() {
        log::info!("using the Mac's microphone for the room: {} hears only you", default.unwrap_or_default());
    }
    MicRecorder::start_named(wanted)
}

#[allow(clippy::too_many_arguments)]
fn record(
    cfg: Arc<Config>,
    stt: Arc<Transcriber>,
    llm: Arc<dyn Provider>,
    title: String,
    source: Source,
    stop: Arc<AtomicBool>,
    retap: Arc<Mutex<Option<Vec<u32>>>>,
    room: Arc<AtomicBool>,
    ready: std::sync::mpsc::Sender<Result<()>>,
) -> Result<Option<PathBuf>> {
    // When the recording became one of a room, on its own clock. It stays one.
    let mut room_from_ms = room.load(Ordering::Relaxed).then_some(0u64);
    let mic = match if room_from_ms.is_some() { open_room_mic() } else { MicRecorder::start() } {
        Ok(m) => m,
        Err(e) => {
            let msg = format!("{e:#}");
            let _ = ready.send(Err(e));
            anyhow::bail!(msg);
        }
    };
    let app = if room_from_ms.is_some() { open_room_tap() } else { open_app_tap(&source.objects) };
    let mut tracks = Tracks { mic, app };
    let _ = ready.send(Ok(()));

    let started_wall = chrono::Local::now();
    let started = Instant::now();
    std::fs::create_dir_all(&cfg.meeting.notes_dir)
        .with_context(|| format!("creating {}", cfg.meeting.notes_dir.display()))?;
    let base = format!("{} {}", started_wall.format("%Y-%m-%d %H%M"), safe_file_name(&title));
    let base = recover::free_name(&cfg.meeting.notes_dir, &base);
    let live_path = cfg.meeting.notes_dir.join(format!("{base}{}", recover::LIVE));
    let mut live = recover::create_live(&live_path)?;
    log::info!("● recording \"{title}\" (live transcript: {})", live_path.display());
    if room_from_ms.is_some() {
        log::info!("a room meeting: everyone the microphone hears{}", if tracks.app.is_some() { ", and what the Mac plays" } else { "" });
    } else if tracks.app.is_none() {
        log::info!("microphone only: every line will be labelled {}", cfg.meeting.my_name);
    }

    // Voices: the raw tracks go to temporary files so they can be told apart when the call ends.
    let diarizer = if cfg.meeting.speakers && Diarizer::available(&cfg.models) {
        match Diarizer::load(&cfg.models) {
            Ok(d) => Some(d),
            Err(e) => {
                log::warn!("speakers will not be told apart: {e:#}");
                None
            }
        }
    } else {
        if cfg.meeting.speakers {
            log::info!("speaker models not downloaded: remote voices stay \"{OTHERS}\" (run `whisp models pull`)");
        }
        None
    };
    let tmp = recover::audio_dir();
    let mut tracks_on_disk = diarizer.as_ref().map(|_| {
        (TrackFile::create(tmp.join(format!("{base}{}", recover::AUDIO[0]))), TrackFile::create(tmp.join(format!("{base}{}", recover::AUDIO[1]))))
    });
    if let Some((Err(e), _) | (_, Err(e))) = &tracks_on_disk {
        log::warn!("speakers will not be told apart: {e:#}");
        tracks_on_disk = None;
    }
    let mut tracks_on_disk = tracks_on_disk.map(|(a, m)| (a.expect("checked"), m.expect("checked")));
    let names = mention::names(&cfg.meeting.my_name, &cfg.meeting.name_heard_as);
    let mut throttle = mention::Throttle::default();
    let known_voices = Voices::load();
    // Your own name stays out of Whisper's hints: over a quiet call it reads them back as if
    // someone spoke, and a name it invents would raise an alert.
    let mut words = crate::dictionary::vocabulary(&crate::dictionary::words(&cfg.dictation), &crate::dictionary::replacements(&cfg.dictation));
    words.retain(|w| mention::find(w, &names).is_none());
    // Colleagues on the call and the terms they use (learnt from earlier calls) join the hints
    // once Teams shows who is there.
    let mut profiles = Profiles::load();
    let mut call_words = words.clone();
    // Your voice, remembered across chunks, so colleagues behind you stay out of your lines.
    let mut mic_focus = Focus::new(cfg.dictation.background_db);
    // The call played on the speakers and heard again by the microphone.
    let mut echo = Echo::new();
    let mut mic_heard_speech = false;

    let chunk = Duration::from_secs(u64::from(cfg.meeting.chunk_seconds.max(5)));
    let mut transcript = Transcript::default();
    let mut chunk_start_ms: u64 = 0;
    let mut app_heard_anything = false;
    let mut call_spoke = false;
    let mut warned_silent = false;
    // Audio not yet transcribed, at 16 kHz.
    let mut pending_mic: Vec<f32> = Vec::new();
    let mut pending_app: Vec<f32> = Vec::new();
    let (mut conf_sum, mut conf_len) = (0f64, 0f64);
    let shown = Shown::new(&title);
    if room_from_ms.is_some() {
        status::set_meeting_room();
    }
    let mut captions = Captions::new(&title, cfg.meeting.captions);
    // Who is in the call and who is muted, from the Teams window.
    let people = PeopleWatch::start(started, source.may_ring);
    let mut dropped_muted = 0usize;

    loop {
        let deadline = Instant::now() + chunk;
        let mut next_preview = Instant::now() + PREVIEW_EVERY;
        while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
            if room_from_ms.is_none() && room.load(Ordering::Relaxed) {
                break; // from here on it is a room: finish what was recorded before
            }
            people.on_call(source.teams && tracks.app.is_some());
            if !captions.on {
                continue;
            }
            captions.level(&tracks);
            if room_from_ms.is_none() && people.unanswered(started) {
                captions.partial = Some(RINGING.to_owned());
            } else if Instant::now() >= next_preview {
                let preview_opts = Options { language: &cfg.meeting.language, words: &call_words, i_use: false, vad: false };
                captions.partial = preview(&stt, &tracks, &mic_focus, &cfg, room_from_ms.is_some(), &preview_opts);
                next_preview = Instant::now() + PREVIEW_EVERY;
            }
            captions.publish();
        }
        let stopping = stop.load(Ordering::Relaxed);

        pending_mic.extend(take(&tracks.mic.buffer));
        if let Some(tap) = &tracks.app {
            pending_app.extend(take(&tap.buffer));
        }
        let in_room = room_from_ms.is_some();
        let becomes_room = !in_room && room.load(Ordering::Relaxed);
        // The calling app started using audio after the recording began: record the call now.
        if let Some(objects) = retap.lock().ok().and_then(|mut s| s.take()) {
            if tracks.app.is_none() {
                tracks.app = open_app_tap(&objects);
            }
        }
        // Keep both tracks on one clock: the shorter one is padded, so a line's time is right.
        let len = pending_mic.len().max(pending_app.len());
        if tracks.app.is_some() || !pending_app.is_empty() {
            pending_app.resize(len, 0.0);
        }
        pending_mic.resize(len, 0.0);

        // Ringing: what is heard waits for the answer.
        if !in_room && !becomes_room && people.unanswered(started) {
            if stopping {
                drop(tracks);
                drop(captions);
                people.finish();
                drop(tracks_on_disk);
                recover::discard(&live_path, &tmp, &base);
                drop(live);
                log::info!("■ nobody answered: \"{title}\" is not saved");
                return Ok(None);
            }
            continue;
        }
        if let Some(until) = people.take_rang_until().filter(|_| !in_room && !becomes_room) {
            // The call begins with the answer. The tracks keep their clock.
            let rang = ms_index(until.saturating_sub(chunk_start_ms)).min(len);
            pending_mic.drain(..rang);
            pending_app.drain(..rang.min(pending_app.len()));
            if let Some((app_file, mic_file)) = tracks_on_disk.as_mut() {
                let silence = vec![0.0; rang];
                app_file.append(&silence);
                mic_file.append(&silence);
            }
            chunk_start_ms += (rang as u64) * 1000 / u64::from(WHISPER_RATE);
        }
        let len = pending_mic.len();

        if !app_heard_anything && rms(&pending_app) > 1e-5 {
            app_heard_anything = true;
        }
        if !mic_heard_speech && !focus::audible(&pending_mic).is_empty() {
            mic_heard_speech = true;
        }
        // A minute of talk in the room and not a sound from the call: the permission is missing
        // (macOS then hands over silence rather than an error). Three minutes if nobody spoke.
        let silent_for = if mic_heard_speech { 60 } else { 180 };
        // A room may have no call at all.
        let call_expected = tracks.app.is_some() && (!in_room || !source.objects.is_empty());
        if call_expected && !app_heard_anything && !warned_silent && started.elapsed() > Duration::from_secs(silent_for) {
            warned_silent = true;
            log::warn!("{NO_CALL_SOUND}");
            status::push_alert("No sound from the call".to_owned(), NO_CALL_SOUND.to_owned());
        }

        // A sentence still being said waits for its end, so no word is cut in two.
        let len = if stopping || becomes_room { len } else { focus::pause_near_end(&pending_mic, &pending_app, WAIT_FOR_PAUSE_S) };
        let next_mic = pending_mic.split_off(len.min(pending_mic.len()));
        let next_app = pending_app.split_off(len.min(pending_app.len()));
        let mic_audio = std::mem::replace(&mut pending_mic, next_mic);
        let app_audio = std::mem::replace(&mut pending_app, next_app);
        let opts = Options { language: &cfg.meeting.language, words: &call_words, i_use: false, vad: true };
        // Only sound goes to Whisper: over silence (a muted call) it invents words.
        let app_keep = focus::audible(&app_audio);
        // On speakers the microphone hears the call too; that is the call track's, not yours.
        let mic_keep = if in_room {
            // Everyone in the room, minus the call heard through the speakers.
            echo.strip(&mic_audio, &app_audio, focus::audible(&mic_audio))
        } else if tracks.app.is_some() && cfg.dictation.only_my_voice {
            // On a call everyone else is on the app track; the mic is you, minus the office
            // and minus the call's echo (taken out first, so it can't pass for your level).
            echo.yours(&mut mic_focus, &mic_audio, &app_audio)
        } else if tracks.app.is_some() {
            echo.strip(&mic_audio, &app_audio, focus::audible(&mic_audio))
        } else {
            // In a room everyone is on the mic: keep every voice.
            focus::audible(&mic_audio)
        };
        let mic_pieces = if in_room {
            transcribe_kept(&stt, &room::evened(&mic_audio, &mic_keep), &mic_keep, &opts)
        } else {
            transcribe_kept(&stt, &mic_audio, &mic_keep, &opts)
        };
        let app_pieces = transcribe_kept(&stt, &app_audio, &app_keep, &opts);
        for p in mic_pieces.iter().chain(app_pieces.iter()).flatten() {
            conf_sum += f64::from(p.confidence) * p.text.len() as f64;
            conf_len += p.text.len() as f64;
        }
        if let Some((app_file, mic_file)) = tracks_on_disk.as_mut() {
            app_file.append(&app_audio);
            // Told apart by voice later: the call's voices belong to the call's track.
            if in_room {
                mic_file.append(&room::only(&mic_audio, &mic_keep));
            } else {
                mic_file.append(&mic_audio);
            }
        }
        let dict = &crate::dictionary::replacements(&cfg.dictation);
        let mut mic_lines = lines(mic_pieces, chunk_start_ms, if in_room { ROOM } else { &cfg.meeting.my_name }, dict);
        let mut app_lines = lines(app_pieces, chunk_start_ms, OTHERS, dict);
        call_spoke |= !app_lines.is_empty();
        {
            let people_watch = &people;
            let people = people.now();
            // Muted in Teams, the microphone is the office around you, not you on the call.
            // What you said to the voice agent is not part of the meeting.
            let to_agent = mic_lines.len();
            mic_lines.retain(|l| !crate::agent::spoken_to_agent(started + Duration::from_millis(l.at_ms), started + Duration::from_millis(l.end_ms)));
            if mic_lines.len() < to_agent {
                log::info!("left out {} line(s) you said to the voice agent", to_agent - mic_lines.len());
            }
            let before = mic_lines.len();
            // In a room meeting, the people around you are the meeting, muted or not.
            mic_lines.retain(|l| in_room || !people.me_muted(l.at_ms, l.end_ms));
            if mic_lines.len() < before {
                dropped_muted += before - mic_lines.len();
                log::debug!("left out {} microphone line(s): you were muted in Teams", before - mic_lines.len());
            }
            // Teams' captions say who spoke; without them, with one other person unmuted,
            // whatever the call says is theirs.
            let heard = people_watch.heard();
            for l in &mut app_lines {
                let captioned = heard
                    .speaker(l.at_ms, l.end_ms, &l.text)
                    .map(roster::display_name)
                    .filter(|n| !n.eq_ignore_ascii_case(&cfg.meeting.my_name));
                if let Some(name) = captioned.as_deref().or_else(|| people.alone(l.at_ms, l.end_ms)) {
                    l.speaker = name.to_owned();
                }
            }
            let mut next = profiles.hints(&words, &people.names());
            next.retain(|w| mention::find(w, &names).is_none());
            if next != call_words {
                log::debug!("hints for this call: {}", next.join(", "));
                call_words = next;
            }
        }
        let added = transcript.add_chunk(mic_lines, app_lines);
        for line in &added {
            let text = format_line(line);
            log::info!("{text}");
            use std::io::Write;
            let _ = writeln!(live, "{text}");
        }
        if let Some(line) = added.iter().max_by_key(|l| l.at_ms) {
            captions.last = Some(caption(&line.speaker, &line.text));
        }
        captions.partial = None;
        captions.publish();
        if cfg.meeting.alert_on_name && !names.is_empty() {
            for line in added.iter().filter(|l| l.speaker != cfg.meeting.my_name && l.speaker != ROOM) {
                if mention::find(&line.text, &names).is_none() {
                    continue;
                }
                let a = ms_index(line.at_ms.saturating_sub(chunk_start_ms));
                let b = ms_index(line.end_ms.saturating_sub(chunk_start_ms)).max(a + 1);
                if focus::coverage(&app_keep, a..b) < 0.3 {
                    log::info!("ignored your name heard over silence on the call: \"{}\"", line.text);
                    continue;
                }
                if throttle.ready(Instant::now()) {
                    // Whose voice it was: the one person unmuted, or a voice named in an
                    // earlier meeting.
                    let who = (line.speaker != OTHERS).then(|| line.speaker.clone()).or_else(|| diarizer
                        .as_ref()
                        .and_then(|d| {
                            let a = ms_index(line.at_ms.saturating_sub(chunk_start_ms)).min(app_audio.len());
                            let b = ms_index(line.end_ms.saturating_sub(chunk_start_ms)).min(app_audio.len());
                            d.embed(&app_audio[a..b])
                        })
                        .and_then(|e| known_voices.identify(&e))
                        .map(|(n, _)| n));
                    let recent = transcript.recent(u64::from(cfg.meeting.catch_up_minutes.max(1)) * 60_000).render();
                    alert(llm.clone(), &cfg.meeting.my_name, who, line, recent, &live_path);
                    break;
                }
            }
        }
        chunk_start_ms += (len as u64) * 1000 / u64::from(WHISPER_RATE);
        if becomes_room && !stopping {
            log::info!("the people in the room are recorded too from here on");
            // A headset's microphone hears only you.
            if room::microphone(crate::audio::input_name(None).as_deref()).is_some() {
                match open_room_mic() {
                    Ok(m) => {
                        pending_mic.extend(take(&tracks.mic.buffer));
                        tracks.mic = m;
                    }
                    Err(e) => log::warn!("keeping the same microphone: {e:#}"),
                }
            }
            if tracks.app.is_none() {
                tracks.app = open_room_tap();
            }
            room_from_ms = Some(chunk_start_ms);
            status::set_meeting_room();
        }
        if stopping {
            break;
        }
    }
    drop(tracks);
    drop(captions);
    let window_titles = people.titles();
    let people = people.finish();
    if dropped_muted > 0 {
        log::info!("left out {dropped_muted} microphone line(s) said while you were muted in Teams");
    }

    let minutes = started.elapsed().as_secs() / 60;
    let mut heard_voices = std::collections::BTreeMap::new();
    if let (Some(d), Some((app_file, mic_file))) = (&diarizer, tracks_on_disk) {
        log::info!("telling the voices apart…");
        let t0 = Instant::now();
        if let Some(from) = room_from_ms {
            // Both sides hold several people: the call first, then the room.
            if call_spoke {
                let audio = app_file.finish();
                heard_voices = tell_voices_apart(d, &known_voices, Some(&people), &mut transcript, OTHERS, &cfg.meeting.my_name, &audio, false);
            }
            let mut audio = mic_file.finish();
            let before = ms_index(from).min(audio.len());
            audio[..before].fill(0.0); // you alone, already labelled
            name_room(d, &known_voices, &mut heard_voices, &mut transcript, &cfg.meeting.my_name, &audio);
        } else {
            let (label, audio) = if app_heard_anything {
                (OTHERS.to_owned(), app_file.finish())
            } else {
                (cfg.meeting.my_name.clone(), mic_file.finish())
            };
            let people = if app_heard_anything { Some(&people) } else { None };
            heard_voices = tell_voices_apart(d, &known_voices, people, &mut transcript, &label, &cfg.meeting.my_name, &audio, !app_heard_anything);
        }
        log::info!("{} voices in {:.0} s", heard_voices.len(), t0.elapsed().as_secs_f32());
    }
    // What each named colleague said teaches whisp their names and jargon for the next call.
    let learnt = profiles.learn_meeting(transcript.lines(), &[cfg.meeting.my_name.as_str(), OTHERS, ROOM]);
    if learnt > 0 {
        match profiles.save() {
            Ok(()) => log::info!("remembered the terms {learnt} colleague(s) used"),
            Err(e) => log::warn!("terms colleagues used not remembered: {e:#}"),
        }
    }
    let rendered = transcript.render();
    let from_teams = title::from_teams_windows(&window_titles, &people.names());
    let mut from_model = None;
    let notes = if transcript.is_empty() {
        None
    } else {
        log::info!("writing notes…");
        match llm.notes(&rendered, from_teams.as_deref().unwrap_or(&title), &cfg.meeting.my_name) {
            Ok(n) => {
                from_model = n.title;
                Some(n.text)
            }
            Err(e) => {
                log::warn!("notes unavailable: {e:#}");
                None
            }
        }
    };
    let mut langs = std::collections::BTreeMap::new();
    let (mut words_me, mut words_others) = (0u32, 0u32);
    let mut who = stats::Who { app: if room_from_ms.is_some() { "room".into() } else { source.app.clone() }, ..Default::default() };
    let mut voices_seen = std::collections::BTreeSet::new();
    for l in transcript.lines() {
        *langs.entry(l.lang.clone()).or_insert(0u32) += 1;
        let n = l.text.split_whitespace().count() as u32;
        if l.speaker == cfg.meeting.my_name {
            words_me += n;
            continue;
        }
        words_others += n;
        let (voices, words) = if voices::is_unnamed(&l.speaker) || voices::is_placeholder(&l.speaker) {
            (&mut who.unnamed, &mut who.unnamed_words)
        } else if l.speaker.ends_with('?') {
            (&mut who.unsure, &mut who.unsure_words)
        } else {
            (&mut who.named, &mut who.named_words)
        };
        *words += n;
        if voices_seen.insert(l.speaker.clone()) {
            *voices += 1;
        }
    }
    stats::record(stats::Event::Meeting {
        at: started_wall,
        minutes: minutes as u32,
        words_me,
        words_others,
        confidence: if conf_len > 0.0 { (conf_sum / conf_len) as f32 } else { 0.0 },
        langs,
        notes: notes.is_some(),
        who,
    });
    let title = title::choose(&title, from_teams, from_model.as_deref(), transcript.lines().iter().map(|l| l.speaker.as_str()), &cfg.meeting.my_name);
    let note_path = cfg.meeting.notes_dir.join(format!("{base}.md"));
    let md = note_markdown(&title, &started_wall.format("%Y-%m-%d %H:%M").to_string(), minutes, notes.as_deref(), &rendered);
    std::fs::write(&note_path, md).with_context(|| format!("writing {}", note_path.display()))?;
    if !heard_voices.is_empty() {
        if let Err(e) = voices::save_sidecar(&note_path, &heard_voices) {
            log::warn!("voices of this meeting not saved: {e:#}");
        }
    }
    let _ = std::fs::remove_file(&live_path);
    recover::delete_audio(&tmp, &cfg.meeting.notes_dir);
    // Last: until here the note, the live file and the audio are one meeting by their name.
    let note_path = title::set(&note_path, &title).unwrap_or_else(|e| {
        log::warn!("the note's file keeps its first name: {e:#}");
        note_path
    });
    drop(live);
    drop(shown);
    platform::play_sound("Glass");
    log::info!("■ saved {}", note_path.display());
    Ok(Some(note_path))
}

/// The meeting shown as being recorded. Gone when dropped, so however the recording ends (even
/// in a crash of its thread) the app doesn't go on saying it is running.
struct Shown;

impl Shown {
    fn new(title: &str) -> Self {
        status::set_meeting(Some(title.to_owned()));
        crate::serve::meetings_changed();
        Self
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        status::set_meeting(None);
        crate::serve::meetings_changed();
    }
}

/// Shown in the captions while a call rings.
const RINGING: &str = "Waiting for an answer…";
/// How often the Teams window is read for who is in the call and who is muted.
const PEOPLE_EVERY: Duration = Duration::from_secs(3);
/// How often to look whether you started sharing your screen (Teams is read at most every 2 s).
const SHARING_EVERY: Duration = Duration::from_secs(1);
/// Heard this long while one person alone was unmuted, a voice is remembered as theirs.
const LEARN_ALONE_MS: u64 = 10_000;
/// Speech this long under names Teams gave (its captions, or one person unmuted), nearly all of
/// it one person's and no small part of what the voice said, names a voice.
const NAMED_MS: u64 = 3_000;
const NAMED_OF_SPEECH: f32 = 0.1;
const NAMED_SHARE: f32 = 0.8;

/// How often the live captions re-read the words being said, and how much of them.
const PREVIEW_EVERY: Duration = Duration::from_millis(1500);
const PREVIEW_SECONDS: usize = 6;
/// How much of the end of a chunk may wait for the next one, to end in a pause.
const WAIT_FOR_PAUSE_S: f32 = 5.0;
/// Characters of each caption line: two lines fit the floating panel.
const CAPTION_CHARS: usize = 64;

/// Live captions while a call is recorded: the last line said, the words being said now and
/// the call's level, in the UI and, when wanted, the floating panel. Gone when dropped.
struct Captions {
    on: bool,
    title: String,
    started: Instant,
    last: Option<String>,
    partial: Option<String>,
    levels: std::collections::VecDeque<f32>,
}

impl Captions {
    fn new(title: &str, on: bool) -> Self {
        let c = Self { on, title: title.to_owned(), started: Instant::now(), last: None, partial: None, levels: Default::default() };
        c.publish();
        c
    }

    /// The louder side of the last 200 ms, for the level meter.
    fn level(&mut self, tracks: &Tracks) {
        let tail = |b: &SharedBuffer| rms(&b.copy_from(b.len().saturating_sub(b.rate as usize / 5)));
        let loudest = tracks.app.as_ref().map_or(0.0, |t| tail(&t.buffer)).max(tail(&tracks.mic.buffer));
        if self.levels.len() >= overlay::LEVELS {
            self.levels.pop_front();
        }
        self.levels.push_back(crate::live::display_level(loudest));
    }

    fn text(&self) -> String {
        [self.last.as_deref(), self.partial.as_deref()].into_iter().flatten().collect::<Vec<_>>().join("\n")
    }

    fn publish(&self) {
        status::set_meeting_partial(self.partial.clone());
        if self.on {
            overlay::meeting(Some(overlay::State {
                phase: overlay::Phase::Meeting,
                text: self.text(),
                levels: self.levels.iter().copied().collect(),
                seconds: self.started.elapsed().as_secs_f32(),
                title: self.title.clone(),
                ..overlay::State::default()
            }));
        }
    }
}

impl Drop for Captions {
    fn drop(&mut self) {
        status::set_meeting_partial(None);
        if self.on {
            overlay::meeting(None);
        }
    }
}

/// "Others: …the end of what they said", short enough for one line of the panel.
fn caption(who: &str, text: &str) -> String {
    let room = CAPTION_CHARS.saturating_sub(who.chars().count() + 2).max(16);
    format!("{who}: {}", overlay::tail(text, room))
}

/// The words being said now, from whichever side is talking (the call first), before their
/// chunk is transcribed properly. Only audible sound is read, as in the chunks.
fn preview(stt: &Transcriber, tracks: &Tracks, mic_focus: &Focus, cfg: &Config, in_room: bool, opts: &Options) -> Option<String> {
    let window = |b: &SharedBuffer| {
        let n = PREVIEW_SECONDS * b.rate as usize;
        resample(&b.copy_from(b.len().saturating_sub(n)), b.rate, WHISPER_RATE)
    };
    // Something kept in the last two seconds: someone is talking now.
    let talking = |keep: &[std::ops::Range<usize>], len: usize| keep.iter().any(|r| r.end + 2 * WHISPER_RATE as usize > len);
    let say = |audio: &[f32], keep: &[std::ops::Range<usize>]| -> Option<String> {
        let mut pieces = stt.transcribe(&focus::join(audio, keep), opts).ok()?;
        pieces.retain(|p| !stt::is_prompt_echo(&p.text, opts.words));
        let text = crate::stt::join_text(&pieces);
        let text = crate::dictionary::apply(text.trim(), &crate::dictionary::replacements(&cfg.dictation));
        (!text.is_empty()).then_some(text)
    };
    if let Some(tap) = &tracks.app {
        let clip = window(&tap.buffer);
        let keep = focus::audible(&clip);
        if talking(&keep, clip.len()) {
            return say(&clip, &keep).map(|t| caption(OTHERS, &t));
        }
    }
    let clip = window(&tracks.mic.buffer);
    // Steady room noise is not someone talking, even where the voice filter keeps it for Whisper.
    if !talking(&focus::audible(&clip), clip.len()) {
        return None;
    }
    let keep = if !in_room && tracks.app.is_some() && cfg.dictation.only_my_voice { mic_focus.clone().find(&clip) } else { focus::audible(&clip) };
    if !talking(&keep, clip.len()) {
        return None;
    }
    say(&clip, &keep).map(|t| caption(if in_room { ROOM } else { &cfg.meeting.my_name }, &t))
}

/// Whisper's pieces for the stretches of `audio` in `keep`, timed against `audio`. Nothing to
/// transcribe, nothing heard.
pub(crate) fn transcribe_kept(stt: &Transcriber, audio: &[f32], keep: &[std::ops::Range<usize>], opts: &Options) -> Result<Vec<Piece>> {
    if keep.is_empty() {
        return Ok(Vec::new());
    }
    let mut pieces = stt.transcribe_mixed(&focus::join_mapped(audio, keep), opts)?;
    pieces.retain(|p| !stt::is_prompt_echo(&p.text, opts.words));
    Ok(pieces)
}

/// A whole recording, read the way a meeting is: in chunks that end in a pause.
pub fn transcribe_recording(stt: &Transcriber, audio: &[f32], chunk_seconds: u32, opts: &Options) -> Result<Vec<Piece>> {
    let chunk = chunk_seconds.max(5) as usize * WHISPER_RATE as usize;
    let (mut from, mut read, mut out) = (0, 0, Vec::new());
    while read < audio.len() {
        read = (read + chunk).min(audio.len());
        let waiting = &audio[from..read];
        let end = if read == audio.len() { waiting.len() } else { focus::pause_near_end(waiting, &[], WAIT_FOR_PAUSE_S) };
        let at_ms = from as u64 * 1000 / u64::from(WHISPER_RATE);
        let pieces = transcribe_kept(stt, &waiting[..end], &focus::audible(&waiting[..end]), opts)?;
        out.extend(pieces.into_iter().map(|p| Piece { start_ms: at_ms + p.start_ms, end_ms: at_ms + p.end_ms, ..p }));
        from += end;
    }
    Ok(out)
}

fn ms_index(ms: u64) -> usize {
    (ms as usize) * WHISPER_RATE as usize / 1000
}

/// Reads who is in the call and who is muted from the Teams window every few seconds. It runs
/// on its own thread, so the readings go on while a chunk is being transcribed.
struct PeopleWatch {
    timeline: Arc<Mutex<Timeline>>,
    /// Teams' live captions, when they are on: who said what.
    heard: Arc<Mutex<Heard>>,
    /// Whether the call was answered, for a call that may start by ringing.
    ringing: Arc<Mutex<Ringing>>,
    /// Titles of the window showing the meeting, and how often each was seen.
    titles: Arc<Mutex<std::collections::BTreeMap<String, u32>>>,
    on_call: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PeopleWatch {
    fn start(started: Instant, may_ring: bool) -> Self {
        let timeline = Arc::new(Mutex::new(Timeline::default()));
        let heard = Arc::new(Mutex::new(Heard::default()));
        let ringing = Arc::new(Mutex::new(Ringing::default()));
        let titles = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
        let on_call = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let thread = {
            let (timeline, heard, ringing, titles, on_call, done) = (timeline.clone(), heard.clone(), ringing.clone(), titles.clone(), on_call.clone(), done.clone());
            std::thread::Builder::new()
                .name("teams-people".into())
                .spawn(move || {
                    let mut told = false;
                    let mut next_people = Instant::now();
                    while !done.load(Ordering::Relaxed) {
                        let next = Instant::now() + SHARING_EVERY;
                        // Captions never show on a shared screen.
                        overlay::set_sharing(platform::teams_sharing());
                        if may_ring {
                            let clock = platform::teams_clock();
                            let mut r = ringing.lock().unwrap_or_else(|e| e.into_inner());
                            if r.observe(started.elapsed().as_millis() as u64, clock) {
                                log::info!("Teams' call clock runs: the call is on");
                            }
                        }
                        if on_call.load(Ordering::Relaxed) {
                            if let Some(shown) = platform::teams_captions() {
                                if may_ring && !shown.is_empty() {
                                    ringing.lock().unwrap_or_else(|e| e.into_inner()).spoke();
                                }
                                let mut h = heard.lock().unwrap_or_else(|e| e.into_inner());
                                if h.is_empty() && !shown.is_empty() {
                                    log::info!("naming speakers from Teams' live captions");
                                }
                                h.observe(started.elapsed().as_millis() as u64, &shown);
                            }
                        }
                        let people_due = Instant::now() >= next_people;
                        if people_due {
                            next_people = Instant::now() + PEOPLE_EVERY;
                        }
                        if people_due && on_call.load(Ordering::Relaxed) {
                            let at = started.elapsed().as_millis() as u64;
                            if let Some(t) = platform::teams_title() {
                                *titles.lock().unwrap_or_else(|e| e.into_inner()).entry(t).or_insert(0) += 1;
                            }
                            if let Some(tiles) = platform::teams_tiles() {
                                let seen: Vec<_> = tiles.iter().filter_map(|t| roster::parse_tile(t)).collect();
                                let mut t = timeline.lock().unwrap_or_else(|e| e.into_inner());
                                t.push(at, seen);
                                if !told && !t.is_empty() {
                                    told = true;
                                    log::info!("reading the Teams window: {} people in the call", t.names().len());
                                }
                            }
                        }
                        while Instant::now() < next && !done.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                })
                .map_err(|e| log::warn!("who is unmuted in Teams won't be read: {e}"))
                .ok()
        };
        Self { timeline, heard, ringing, titles, on_call, done, thread }
    }

    /// Reads the window only while the call's own audio is being recorded.
    fn on_call(&self, on: bool) {
        self.on_call.store(on, Ordering::Relaxed);
    }

    /// Nobody has answered the call yet.
    fn unanswered(&self, started: Instant) -> bool {
        self.ringing().unanswered(started.elapsed().as_millis() as u64)
    }

    fn take_rang_until(&self) -> Option<u64> {
        self.ringing().take_rang_until()
    }

    fn ringing(&self) -> std::sync::MutexGuard<'_, Ringing> {
        self.ringing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn heard(&self) -> std::sync::MutexGuard<'_, Heard> {
        self.heard.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now(&self) -> std::sync::MutexGuard<'_, Timeline> {
        self.timeline.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn titles(&self) -> std::collections::BTreeMap<String, u32> {
        self.titles.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn finish(mut self) -> Timeline {
        self.done.store(true, Ordering::Relaxed);
        overlay::set_sharing(false);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        std::mem::take(&mut *self.now())
    }
}

/// Splits the lines labelled `label` by voice, naming known voices and, on a Teams call, the
/// people Teams shows were unmuted when each voice spoke. Returns each voice's embedding under
/// the name used, for the note's sidecar. With `need_two`, a track with a single voice is left
/// as it is (a recording of just you).
#[allow(clippy::too_many_arguments)]
fn tell_voices_apart(
    d: &Diarizer,
    known: &Voices,
    people: Option<&Timeline>,
    transcript: &mut Transcript,
    label: &str,
    me: &str,
    audio: &[f32],
    need_two: bool,
) -> std::collections::BTreeMap<String, Vec<f32>> {
    let turns = d.turns(audio);
    let clusters = d.cluster_embeddings(audio, &turns);
    if clusters.is_empty() || (need_two && clusters.len() < 2) {
        return Default::default();
    }
    let mut known_as = known.name_clusters(&clusters);
    known_as.retain(|_, n| !voices::is_placeholder(n));
    let no_tiles = Timeline::default();
    let people = people.unwrap_or(&no_tiles);
    let teams = named_by_lines(transcript.lines(), &turns, &[me]);
    let clues = Clues { teams, known: known_as, voices: clusters.clone() };
    let named = people.name_voices(&turns, &clues);
    let mut names: std::collections::BTreeMap<usize, String> = named.iter().map(|(id, (n, _))| (*id, n.clone())).collect();
    roster::number_the_rest(&mut names, &turns, &clusters);
    if need_two && names.values().collect::<std::collections::BTreeSet<_>>().len() < 2 {
        return Default::default(); // one person, counted twice
    }
    let spoke = |id: usize| turns.iter().filter(|t| t.speaker == id).map(|t| t.end_ms - t.start_ms).sum::<u64>();
    let mut learned = Voices::load();
    let mut learn = false;
    for (id, emb) in &clusters {
        match named.get(id) {
            Some((name, basis)) => {
                log::info!("voice {id}: {name} ({basis:?})");
                if matches!(basis, Basis::Teams(ms) if *ms >= TEAMS_SURE_MS) || matches!(basis, Basis::Alone(ms) if *ms >= LEARN_ALONE_MS) {
                    learned.learn(name, emb);
                    learn = true;
                }
            }
            // No names or words here, so these lines can be shared to find out why.
            None => log::info!(
                "voice {id}: no name ({} s of speech, {} s of it named by Teams, up to {} unmuted at once, {} voices known)",
                spoke(*id) / 1000,
                named_ms(transcript.lines(), &turns, *id, &[me]) / 1000,
                people.most_unmuted(&turns, *id),
                known.voices.len(),
            ),
        }
    }
    if learn {
        if let Err(e) = learned.save() {
            log::warn!("voices heard on the call not remembered: {e:#}");
        }
    }
    voices::relabel(transcript.lines_mut(), label, &turns, &names);
    // A person counted twice is kept by the voice heard longest.
    let mut clusters = clusters;
    clusters.sort_by_key(|(id, _)| spoke(*id));
    clusters.into_iter().filter_map(|(id, e)| Some((names.get(&id)?.clone(), e))).collect()
}

/// Splits the room's lines by voice and names them (`room::name_voices`). `heard` holds the call's
/// voices and gains the room's, except yours, for the note's sidecar.
fn name_room(
    d: &Diarizer,
    known: &Voices,
    heard: &mut std::collections::BTreeMap<String, Vec<f32>>,
    transcript: &mut Transcript,
    me: &str,
    audio: &[f32],
) {
    let mut turns = d.turns(audio);
    let clusters = d.cluster_embeddings(audio, &turns);
    let clusters = room::join_alike(&mut turns, clusters);
    // A likely print can say which voice is yours, not that the only one here isn't.
    let mine = crate::myvoice::known();
    let usable = mine.state == crate::samples::State::Sure || clusters.len() > 1;
    let my_prints: Vec<Vec<f32>> = mine.prints.into_iter().filter(|_| usable).map(|p| p.voice).collect();
    let names = room::name_voices(&clusters, me, &my_prints, known, heard);
    voices::relabel(transcript.lines_mut(), ROOM, &turns, &names);
    for (id, voice) in clusters {
        if let Some(name) = names.get(&id).filter(|n| *n != me) {
            heard.entry(name.clone()).or_insert(voice);
        }
    }
}

/// How long each voice spoke under each name Teams gave during the call. Lines under `skip`
/// (you), the sides of the meeting and numbered speakers count for nothing: in a room meeting the
/// room's lines run beside the call's, and named the call's voices "Room".
fn heard_as<'a>(lines: &'a [Line], turns: &[voices::Turn], skip: &[&str]) -> std::collections::BTreeMap<usize, std::collections::BTreeMap<&'a str, u64>> {
    let mut heard = std::collections::BTreeMap::<usize, std::collections::BTreeMap<&str, u64>>::new();
    for l in lines {
        if skip.iter().any(|s| s.eq_ignore_ascii_case(&l.speaker)) || voices::is_unnamed(&l.speaker) || voices::is_placeholder(&l.speaker) {
            continue;
        }
        if let Some(voice) = voices::speaker_at(turns, l.at_ms, l.end_ms) {
            *heard.entry(voice).or_default().entry(l.speaker.as_str()).or_default() += l.end_ms.saturating_sub(l.at_ms);
        }
    }
    heard
}

fn named_ms(lines: &[Line], turns: &[voices::Turn], voice: usize, skip: &[&str]) -> u64 {
    heard_as(lines, turns, skip).get(&voice).map_or(0, |by| by.values().sum())
}

/// Voices whose lines Teams named during the call: a voice heard for at least `NAMED_MS` under
/// names given by Teams, nearly all of it (`NAMED_SHARE`) one person's, is that person. Two voices
/// can be one person: the voice step counts someone twice when their sound changes.
fn named_by_lines(lines: &[Line], turns: &[voices::Turn], skip: &[&str]) -> std::collections::BTreeMap<usize, (String, u64)> {
    heard_as(lines, turns, skip)
        .into_iter()
        .filter_map(|(voice, by)| {
            let total: u64 = by.values().sum();
            let spoke: u64 = turns.iter().filter(|t| t.speaker == voice).map(|t| t.end_ms - t.start_ms).sum();
            let (name, ms) = by.into_iter().max_by_key(|(_, ms)| *ms)?;
            let enough = ms >= NAMED_MS && ms as f32 >= NAMED_OF_SPEECH * spoke as f32;
            (enough && ms as f32 >= NAMED_SHARE * total as f32).then(|| (voice, (name.to_owned(), ms)))
        })
        .collect()
}

/// Shows a catch-up on screen, written by the model when it answers in time.
fn alert(llm: Arc<dyn Provider>, me: &str, who: Option<String>, line: &Line, recent: String, live: &std::path::Path) {
    let me = me.to_owned();
    let said = format_line(line);
    let live = live.to_owned();
    let title = match &who {
        Some(w) => format!("{w} said your name"),
        None => "Your name came up in the call".to_owned(),
    };
    log::info!("🔔 {title}: {}", line.text);
    std::thread::spawn(move || {
        let body = match llm.catch_up(&recent, &me, &said) {
            Ok(b) => b,
            Err(e) => {
                log::warn!("catch-up from the model unavailable: {e:#}");
                format!("{said}\n\nLast lines:\n{}", mention::plain_catch_up(&recent, 8))
            }
        };
        crate::platform::show_alert(&title, &body);
        status::push_alert(title.clone(), body.clone());
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&live) {
            use std::io::Write;
            let _ = writeln!(f, "--- {title} ---\n{body}\n---");
        }
    });
}

fn take(buffer: &SharedBuffer) -> Vec<f32> {
    resample(&buffer.drain(), buffer.rate, WHISPER_RATE)
}

fn lines(pieces: Result<Vec<Piece>>, offset_ms: u64, speaker: &str, dict: &std::collections::BTreeMap<String, String>) -> Vec<Line> {
    match pieces {
        Ok(pieces) => pieces
            .into_iter()
            .map(|p| Line {
                at_ms: offset_ms + p.start_ms,
                end_ms: offset_ms + p.end_ms,
                speaker: speaker.to_owned(),
                lang: p.lang,
                text: crate::dictionary::apply(&p.text, dict),
            })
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
    /// The recording in progress now keeps everyone in the room too.
    Widened,
}

impl Manual {
    pub fn new(cfg: Arc<Config>, stt: Arc<Transcriber>, llm: Arc<dyn Provider>) -> Self {
        Self { cfg, stt, llm, session: Mutex::new(None) }
    }

    pub fn recording(&self) -> bool {
        self.session.lock().map(|s| s.is_some()).unwrap_or(false)
    }

    /// Starts a recording, or stops the one in progress (writing its notes on another thread).
    pub fn toggle(&self, on_saved: impl FnOnce(Result<Option<PathBuf>>) + Send + 'static) -> Result<Toggled> {
        let mut slot = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = slot.take() {
            ROOM_BY_HAND.store(false, Ordering::Relaxed);
            std::thread::spawn(move || on_saved(s.stop()));
            return Ok(Toggled::Stopping);
        }
        // A call whisp started recording on its own: the call watcher stops it.
        if WATCHED.load(Ordering::Relaxed) {
            *STOP_CALL.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(on_saved));
            return Ok(Toggled::Stopping);
        }
        if status::snapshot().meeting.is_some() {
            anyhow::bail!("a call is already being recorded");
        }
        self.start(&mut slot, false)
    }

    fn start(&self, slot: &mut Option<Session>, room: bool) -> Result<Toggled> {
        let source = platform::call_state(&self.cfg.meeting.apps).map(|s| s.source()).unwrap_or_default();
        let title = format!("{} {}", if room { "Room meeting" } else { "Meeting" }, chrono::Local::now().format("%H:%M"));
        let s = Session::start(crate::config::live_or(&self.cfg), self.stt.clone(), self.llm.clone(), title.clone(), source, room)?;
        ROOM_BY_HAND.store(room, Ordering::Relaxed);
        *slot = Some(s);
        Ok(Toggled::Started(title))
    }

    /// Records a room meeting: everyone around the laptop and whatever the Mac plays. A recording
    /// already in progress (a Teams call whisp picked up) keeps going and takes in the room too.
    pub fn room(&self) -> Result<Toggled> {
        let begun = self.take_in_room()?;
        crate::stats::note(crate::stats::Noted::RoomMeeting);
        Ok(begun)
    }

    fn take_in_room(&self) -> Result<Toggled> {
        let mut slot = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = slot.as_ref() {
            anyhow::ensure!(!s.hears_room(), "the room is already being recorded");
            s.hear_room();
            ROOM_BY_HAND.store(true, Ordering::Relaxed);
            return Ok(Toggled::Widened);
        }
        let now = status::snapshot();
        if WATCHED.load(Ordering::Relaxed) {
            anyhow::ensure!(!now.meeting_room, "the room is already being recorded");
            WIDEN_CALL.store(true, Ordering::Relaxed);
            return Ok(Toggled::Widened);
        }
        anyhow::ensure!(now.meeting.is_none(), "the last recording is still being saved");
        self.start(&mut slot, true)
    }

    /// Stops a recording in progress and waits for its notes (when whisp quits).
    pub fn finish(&self) -> Option<Result<Option<PathBuf>>> {
        let s = self.session.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        ROOM_BY_HAND.store(false, Ordering::Relaxed);
        Some(s.stop())
    }
}

type OnSaved = Box<dyn FnOnce(Result<Option<PathBuf>>) + Send>;

/// True while the call watcher is recording a call it started.
static WATCHED: AtomicBool = AtomicBool::new(false);
/// Asks the call watcher to take the room into the call it is recording.
static WIDEN_CALL: AtomicBool = AtomicBool::new(false);
/// True while a room meeting started by hand is recorded. It has the Mac's sound already, so a
/// call that starts meanwhile is part of it.
static ROOM_BY_HAND: AtomicBool = AtomicBool::new(false);
/// A stop asked for that call (m, the meeting shortcut), with what to do once its note is saved.
static STOP_CALL: Mutex<Option<OnSaved>> = Mutex::new(None);

fn stop_requested() -> Option<OnSaved> {
    STOP_CALL.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Watches the calling apps and records each call from start to end.
pub fn watch_calls(cfg: Arc<Config>, stt: Arc<Transcriber>, llm: Arc<dyn Provider>, quit: Arc<AtomicBool>) {
    // The recording, the app its call is on, and that app's process objects.
    let mut session: Option<(Session, String, Vec<u32>)> = None;
    let mut watch = Watches::new(Duration::from_secs(u64::from(cfg.meeting.end_after_seconds)));
    let mut next_check = Instant::now();
    let mut warned = false;
    let mut window_said_ended = false;
    while !quit.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
        if let Some(done) = stop_requested() {
            match session.take() {
                Some((s, app, _)) => {
                    WATCHED.store(false, Ordering::Relaxed);
                    watch.dismiss(&app);
                    log::info!("stopped by hand: writing the call notes…");
                    done(s.stop());
                }
                None => done(Err(anyhow::anyhow!("no call is being recorded"))),
            }
            continue;
        }
        if WIDEN_CALL.swap(false, Ordering::Relaxed) {
            if let Some((s, ..)) = &session {
                s.hear_room();
            }
        }
        if session.is_none() && ROOM_BY_HAND.load(Ordering::Relaxed) {
            watch.dismiss_all(); // nor on its own once the room meeting is stopped
            continue;
        }
        if Instant::now() < next_check {
            continue;
        }
        next_check = Instant::now() + Duration::from_secs(2);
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
        // Teams can keep the microphone open after a meeting; its window tells when it ended.
        let teams_on = state.apps.iter().any(|a| a.is_teams() && a.mic);
        let window = if teams_on { platform::teams_call_window() } else { None };
        let recording = session.as_ref().map(|(_, app, _)| app.clone());
        if recording.as_deref() == Some(TEAMS) && window == Some(false) && !window_said_ended {
            log::info!("Teams no longer shows the meeting: finishing in {} s unless it comes back", cfg.meeting.end_after_seconds);
        }
        window_said_ended = window == Some(false);
        match watch.step(&state, recording.as_deref(), window, Instant::now()) {
            Action::Start(call) => {
                let title = format!("{} call {}", call.app, chrono::Local::now().format("%H:%M"));
                let source = Source { may_ring: call.is_teams(), ..call.source() };
                match Session::start(crate::config::live_or(&cfg), stt.clone(), llm.clone(), title, source, false) {
                    Ok(s) => {
                        session = Some((s, call.app, call.objects));
                        WATCHED.store(true, Ordering::Relaxed);
                    }
                    Err(e) => log::error!("could not start recording the call: {e:#}"),
                }
            }
            Action::Nothing => {
                if let Some((s, app, objects)) = session.as_mut() {
                    if let Some(now) = state.apps.iter().find(|a| a.app == *app && a.mic && a.objects != *objects) {
                        s.update_app_objects(now.objects.clone());
                        *objects = now.objects.clone();
                    }
                }
            }
            Action::Stop => {
                if let Some((s, ..)) = session.take() {
                    WATCHED.store(false, Ordering::Relaxed);
                    if let Err(e) = s.stop() {
                        log::error!("finishing the call notes: {e:#}");
                    }
                }
            }
        }
    }
    WATCHED.store(false, Ordering::Relaxed);
    let saved = session.map(|(s, ..)| s.stop());
    match (stop_requested(), saved) {
        (Some(done), Some(r)) => done(r),
        (Some(done), None) => done(Err(anyhow::anyhow!("no call is being recorded"))),
        (None, Some(Err(e))) => log::error!("finishing the call notes: {e:#}"),
        (None, _) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(speaker: &str, at: u64, end: u64) -> Line {
        Line { at_ms: at, end_ms: end, speaker: speaker.into(), lang: "en".into(), text: "x".into() }
    }

    fn turn(speaker: usize, start: u64, end: u64) -> voices::Turn {
        voices::Turn { start_ms: start, end_ms: end, speaker }
    }

    #[test]
    fn voices_take_the_names_teams_gave_their_lines() {
        let turns = vec![turn(0, 0, 20_000), turn(1, 20_000, 40_000), turn(2, 40_000, 44_000)];
        let lines = vec![
            line("Asha Verma", 0, 9_000),
            line("Asha Verma", 9_000, 18_000),
            line("Others", 18_000, 20_000),
            line("Rohan Das", 20_000, 30_000),
            line("Asha Verma", 30_000, 40_000), // half each: not sure
            line("Neha Kapoor", 40_000, 44_000), // little, but all hers
            line("Alex Lee", 0, 20_000),         // you, on the mic
        ];
        let named = named_by_lines(&lines, &turns, &["Alex Lee"]);
        assert_eq!(named.get(&0), Some(&("Asha Verma".to_owned(), 18_000)));
        assert_eq!(named.get(&1), None, "split between two names");
        assert_eq!(named.get(&2), Some(&("Neha Kapoor".to_owned(), 4_000)));
        let brief = named_by_lines(&[line("Neha Kapoor", 40_000, 42_000)], &turns, &[]);
        assert!(brief.is_empty(), "2 s is not enough");
        let long = named_by_lines(&[line("Neha Kapoor", 0, 4_000)], &[turn(0, 0, 60_000)], &[]);
        assert!(long.is_empty(), "nor 4 s of a minute");
    }

    #[test]
    fn the_rooms_lines_name_nobody_on_the_call() {
        // The microphone hears the call as well, so the room's lines run beside the call's.
        let turns = vec![turn(0, 0, 20_000), turn(1, 20_000, 40_000)];
        let lines = vec![line(OTHERS, 0, 20_000), line(ROOM, 0, 20_000), line(OTHERS, 20_000, 40_000), line(ROOM, 20_000, 40_000)];
        assert!(named_by_lines(&lines, &turns, &["Alex Lee"]).is_empty());
    }

    #[test]
    fn a_person_counted_as_two_voices_has_both() {
        let turns = vec![turn(0, 0, 20_000), turn(1, 20_000, 36_000)];
        let lines = vec![line("Asha Verma", 0, 20_000), line("Asha Verma", 20_000, 36_000)];
        let named = named_by_lines(&lines, &turns, &[]);
        assert_eq!(named.values().map(|n| n.0.as_str()).collect::<Vec<_>>(), vec!["Asha Verma", "Asha Verma"]);
    }

    #[test]
    fn captions_keep_the_speaker_and_the_newest_words() {
        let c = caption("Others", "so the plan is that we move the launch to Thursday and the pricing deck goes out on Monday");
        assert!(c.starts_with("Others: …"), "{c}");
        assert!(c.ends_with("goes out on Monday"), "{c}");
        assert!(c.chars().count() <= CAPTION_CHARS + 2, "{c}");
        assert_eq!(caption("Kshitij", "ok, sounds good"), "Kshitij: ok, sounds good");
    }

    #[test]
    fn captions_show_the_last_line_then_what_is_said_now() {
        let mut c = Captions::new("Teams call", false);
        assert_eq!(c.text(), "");
        c.last = Some(caption("Others", "can we move the launch?"));
        c.partial = Some(caption("Kshitij", "yes, I'll update"));
        assert_eq!(c.text(), "Others: can we move the launch?\nKshitij: yes, I'll update");
        c.publish();
        assert_eq!(status::snapshot().meeting_partial.as_deref(), Some("Kshitij: yes, I'll update"));
        drop(c);
        assert_eq!(status::snapshot().meeting_partial, None);
    }
}
