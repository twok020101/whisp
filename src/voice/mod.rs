//! The natural voice (Chatterbox Turbo by Resemble AI, MIT), run on the GPU through MLX by the
//! `chatterbox-turbo-mlx` crate (github.com/twok020101/chatterbox-turbo-mlx).
//!
//! Apple silicon only: MLX has no Intel or Linux build here, so elsewhere the agent keeps the
//! macOS voice. The model is fetched on first use and kept in `data_dir()/voice`.

pub mod metallib;
// Used only where there is a voice (macOS); tested everywhere.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod player;

use chatterbox_turbo_mlx as chatterbox;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub use chatterbox::Engine;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Whether this build can run the natural voice at all.
pub const fn supported() -> bool {
    chatterbox::supported()
}

pub fn model_dir() -> PathBuf {
    crate::config::data_dir().join("voice").join("chatterbox-turbo")
}

pub fn metallib_path() -> PathBuf {
    crate::config::data_dir().join("voice").join("metal").join(format!("mlx-rs-{}.metallib", metallib::MLX_RS))
}

/// Everything is on disk and the voice can be loaded.
pub fn ready() -> bool {
    supported() && chatterbox::download::ready(&model_dir()) && metallib_path().exists()
}

/// Fetches whatever is missing: the GPU kernels first (small), then the model.
pub async fn fetch(progress: &(dyn Fn(&str) + Sync)) -> anyhow::Result<()> {
    if !supported() {
        anyhow::bail!("the natural voice needs a Mac with Apple silicon");
    }
    metallib::fetch_metallib(&metallib_path(), progress).await?;
    chatterbox::download::fetch(&model_dir(), progress).await
}

/// Whether whisp should have the natural voice on this Mac: Apple silicon, the agent on and its
/// voice not set to the macOS one.
pub fn wanted(cfg: &crate::config::Agent) -> bool {
    supported() && cfg.enabled && cfg.voice_engine != "system"
}

static FETCHING: AtomicBool = AtomicBool::new(false);
static LINE: Mutex<Option<String>> = Mutex::new(None);
type Sink = Box<dyn Fn(Progress) + Send + Sync>;
static SINK: OnceLock<Sink> = OnceLock::new();

/// A step of the background download, for whoever shows it (Whisp.app).
pub enum Progress<'a> {
    Line(&'a str),
    Finished,
    Failed(&'a str),
}

/// Where the background download reports its steps (set once, by the app's engine).
pub fn on_progress(sink: impl Fn(Progress) + Send + Sync + 'static) {
    let _ = SINK.set(Box::new(sink));
}

/// Written while any whisp downloads the voice, so another whisp (the terminal while the app's
/// engine downloads) can say how far it is.
fn progress_file() -> PathBuf {
    crate::config::data_dir().join("voice").join("downloading.txt")
}

/// What the download is doing now, if one is running in this or another whisp.
pub fn downloading() -> Option<String> {
    if let Some(line) = LINE.lock().ok().and_then(|l| l.clone()) {
        return Some(line);
    }
    let path = progress_file();
    // A file not touched for two minutes was left by a whisp that stopped mid-download.
    let fresh = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() < 120);
    fresh.then(|| std::fs::read_to_string(&path).ok()).flatten().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn report(step: Progress) {
    match &step {
        Progress::Line(line) => {
            log::info!("natural voice: {line}");
            if let Ok(mut l) = LINE.lock() {
                *l = Some((*line).to_owned());
            }
            let _ = std::fs::create_dir_all(progress_file().parent().unwrap_or(std::path::Path::new(".")));
            let _ = std::fs::write(progress_file(), line);
        }
        Progress::Finished | Progress::Failed(_) => {
            if let Ok(mut l) = LINE.lock() {
                *l = None;
            }
            let _ = std::fs::remove_file(progress_file());
        }
    }
    if let Some(sink) = SINK.get() {
        sink(step);
    }
}

/// Fetches the voice in the foreground (the terminal), printing each step. If another whisp
/// (Whisp.app's engine) is already downloading it, follows that download instead of starting
/// a second one over the same files.
pub async fn fetch_here(print: &(dyn Fn(&str) + Sync)) -> anyhow::Result<()> {
    if !FETCHING.load(Ordering::SeqCst) {
        if let Some(mut last) = downloading() {
            print(&format!("already downloading in another whisp: {last}"));
            while let Some(line) = downloading() {
                if line != last {
                    print(&line);
                    last = line;
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
            if ready() {
                return Ok(());
            }
            anyhow::bail!("the other whisp stopped before the voice was ready; run this again");
        }
    }
    FETCHING.store(true, Ordering::SeqCst);
    let result = fetch(&|line| {
        print(line);
        let _ = std::fs::create_dir_all(progress_file().parent().unwrap_or(std::path::Path::new(".")));
        let _ = std::fs::write(progress_file(), line);
    })
    .await;
    let _ = std::fs::remove_file(progress_file());
    FETCHING.store(false, Ordering::SeqCst);
    result
}

/// Starts fetching in the background (once at a time) if anything is missing.
pub fn fetch_in_background() {
    if !supported() || ready() || FETCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::runtime().spawn(async {
        report(Progress::Line("starting the download (about 1 GB, once); the macOS voice speaks until it is ready"));
        match fetch(&|line| report(Progress::Line(line))).await {
            Ok(()) => {
                log::info!("natural voice: ready");
                report(Progress::Finished);
            }
            Err(e) => {
                let e = format!("{e:#}");
                log::warn!("natural voice: download failed: {e}");
                report(Progress::Failed(&e));
            }
        }
        FETCHING.store(false, Ordering::SeqCst);
    });
}

/// How much freed GPU memory MLX may keep for reuse. Left alone it keeps nearly all of it: each
/// piece of a sentence needs buffers of new sizes, so whisp grew to several GB while speaking.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const KEEP_FOR_REUSE: usize = 256 << 20;

/// Sets that limit. Call after `use_metallib` and before the model loads.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn limit_memory() {
    if let Err(e) = mlx_rs::memory::set_cache_limit(KEEP_FOR_REUSE) {
        log::warn!("natural voice: limiting its memory: {e}");
    }
}

/// Points MLX at the downloaded GPU kernels. Call before the first MLX operation.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn use_metallib() {
    let path = metallib_path();
    if path.exists() {
        if let Err(e) = chatterbox::set_metallib_path(&path) {
            log::warn!("natural voice: GPU kernels: {e}");
        }
    }
}

/// The natural voice as the agent's speaker uses it: loaded on first use, on the thread that
/// speaks (MLX objects stay on one thread), and unloaded after `idle` without speaking.
pub struct Voice {
    queue: player::Queue,
    player: Option<player::Player>,
    last_sound: Option<std::time::Instant>,
    idle: std::time::Duration,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    state: State,
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[derive(Default)]
struct State {
    engine: Option<Engine>,
    /// Loading failed once this run: don't keep trying.
    broken: bool,
    seed: u64,
    last_spoke: Option<std::time::Instant>,
}

/// The speaker is closed after this long without sound, so whisp holds no audio device while
/// quiet and a newly connected headset is picked up next time.
const CLOSE_SPEAKER_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

impl Voice {
    pub fn new(queue: player::Queue, idle: std::time::Duration) -> Self {
        Self {
            queue,
            player: None,
            last_sound: None,
            idle,
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            state: State::default(),
        }
    }

    /// The speaker, opened if it isn't.
    fn player(&mut self) -> anyhow::Result<&mut player::Player> {
        if self.player.is_none() {
            self.player = Some(player::Player::open(self.queue.clone())?);
        }
        self.player.as_mut().ok_or_else(|| anyhow::anyhow!("no speaker"))
    }

    /// Plays speech made elsewhere (the macOS voice, 24 kHz) through the same speaker, so it
    /// can be held, and told apart from the user's voice, like the natural one.
    pub fn play(&mut self, text: &str, samples: &[f32]) -> anyhow::Result<()> {
        self.player()?;
        self.queue.mark(text);
        self.player()?.push(samples);
        self.last_sound = Some(std::time::Instant::now());
        Ok(())
    }

    /// Says `text`. Ok(false) when the natural voice can't speak (not downloaded yet, not
    /// supported, failed to load): the caller then uses the macOS voice. `go_on` is asked
    /// between pieces; false stops at once.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub fn speak(&mut self, text: &str, go_on: &dyn Fn() -> bool) -> anyhow::Result<bool> {
        let st = &mut self.state;
        if st.broken {
            return Ok(false);
        }
        if !ready() {
            fetch_in_background();
            return Ok(false);
        }
        if st.engine.is_none() {
            use_metallib();
            limit_memory();
            let t = std::time::Instant::now();
            match Engine::load(&model_dir()) {
                Ok(e) => {
                    log::info!("natural voice loaded in {:.1}s", t.elapsed().as_secs_f32());
                    st.engine = Some(e);
                }
                Err(e) => {
                    st.broken = true;
                    log::warn!("natural voice failed to load, using the macOS voice: {e:#}");
                    return Ok(false);
                }
            }
        }
        if self.player.is_none() {
            self.player = Some(player::Player::open(self.queue.clone())?);
        }
        let (Some(engine), Some(player)) = (st.engine.as_ref(), self.player.as_mut()) else { return Ok(false) };
        self.queue.mark(text);
        st.seed = st.seed.wrapping_add(1);
        let queue = &self.queue;
        let t = std::time::Instant::now();
        let mut first = None;
        engine.speak(text, st.seed, &mut |samples| {
            if !go_on() {
                return false;
            }
            first.get_or_insert_with(|| t.elapsed());
            player.push(samples);
            if !go_on() {
                queue.clear();
                return false;
            }
            true
        })?;
        if let Some(f) = first {
            log::debug!("natural voice: first sound after {:.2}s, done in {:.2}s", f.as_secs_f32(), t.elapsed().as_secs_f32());
        }
        let now = std::time::Instant::now();
        st.last_spoke = Some(now);
        self.last_sound = Some(now);
        Ok(true)
    }

    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    pub fn speak(&mut self, _text: &str, _go_on: &dyn Fn() -> bool) -> anyhow::Result<bool> {
        Ok(false)
    }

    /// Seconds of speech still queued for the speaker.
    pub fn playing(&self) -> bool {
        self.queue.len() > 0
    }

    /// Called now and then while quiet: closes the speaker and unloads the model when idle.
    pub fn tidy(&mut self) {
        if self.queue.len() > 0 {
            self.last_sound = Some(std::time::Instant::now());
            return;
        }
        if self.player.is_some() && self.last_sound.is_none_or(|t| t.elapsed() > CLOSE_SPEAKER_AFTER) {
            self.player = None;
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            let st = &mut self.state;
            if st.engine.is_some() && st.last_spoke.is_none_or(|t| t.elapsed() > self.idle) {
                st.engine = None;
                // What the engine used is only freed for reuse: hand it back to the system.
                if let Err(e) = mlx_rs::memory::clear_cache() {
                    log::warn!("natural voice: freeing its memory: {e}");
                }
                log::info!("natural voice unloaded after {} idle minutes", self.idle.as_secs() / 60);
            }
        }
        let _ = self.idle;
    }
}
