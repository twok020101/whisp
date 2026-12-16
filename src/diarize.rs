//! Tells voices apart, on the Mac, with sherpa-onnx: pyannote segmentation finds who speaks
//! when, and CAM++ embeddings describe each voice so it can be recognised in later meetings.

use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use sherpa_onnx::{
    FastClusteringConfig, OfflineSpeakerDiarization, OfflineSpeakerDiarizationConfig,
    OfflineSpeakerSegmentationModelConfig, OfflineSpeakerSegmentationPyannoteModelConfig,
    SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig,
};

use crate::config::Models;
use crate::voices::Turn;

const RATE: u32 = 16_000;
/// Audio of one voice used for its embedding: enough to be stable, short enough to be quick.
const EMBED_MAX_SECONDS: usize = 30;
/// Shorter speech than this gives an unreliable embedding.
const EMBED_MIN_SECONDS: f32 = 1.5;

pub struct Diarizer {
    sd: OfflineSpeakerDiarization,
    emb: SpeakerEmbeddingExtractor,
}

fn threads() -> i32 {
    std::thread::available_parallelism().map(|n| n.get().min(4) as i32).unwrap_or(2)
}

impl Diarizer {
    /// True when both speaker models are downloaded.
    pub fn available(models: &Models) -> bool {
        models.segmentation_path().exists() && models.speaker_embedding_path().exists()
    }

    pub fn load(models: &Models) -> Result<Self> {
        if !Self::available(models) {
            bail!("speaker models missing. Run `whisp models pull`.");
        }
        let embedding = embedding_config(models);
        let cfg = OfflineSpeakerDiarizationConfig {
            segmentation: OfflineSpeakerSegmentationModelConfig {
                pyannote: OfflineSpeakerSegmentationPyannoteModelConfig {
                    model: Some(models.segmentation_path().to_string_lossy().into_owned()),
                    ..Default::default()
                },
                num_threads: threads(),
                debug: false,
                provider: Some("cpu".into()),
            },
            embedding: embedding.clone(),
            // The number of people is unknown: cluster by how alike the voices are.
            clustering: FastClusteringConfig { num_clusters: -1, threshold: 0.5, compute_confidence: false },
            min_duration_on: 0.3,
            min_duration_off: 0.5,
        };
        let sd = OfflineSpeakerDiarization::create(&cfg).context("loading the speaker segmentation model")?;
        let emb = SpeakerEmbeddingExtractor::create(&embedding).context("loading the speaker embedding model")?;
        if sd.sample_rate() != RATE as i32 {
            bail!("speaker model expects {} Hz audio", sd.sample_rate());
        }
        Ok(Self { sd, emb })
    }

    /// Who speaks when, in 16 kHz audio.
    pub fn turns(&self, samples: &[f32]) -> Vec<Turn> {
        if samples.len() < RATE as usize {
            return Vec::new();
        }
        let Some(result) = self.sd.process(samples) else { return Vec::new() };
        result
            .sort_by_start_time()
            .into_iter()
            .filter(|s| s.speaker >= 0)
            .map(|s| Turn {
                start_ms: (s.start * 1000.0) as u64,
                end_ms: (s.end * 1000.0) as u64,
                speaker: s.speaker as usize,
            })
            .collect()
    }

    /// One embedding for a stretch of speech, or None when it is too short.
    pub fn embed(&self, samples: &[f32]) -> Option<Vec<f32>> {
        embed_with(&self.emb, samples, EMBED_MIN_SECONDS)
    }

    /// One embedding per speaker, from up to 30 s of that speaker's audio (longest turns first).
    pub fn cluster_embeddings(&self, samples: &[f32], turns: &[Turn]) -> Vec<(usize, Vec<f32>)> {
        let mut by_speaker: BTreeMap<usize, Vec<&Turn>> = BTreeMap::new();
        for t in turns {
            by_speaker.entry(t.speaker).or_default().push(t);
        }
        // In order of first appearance, so "Speaker 1" is the first new voice heard.
        let mut order: Vec<(u64, usize)> = by_speaker.iter().map(|(s, ts)| (ts[0].start_ms, *s)).collect();
        order.sort();
        let mut out = Vec::new();
        for (_, speaker) in order {
            let mut ts = by_speaker[&speaker].clone();
            ts.sort_by_key(|t| std::cmp::Reverse(t.end_ms - t.start_ms));
            let mut audio: Vec<f32> = Vec::new();
            for t in ts {
                let a = ms_to_idx(t.start_ms).min(samples.len());
                let b = ms_to_idx(t.end_ms).min(samples.len());
                audio.extend_from_slice(&samples[a..b]);
                if audio.len() >= EMBED_MAX_SECONDS * RATE as usize {
                    break;
                }
            }
            if let Some(e) = self.embed(&audio) {
                out.push((speaker, e));
            }
        }
        out
    }
}

fn embedding_config(models: &Models) -> SpeakerEmbeddingExtractorConfig {
    SpeakerEmbeddingExtractorConfig {
        model: Some(models.speaker_embedding_path().to_string_lossy().into_owned()),
        num_threads: threads(),
        debug: false,
        provider: Some("cpu".into()),
    }
}

fn embed_with(emb: &SpeakerEmbeddingExtractor, samples: &[f32], min_seconds: f32) -> Option<Vec<f32>> {
    if (samples.len() as f32) < min_seconds * RATE as f32 {
        return None;
    }
    let samples = &samples[..samples.len().min(EMBED_MAX_SECONDS * RATE as usize)];
    let stream = emb.create_stream()?;
    stream.accept_waveform(RATE as i32, samples);
    stream.input_finished();
    if !emb.is_ready(&stream) {
        return None;
    }
    emb.compute(&stream)
}

/// The voice model alone (no segmentation), for checking that a dictation is you.
pub struct Embedder {
    emb: SpeakerEmbeddingExtractor,
}

impl Embedder {
    pub fn available(models: &Models) -> bool {
        models.speaker_embedding_path().exists()
    }

    pub fn load(models: &Models) -> Result<Self> {
        if !Self::available(models) {
            bail!("voice model missing. Run `whisp models pull`.");
        }
        let emb = SpeakerEmbeddingExtractor::create(&embedding_config(models)).context("loading the speaker embedding model")?;
        Ok(Self { emb })
    }

    /// One embedding for at least `min_seconds` of 16 kHz speech (up to 30 s of it is used).
    pub fn embed(&self, samples: &[f32], min_seconds: f32) -> Option<Vec<f32>> {
        embed_with(&self.emb, samples, min_seconds)
    }
}

fn ms_to_idx(ms: u64) -> usize {
    (ms as usize) * RATE as usize / 1000
}

/// Raw audio kept on disk during a call (16 kHz, 16-bit), so a long call is not held in memory.
pub struct TrackFile {
    path: std::path::PathBuf,
    file: std::io::BufWriter<std::fs::File>,
}

impl TrackFile {
    pub fn create(path: std::path::PathBuf) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::File::create(&path).with_context(|| format!("creating {}", path.display()))?;
        Ok(Self { path, file: std::io::BufWriter::new(file) })
    }

    pub fn append(&mut self, samples: &[f32]) {
        use std::io::Write;
        for s in samples {
            let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            if self.file.write_all(&v.to_le_bytes()).is_err() {
                return;
            }
        }
    }

    /// Reads the whole track back and deletes the file.
    pub fn finish(mut self) -> Vec<f32> {
        use std::io::Write;
        let _ = self.file.flush();
        let bytes = std::fs::read(&self.path).unwrap_or_default();
        let _ = std::fs::remove_file(&self.path);
        bytes.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / i16::MAX as f32).collect()
    }

    /// Deletes the file without reading it.
    pub fn discard(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_file_round_trips_and_cleans_up() {
        let p = std::env::temp_dir().join(format!("whisp-track-{}.pcm", std::process::id()));
        let mut t = TrackFile::create(p.clone()).unwrap();
        t.append(&[0.0, 0.5, -0.5, 1.0]);
        t.append(&[0.25]);
        let back = t.finish();
        assert_eq!(back.len(), 5);
        assert!((back[1] - 0.5).abs() < 1e-3 && (back[4] - 0.25).abs() < 1e-3);
        assert!(!p.exists());
    }

    /// Runs the real models when they are downloaded
    /// (`WHISP_SPEAKER_MODELS=/dir/with/models cargo test -- --ignored`). macOS only: on Linux
    /// the prebuilt sherpa-onnx libraries clash with whisper.cpp's C++ runtime.
    #[test]
    #[ignore]
    fn real_models_load_and_run() {
        let dir = std::env::var("WHISP_SPEAKER_MODELS").expect("WHISP_SPEAKER_MODELS");
        let models = Models { dir: dir.into(), ..Models::default() };
        let d = Diarizer::load(&models).unwrap();
        let tone = |f: f32, secs: usize| -> Vec<f32> {
            (0..secs * 16_000).map(|i| 0.3 * (i as f32 * f * std::f32::consts::TAU / 16_000.0).sin()).collect()
        };
        let e = d.embed(&tone(180.0, 3)).unwrap();
        assert!(e.len() > 100);
        assert!(d.embed(&tone(180.0, 1)).is_none());
        let _ = d.turns(&tone(200.0, 10));
    }
}
