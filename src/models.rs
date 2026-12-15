//! Downloads the speech models on first use. Nothing is bundled in the binary or the repo.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use crate::config::Models;

pub struct ModelFile {
    pub name: String,
    pub url: String,
    /// Smallest plausible size, to catch an HTML error page saved as a model.
    pub min_bytes: u64,
}

pub fn wanted(models: &Models) -> Vec<ModelFile> {
    vec![
        ModelFile {
            url: format!(
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{}",
                models.whisper
            ),
            min_bytes: if models.whisper.contains("tiny") { 30_000_000 } else { 100_000_000 },
            name: models.whisper.clone(),
        },
        ModelFile {
            url: format!(
                "https://huggingface.co/ggml-org/whisper-vad/resolve/main/{}",
                models.vad
            ),
            min_bytes: 500_000,
            name: models.vad.clone(),
        },
    ]
}

/// Downloads every missing model, or copies it from `from` when given (for networks that block
/// Hugging Face: download the files elsewhere and point at the folder).
pub async fn pull(models: &Models, from: Option<&Path>, force: bool) -> Result<()> {
    std::fs::create_dir_all(&models.dir)
        .with_context(|| format!("creating {}", models.dir.display()))?;
    for file in wanted(models) {
        let dest = models.dir.join(&file.name);
        if dest.exists() && !force {
            println!("✓ {} already present", file.name);
            continue;
        }
        match from {
            Some(dir) => {
                let src = dir.join(&file.name);
                std::fs::copy(&src, &dest)
                    .with_context(|| format!("copying {}", src.display()))?;
                println!("✓ copied {}", file.name);
            }
            None => download(&file, &dest).await?,
        }
        let size = std::fs::metadata(&dest)?.len();
        if size < file.min_bytes {
            let _ = std::fs::remove_file(&dest);
            bail!("{} is only {size} bytes; the download looks wrong", file.name);
        }
        println!("  sha256 {}", sha256_file(&dest)?);
    }
    Ok(())
}

async fn download(file: &ModelFile, dest: &Path) -> Result<()> {
    println!("↓ {} from {}", file.name, file.url);
    let resp = reqwest::get(&file.url).await?.error_for_status()?;
    let total = resp.content_length().unwrap_or(0);
    let part = part_path(dest);
    let mut out = std::fs::File::create(&part)?;
    let mut done: u64 = 0;
    let mut last_pct = u64::MAX;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        out.write_all(&chunk)?;
        done += chunk.len() as u64;
        if total > 0 {
            let pct = done * 100 / total;
            if pct / 5 != last_pct / 5 {
                last_pct = pct;
                print!("\r  {pct:>3}% of {} MB", total / 1_000_000);
                let _ = std::io::stdout().flush();
            }
        }
    }
    out.sync_all()?;
    println!();
    std::fs::rename(&part, dest)?;
    Ok(())
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_follow_the_configured_names() {
        let m = Models::default();
        let w = wanted(&m);
        assert!(w[0].url.ends_with("/ggml-large-v3-turbo-q5_0.bin"));
        assert!(w[1].url.contains("whisper-vad"));
    }

    #[test]
    fn part_file_sits_beside_the_model() {
        assert_eq!(part_path(Path::new("/m/a.bin")), PathBuf::from("/m/a.bin.part"));
    }

    #[test]
    fn hashes_a_file() {
        let dir = std::env::temp_dir().join(format!("whisp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
