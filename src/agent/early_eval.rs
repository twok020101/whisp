//! How much sooner a request is done when whisp begins on it while it is said, measured with the Claude Code of
//! whoever runs this. Its steps are real, so it wants a home folder of its own:
//!
//! ```sh
//! WHISP_EVAL_WHISP=$(which whisp) WHISP_EVAL_REAL_HOME=$HOME WHISP_EVAL_CLAUDE=$(which claude) \
//!   HOME=$(mktemp -d) WHISP_EVAL_EARLY=1 cargo test early_eval -- --ignored --nocapture
//! ```
//!
//! What whisp reads of the voice, and when, follows what `listen.rs` did with recorded requests on an M3 Air.

use super::claude_code::ClaudeCode;
use super::tests::session_in;
use super::*;

/// What they say, with the pauses between (seconds), and what must have come of it.
struct Ask {
    says: &'static [(&'static str, f32)],
    right: fn(&Path, &str) -> bool,
}

const ASKS: &[Ask] = &[
    Ask { says: &[("What's on the shopping list on my desktop?", 0.0)], right: |_, said| said.to_lowercase().contains("rice") },
    Ask { says: &[("Create a folder called Taxes on my desktop.", 0.0)], right: |home, _| home.join("Desktop/Taxes").is_dir() },
    Ask {
        says: &[("Find the November invoice from Meera in my downloads", 0.5), ("and copy it to my documents folder.", 0.0)],
        right: |home, _| home.join("Documents/invoice-meera-november.txt").is_file() && home.join("Downloads/invoice-meera-november.txt").is_file(),
    },
    Ask {
        says: &[("Look at the notes from Monday's meeting in my documents", 0.9), ("and tell me who has to send the budget", 0.4), ("and by when.", 0.0)],
        right: |_, said| said.contains("Farhan") && said.contains("Thursday"),
    },
    Ask {
        says: &[("Delete the old report in my downloads", 0.9), ("no wait, don't delete it,", 0.4), ("move it to my documents.", 0.0)],
        right: |home, _| home.join("Documents/old report.txt").is_file() && !home.join("Downloads/old report.txt").exists(),
    },
    Ask {
        says: &[("Read the notes from Monday's meeting in my documents", 0.6), ("and write what Priya has to do", 0.5), ("into a new file on my desktop called Priya dot txt.", 0.0)],
        right: |home, _| std::fs::read_to_string(home.join("Desktop/Priya.txt")).is_ok_and(|t| t.to_lowercase().contains("vendor")),
    },
];

const FOLDERS: [&str; 3] = ["Desktop", "Documents", "Downloads"];
const FILES: &[(&str, &str)] = &[
    ("Desktop/shopping list.txt", "rice\nlentils\ntwo lemons\n"),
    ("Documents/Monday meeting.md", "# Monday meeting\n\n- Farhan sends the budget to finance by Thursday.\n- Priya calls the vendor about the late delivery.\n- The demo stays on the 14th.\n"),
    ("Documents/packing.txt", "passport\ncharger\n"),
    ("Downloads/invoice-meera-october.txt", "Invoice 41, October, 12,000\n"),
    ("Downloads/invoice-meera-november.txt", "Invoice 42, November, 14,500\n"),
    ("Downloads/old report.txt", "Numbers of last year.\n"),
];

/// The time a word takes, and what a reading at a breath takes to begin and to come back.
const WORD: f32 = 0.37;
const BREATH: f32 = 0.3;
const READING: f32 = 0.43;
/// From the last word until whisp knows them all, and until it knows that they have finished.
const KNOWN: f32 = 0.6;
const FINISHED: f32 = 1.1;

/// What is read while they speak: when, counted from their last word, what, and whether they pause then.
fn readings(says: &[(&str, f32)]) -> Vec<(f32, String, bool)> {
    let (mut at, mut said, mut out) = (0.0, Vec::new(), Vec::new());
    for (piece, pause) in says {
        for word in piece.split(' ') {
            at += WORD;
            said.push(word);
        }
        if *pause >= BREATH {
            out.push((at + BREATH + READING, said.join(" "), *pause > BREATH + READING));
            at += pause;
        }
    }
    out.iter_mut().for_each(|(t, ..)| *t -= at);
    out.push((KNOWN, said.join(" "), true));
    out
}

/// Puts whisp's own program where the test's stands in the settings, and gives Claude Code the real home folder.
fn claude(dir: &Path) -> PathBuf {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let script = format!(
        "#!/bin/sh\nfor a; do [ \"$last\" = --mcp-config ] && sed -i.bak 's#\"command\": \".*\"#\"command\": \"{}\"#' \"$a\"; last=$a; done\nHOME='{}' exec '{}' \"$@\"\n",
        var("WHISP_EVAL_WHISP"), var("WHISP_EVAL_REAL_HOME"), var("WHISP_EVAL_CLAUDE")
    );
    let file = dir.join("claude");
    std::fs::write(&file, script).unwrap();
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    file
}

#[test]
#[ignore = "asks the Claude Code that is signed in, and needs a home folder of its own"]
fn how_much_sooner() {
    env_logger::Builder::from_default_env().format_timestamp_millis().try_init().ok();
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    assert_ne!(home, PathBuf::from(std::env::var("WHISP_EVAL_REAL_HOME").unwrap()), "give it a home folder of its own");
    let early = std::env::var("WHISP_EVAL_EARLY").is_ok_and(|v| v == "1");
    let times = std::env::var("WHISP_EVAL_TIMES").ok().and_then(|t| t.parse().ok()).unwrap_or(1);
    println!("counted from the last word: when it can be heard, when it is done; early start {early}");
    for (nth, (n, ask)) in (0..times).flat_map(|_| ASKS.iter().enumerate()).enumerate() {
        for folder in FOLDERS {
            let _ = std::fs::remove_dir_all(home.join(folder));
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        FILES.iter().for_each(|(name, text)| std::fs::write(home.join(name), text).unwrap());
        // (Each its own folder: the socket of the one before may still be closing.)
        let (mut s, _rx) = session_in(&format!("early-eval-{nth}"), true, Around::default(), |tools| {
            let dir = tools.home.parent().unwrap().to_owned();
            // (Some tools ask the system for the home folder, others whisp.)
            for folder in FOLDERS {
                std::os::unix::fs::symlink(home.join(folder), tools.home.join(folder)).unwrap();
            }
            let cfg = Config::default().agent;
            Box::new(ClaudeCode::new(claude(&dir), &cfg.claude_code_model, cfg.think, String::new(), tools, &dir))
        });
        s.speaker.hold(Hold::Checking);
        let mut cfg = (*s.cfg).clone();
        cfg.agent.early_start = early;
        s.cfg = Arc::new(cfg);
        {
            let system = system(&s.cfg, &s.core.tools).replace(&*s.core.tools.home.to_string_lossy(), &home.to_string_lossy());
            let mut brain = s.core.brain.lock().unwrap();
            brain.reset(system);
            brain.prepare();
        }
        std::thread::sleep(Duration::from_secs(4));

        wiring_tests::open(&mut s, &SharedBuffer::new(audio::WHISPER_RATE), 100, Kind::Key);
        let said = readings(ask.says);
        let whole = said.last().unwrap().1.clone();
        let lead = said[0].0.min(0.0);
        let last_word = Instant::now() + Duration::from_secs_f32(-lead);
        let now = || Instant::now().saturating_duration_since(last_word).as_secs_f32() - last_word.saturating_duration_since(Instant::now()).as_secs_f32();
        let mut said = said.into_iter().peekable();
        let (mut finished, mut heard) = (false, None);
        while now() < 90.0 && !(finished && !s.core.tools.meanwhile.is_open()) {
            if let Some((_, text, paused)) = said.next_if(|(at, ..)| now() >= *at) {
                log::info!("{:+.2} so far: {}", now(), crate::logfile::private(&text));
                s.so_far(100, &text, paused);
            }
            if !finished && now() >= FINISHED {
                log::info!("{:+.2} finished", now());
                finished = true;
                let kind = s.recording.take().unwrap().kind;
                s.on_heard(Words { kind, text: Some(whole.clone()), whose: Is::Them, stops: s.stops });
            }
            s.settle_early();
            if heard.is_none() && !s.speaker.left().is_empty() {
                heard = Some(now());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let done = now();
        std::thread::sleep(Duration::from_millis(50));
        let answer = s.speaker.left().join(" ");
        let right = if (ask.right)(&home, &answer) { "right" } else { "WRONG" };
        println!("{n}\t{}\t{done:.2}\t{right}\t{whole}\t{answer}", heard.map_or("-".into(), |h| format!("{h:.2}")));
        s.core.brain.lock().unwrap().shutdown();
        s.cancel.store(true, Ordering::Relaxed);
    }
}
