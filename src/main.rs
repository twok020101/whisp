//! whisp: local dictation and meeting notes for macOS, Windows and Linux. Speech is transcribed on the
//! computer; only text goes to your organization's model.

mod agent;
mod app;
mod ask;
mod attach;
mod audio;
mod background;
mod calls;
mod callview;
mod config;
mod control;
mod diarize;
mod dictionary;
mod dictation;
mod echo;
mod heard;
#[cfg(test)]
mod eval;
mod focus;
mod folders;
mod keep;
mod live;
mod logfile;
mod mac_words;
mod managed;
mod mask;
mod llm;
mod meeting;
mod myvoice;
mod mention;
mod models;
mod notes;
mod naming;
mod notes_mcp;
mod os;
mod overlay;
mod peer;
mod permissions;
mod platform;
mod prices;
mod profiles;
mod recall;
mod recover;
mod ringing;
mod room;
mod roster;
mod samples;
mod serve;
mod setup;
mod shortcut;
mod signer;
mod speaking;
#[cfg(test)]
mod snapshot;
mod stats;
mod status;
mod stt;
mod tasks;
mod theme;
mod title;
mod transcript;
mod update;
mod usage;
mod ui;
mod voice;
mod voices;
mod watch;
mod whose;
#[cfg(test)]
mod window_check;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};

use crate::config::Config;
use crate::stt::{Options, Transcriber};

#[derive(Parser)]
#[command(name = "whisp", version, about = "Local dictation and meeting notes")]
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
enum VoiceAction {
    /// Whether it is downloaded and where (the default).
    Status,
    /// Download it now (about 1 GB is kept; it otherwise downloads itself when the agent starts).
    Download,
    /// Say a sentence with it. --out writes a WAV file instead of playing it.
    Say {
        text: Vec<String>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum Command {
    /// The terminal UI: status, model picker, notes and stats (the default in a terminal).
    Ui,
    /// Dictation and meeting shortcuts plus automatic recording of calls, without the UI.
    Run {
        /// Don't record calls; dictation only.
        #[arg(long)]
        no_meetings: bool,
        /// Be the engine behind Whisp.app: answer on a socket in whisp's data folder (the app
        /// starts this itself).
        #[arg(long)]
        serve: bool,
    },
    /// Record a meeting now, until Ctrl+C. Captures the call's audio when a calling app is in use.
    Meeting {
        /// People are sitting around the laptop: keep everyone the microphone hears, along with
        /// a call or anything else the Mac plays.
        #[arg(long)]
        room: bool,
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
    /// Usage so far: dictations, meetings, words, Bedrock tokens and estimated cost.
    Stats {
        /// Only the last N days.
        #[arg(long)]
        days: Option<i64>,
    },
    /// Sharing how whisp is doing with its developer, as numbers only: `on`, `off`, or nothing to
    /// see whether it is on and exactly what today's report would hold.
    Usage {
        #[arg(value_parser = ["on", "off"])]
        share: Option<String>,
    },
    /// Show what the calling apps are doing right now (call or not, which processes).
    Calls,
    /// Dump what the Teams window shows to Accessibility, to find captions and speaker names.
    ProbeTeams {
        /// Keep taking snapshots every 3 seconds for this long (run it during a call).
        #[arg(long, default_value_t = 0)]
        seconds: u64,
    },
    /// Dump what another call app's window shows to Accessibility, with names and words masked.
    ProbeApp {
        /// The app as it is called in Applications: zoom.us, Slack, Webex, "Google Chrome".
        app: String,
        /// Keep taking snapshots every 3 seconds for this long (run it during a call).
        #[arg(long, default_value_t = 0)]
        seconds: u64,
        /// Keep names and words as they are. Don't share that file.
        #[arg(long)]
        unmasked: bool,
    },
    /// Check models, permissions and settings.
    Doctor,
    /// What your company decided for whisp on this computer, or what a file would decide
    /// (docs/companies.md).
    Managed {
        /// A file to check before it is rolled out.
        file: Option<PathBuf>,
    },
    /// The dictation overlay window (started by whisp itself).
    #[command(hide = true)]
    Overlay,
    /// Update whisp to the latest version (through npm if it was installed with npm).
    Update {
        /// Only say whether a newer version exists.
        #[arg(long)]
        check: bool,
    },
    /// Keep the same dictionary and settings on your computers through a folder they all see
    /// (iCloud Drive, OneDrive, a git checkout). Without a folder: sync now with the one set.
    Sync {
        folder: Option<PathBuf>,
        /// Carry voiceprints and the words colleagues use too.
        #[arg(long)]
        people: bool,
        /// Stop carrying them.
        #[arg(long, conflicts_with = "people")]
        no_people: bool,
        /// Turn sync off.
        #[arg(long, conflicts_with_all = ["folder", "people", "no_people"])]
        off: bool,
    },
    /// Write your dictionary and settings to a file, for another computer.
    Export {
        #[arg(default_value = "whisp-setup.json")]
        file: PathBuf,
        /// Put voiceprints and the words colleagues use in it too.
        #[arg(long)]
        people: bool,
    },
    /// Read a file made by `whisp export`. What it has wins; what only this computer has stays.
    Import {
        file: PathBuf,
        /// Take the voiceprints and people in it too.
        #[arg(long)]
        people: bool,
    },
    /// Whisp.app, the Mac app: `whisp app install` puts it in Applications and opens it.
    App {
        #[command(subcommand)]
        action: AppAction,
    },
    /// Write the default config file and print its path.
    InitConfig,
    /// Ask the agent something by typing: it acts and prints its answer (Bedrock or Claude Code).
    /// With no text it is a typed conversation, one request per line.
    Ask {
        /// What you want, e.g. "start Wakanda" or "play some music".
        text: Vec<String>,
        /// Also say the answer aloud.
        #[arg(long)]
        say: bool,
    },
    /// The voice agent: `on`, `off`, `status`, `voice` (teach it your voice) or `wake-test`.
    Agent {
        #[arg(default_value = "status")]
        what: String,
    },
    /// Read the installed apps, command-line tools and Shortcuts again (the agent's app map).
    ProbeApps,
    /// Show a file the way the agent reads it: an Excel, PowerPoint, PDF or Word file as text.
    Doc {
        /// The file to read.
        file: std::path::PathBuf,
        /// Only say how much text came out, not the text.
        #[arg(long)]
        count: bool,
    },
    /// Show an app the way the agent reads it: its window as text, element by element.
    Look {
        /// The app's name, e.g. "Notes" or "GlobalProtect". Not needed with --all.
        #[arg(required_unless_present = "all", default_value = "")]
        app: String,
        /// Check every app that is open: how much of each the agent can read as text.
        #[arg(long)]
        all: bool,
        /// Its menus (File, Edit…) instead of its windows.
        #[arg(long)]
        menus: bool,
        /// Its icon at the right of the menu bar instead of its windows (VPN clients, sync tools).
        #[arg(long)]
        status: bool,
        /// Only elements with these words in their title, value or identifier.
        #[arg(long, default_value = "")]
        find: String,
        /// What the window says (emails, chats, a page) instead of its controls: what the agent reads.
        #[arg(long)]
        read: bool,
    },
    /// Run whisp in the background, without a terminal (dictation, meetings, agent).
    Start,
    /// Where whisp's log files are; --bundle zips the last days to share for debugging.
    Logs {
        /// Make a zip of the last 3 days of logs and your settings, on the Desktop.
        #[arg(long)]
        bundle: bool,
        /// With --bundle: also the last few things you said to the agent, as audio (kept while `[logs] words` is on).
        #[arg(long, requires = "bundle")]
        recordings: bool,
        /// Also print the last N lines of today's log.
        #[arg(long, short = 'n', default_value_t = 20)]
        lines: usize,
    },
    /// Stop whisp running in the background.
    Stop,
    /// Start dictating in the whisp that is running, or finish: for a keyboard shortcut of your
    /// desktop's own, where whisp cannot see the keyboard.
    #[cfg(not(target_os = "macos"))]
    Dictate,
    /// Start recording a meeting in the whisp that is running, or stop and write its notes.
    #[cfg(not(target_os = "macos"))]
    Record,
    /// The agent's natural voice: status, download, or say something.
    Voice {
        #[command(subcommand)]
        action: Option<VoiceAction>,
    },
    /// Read your meeting notes and transcripts: list, show, search.
    Notes {
        #[command(subcommand)]
        action: NotesAction,
    },
    /// A read-only MCP server for coding agents (Claude Code, Codex) to read meeting notes.
    /// `whisp mcp setup` registers it with them.
    Mcp {
        #[command(subcommand)]
        action: Option<McpAction>,
    },
    /// The bridge Claude Code uses to reach whisp's tools (started by whisp itself).
    #[command(hide = true)]
    AgentMcp {
        #[arg(long)]
        socket: PathBuf,
    },
}

impl Command {
    /// The name lines in the log file carry, so the UI's lines can be told from the agent's.
    fn log_name(&self) -> &'static str {
        match self {
            Command::Ui => "ui",
            Command::Run { .. } => "run",
            Command::Ask { .. } | Command::Agent { .. } | Command::AgentMcp { .. } => "agent",
            Command::Meeting { .. } => "meeting",
            Command::Overlay => "overlay",
            _ => "cli",
        }
    }
}

#[derive(Subcommand)]
enum AppAction {
    /// Put Whisp.app in Applications (or update it) and open it.
    Install {
        /// Only install, don't open it.
        #[arg(long)]
        no_open: bool,
    },
    /// Quit Whisp.app and move it to the Trash. Notes and settings stay.
    Uninstall,
}

#[derive(Subcommand)]
enum NotesAction {
    /// Ask about your meetings in your own words; the answer names the lines it comes from.
    Ask {
        /// e.g. what did Asha tell me about the release
        question: Vec<String>,
        /// Show the passages an answer would be made from, and ask for none.
        #[arg(long)]
        passages: bool,
        /// JSON, for scripts and agents.
        #[arg(long)]
        json: bool,
    },
    /// Meetings, newest first.
    List {
        /// Only meetings on or after this day (YYYY-MM-DD, today, yesterday, or days back).
        #[arg(long)]
        since: Option<String>,
        /// Only meetings on or before this day.
        #[arg(long)]
        until: Option<String>,
        /// At most this many.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// JSON lines, for scripts and agents.
        #[arg(long)]
        json: bool,
    },
    /// A meeting's notes and transcript.
    Show {
        /// Its name (or words of it), "latest" (the default) or "live".
        meeting: Vec<String>,
        /// Only the notes.
        #[arg(long, conflicts_with = "transcript")]
        notes: bool,
        /// Only the transcript.
        #[arg(long)]
        transcript: bool,
        /// Only lines of this speaker.
        #[arg(long)]
        speaker: Option<String>,
        /// Only lines from this point of the recording (mm:ss).
        #[arg(long)]
        from: Option<String>,
        /// Only lines up to this point (mm:ss).
        #[arg(long)]
        to: Option<String>,
    },
    /// Give a meeting another title.
    Rename {
        /// Its id, words of its title or date, or "latest".
        meeting: String,
        #[arg(required = true)]
        title: Vec<String>,
    },
    /// Lines of titles, notes and transcripts holding every word.
    Search {
        query: Vec<String>,
        #[arg(long)]
        speaker: Option<String>,
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        until: Option<String>,
        #[arg(long, default_value_t = 40)]
        limit: usize,
        /// JSON lines, for scripts and agents.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum McpAction {
    /// Add the server to Claude Code and Codex (those found on PATH, or the one named).
    Setup {
        /// claude or codex (default: both).
        agent: Option<String>,
        /// Only print the commands, change nothing.
        #[arg(long)]
        print: bool,
    },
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
        /// Also the model for the Hindi in meetings (about 570 MB), which otherwise comes down
        /// the first time a meeting has Hindi in it.
        #[arg(long)]
        hindi: bool,
    },
    /// List the model files and their state.
    List,
    /// List the text models your provider offers (Bedrock, or your OpenAI-compatible server).
    #[command(name = "text", visible_alias = "bedrock")]
    Bedrock {
        /// Only models whose ID or name contains this.
        filter: Option<String>,
    },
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

/// `whisp look --all`: every open app, and whether the agent can read it as text or needs a
/// screenshot. Says nothing of what the windows hold.
fn look_all() -> Result<()> {
    use agent::uiplan::{read, Find, Scope};
    let apps = agent::open_apps();
    if apps.is_empty() {
        println!("Could not tell which apps are open.");
        return Ok(());
    }
    println!("{:<28} {:>8} {:>7} {:>6}  verdict", "app", "elements", "lines", "ms");
    for app in apps {
        let started = std::time::Instant::now();
        match platform::screen().snapshot(&app, Scope::Window) {
            Ok(nodes) => {
                let text = read(&nodes, &Find::default(), usize::MAX);
                let lines = if nodes.is_empty() { 0 } else { text.lines().count() };
                let verdict = match lines {
                    0 => "no window open, or nothing exposed: screenshot",
                    1..=5 => "draws its content: the agent needs a screenshot",
                    _ => "reads as text",
                };
                println!("{app:<28} {:>8} {lines:>7} {:>6}  {verdict}", nodes.len(), started.elapsed().as_millis());
            }
            Err(e) => println!("{app:<28} {:>8} {:>7} {:>6}  could not read: {e}", "-", "-", started.elapsed().as_millis()),
        }
    }
    Ok(())
}

fn main() {
    use std::io::IsTerminal;
    let mut cli = Cli::parse();
    if cli.command.is_none() {
        cli.command = Some(if std::io::stdout().is_terminal() { Command::Ui } else { Command::Run { no_meetings: false, serve: false } });
    }
    let level = if cli.verbose { log::LevelFilter::Debug } else { log::LevelFilter::Info };
    let background = std::env::var_os(background::CHILD_ENV).is_some();
    let inner: Box<dyn log::Log> = if matches!(cli.command, Some(Command::Run { serve: true, .. })) {
        // Whisp.app's engine: lines go to the app over the socket (and stderr).
        Box::new(serve::Logger { level })
    } else if matches!(cli.command, Some(Command::Ui)) {
        Box::new(status::UiLogger { level })
    } else {
        // In the background the day file has everything; its terminal output (whisp.log)
        // keeps only warnings and crashes.
        let filter = if background { "whisp=warn" } else if cli.verbose { "whisp=debug,whisper_rs=info" } else { "whisp=info" };
        Box::new(
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter))
                .format_timestamp(None)
                .format_target(false)
                .build(),
        )
    };
    let watched = matches!(cli.command, Some(Command::Ui | Command::Run { serve: true, .. })) || (!background && std::io::stderr().is_terminal());
    let who = if background { "background" } else { cli.command.as_ref().map_or("cli", Command::log_name) };
    if log::set_boxed_logger(Box::new(logfile::Tee::new(inner, watched, level, who))).is_ok() {
        log::set_max_level(level);
    }
    logfile::log_panics();
    log::info!("whisp {} started ({who})", env!("CARGO_PKG_VERSION"));
    whisper_rs::install_logging_hooks();
    let result = real_main(cli);
    // A Whisper model still loaded at exit makes the Metal backend abort ("Abort trap: 6").
    stt::unload_all();
    if let Err(e) = result {
        eprintln!("whisp: {e:#}");
        leave(1);
    }
}

fn real_main(cli: Cli) -> Result<()> {
    let cfg = Arc::new(Config::load(cli.config.as_deref())?);
    config::set_live(cfg.clone());
    folders::close_own(&cfg);
    let command = cli.command.unwrap_or(Command::Ui);
    match command {
        Command::InitConfig => {
            println!("{}", Config::write_default()?.display());
            Ok(())
        }
        Command::Models { action: ModelsAction::Pull { from, force, hindi } } => runtime().block_on(async {
            models::pull(&cfg.models, from.as_deref(), force).await?;
            if hindi {
                let Some(file) = models::hindi(&cfg.models) else {
                    anyhow::bail!("the model for Hindi goes with whisp's own speech model, and `[models] hindi` names it");
                };
                models::pull_files(&cfg.models, vec![file], from.as_deref(), force).await?;
            }
            models::pull_files(&cfg.models, agent::wanted_models(&cfg), from.as_deref(), force).await?;
            // The agent's natural voice is one of the downloads too (Apple silicon, agent on).
            if voice::wanted(&cfg.agent) && !voice::ready() {
                println!("Natural voice for the agent (about 1 GB, once):");
                voice::fetch_here(&|line| println!("  {line}")).await?;
                println!("  Natural voice: ready");
            }
            Ok(())
        }),
        Command::Models { action: ModelsAction::List } => {
            for f in models::wanted(&cfg.models).into_iter().chain(agent::wanted_models(&cfg)) {
                let path = cfg.models.dir.join(&f.name);
                let state = match std::fs::metadata(&path) {
                    Ok(m) => format!("{} MB", m.len() / 1_000_000),
                    Err(_) => "missing".into(),
                };
                println!("{:<36} {state:>10}  {}", f.name, path.display());
            }
            if let Some(f) = models::hindi(&cfg.models) {
                let path = cfg.models.dir.join(&f.name);
                match std::fs::metadata(&path) {
                    Ok(m) => println!("{:<36} {:>10}  {}", f.name, format!("{} MB", m.len() / 1_000_000), path.display()),
                    Err(_) => println!("{:<36} {:>10}  comes down the first time a meeting has Hindi in it", f.name, "not yet"),
                }
            }
            if voice::wanted(&cfg.agent) {
                let state = if voice::ready() { "ready".to_owned() } else { voice::downloading().map_or("missing".into(), |_| "downloading".into()) };
                println!("{:<36} {state:>10}  {}", "natural voice (agent)", voice::model_dir().display());
            }
            Ok(())
        }
        Command::Models { action: ModelsAction::Bedrock { filter } } => {
            let llm = llm::from_config(&cfg.llm, runtime())?;
            let f = filter.unwrap_or_default().to_lowercase();
            for m in llm.list_models()? {
                if f.is_empty() || format!("{} {}", m.id, m.name).to_lowercase().contains(&f) {
                    println!("{:<60} {:<10} {}", m.id, m.kind, m.name);
                }
            }
            Ok(())
        }
        Command::Stats { days } => {
            let s = stats::summarize(&stats::load(), days.map(stats::since_days), &cfg.prices);
            println!("dictations   {} ({} words, {:.1} min spoken)", s.dictations, s.dictated_words, s.dictated_audio_s / 60.0);
            if let Some(c) = s.mean_confidence {
                println!("confidence   {:.0}% (Whisper's own certainty)", c * 100.0);
            }
            if let Some(k) = s.mean_kept {
                println!("kept         {:.0}% of spoken words survived cleanup", k * 100.0);
            }
            println!("meetings     {} ({} min, {} words, {} with notes)", s.meetings, s.meeting_minutes, s.meeting_words, s.meetings_with_notes);
            for (id, m) in &s.models {
                let cost = m.cost_usd.map(|c| format!("${c:.4}")).unwrap_or_else(|| "no price".into());
                println!("model        {id}: {} calls, {} failed, {}/{} tokens, {}", m.calls, m.failures, m.input_tokens, m.output_tokens, cost);
            }
            println!("cost         ${:.4} estimated", s.cost_usd);
            Ok(())
        }
        Command::Usage { share } => usage::command(&cfg, cli.config.as_deref(), share.as_deref()),
        Command::TestLlm => {
            let llm = llm::from_config(&cfg.llm, runtime())?;
            print!("{}", llm.ping()?);
            Ok(())
        }
        Command::Calls => {
            let state = platform::call_state(&cfg.meeting.apps)?;
            println!("in call: {}", state.on_call().map_or("no", |a| a.app.as_str()));
            for a in &state.apps {
                println!("  {}: microphone {}, sound {}", a.app, if a.mic { "on" } else { "off" }, if a.sound { "on" } else { "off" });
            }
            if !state.unknown.is_empty() {
                println!("  a program whisp doesn't know: microphone on, sound on (a recording you start takes it in)");
            }
            println!("processes: {}", if state.bundle_ids.is_empty() { "none using audio".into() } else { state.bundle_ids.join(", ") });
            println!("pids: {:?}", state.pids);
            Ok(())
        }
        Command::ProbeTeams { seconds } => {
            let path = platform::probe_teams(&config::data_dir().join("probe"), seconds)?;
            println!("\nwrote {}", path.display());
            println!("It stays on this Mac. Look for caption text and names, or share the summary lines above.");
            Ok(())
        }
        Command::ProbeApp { app, seconds, unmasked } => {
            let path = platform::probe_app(&config::data_dir().join("probe"), seconds, &app, !unmasked)?;
            println!("\nwrote {}", path.display());
            if unmasked {
                println!("It holds the names and words on screen. Keep it to yourself.");
            } else {
                println!("Letters are x and digits are 9, so it holds no names. Look through it before you share it.");
            }
            Ok(())
        }
        Command::Doctor => doctor(&cfg),
        Command::Managed { file } => managed::command(file.as_deref()),
        Command::Sync { folder, people, no_people, off } => {
            let people = (people || no_people).then_some(people);
            setup::sync_command(&cfg, cli.config.as_deref(), folder, people, off)
        }
        Command::Export { file, people } => setup::export(cli.config.as_deref(), &file, people),
        Command::Import { file, people } => setup::import(cli.config.as_deref(), &file, people),
        Command::Ask { .. } | Command::Agent { .. } if !agent::AVAILABLE => bail!(agent::NOT_HERE),
        Command::Ask { text, say } => agent::ask(cfg.clone(), &text.join(" "), say, runtime()),
        Command::Agent { what } => agent::command(&cfg, cli.config.as_deref(), &what),
        Command::ProbeApps => {
            let home = dirs::home_dir().unwrap_or_default();
            let map = agent::appmap::AppMap::scan(&home);
            std::fs::create_dir_all(agent::dir())?;
            let file = agent::dir().join("app-map.json");
            map.save(&file);
            println!("{}", map.render());
            println!("\nsaved to {}", file.display());
            Ok(())
        }
        Command::Doc { file, count } => {
            let started = std::time::Instant::now();
            let text = agent::docs::read(&file)?;
            if count {
                println!("{}: {} characters, {} lines, {} ms", file.display(), text.chars().count(), text.lines().count(), started.elapsed().as_millis());
            } else {
                println!("{text}");
            }
            Ok(())
        }
        Command::Look { app, menus, status, find, read, all } => {
            use agent::uiplan::{render, Find, Scope};
            if all {
                return look_all();
            }
            let scope = if status {
                Scope::Status
            } else if menus {
                Scope::Menubar
            } else {
                Scope::Window
            };
            let started = std::time::Instant::now();
            let nodes = platform::screen().snapshot(&app, scope)?;
            let took = started.elapsed();
            let find = Find { contains: find, ..Default::default() };
            if read {
                println!("{}", agent::uiplan::read(&nodes, &find, 24_000));
            } else {
                println!("{}", render(&nodes, &find, 400));
            }
            println!("\n{} elements read in {} ms", nodes.len(), took.as_millis());
            Ok(())
        }
        Command::App { action: AppAction::Install { no_open } } => app::install(!no_open),
        Command::App { action: AppAction::Uninstall } => app::uninstall(),
        Command::Start if attach::wanted() => {
            attach::connect()?;
            println!("whisp is running in Whisp.app (menu bar). Quit it from there, or `whisp stop`.");
            Ok(())
        }
        Command::Start => background::start(cli.config.as_deref()),
        Command::Logs { bundle, lines, recordings } => logfile::command(bundle, lines, recordings),
        Command::Stop if attach::wanted() => {
            let _ = std::process::Command::new("osascript").args(["-e", "quit app \"Whisp\""]).status();
            background::stop()
        }
        Command::Stop => background::stop(),
        #[cfg(not(target_os = "macos"))]
        Command::Dictate => control::send("dictate").map(|_| ()),
        #[cfg(not(target_os = "macos"))]
        Command::Record => control::send("meeting").map(|said| println!("{said}")),
        Command::Voice { action } => voice_command(action.unwrap_or(VoiceAction::Status)),
        Command::AgentMcp { socket } => agent::mcp::bridge(&socket),
        Command::Mcp { action: None } => notes_mcp::serve(cfg.meeting.notes_dir.clone()),
        Command::Mcp { action: Some(McpAction::Setup { agent, print }) } => notes_mcp::setup(agent.as_deref(), print),
        Command::Notes { action: NotesAction::Ask { question, passages, json } } => notes_ask(&cfg, &question.join(" "), passages, json),
        Command::Notes { action } => notes_command(&cfg.meeting.notes_dir, action),
        Command::Overlay => overlay::run(),
        Command::Update { check } => runtime().block_on(update::command(check)),
        Command::Transcribe { file, language, notes } => transcribe_file(&cfg, &file, &language, notes),
        Command::Meeting { title, room } => {
            let title = if title.is_empty() { format!("{} {}", if room { "Room meeting" } else { "Meeting" }, chrono::Local::now().format("%H:%M")) } else { title.join(" ") };
            let (stt, llm) = engines(&cfg)?;
            let source = platform::call_state(&cfg.meeting.apps).map(|s| s.source()).unwrap_or_default();
            let quit = ctrl_c()?;
            let session = meeting::Session::start(cfg.clone(), stt.clone(), llm, title, source, room)?;
            println!("  Ctrl+C to stop");
            while !quit.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(200));
            }
            let result = session.stop();
            stt.unload();
            result.map(|_| ())
        }
        Command::Run { no_meetings, serve } => {
            if serve {
                run_serve(cfg, !no_meetings)
            } else {
                run(cfg, cli.config, !no_meetings)
            }
        }
        Command::Ui if attach::wanted() => {
            // Whisp.app does the listening, with its permissions; this window shows and steers it.
            let remote = attach::connect()?;
            let (stt, llm) = engines(&cfg)?;
            let (shortcuts, _) = shortcut::Shortcuts::from_config(&cfg.dictation.hotkey, &cfg.meeting.hotkey);
            let (shortcuts, _) = shortcuts.with_agent(&cfg.agent.hotkey);
            let shortcuts = Arc::new(shortcuts);
            let quit = Arc::new(AtomicBool::new(false));
            remote.mirror(shortcuts.clone(), quit.clone());
            let manual = Arc::new(meeting::Manual::new(cfg.clone(), stt.clone(), llm.clone()));
            let ui = ui::Parts { stt: stt.clone(), llm, shortcuts, manual, agent: None, remote: Some(remote) };
            let result = ui::run(cfg.clone(), cli.config.clone(), ui, quit.clone());
            quit.store(true, Ordering::Relaxed);
            stt.unload();
            crate::stt::unload_all();
            result
        }
        Command::Ui => {
            let bg = start_background(&cfg, cli.config.clone(), true)?;
            let quit = bg.quit.clone();
            let ui = ui::Parts { stt: bg.stt.clone(), llm: bg.llm, shortcuts: bg.shortcuts, manual: bg.manual.clone(), agent: Some(bg.agent.clone()), remote: None };
            let result = ui::run(cfg.clone(), cli.config.clone(), ui, quit.clone());
            quit.store(true, Ordering::Relaxed);
            if bg.manual.recording() {
                println!("saving the meeting you were recording…");
            }
            if let Some(Err(e)) = bg.manual.finish() {
                eprintln!("whisp: meeting not saved: {e:#}");
            }
            println!("finishing…");
            finish_watcher();
            bg.agent.stop();
            bg.stt.unload();
            crate::stt::unload_all();
            result
        }
    }
}

fn engines(cfg: &Config) -> Result<(Arc<Transcriber>, Arc<dyn llm::Provider>)> {
    let stt = Transcriber::new(cfg.models.whisper_path(), cfg.models.vad_path(), cfg.models.unload_after_minutes);
    let stt = Arc::new(stt.with_hindi(cfg.models.hindi_path()));
    stt::register(&stt);
    myvoice::init(&cfg.models);
    let llm: Arc<dyn llm::Provider> = Arc::from(llm::from_config(&cfg.llm, runtime())?);
    Ok((stt, llm))
}

fn ctrl_c() -> Result<Arc<AtomicBool>> {
    let quit = Arc::new(AtomicBool::new(false));
    let q = quit.clone();
    ctrlc::set_handler(move || {
        if q.swap(true, Ordering::Relaxed) {
            leave(130); // second Ctrl+C: leave now
        }
        eprintln!("\nstopping… (Ctrl+C again to quit at once)");
    })
    .context("installing the Ctrl+C handler")?;
    Ok(quit)
}

struct Started {
    stt: Arc<Transcriber>,
    llm: Arc<dyn llm::Provider>,
    quit: Arc<AtomicBool>,
    shortcuts: Arc<shortcut::Shortcuts>,
    manual: Arc<meeting::Manual>,
    agent: Arc<agent::Switch>,
    /// Dictation key events, for requests that start or stop a dictation (Whisp.app's pill).
    keys: std::sync::mpsc::Sender<platform::KeyEvent>,
}

/// Starts the shortcuts (dictation, meeting) and, if wanted, the call watcher on their own threads.
fn start_background(cfg: &Arc<Config>, config_file: Option<PathBuf>, meetings: bool) -> Result<Started> {
    if !cfg.models.whisper_path().exists() {
        anyhow::bail!("speech model missing. Run `whisp models pull` first.");
    }
    let (stt, llm) = engines(cfg)?;
    let quit = Arc::new(AtomicBool::new(false));
    runtime().spawn(update::background(cfg.update.clone()));
    if config_file.is_none() && cfg.update.auto.trim() != "off" && config::waits_for_speech_model(&cfg.models) {
        runtime().spawn(models::change_over(cfg.models.clone(), stt.clone()));
    }
    if cfg.update.auto.trim() != "off" {
        runtime().spawn(models::hindi_when_heard(cfg.models.clone(), stt.clone()));
    }
    setup::in_background(config_file.clone());
    usage::in_background(config_file);
    if cfg.update.auto.trim() != "off" {
        prices::refresh_in_background();
    }
    std::thread::Builder::new().name("whisp-permissions".into()).spawn(permissions::ask_on_start)?;
    let (key_tx, key_rx) = std::sync::mpsc::channel();
    let (shortcuts, problems) = shortcut::Shortcuts::from_config(&cfg.dictation.hotkey, &cfg.meeting.hotkey);
    for p in problems {
        log::warn!("{p}");
    }
    let shortcuts = Arc::new(shortcuts);
    // The agent can be switched on and off later from whisp's window.
    let agent = agent::Switch::new(stt.clone(), runtime(), shortcuts.clone());
    if cfg.agent.enabled && agent::AVAILABLE {
        match agent.start(cfg.clone()) {
            Ok(Some(problem)) => log::warn!("{problem}"),
            Ok(None) => {}
            Err(e) => log::error!("agent off: {e:#}"),
        }
    }
    let manual = Arc::new(meeting::Manual::new(cfg.clone(), stt.clone(), llm.clone()));
    {
        // A recording cut off last time (a crash, an update) still gets its note.
        let (cfg, llm) = (cfg.clone(), llm.clone());
        std::thread::Builder::new().name("whisp-recover".into()).spawn(move || {
            voices::tidy_sidecars(&cfg.meeting.notes_dir);
            recover::finish_interrupted(&cfg.meeting.notes_dir, &recover::audio_dir(), |transcript, title, date| llm.notes(transcript, title, date, &cfg.meeting.my_name), serve::meetings_changed);
            keep::watch()
        })?;
    }
    let switch = agent.clone();
    let keys = key_tx.clone();
    let (hit_tx, hit_rx) = std::sync::mpsc::channel();
    {
        let shortcuts = shortcuts.clone();
        std::thread::Builder::new().name("whisp-keys".into()).spawn(move || {
            if let Err(e) = platform::listen_shortcuts(shortcuts, hit_tx) {
                log::error!("shortcuts unavailable: {e:#}");
            }
        })?;
    }
    let toggle_meeting = |manual: &meeting::Manual| {
        manual.toggle(|r| match r {
            Ok(_) => {} // the recorder logs where the note went
            Err(e) => log::error!("meeting not saved: {e:#}"),
        })
    };
    if !cfg!(target_os = "macos") {
        let (manual, keys, quit) = (manual.clone(), key_tx.clone(), quit.clone());
        let listening = control::listen(move |word| match word {
            // A tap of the dictation key: starts hands-free dictation, or ends the one in progress.
            "dictate" => {
                keys.send(platform::KeyEvent::Down).and_then(|()| keys.send(platform::KeyEvent::Up)).context("dictation is not running")?;
                Ok("listening, or finishing what you said".into())
            }
            "meeting" => Ok(match toggle_meeting(&manual)? {
                meeting::Toggled::Started(t) => format!("recording \"{t}\". `whisp record` again stops it"),
                _ => "finishing the meeting: writing its notes".into(),
            }),
            "stop" => {
                quit.store(true, Ordering::Relaxed);
                Ok("stopping".into())
            }
            other => anyhow::bail!("this whisp does not know \"{other}\""),
        });
        if let Err(e) = listening {
            log::warn!("`whisp dictate` and `whisp record` will not reach this whisp: {e:#}");
        }
    }
    {
        let manual = manual.clone();
        std::thread::Builder::new().name("whisp-shortcuts".into()).spawn(move || {
            for hit in hit_rx {
                match hit {
                    platform::Hit::Dictation(k) => {
                        let _ = key_tx.send(k);
                    }
                    platform::Hit::Meeting => match toggle_meeting(&manual) {
                        Ok(meeting::Toggled::Started(t)) => log::info!("● recording \"{t}\": press the meeting shortcut again to stop", t = crate::logfile::private(&t)),
                        Ok(meeting::Toggled::Stopping) => log::info!("finishing the meeting: writing notes…"),
                        Ok(meeting::Toggled::Widened) => {} // `toggle` never widens
                        Err(e) => log::warn!("meeting shortcut: {e:#}"),
                    },
                    platform::Hit::Agent(k) => agent.key(k),
                    platform::Hit::Escape => agent.escape(),
                }
            }
        })?;
    }
    {
        let (cfg, stt, llm) = (cfg.clone(), stt.clone(), llm.clone());
        std::thread::Builder::new().name("whisp-dictation".into()).spawn(move || {
            if let Err(e) = dictation::run(cfg, stt, llm, key_rx) {
                log::error!("dictation stopped: {e:#}");
            }
        })?;
    }
    if meetings && cfg.meeting.auto_record {
        let (cfg, stt, llm, quit) = (cfg.clone(), stt.clone(), llm.clone(), quit.clone());
        let watcher = std::thread::Builder::new()
            .name("whisp-calls".into())
            .spawn(move || meeting::watch_calls(cfg, stt, llm, quit))?;
        WATCHER.lock().expect("watcher lock").replace(watcher);
    }
    {
        let (stt, quit) = (stt.clone(), quit.clone());
        std::thread::spawn(move || {
            while !quit.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(60));
                stt.unload_if_idle();
                myvoice::unload_if_idle();
            }
        });
    }
    let describe = |a: shortcut::Action| shortcuts.get(a).map(|s| s.describe()).unwrap_or_else(|| "off".into());
    log::info!(
        "ready: dictation {} (hold to talk, tap for hands-free) · meeting {}{}{}",
        describe(shortcut::Action::Dictation),
        describe(shortcut::Action::Meeting),
        if switch.on() { format!(" · agent {}", describe(shortcut::Action::Agent)) } else { String::new() },
        if meetings && cfg.meeting.auto_record { " · calls are recorded automatically" } else { "" }
    );
    Ok(Started { stt, llm, quit, shortcuts, manual, agent: switch, keys })
}

/// Ends the process at once, without running C++ exit-time destructors: the speech model may
/// still be loaded on another thread, and the Metal backend aborts when it is freed that late.
fn leave(code: i32) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    #[cfg(unix)]
    {
        extern "C" {
            fn _exit(code: i32) -> !;
        }
        // SAFETY: _exit only ends the process; output was flushed above.
        unsafe { _exit(code) }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: ends this process only, as `_exit` does; output was flushed above.
        unsafe { TerminateProcess(GetCurrentProcess(), code as u32) };
        std::process::exit(code)
    }
}

static WATCHER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

/// Waits for the call watcher, which finishes the notes of a call in progress.
fn finish_watcher() {
    if let Some(w) = WATCHER.lock().ok().and_then(|mut w| w.take()) {
        let _ = w.join();
    }
}

fn run(cfg: Arc<Config>, config_file: Option<PathBuf>, meetings: bool) -> Result<()> {
    let Started { quit, manual, stt, agent, .. } = start_background(&cfg, config_file, meetings)?;
    let q = quit.clone();
    ctrlc::set_handler(move || {
        if q.swap(true, Ordering::Relaxed) {
            leave(130);
        }
        eprintln!("\nstopping… (Ctrl+C again to quit at once)");
    })
    .context("installing the Ctrl+C handler")?;
    println!("Ctrl+C to quit.");
    while !quit.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
    }
    if let Some(Err(e)) = manual.finish() {
        log::error!("meeting not saved: {e:#}");
    }
    finish_watcher();
    agent.stop();
    stt.unload();
    crate::stt::unload_all();
    Ok(())
}

fn notes_ask(cfg: &Config, question: &str, passages: bool, json: bool) -> Result<()> {
    if question.trim().is_empty() {
        anyhow::bail!("ask something, for example: whisp notes ask what did Asha say about the release");
    }
    let llm = llm::from_config(&cfg.llm, runtime())?;
    if passages {
        print!("{}", ask::passages(&cfg.meeting.notes_dir, &*llm, &cfg.meeting.my_name, question));
        return Ok(());
    }
    let a = ask::ask(&cfg.meeting.notes_dir, &*llm, &cfg.meeting.my_name, question, &[])?;
    if json {
        println!("{}", serde_json::to_string(&a)?);
        return Ok(());
    }
    if !a.text.is_empty() {
        println!("{}", a.text);
    }
    for c in &a.cautions {
        println!("\nNote: {c}");
    }
    if !a.sources.is_empty() {
        println!("\nFrom {} meetings looked through:", a.looked_at);
    }
    for s in &a.sources {
        let guess = if s.sure == Some(recall::Sure::Guessed) { "?" } else { "" };
        let who = s.who.as_ref().map(|w| format!("{w}{guess}: ")).unwrap_or_default();
        let part = s.at.clone().or_else(|| s.section.clone().filter(|x| !x.is_empty())).unwrap_or_else(|| "notes".into());
        println!("[{}] {}, {}, {part}\n    {who}{}", s.n, s.title, recall::spoken_date(&s.date), s.quote);
    }
    Ok(())
}

fn notes_command(dir: &std::path::Path, action: NotesAction) -> Result<()> {
    match action {
        NotesAction::Ask { .. } => unreachable!("answered with the model's settings"),
        NotesAction::List { since, until, limit, json } => {
            let all: Vec<_> = notes::list(dir).into_iter().filter(|m| notes::in_range(m, since.as_deref(), until.as_deref())).collect();
            if all.is_empty() && !json {
                println!("No meetings in {}", dir.display());
            }
            for m in all.iter().take(limit) {
                if json {
                    println!("{}", serde_json::to_string(m)?);
                } else {
                    println!("{}", notes_mcp::list_line(m).trim_start_matches("- "));
                }
            }
            Ok(())
        }
        NotesAction::Show { meeting, notes: only_notes, transcript, speaker, from, to } => {
            let m = notes::find(dir, &meeting.join(" "))?;
            let c = notes::read(&m)?;
            let part = if only_notes { notes::Part::Notes } else if transcript { notes::Part::Transcript } else { notes::Part::All };
            let clock = |v: Option<String>| -> Result<Option<u64>> {
                v.map(|v| notes::parse_clock(&v).ok_or_else(|| anyhow::anyhow!("\"{v}\" should look like 12:30 or 1:02:03"))).transpose()
            };
            let f = notes::Filter { speaker, from_s: clock(from)?, to_s: clock(to)? };
            print!("{}", notes::render(&m, &c, part, &f));
            Ok(())
        }
        NotesAction::Rename { meeting, title } => {
            let m = notes::find(dir, &meeting)?;
            let now = title::set(&m.path, &title.join(" "))?;
            println!("{}", now.display());
            Ok(())
        }
        NotesAction::Search { query, speaker, since, until, limit, json } => {
            let q = query.join(" ");
            if q.trim().is_empty() {
                anyhow::bail!("give words to search for");
            }
            let f = notes::Filter { speaker, ..Default::default() };
            let hits = notes::search(dir, &q, &f, since.as_deref(), until.as_deref(), limit);
            if json {
                for h in &hits {
                    println!("{}", serde_json::to_string(h)?);
                }
                return Ok(());
            }
            if hits.is_empty() {
                println!("Nothing found for \"{q}\"");
            }
            let mut last = String::new();
            for h in &hits {
                if h.id != last {
                    println!("{}{}", if last.is_empty() { "" } else { "\n" }, h.id);
                    last = h.id.clone();
                }
                println!("  {}{}", if h.part == "transcript" { "" } else { "[notes] " }, h.line);
            }
            Ok(())
        }
    }
}

/// `whisp run --serve`: the same work as `run`, driven by Whisp.app over a socket. During the
/// app's first-run setup the speech models may still be missing; the engine then starts once
/// they are downloaded.
fn run_serve(cfg: Arc<Config>, meetings: bool) -> Result<()> {
    static STARTED: std::sync::Mutex<Option<Started>> = std::sync::Mutex::new(None);
    {
        let cfg = cfg.clone();
        serve::listen(move || {
            let cfg = config::live_or(&cfg);
            // The app always uses the usual config file.
            let bg = start_background(&cfg, None, meetings)?;
            let engine = serve::Engine { keys: bg.keys.clone(), manual: bg.manual.clone(), agent: bg.agent.clone(), shortcuts: bg.shortcuts.clone(), llm: bg.llm.clone() };
            STARTED.lock().unwrap_or_else(|e| e.into_inner()).replace(bg);
            Ok(engine)
        })?;
    }
    let quit = ctrl_c()?;
    // Started by Whisp.app: go when the app goes, even if it was killed without a word. An
    // engine left behind would lose the app as its "responsible" process, and macOS would then
    // judge Input Monitoring and the rest by the engine alone, which nobody can allow.
    let app_parent = std::env::var_os("WHISP_APP").map(|_| os::parent_id());
    while !quit.load(Ordering::Relaxed) && !serve::QUIT.load(Ordering::Relaxed) {
        if app_parent.is_some_and(|p| os::parent_id() != p) {
            log::info!("Whisp.app has gone; stopping");
            break;
        }
        if STARTED.lock().ok().and_then(|g| g.as_ref().map(|b| b.quit.load(Ordering::Relaxed))).unwrap_or(false) {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = std::fs::remove_file(serve::socket_path());
    if let Some(bg) = STARTED.lock().ok().and_then(|mut g| g.take()) {
        bg.quit.store(true, Ordering::Relaxed);
        if let Some(Err(e)) = bg.manual.finish() {
            log::error!("meeting not saved: {e:#}");
        }
        finish_watcher();
        bg.agent.stop();
        bg.stt.unload();
    }
    crate::stt::unload_all();
    Ok(())
}

fn transcribe_file(cfg: &Config, file: &std::path::Path, language: &str, notes: bool) -> Result<()> {
    let (stt, llm) = engines(cfg)?;
    let audio = audio::decode_file(file)?;
    let dict = dictionary::replacements(&cfg.dictation);
    let words = dictionary::vocabulary(&dictionary::words(&cfg.dictation), &dict);
    let opts = Options { language, words: &words, i_use: false, vad: true };
    let pieces = meeting::transcribe_recording(&stt, &audio, cfg.meeting.chunk_seconds, &opts)?;
    let mut t = transcript::Transcript::default();
    let lines = pieces
        .into_iter()
        .map(|p| transcript::Line {
            at_ms: p.start_ms,
            end_ms: p.end_ms,
            speaker: "Speaker".into(),
            lang: p.lang,
            text: dictionary::apply(&p.text, &dict),
        })
        .collect();
    t.add_chunk(Vec::new(), lines);
    let rendered = t.render();
    print!("{rendered}");
    if notes {
        let title = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        println!("\n{}", llm.notes(&rendered, &title, "", &cfg.meeting.my_name)?.text);
    }
    Ok(())
}

fn doctor(cfg: &Config) -> Result<()> {
    let ok = |b: bool| if b { "✓" } else { "✗" };
    println!("config     {}", config::config_path().display());
    managed::doctor().iter().for_each(|l| println!("{l}"));
    for f in models::wanted(&cfg.models) {
        let p = cfg.models.dir.join(&f.name);
        println!("{} model   {}", ok(p.exists()), p.display());
    }
    #[cfg(not(target_os = "macos"))]
    match stt::graphics_card() {
        Some((_, name)) => println!("✓ speech runs on {name}"),
        None => println!("  speech runs on the processor: no graphics card with a Vulkan driver, so text takes longer"),
    }
    match platform::call_state(&cfg.meeting.apps) {
        Ok(s) => println!("✓ call detection works (in a call: {})", s.on_call().map_or("no", |a| a.app.as_str())),
        Err(e) => println!("✗ call detection: {e:#}"),
    }
    match llm::from_config(&cfg.llm, runtime()) {
        Ok(l) => println!("  text model: {} (run `whisp test-llm` to check access)", l.describe()),
        Err(e) => println!("✗ text model: {e:#}"),
    }
    if !agent::AVAILABLE {
        println!("  no agent here: {}", agent::NOT_HERE);
    } else if cfg.agent.enabled {
        let brain = match cfg.agent.brain.as_str() {
            "bedrock" => "Bedrock".to_owned(),
            _ => match agent::claude_code::find_exe() {
                Some(p) => format!("Claude Code ({})", p.display()),
                None => "Bedrock (Claude Code not found)".to_owned(),
            },
        };
        println!("✓ agent on, brain: {brain}");
        if cfg.agent.wake_word {
            println!("{} wake word model", ok(agent::wake::installed(&cfg.models.dir)));
        }
    } else {
        println!("  agent off (`whisp agent on` to try it)");
    }
    for p in permissions::current() {
        let mark = match p.allowed {
            Some(true) => "✓",
            Some(false) => "✗",
            None => "?",
        };
        let note = if p.allowed.is_none() { ", not asked yet: whisp asks when it starts" } else { "" };
        println!("{mark} {} ({}) for {}{note}", p.name.to_lowercase(), p.why, permissions::host_app());
    }
    Ok(())
}

fn voice_command(action: VoiceAction) -> Result<()> {
    match action {
        VoiceAction::Status => {
            if !voice::supported() {
                println!("  The natural voice needs a Mac with Apple silicon; the macOS voice is used here.");
            } else if voice::ready() {
                println!("  Natural voice: ready ({})", voice::model_dir().display());
            } else if let Some(line) = voice::downloading() {
                println!("  Natural voice: {line}");
            } else {
                println!("  Natural voice: not downloaded yet. It downloads itself when the agent starts (or now: `whisp voice download`).");
            }
            Ok(())
        }
        VoiceAction::Download => runtime().block_on(voice::fetch_here(&|line| println!("  {line}"))).map(|()| println!("  Natural voice: ready")),
        VoiceAction::Say { text, out } => say_natural(&text.join(" "), out.as_deref()),
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn say_natural(text: &str, out: Option<&std::path::Path>) -> Result<()> {
    if !voice::ready() {
        anyhow::bail!("the natural voice isn't downloaded yet: run `whisp voice download`");
    }
    voice::use_metallib();
    voice::limit_memory();
    let t = std::time::Instant::now();
    let engine = voice::Engine::load(&voice::model_dir())?;
    println!("  loaded in {:.1}s", t.elapsed().as_secs_f32());
    let mut samples = Vec::new();
    let t = std::time::Instant::now();
    let mut first = None;
    if let Some(path) = out {
        engine.speak(text, 1, &mut |s| {
            first.get_or_insert_with(|| t.elapsed());
            samples.extend_from_slice(s);
            true
        })?;
        audio::save_wav(path, voice::player::RATE, &samples)?;
        println!("  wrote {}", path.display());
    } else {
        let queue = voice::player::Queue::default();
        let mut player = voice::player::Player::open(queue.clone())?;
        engine.speak(text, 1, &mut |s| {
            first.get_or_insert_with(|| t.elapsed());
            samples.extend_from_slice(s);
            player.push(s);
            true
        })?;
        while queue.len() > 0 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    let secs = samples.len() as f32 / voice::player::RATE as f32;
    println!(
        "  {secs:.1}s of speech; first sound after {:.2}s, all made in {:.2}s",
        first.map_or(0.0, |f| f.as_secs_f32()),
        t.elapsed().as_secs_f32()
    );
    Ok(())
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn say_natural(_text: &str, _out: Option<&std::path::Path>) -> Result<()> {
    anyhow::bail!("the natural voice needs a Mac with Apple silicon")
}
