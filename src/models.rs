//! Downloads the speech models on first use. Nothing is bundled in the binary or the repo.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use crate::config::{self, Config, Models, HINDI_MODEL, OLD_SPEECH_MODEL, SPEECH_MODEL};
use crate::stt::Transcriber;

pub struct ModelFile {
    pub name: String,
    pub url: String,
    /// Smallest plausible size, to catch an HTML error page saved as a model.
    pub min_bytes: u64,
    /// A `.tar.bz2` that unpacks into a folder called `name`.
    pub archive: bool,
    /// What the file must be, for every model whisp fetches by itself.
    pub sha256: Option<&'static str>,
}

/// Where whisp publishes its own speech model, and what the file must be. The workflow
/// `speech-model.yml` makes it and checks it against this.
const SPEECH_MODEL_URL: &str = "https://github.com/twok020101/whisp/releases/download/speech-model-1/ggml-large-v3-turbo-whisp-q5_0.bin";
const SPEECH_MODEL_SHA256: &str = "839d87a8b9a60795f6ffeb06f778e30c626dd6665556edf64fc124d58db322df";

/// The same for the model that hears the Hindi in a meeting (TheWhisper, made smaller).
const HINDI_MODEL_URL: &str = "https://github.com/twok020101/whisp/releases/download/hindi-model-1/ggml-large-v3-turbo-thewhisper-q5_0.bin";
const HINDI_MODEL_SHA256: &str = "dde6a0548179a15e2af15e129456fec89b070a0934f6a2e997e464057c877ad4";

/// What the smaller models must be, by name, wherever they come from. A model of another name, set
/// in the config, has nothing to be checked against.
const KNOWN: &[(&str, &str)] = &[
    ("ggml-silero-v5.1.2.bin", "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf"),
    ("ggml-base.en-q5_1.bin", "4baf70dd0d7c4247ba2b81fafd9c01005ac77c2f9ef064e00dcf195d0e2fdd2f"),
    ("sherpa-onnx-pyannote-segmentation-3-0", "24615ee884c897d9d2ba09bb4d30da6bb1b15e685065962db5b02e76e4996488"), // the .tar.bz2
    ("3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx", "53cab20ba8f2eb2f6e2d89ecc18e88ef3222169b61b4419cbc13666744a4574b"),
];

pub fn known(name: &str) -> Option<&'static str> {
    KNOWN.iter().find(|(known, _)| *known == name).map(|(_, sha256)| *sha256)
}

fn whisper_file(name: &str) -> ModelFile {
    // The two whisp publishes itself, and anything else from whisper.cpp's own collection.
    let ours = [(SPEECH_MODEL, SPEECH_MODEL_URL, SPEECH_MODEL_SHA256), (HINDI_MODEL, HINDI_MODEL_URL, HINDI_MODEL_SHA256)];
    let ours = ours.iter().find(|(file, ..)| *file == name);
    ModelFile {
        url: ours.map_or_else(|| format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{name}"), |(_, url, _)| (*url).into()),
        min_bytes: if name.contains("tiny") { 30_000_000 } else { 100_000_000 },
        name: name.to_owned(),
        archive: false,
        sha256: ours.map(|(.., sha256)| *sha256).or_else(|| known(name)),
    }
}

/// The model for the Hindi in a meeting, when this Mac is to have one. It is not among `wanted`:
/// most people never need it, so it comes down the first time a meeting has Hindi in it.
pub fn hindi(models: &Models) -> Option<ModelFile> {
    models.hindi_path().map(|_| whisper_file(models.hindi.trim()))
}

pub fn wanted(models: &Models) -> Vec<ModelFile> {
    vec![
        whisper_file(&models.whisper),
        ModelFile {
            url: format!(
                "https://huggingface.co/ggml-org/whisper-vad/resolve/main/{}",
                models.vad
            ),
            min_bytes: 500_000,
            name: models.vad.clone(),
            archive: false,
            sha256: known(&models.vad),
        },
        // Speaker models from sherpa-onnx's GitHub releases (Apache-2.0), for telling voices
        // apart in meetings. Not on Hugging Face, so they download where it is blocked.
        ModelFile {
            url: format!(
                "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-segmentation-models/{}.tar.bz2",
                models.segmentation
            ),
            min_bytes: 3_000_000,
            name: models.segmentation.clone(),
            archive: true,
            sha256: known(&models.segmentation),
        },
        ModelFile {
            url: format!(
                "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/{}",
                models.speaker_embedding
            ),
            min_bytes: 5_000_000,
            name: models.speaker_embedding.clone(),
            archive: false,
            sha256: known(&models.speaker_embedding),
        },
    ]
}

/// Downloads every missing model, or copies it from `from` when given (for networks that block
/// Hugging Face: download the files elsewhere and point at the folder).
pub async fn pull(models: &Models, from: Option<&Path>, force: bool) -> Result<()> {
    pull_files(models, wanted(models), from, force).await
}

/// The same for a given list of models (the wake word's model is only fetched when it is on).
pub async fn pull_files(models: &Models, files: Vec<ModelFile>, from: Option<&Path>, force: bool) -> Result<()> {
    std::fs::create_dir_all(&models.dir)
        .with_context(|| format!("creating {}", models.dir.display()))?;
    for file in files {
        let dest = models.dir.join(&file.name);
        if dest.exists() && !force {
            println!("✓ {} already present", file.name);
            continue;
        }
        let fetched = if file.archive { models.dir.join(format!("{}.tar.bz2", file.name)) } else { dest.clone() };
        match from {
            Some(dir) => {
                let src = dir.join(fetched.file_name().unwrap_or_default());
                let src = if src.exists() { src } else { dir.join(&file.name) };
                if src.is_dir() {
                    copy_dir(&src, &dest)?;
                } else {
                    std::fs::copy(&src, &fetched).with_context(|| format!("copying {}", src.display()))?;
                }
                println!("✓ copied {}", file.name);
            }
            None => download(&file, &fetched).await?,
        }
        if fetched.exists() {
            check(&file, &fetched)?;
            println!("  sha256 {}", sha256_file(&fetched)?);
        }
        if file.archive && fetched.exists() {
            unpack(&fetched, &models.dir)?;
            std::fs::remove_file(&fetched)?;
            if !dest.is_dir() {
                bail!("{} did not unpack into {}", fetched.display(), dest.display());
            }
        }
    }
    Ok(())
}

/// Downloads one model without printing (for whisp's window, where stdout is the screen).
pub async fn fetch_quietly(models: &Models, file: &ModelFile) -> Result<()> {
    fetch_with_progress(models, file, |_, _| {}).await
}

/// The same, calling `progress(bytes so far, total bytes or 0)` as it goes, at most every 1%.
pub async fn fetch_with_progress(models: &Models, file: &ModelFile, mut progress: impl FnMut(u64, u64)) -> Result<()> {
    // One at a time: two downloads of a file would write the same part of it.
    static FETCHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = FETCHING.lock().await;
    std::fs::create_dir_all(&models.dir)?;
    let dest = models.dir.join(&file.name);
    if dest.exists() {
        return Ok(()); // it came down while this one waited
    }
    let fetched = if file.archive { models.dir.join(format!("{}.tar.bz2", file.name)) } else { dest.clone() };
    let resp = reqwest::get(&file.url).await?.error_for_status()?;
    let total = resp.content_length().unwrap_or(0);
    let part = part_path(&fetched);
    let mut out = std::fs::File::create(&part)?;
    let mut stream = resp.bytes_stream();
    let (mut done, mut last) = (0u64, u64::MAX);
    progress(0, total);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        out.write_all(&chunk)?;
        done += chunk.len() as u64;
        let pct = (done * 100).checked_div(total).unwrap_or(done / 5_000_000);
        if pct != last {
            last = pct;
            progress(done, total);
        }
    }
    out.sync_all()?;
    check(file, &part)?;
    std::fs::rename(&part, &fetched)?;
    if file.archive {
        unpack(&fetched, &models.dir)?;
        std::fs::remove_file(&fetched)?;
    }
    Ok(())
}

/// Removes a downloaded file that isn't the model it should be, and says so.
fn check(file: &ModelFile, fetched: &Path) -> Result<()> {
    let size = std::fs::metadata(fetched)?.len();
    let wrong = if size < file.min_bytes {
        format!("is only {size} bytes")
    } else {
        match file.sha256.map(|want| (want, sha256_file(fetched))) {
            None => return Ok(()),
            Some((want, Ok(got))) if got == want => return Ok(()),
            Some((_, got)) => format!("is not the file it should be (sha256 {})", got.unwrap_or_else(|e| format!("not read: {e:#}"))),
        }
    };
    let _ = std::fs::remove_file(fetched);
    bail!("{} {wrong}; the download looks wrong", file.name);
}

/// How long until the next try when the new speech model could not be downloaded: at login the
/// network is often not up yet.
const TRY_AGAIN: Duration = Duration::from_secs(30 * 60);

/// Brings down whisp's own speech model on a Mac that still uses the one before it, changes over,
/// and removes the old one. The old one goes on working in the meantime.
pub async fn change_over(models: Models, stt: Arc<Transcriber>) {
    log::info!("downloading whisp's own speech model; the old one stays in use until it is here");
    while let Err(e) = fetch_quietly(&models, &whisper_file(SPEECH_MODEL)).await {
        log::info!("the new speech model is not here yet: {e:#}");
        tokio::time::sleep(TRY_AGAIN).await;
    }
    match Config::load(None) {
        // Unless another one was chosen while it came down.
        Ok(cfg) if cfg.models.whisper == SPEECH_MODEL => {
            let models = cfg.models.clone();
            use_own_model(&models, &stt);
            let _ = std::fs::remove_file(models.dir.join(OLD_SPEECH_MODEL));
            config::set_live(Arc::new(cfg));
            log::info!("changed over to whisp's own speech model");
            // whisp started with a model the one for Hindi doesn't go with, so nobody waits for
            // Hindi yet.
            hindi_when_heard(models, stt).await;
        }
        Ok(_) => {}
        Err(e) => log::warn!("the new speech model is used after a restart: {e:#}"),
    }
}

/// From the next transcription on, whisp's own speech model, and with it the one for Hindi.
fn use_own_model(models: &Models, stt: &Transcriber) {
    stt.change_model(models.whisper_path());
    stt.add_hindi(models.hindi_path());
}

/// Brings down the model for Hindi once meetings had half a minute of Hindi in them. Until it is
/// here, and on a Mac that never hears Hindi, whisp's own model does everything.
pub async fn hindi_when_heard(models: Models, stt: Arc<Transcriber>) {
    let Some(file) = hindi(&models) else { return };
    if models.dir.join(&file.name).exists() {
        return;
    }
    stt.hindi_missed().await;
    log::info!("meetings have Hindi in them: downloading the model that hears Hindi better (about 570 MB, once)");
    while let Err(e) = fetch_quietly(&models, &file).await {
        log::info!("the model for Hindi is not here yet: {e:#}");
        tokio::time::sleep(TRY_AGAIN).await;
    }
    log::info!("the model for Hindi is here: meetings use it from the next Hindi sentence on");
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
        if let Some(pct) = (done * 100).checked_div(total) {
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

/// Unpacks a `.tar.bz2` into `into`, refusing entries that would land outside it.
fn unpack(archive: &Path, into: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(file));
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            bail!("{} holds an unsafe path: {}", archive.display(), path.display());
        }
        if !entry.unpack_in(into)? {
            bail!("{} holds an unsafe path: {}", archive.display(), path.display());
        }
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if e.file_type()?.is_file() {
            std::fs::copy(e.path(), to.join(e.file_name()))?;
        }
    }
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

    /// Seen on a Mac that updated from 2.6: it changed over while whisp ran, and Hindi in meetings
    /// didn't bring down the model for it until whisp was started again.
    #[test]
    fn a_mac_that_changed_over_asks_for_the_hindi_model_without_a_restart() {
        let dir = std::env::temp_dir().join(format!("whisp-change-over-{}", std::process::id()));
        let old = Models { dir, whisper: OLD_SPEECH_MODEL.into(), ..Models::default() };
        let new = Models { whisper: SPEECH_MODEL.into(), ..old.clone() };
        let stt = Transcriber::new(old.whisper_path(), old.vad_path(), 0).with_hindi(old.hindi_path());
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let asked = || rt.block_on(async { tokio::time::timeout(Duration::from_millis(20), stt.hindi_missed()).await.is_ok() });
        stt.heard_hindi(60);
        assert!(!asked(), "the old model does everything by itself");
        use_own_model(&new, &stt);
        stt.heard_hindi(60);
        assert!(asked());
    }

    #[test]
    fn urls_follow_the_configured_names() {
        let m = Models::default();
        let w = wanted(&m);
        assert!(w[0].url.starts_with("https://github.com/twok020101/whisp/") && w[0].url.ends_with(&format!("/{SPEECH_MODEL}")));
        assert!(w.iter().chain([&crate::agent::wake::model_file()]).all(|f| f.sha256.is_some_and(|s| s.len() == 64)), "whisp fetches nothing it can't check");
        let stock = &wanted(&Models { whisper: "ggml-small.bin".into(), ..Models::default() })[0];
        assert!(stock.url.ends_with("ggerganov/whisper.cpp/resolve/main/ggml-small.bin") && stock.sha256.is_none());
        // The model for Hindi is whisp's own publication too, and is not fetched with the rest.
        let hindi = hindi(&m).expect("on by default");
        assert!(hindi.url.starts_with("https://github.com/twok020101/whisp/") && hindi.url.ends_with(&format!("/{HINDI_MODEL}")) && hindi.sha256.is_some());
        assert!(w.iter().all(|f| f.name != HINDI_MODEL));
        assert!(super::hindi(&Models { hindi: String::new(), ..Models::default() }).is_none(), "turned off");
        assert!(super::hindi(&Models { whisper: "ggml-small.bin".into(), ..Models::default() }).is_none(), "not beside another model");
        assert!(w[1].url.contains("whisper-vad"));
        assert!(w[2].archive && w[2].url.ends_with("pyannote-segmentation-3-0.tar.bz2"));
        assert!(w[3].url.ends_with("campplus_sv_zh_en_16k-common_advanced.onnx"));
    }

    /// GitHub runs it when this file changes, and weekly (.github/workflows/models.yml).
    #[test]
    #[ignore = "downloads about 100 MB"]
    fn the_models_out_there_are_the_known_ones() {
        let models = Models { dir: std::env::temp_dir().join(format!("whisp-known-{}", std::process::id())), ..Models::default() };
        let mut files = wanted(&models).split_off(1); // whisp's own speech model is checked where it is made
        files.push(crate::agent::wake::model_file());
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let wrong: Vec<String> = files.into_iter().filter_map(|file| rt.block_on(pull_files(&models, vec![file], None, false)).err()).map(|e| format!("{e:#}")).collect();
        std::fs::remove_dir_all(models.dir).unwrap();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn unpacks_a_tar_bz2() {
        let dir = std::env::temp_dir().join(format!("whisp-tar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("m.tar.bz2");
        {
            let enc = bzip2::write::BzEncoder::new(std::fs::File::create(&archive).unwrap(), bzip2::Compression::fast());
            let mut b = tar::Builder::new(enc);
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, "seg/model.onnx", &b"abc"[..]).unwrap();
            b.into_inner().unwrap().finish().unwrap();
        }
        unpack(&archive, &dir).unwrap();
        assert_eq!(std::fs::read(dir.join("seg/model.onnx")).unwrap(), b"abc");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_wrong_download_is_removed() {
        let p = std::env::temp_dir().join(format!("whisp-check-{}", std::process::id()));
        let file = |min_bytes, sha256| ModelFile { name: "m".into(), url: String::new(), min_bytes, archive: false, sha256 };
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        std::fs::write(&p, "abc").unwrap();
        assert!(check(&file(3, Some(abc)), &p).is_ok() && check(&file(3, None), &p).is_ok());
        assert!(check(&file(4, None), &p).is_err() && !p.exists());
        std::fs::write(&p, "abd").unwrap();
        assert!(check(&file(3, Some(abc)), &p).is_err() && !p.exists());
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
