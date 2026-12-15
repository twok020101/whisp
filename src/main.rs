//! whisp: local dictation and meeting notes for macOS. Speech is transcribed on the Mac; only
//! text goes to your organization's model.

mod audio;
mod config;
mod dictation;
mod llm;
mod meeting;
mod models;
mod platform;
mod stt;
mod transcript;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use crate::config::Config;
use crate::stt::{Options, Transcriber};

#[derive(Parser)]
#[command(name = "whisp", version, about = "Local dictation and meeting notes for macOS")]
struct Cli {
    /// Config file (default ~/.config/whisp/config.toml).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// More logging.
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Dictation hotkey plus automatic recording of Teams calls (the default).
    Run {
        /// Don't record calls; dictation only.
        #[arg(long)]
        no_meetings: bool,
    },
    /// Record a meeting now, until Ctrl+C. Captures Teams audio when Teams is running.
    Meeting {
        /// Title for the note.
        title: Vec<String>,
    },
    /// Transcribe an audio file and print it.
    Transcribe {
        file: PathBuf,
        /// Language code, or "auto".
        #[arg(long, default_value = "auto")]
        language: String,
        /// Also write meeting notes from it with the model.
        #[arg(long)]
        notes: bool,
    },
    /// Download the speech models (about 575 MB).
    Models {
        #[command(subcommand)]
        action: ModelsAction,
    },
    /// Send one short request to each configured model to check access.
    TestLlm,
    /// Show what Teams is doing right now (call or not, which processes).
    Calls,
    /// Dump what the Teams window shows to Accessibility, to find captions and speaker names.
    ProbeTeams {
        /// Keep taking snapshots every 3 seconds for this long (run it during a call).
        #[arg(long, default_value_t = 0)]
        seconds: u64,
    },
    /// Check models, permissions and settings.
    Doctor,
    /// Write the default config file and print its path.
    InitConfig,
}

#[derive(Subcommand)]
enum ModelsAction {
    /// Download any missing model.
    Pull {
        /// Copy the files from this folder instead of downloading them.
        #[arg(long)]
        from: Option<PathBuf>,
        /// Download again even if present.
        #[arg(long)]
        force: bool,
    },
    /// List the model files and their state.
    List,
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

fn main() {
    let cli = Cli::parse();
    let level = if cli.verbose { "whisp=debug,whisper_rs=info" } else { "whisp=info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(level))
        .format_timestamp(None)
        .format_target(false)
        .init();
    whisper_rs::install_logging_hooks();
    if let Err(e) = real_main(cli) {
        eprintln!("whisp: {e:#}");
        std::process::exit(1);
    }
}

fn real_main(cli: Cli) -> Result<()> {
    let cfg = Arc::new(Config::load(cli.config.as_deref())?);
    let command = cli.command.unwrap_or(Command::Run { no_meetings: false });
    match command {
        Command::InitConfig => {
            println!("{}", Config::write_default()?.display());
            Ok(())
        }
        Command::Models { action: ModelsAction::Pull { from, force } } => {
            runtime().block_on(models::pull(&cfg.models, from.as_deref(), force))
        }
        Command::Models { action: ModelsAction::List } => {
            for f in models::wanted(&cfg.models) {
                let path = cfg.models.dir.join(&f.name);
                let state = match std::fs::metadata(&path) {
                    Ok(m) => format!("{} MB", m.len() / 1_000_000),
                    Err(_) => "missing".into(),
                };
                println!("{:<36} {state:>10}  {}", f.name, path.display());
            }
            Ok(())
        }
        Command::TestLlm => {
            let llm = llm::from_config(&cfg.llm, runtime())?;
            print!("{}", llm.ping()?);
            Ok(())
        }
        Command::Calls => {
            let state = platform::call_state(&cfg.meeting.apps)?;
            println!("in call: {}", state.in_call);
            println!("apps: {}", if state.bundle_ids.is_empty() { "none using audio".into() } else { state.bundle_ids.join(", ") });
            println!("pids: {:?}", state.pids);
            Ok(())
        }
        Command::ProbeTeams { seconds } => {
            let path = platform::probe_teams(&config::data_dir().join("probe"), seconds)?;
            println!("\nwrote {}", path.display());
            println!("It stays on this Mac. Look for caption text and names, or share the summary lines above.");
            Ok(())
        }
        Command::Doctor => doctor(&cfg),
        Command::Transcribe { file, language, notes } => transcribe_file(&cfg, &file, &language, notes),
        Command::Meeting { title } => {
            let title = if title.is_empty() { format!("Meeting {}", chrono::Local::now().format("%H:%M")) } else { title.join(" ") };
            let (stt, llm) = engines(&cfg)?;
            let objects = platform::call_state(&cfg.meeting.apps).map(|s| s.process_objects).unwrap_or_default();
            let quit = ctrl_c()?;
            let session = meeting::Session::start(cfg.clone(), stt, llm, title, objects)?;
            println!("  Ctrl+C to stop");
            while !quit.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(200));
            }
            session.stop()?;
            Ok(())
        }
        Command::Run { no_meetings } => run(cfg, !no_meetings),
    }
}

fn engines(cfg: &Config) -> Result<(Arc<Transcriber>, Arc<dyn llm::Provider>)> {
    let stt = Arc::new(Transcriber::new(
        cfg.models.whisper_path(),
        cfg.models.vad_path(),
        cfg.models.unload_after_minutes,
    ));
    let llm: Arc<dyn llm::Provider> = Arc::from(llm::from_config(&cfg.llm, runtime())?);
    Ok((stt, llm))
}

fn ctrl_c() -> Result<Arc<AtomicBool>> {
    let quit = Arc::new(AtomicBool::new(false));
    let q = quit.clone();
    ctrlc::set_handler(move || {
        if q.swap(true, Ordering::Relaxed) {
            std::process::exit(130); // second Ctrl+C: leave now
        }
        eprintln!("\nstopping… (Ctrl+C again to quit at once)");
    })
    .context("installing the Ctrl+C handler")?;
    Ok(quit)
}

fn run(cfg: Arc<Config>, meetings: bool) -> Result<()> {
    if !cfg.models.whisper_path().exists() {
        anyhow::bail!("speech model missing. Run `whisp models pull` first.");
    }
    let (stt, llm) = engines(&cfg)?;
    let quit = ctrl_c()?;
    if !platform::accessibility_trusted(true) {
        println!("⚠ Accessibility is off for this terminal: dictation will be copied, not pasted.");
    }

    let (key_tx, key_rx) = std::sync::mpsc::channel();
    let hotkey = cfg.dictation.hotkey.clone();
    std::thread::Builder::new().name("whisp-hotkey".into()).spawn(move || {
        if let Err(e) = platform::listen_hotkey(&hotkey, key_tx) {
            eprintln!("whisp: {e:#}");
            std::process::exit(1);
        }
    })?;
    {
        let (cfg, stt, llm) = (cfg.clone(), stt.clone(), llm.clone());
        std::thread::Builder::new().name("whisp-dictation".into()).spawn(move || {
            if let Err(e) = dictation::run(cfg, stt, llm, key_rx) {
                log::error!("dictation stopped: {e:#}");
            }
        })?;
    }
    let watcher = if meetings && cfg.meeting.auto_record {
        let (cfg, stt, llm, quit) = (cfg.clone(), stt.clone(), llm.clone(), quit.clone());
        Some(std::thread::Builder::new().name("whisp-calls".into()).spawn(move || meeting::watch_calls(cfg, stt, llm, quit))?)
    } else {
        None
    };

    println!(
        "whisp ready. Hold {} to dictate (tap it for hands-free).{} Ctrl+C to quit.",
        cfg.dictation.hotkey.replace('_', " "),
        if watcher.is_some() { " Teams calls are recorded and noted automatically." } else { "" }
    );
    let mut idle_check = std::time::Instant::now();
    while !quit.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
        if idle_check.elapsed() >= Duration::from_secs(60) {
            idle_check = std::time::Instant::now();
            stt.unload_if_idle();
        }
    }
    if let Some(w) = watcher {
        let _ = w.join(); // finishes the notes of a call in progress
    }
    Ok(())
}

fn transcribe_file(cfg: &Config, file: &std::path::Path, language: &str, notes: bool) -> Result<()> {
    let (stt, llm) = engines(cfg)?;
    let audio = audio::decode_file(file)?;
    let opts = Options { language, words: &cfg.dictation.words, vad: true };
    let pieces = stt.transcribe(&audio, &opts)?;
    let mut t = transcript::Transcript::default();
    let lines = pieces
        .into_iter()
        .map(|p| transcript::Line { at_ms: p.start_ms, speaker: "Speaker".into(), lang: p.lang, text: p.text })
        .collect();
    t.add_chunk(Vec::new(), lines);
    let rendered = t.render();
    print!("{rendered}");
    if notes {
        let title = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        println!("\n{}", llm.notes(&rendered, &title, &cfg.meeting.my_name)?);
    }
    Ok(())
}

fn doctor(cfg: &Config) -> Result<()> {
    let ok = |b: bool| if b { "✓" } else { "✗" };
    println!("config     {}", config::config_path().display());
    for f in models::wanted(&cfg.models) {
        let p = cfg.models.dir.join(&f.name);
        println!("{} model   {}", ok(p.exists()), p.display());
    }
    println!("{} accessibility (paste, reading Teams)", ok(platform::accessibility_trusted(false)));
    match platform::call_state(&cfg.meeting.apps) {
        Ok(s) => println!("✓ call detection works (Teams in a call: {})", s.in_call),
        Err(e) => println!("✗ call detection: {e:#}"),
    }
    println!("  llm: {} via profile \"{}\" (run `whisp test-llm` to check access)", cfg.llm.provider, cfg.llm.aws_profile);
    println!("  Input Monitoring (hotkey) and System Audio Recording (Teams audio) are checked when used.");
    Ok(())
}
