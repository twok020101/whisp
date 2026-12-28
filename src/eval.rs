//! Before-and-after checks on real speech, run by hand on a Mac that has the Whisper model:
//!
//! ```sh
//! WHISP_EVAL_DIR=/path/with/me.wav/and/them.wav cargo test --release eval -- --ignored --nocapture
//! ```
//!
//! `me.wav` is the person at the microphone (sentences with pauses), `them.wav` someone talking
//! behind them. Nothing is saved: the voiceprint check, which learns as it goes, is left out.

use std::path::PathBuf;

use crate::audio::{decode_file, WHISPER_RATE};
use crate::config::Config;
use crate::focus::{self, Focus};
use crate::mention;
use crate::stt::{join_text, Options, Transcriber};

const RATE: usize = WHISPER_RATE as usize;

fn engine() -> Transcriber {
    let cfg = Config::load(None).unwrap_or_default();
    Transcriber::new(cfg.models.whisper_path(), cfg.models.vad_path(), 5).with_hindi(cfg.models.hindi_path())
}

fn say(stt: &Transcriber, audio: &[f32], opts: &Options) -> String {
    let text = join_text(&stt.transcribe(audio, opts).unwrap_or_default());
    if text.is_empty() {
        "(nothing)".into()
    } else {
        text
    }
}

/// The colleague's voice `quieter_db` below yours, starting `offset_s` in, mixed with yours.
fn mixed(me: &[f32], them: &[f32], quieter_db: f32, offset_s: f32) -> Vec<f32> {
    let gain = 10f32.powf(-quieter_db / 20.0);
    let offset = (offset_s * RATE as f32) as usize;
    let mut out = me.to_vec();
    out.resize(me.len().max(offset + them.len()).min(me.len() + RATE), 0.0);
    for (i, s) in them.iter().enumerate() {
        if let Some(o) = out.get_mut(offset + i) {
            *o += s * gain;
        }
    }
    out
}

#[test]
#[ignore = "needs the Whisper model and two recordings"]
fn a_colleague_behind_you() {
    let dir = PathBuf::from(std::env::var("WHISP_EVAL_DIR").expect("WHISP_EVAL_DIR"));
    let me = decode_file(&dir.join("me.wav")).unwrap();
    let them = decode_file(&dir.join("them.wav")).unwrap();
    let stt = engine();
    let words: Vec<String> = Vec::new();
    let opts = Options { language: "en", words: &words, i_use: false, vad: false };

    println!("\nYou alone:\n  {}", say(&stt, &me, &opts));
    println!("The colleague alone:\n  {}", say(&stt, &them, &opts));
    for quieter in [10.0f32, 15.0, 20.0] {
        let audio = mixed(&me, &them, quieter, 0.5);
        println!("\nColleague {quieter} dB quieter than you, talking all the way through:");
        println!("  before: {}", say(&stt, &audio, &opts));
        for (name, db) in [("normal", 12.0f32), ("gentle", 18.0)] {
            let keep = Focus::new(db).find(&audio);
            let after = if keep.is_empty() { "(nothing)".into() } else { say(&stt, &focus::join(&audio, &keep), &opts) };
            println!("  after ({name}): {after}");
        }
    }
}

#[test]
#[ignore = "needs the Whisper model"]
fn a_muted_call() {
    let stt = engine();
    let names = mention::names("Kshitij", &["Shitij".into()]);
    let old_words: Vec<String> = vec!["Bedrock".into(), "Kshitij".into()];
    let new_words: Vec<String> = vec!["Bedrock".into()];
    let mut x = 0x2545_f491u32;
    let hiss: Vec<f32> = (0..30 * RATE)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            0.0005 * ((x as f32 / u32::MAX as f32) * 2.0 - 1.0)
        })
        .collect();
    for (what, audio) in [("silence", vec![0.0f32; 30 * RATE]), ("comfort noise", hiss)] {
        println!("\n30 s of {what} from a muted Teams call:");
        for vad in [false, true] {
            let opts = Options { language: "en", words: &old_words, i_use: false, vad };
            let heard = say(&stt, &audio, &opts);
            let alert = mention::find(&heard, &names).is_some();
            println!("  before (vad {vad}): {heard}{}", if alert { "   <- name alert" } else { "" });
        }
        let keep = focus::audible(&audio);
        let after = if keep.is_empty() {
            "(skipped: nothing audible)".to_owned()
        } else {
            say(&stt, &focus::join(&audio, &keep), &Options { language: "en", words: &new_words, i_use: false, vad: true })
        };
        println!("  after: {after}");
    }
}

/// Someone talking over whisp on a laptop's speakers, with real voices: how soon it falls
/// silent, whose voice it takes for the user's, and whether its own ever stops it.
/// `WHISP_EVAL_VOICES` is a folder of `<name>-enroll.wav` and `<name>-test.wav` (the same person,
/// different words), `WHISP_EVAL_VOICE_MODEL` the voice model:
///
/// ```sh
/// WHISP_EVAL_VOICES=/path WHISP_EVAL_VOICE_MODEL=/path/campplus.onnx cargo test --release talking_over -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs the voice model and recordings of several people"]
fn talking_over_whisp() {
    use crate::agent::ears::{tests::in_a_room, Ears, Guard};
    use crate::agent::overhear::Look;
    use crate::agent::owner::{Owner, Print};
    use crate::diarize::Embedder;

    let dir = PathBuf::from(std::env::var("WHISP_EVAL_VOICES").expect("WHISP_EVAL_VOICES"));
    let model = PathBuf::from(std::env::var_os("WHISP_EVAL_VOICE_MODEL").expect("WHISP_EVAL_VOICE_MODEL"));
    let mut cfg = Config::load(None).unwrap_or_default();
    cfg.models.dir = model.parent().unwrap().to_path_buf();
    cfg.models.speaker_embedding = model.file_name().unwrap().to_string_lossy().into_owned();
    let emb = Embedder::load(&cfg.models).expect("the voice model");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().strip_suffix("-enroll.wav").map(str::to_owned))
        .collect();
    names.sort();
    // At one speaking level, from the first word on.
    let voice = |name: &str, to: f32| -> Vec<f32> {
        let x = decode_file(&dir.join(format!("{name}-test.wav"))).unwrap();
        let mut frames: Vec<f32> = x.chunks(320).map(crate::audio::rms).collect();
        let first = frames.iter().position(|l| *l > 0.02).unwrap_or(0) * 320;
        frames.sort_by(f32::total_cmp);
        let loud = frames[frames.len() * 3 / 4].max(1e-6);
        x[first..].iter().map(|s| s * to / loud).collect()
    };
    println!("{:<11} {:<11} {:>5}  {:<28} {:<28} its own voice alone", "whisp", "user", "echo", "the user talks over it", "a colleague does");
    for far_name in &names {
        let far: Vec<f32> = voice(far_name, 0.1).into_iter().cycle().take(16_000 * 13).collect();
        for me in names.iter().filter(|n| *n != far_name) {
            // What whisp knows of them: the first second and a half of a request.
            let asked = &voice(me, 0.03)[..24_000];
            let owner = Owner { them: vec![Print { voice: emb.embed(asked, 1.0).unwrap(), speech_s: 1.5 }], room: vec![], level: None };
            let mut who = |w: &[f32]| {
                let (e, s) = (emb.embed(w, 0.3)?, w.len() as f32 / 16_000.0);
                Some(Look { is: owner.is(&e, s), like: owner.compare(&e, s).0?, near: true })
            };
            let other = names.iter().find(|n| *n != far_name && n.split('_').next() != me.split('_').next()).unwrap();
            for echo in [0.0, 0.3, 1.0] {
                let near = |n: &str| voice(n, 0.03).into_iter().skip(32_000).take(16_000 * 4).collect::<Vec<_>>();
                // Nobody's words are for whisp: only the voice counts here.
                let mut converse = |near: &[f32], at: f32| in_a_room(&mut Ears::new(16_000, 16_000), &mut Guard::default(), 60, &far, echo, near, at, Some(&mut who), &mut |_| false);
                let show = |o: crate::agent::ears::tests::Outcome| {
                    let early = o.pauses.iter().filter(|p| p.0 < 7.0).count();
                    let held = o.pauses.iter().find(|p| p.0 >= 7.0).map_or("never".into(), |p| format!("{:.2}", p.0 - 7.0));
                    let heard = o.listened.map_or("went on".into(), |l| format!("listens {:.2}", l.0 - 7.0));
                    format!("{held} {heard} (early {early})")
                };
                let mine = show(converse(&near(me), 7.0));
                let theirs = show(converse(&near(other), 7.0));
                let alone = converse(&[], 0.0);
                let alone = format!("{} pauses{}", alone.pauses.len(), if alone.listened.is_some() { ", TOOK IT FOR THE USER" } else { "" });
                println!("{far_name:<11} {me:<11} {echo:>5}  {mine:<28} {theirs:<28} {alone}");
            }
        }
    }
}

/// The names found on this Mac, and what they change: every WAV in `WHISP_EVAL_DIR/names` with
/// and without them, as `file<tab>without<tab>with`.
#[test]
#[ignore = "needs the Whisper model and recordings"]
fn names_on_this_mac() {
    let cfg = Config::load(None).unwrap_or_default();
    let base = crate::dictionary::dictation_vocabulary(&cfg);
    let found = crate::mac_words::look(&cfg.agent.project_roots);
    println!("names: {}", found.join(", "));
    let words = crate::dictionary::mac_words_first(base.clone(), &found);
    let dir = PathBuf::from(std::env::var("WHISP_EVAL_DIR").expect("set WHISP_EVAL_DIR")).join("names");
    let mut clips: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wav")).collect();
    clips.sort();
    let stt = engine();
    for clip in clips {
        let audio = decode_file(&clip).unwrap();
        let hear = |words: &[String]| crate::dictionary::spell_names(&say(&stt, &audio, &Options { language: "en", words, i_use: true, vad: false }), &found);
        println!("{}\t{}\t{}", clip.file_stem().unwrap().to_string_lossy(), hear(&base), hear(&words));
    }
    stt.unload();
}

/// What a dictation of every WAV in `WHISP_EVAL_DIR/dictations` comes out as, before the cleanup,
/// and how long that takes: to compare speech models. `WHISP_EVAL_LANGUAGE` as below.
///
/// ```sh
/// WHISP_EVAL_DIR=/path cargo test --release what_a_dictation_writes -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs the Whisper model and recordings"]
fn what_a_dictation_writes() {
    let cfg = Config::load(None).unwrap_or_default();
    let language = std::env::var("WHISP_EVAL_LANGUAGE").unwrap_or_else(|_| "en".into());
    let dir = PathBuf::from(std::env::var("WHISP_EVAL_DIR").expect("WHISP_EVAL_DIR")).join("dictations");
    let mut clips: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wav")).collect();
    clips.sort();
    let stt = engine();
    let words = crate::dictionary::spoken_vocabulary(&cfg);
    let opts = Options { language: &language, words: &words, i_use: true, vad: false };
    // The first pass over each window compiles its GPU code.
    for seconds in [1, 10, 16, 25] {
        let _ = stt.transcribe(&vec![0.01; RATE * seconds], &opts);
    }
    println!("clip\tseconds\tms\tsure\ttext");
    for clip in clips {
        let audio = decode_file(&clip).unwrap();
        let started = std::time::Instant::now();
        let pieces = stt.transcribe(&audio, &opts).unwrap();
        let ms = started.elapsed().as_millis();
        let sure = pieces.iter().map(|p| p.confidence).fold(1.0, f32::min);
        println!("{}\t{:.1}\t{ms}\t{sure:.2}\t{}", clip.file_stem().unwrap().to_string_lossy(), audio.len() as f32 / RATE as f32, crate::stt::join_text(&pieces));
    }
    stt.unload();
}

/// How long the final text takes once you stop, with the live words on and off: every WAV in
/// `WHISP_EVAL_DIR/dictations` is played into a fake microphone at its real speed, and the key
/// let go 0.3 s after its end. `WHISP_EVAL_LANGUAGE` is the dictation language ("en").
///
/// ```sh
/// WHISP_EVAL_DIR=/path cargo test --release the_wait_after_you_stop -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs the Whisper model and recordings"]
fn the_wait_after_you_stop() {
    use crate::audio::SharedBuffer;
    use std::time::{Duration, Instant};

    let mut cfg = Config::load(None).unwrap_or_default();
    cfg.dictation.overlay = false;
    cfg.dictation.language = std::env::var("WHISP_EVAL_LANGUAGE").unwrap_or_else(|_| "en".into());
    let dir = PathBuf::from(std::env::var("WHISP_EVAL_DIR").expect("WHISP_EVAL_DIR")).join("dictations");
    let mut clips: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wav")).collect();
    clips.sort();
    let stt = std::sync::Arc::new(engine());
    stt.warm().expect("the Whisper model");
    let words = crate::dictionary::spoken_vocabulary(&cfg);
    let opts = Options { language: &cfg.dictation.language, words: &words, i_use: true, vad: false };
    // The first pass compiles the GPU code.
    let _ = stt.transcribe(&vec![0.01; RATE], &opts);
    println!("clip\tseconds\twait_live\twait_alone\tlive_words");
    let mut waits: [Vec<f32>; 2] = Default::default();
    for clip in clips {
        let mut audio = decode_file(&clip).unwrap();
        audio.resize(audio.len() + RATE * 3 / 10, 0.0);
        let mut row = [0.0; 2];
        let mut live_words = String::new();
        for (i, live) in [true, false].into_iter().enumerate() {
            cfg.dictation.live_preview = live;
            let buffer = SharedBuffer::new(WHISPER_RATE);
            let (tx, _rx) = std::sync::mpsc::channel();
            let session = crate::live::Session::start(&cfg, buffer.clone(), stt.clone(), 1, None, tx);
            let started = Instant::now();
            for (n, chunk) in audio.chunks(RATE / 50).enumerate() {
                buffer.push(chunk);
                let due = Duration::from_millis(20 * (n as u64 + 1));
                std::thread::sleep(due.saturating_sub(started.elapsed()));
            }
            if live {
                live_words = session.partial();
            }
            drop(session);
            let stopped = Instant::now();
            stt.transcribe(&audio, &opts).unwrap();
            row[i] = stopped.elapsed().as_secs_f32();
            waits[i].push(row[i]);
        }
        println!("{}\t{:.1}\t{:.2}\t{:.2}\t{live_words}", clip.file_stem().unwrap().to_string_lossy(), audio.len() as f32 / RATE as f32, row[0], row[1]);
    }
    for (what, w) in ["with the live words", "without them"].iter().zip(&mut waits) {
        w.sort_by(f32::total_cmp);
        println!("{what}: median {:.2} s, longest {:.2} s", w[w.len() / 2], w[w.len() - 1]);
    }
    stt.unload();
}

/// What every WAV in `WHISP_EVAL_DIR/meetings` comes out as, read the way a meeting is: one JSON
/// line for each stretch of text. `WHISP_EVAL_LANGUAGE` as above, "auto" without it.
///
/// ```sh
/// WHISP_EVAL_DIR=/path cargo test --release what_a_meeting_writes -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs the Whisper model and recordings"]
fn what_a_meeting_writes() {
    let language = std::env::var("WHISP_EVAL_LANGUAGE").unwrap_or_else(|_| "auto".into());
    let dir = PathBuf::from(std::env::var("WHISP_EVAL_DIR").expect("WHISP_EVAL_DIR")).join("meetings");
    let mut calls: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wav")).collect();
    calls.sort();
    let stt = engine();
    let opts = Options { language: &language, words: &[], i_use: false, vad: true };
    for call in calls {
        let audio = decode_file(&call).unwrap();
        let started = std::time::Instant::now();
        let pieces = crate::meeting::transcribe_recording(&stt, &audio, Config::default().meeting.chunk_seconds, &opts).unwrap();
        let ms = started.elapsed().as_millis();
        for p in pieces {
            println!("{}", serde_json::json!({
                "rec": call.file_stem().unwrap().to_string_lossy(), "start": p.start_ms, "end": p.end_ms, "lang": p.lang, "text": p.text, "ms": ms,
            }));
        }
    }
    stt.unload();
}

/// What the microphone's side of a room meeting writes while the Mac plays a call on its speakers.
/// `rooms/NAME.call.wav` is what the Mac plays, `rooms/NAME.mic.wav` what the microphone hears.
///
/// ```sh
/// WHISP_EVAL_DIR=/path cargo test --release what_a_room_writes -- --ignored --nocapture
/// ```
#[test]
#[ignore = "needs the Whisper model and recordings"]
fn what_a_room_writes() {
    let dir = PathBuf::from(std::env::var("WHISP_EVAL_DIR").expect("WHISP_EVAL_DIR")).join("rooms");
    let mut mics: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(".mic.wav")).collect();
    mics.sort();
    let stt = engine();
    let opts = Options { language: "auto", words: &[], i_use: false, vad: true };
    let chunk = Config::default().meeting.chunk_seconds as usize * WHISPER_RATE as usize;
    for mic_file in mics {
        let name = mic_file.file_name().unwrap().to_string_lossy().replace(".mic.wav", "");
        let mut mic = decode_file(&mic_file).unwrap();
        let mut call = decode_file(&mic_file.with_file_name(format!("{name}.call.wav"))).unwrap();
        let len = mic.len().min(call.len());
        (mic.truncate(len), call.truncate(len));
        let mut echo = crate::echo::Echo::new();
        for (i, (m, c)) in mic.chunks(chunk).zip(call.chunks(chunk)).enumerate() {
            let keep = echo.strip(m, c, crate::focus::audible(m));
            let kept = keep.iter().map(|r| r.len()).sum::<usize>() as f32 / WHISPER_RATE as f32;
            let pieces = crate::meeting::transcribe_kept(&stt, &crate::room::evened(m, &keep), &keep, &opts).unwrap();
            let said: Vec<String> = pieces.iter().map(|p| format!("{} ({}, {:.2})", p.text, p.lang, p.confidence)).collect();
            println!("ROOM {name} {:>3} s: {kept:.1} s kept: {}", i * chunk / WHISPER_RATE as usize, said.join(" | "));
        }
    }
    stt.unload();
}
