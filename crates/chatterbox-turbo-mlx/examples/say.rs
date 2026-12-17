//! Downloads the model (once) and writes speech to a WAV file:
//!
//!     cargo run --release --example say -- "Hello from Rust." hello.wav
//!
//! The model goes to ./chatterbox-turbo unless CHATTERBOX_DIR says otherwise.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    use chatterbox_turbo_mlx::{download, Engine, SAMPLE_RATE};

    let mut args = std::env::args().skip(1);
    let text = args
        .next()
        .unwrap_or_else(|| "Hello from Rust, running on the Mac's GPU.".to_owned());
    let out = args.next().unwrap_or_else(|| "say.wav".to_owned());
    let dir = std::path::PathBuf::from(
        std::env::var("CHATTERBOX_DIR").unwrap_or_else(|_| "chatterbox-turbo".to_owned()),
    );

    download::fetch(&dir, &|line| eprintln!("{line}")).await?;
    let started = std::time::Instant::now();
    let engine = Engine::load(&dir)?;
    eprintln!("loaded in {:.1}s", started.elapsed().as_secs_f32());

    let started = std::time::Instant::now();
    let mut first = None;
    let mut audio = Vec::new();
    engine.speak(&text, 1, &mut |samples| {
        first.get_or_insert_with(|| started.elapsed());
        audio.extend_from_slice(samples);
        true
    })?;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav = hound::WavWriter::create(&out, spec)?;
    for s in &audio {
        wav.write_sample(*s)?;
    }
    wav.finalize()?;
    eprintln!(
        "{out}: {:.1}s of speech in {:.1}s, first audio after {:.2}s",
        audio.len() as f32 / SAMPLE_RATE as f32,
        started.elapsed().as_secs_f32(),
        first.unwrap_or_default().as_secs_f32()
    );
    Ok(())
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn main() {
    eprintln!("chatterbox-turbo-mlx runs on a Mac with Apple silicon only");
}
