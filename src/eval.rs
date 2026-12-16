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
    Transcriber::new(cfg.models.whisper_path(), cfg.models.vad_path(), 5)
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
    let opts = Options { language: "en", words: &words, vad: false };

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
            let opts = Options { language: "en", words: &old_words, vad };
            let heard = say(&stt, &audio, &opts);
            let alert = mention::find(&heard, &names).is_some();
            println!("  before (vad {vad}): {heard}{}", if alert { "   <- name alert" } else { "" });
        }
        let keep = focus::audible(&audio);
        let after = if keep.is_empty() {
            "(skipped: nothing audible)".to_owned()
        } else {
            say(&stt, &focus::join(&audio, &keep), &Options { language: "en", words: &new_words, vad: true })
        };
        println!("  after: {after}");
    }
}
