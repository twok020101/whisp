//! MLX's compiled GPU kernels for the natural voice, fetched from whisp's own releases: a
//! binary handed to other Macs can't rely on the copy the build left on the build machine.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};

/// MLX's compiled Metal kernels, built with the same mlx-rs as this binary. Release builds
/// upload it beside the binaries; it is fetched from this version's release, else the latest.
pub const MLX_RS: &str = chatterbox_turbo_mlx::MLX_RS_VERSION;

pub fn metallib_asset() -> String {
    format!("whisp-mlx-rs-{MLX_RS}.metallib.bz2")
}

pub async fn fetch_metallib(dest: &Path, progress: &(dyn Fn(&str) + Sync)) -> Result<()> {
    if dest.exists() {
        return Ok(());
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let client = reqwest::Client::builder().user_agent("whisp").build()?;
    let base = "https://github.com/twok020101/whisp/releases";
    let asset = metallib_asset();
    let mut last = anyhow!("no release has {asset}");
    for url in [
        format!("{base}/download/v{}/{asset}", env!("CARGO_PKG_VERSION")),
        format!("{base}/latest/download/{asset}"),
    ] {
        match client
            .get(&url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
        {
            Ok(resp) => {
                progress("downloading the GPU kernels for the natural voice");
                let packed = resp.bytes().await?;
                let mut raw = Vec::with_capacity(packed.len() * 3);
                std::io::Read::read_to_end(
                    &mut bzip2::read::BzDecoder::new(packed.as_ref()),
                    &mut raw,
                )?;
                if raw.len() < 1_000_000 {
                    bail!("{asset} is only {} bytes", raw.len());
                }
                write_atomically(dest, &raw)?;
                return Ok(());
            }
            Err(e) => last = anyhow!("{url}: {e}"),
        }
    }
    Err(last)
}

fn write_atomically(dest: &Path, bytes: &[u8]) -> Result<()> {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.part", std::process::id()));
    let part: PathBuf = dest.with_file_name(name);
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, dest)?;
    Ok(())
}
