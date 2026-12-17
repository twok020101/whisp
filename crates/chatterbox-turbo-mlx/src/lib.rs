//! # chatterbox-turbo-mlx
//!
//! [Chatterbox Turbo](https://huggingface.co/ResembleAI/chatterbox-turbo), the open text-to-speech
//! model by [Resemble AI](https://www.resemble.ai) (MIT), ported to plain Rust on top of
//! [mlx-rs](https://github.com/oxideai/mlx-rs), so it runs on the GPU of a Mac with Apple silicon
//! without Python or an ONNX export.
//!
//! - [`download::fetch`] gets the model from Hugging Face once (about 1 GB kept).
//! - [`Engine::load`] loads it; [`Engine::speak`] streams 24 kHz mono samples to a callback as
//!   they are made, starting about a second into the speech.
//!
//! ```no_run
//! # #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
//! # async fn demo() -> anyhow::Result<()> {
//! let dir = std::path::Path::new("models/chatterbox-turbo");
//! chatterbox_turbo_mlx::download::fetch(dir, &|line| eprintln!("{line}")).await?;
//! let engine = chatterbox_turbo_mlx::Engine::load(dir)?;
//! let mut audio = Vec::new();
//! engine.speak("Hello from Rust.", 1, &mut |samples| {
//!     audio.extend_from_slice(samples);
//!     true // false stops generating
//! })?;
//! # Ok(()) }
//! ```
//!
//! **No watermark.** The reference implementation marks every output with Resemble AI's Perth
//! neural watermark. This port does not: audio made with it carries no watermark. See the README.
//!
//! Only builds the engine on `macos` + `aarch64`; elsewhere [`supported`] is false and only the
//! downloader is available.

#[cfg(feature = "download")]
pub mod download;
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    allow(dead_code)
)]
mod torch_pt;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod engine;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod s3gen;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod t3;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub use engine::Engine;

/// Sample rate of the audio [`Engine::speak`] hands out (mono).
pub const SAMPLE_RATE: u32 = 24_000;

/// The mlx-rs version this crate is built against. A Metal kernel library shipped beside a
/// binary (see [`set_metallib_path`]) must come from this version.
pub const MLX_RS_VERSION: &str = "0.34.0";

/// Whether this target can run the engine (a Mac with Apple silicon).
pub const fn supported() -> bool {
    cfg!(all(target_os = "macos", target_arch = "aarch64"))
}

/// Points MLX at a compiled `mlx.metallib`. Call before loading the engine.
///
/// Not needed on the machine that built the binary: building mlx-rs puts the kernels where MLX
/// looks for them. A binary handed to other Macs has to bring them along (built with
/// `MLX_RS_METAL_PATH` set, then shipped or downloaded) and point MLX at them here.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn set_metallib_path(path: &std::path::Path) -> anyhow::Result<()> {
    mlx_rs::metal::set_metallib_path(path.to_string_lossy())
        .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}
