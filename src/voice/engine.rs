//! The natural voice: text -> speech tokens (T3) -> mel -> waveform (S3Gen), streamed.
//!
//! Audio starts after the first 20 speech tokens (under a second of audio) instead of after the
//! whole sentence. Each step re-runs the flow on every token so far with the same noise, keeps
//! the mel frames it already handed on, and re-runs the vocoder on that frozen mel with the same
//! noise and phases, so the samples already played come out the same and only new ones are sent.
use std::collections::HashMap;
use std::path::Path;

use anyhow::{anyhow, Context, Result};
use mlx_rs::ops::indexing::IndexOp;
use mlx_rs::{ops, random, transforms, Array, Dtype};

use super::s3gen::{self, S3Gen, SIL, UP, VOCAB};
use super::t3::{self, Sampler, T3};
use super::torch_pt;

/// First audio after this many speech tokens (25 tokens = 1 s of speech).
const FIRST: usize = 20;
/// Then a new piece every this many tokens.
const STEP: usize = 40;
/// Mel frames at the end of a partial run that are not frozen yet: later tokens still move them.
const MEL_HOLD: i32 = 10;
/// Vocoder frames at the end that are not sent yet: the next run, with more mel, redoes them.
const WAV_HOLD: i32 = 8;
/// Samples blended where one piece meets the next (10 ms).
const XFADE: usize = 240;
/// Most frames the flow can see: 250 prompt tokens + 1000 generated + 3 silence, two frames each.
const MAX_FRAMES: i32 = 2 * (250 + 1003);
const NOISE_BLOCK: i32 = 24_000;

pub struct Engine {
    t3: T3,
    s3: S3Gen,
    tok: tokenizers::Tokenizer,
    cond: Array,
    gen: HashMap<String, Array>,
}

impl Engine {
    /// Loads everything from the model folder (see `download::fetch`). Takes a second or two.
    pub fn load(dir: &Path) -> Result<Self> {
        let pt = torch_pt::load(&dir.join("conds.pt")).context("conds.pt")?;
        let tensor = |k: &str| pt.get(k).ok_or_else(|| anyhow!("conds.pt has no {k}"));
        let shape = |t: &torch_pt::Tensor| t.shape.iter().map(|&d| d as i32).collect::<Vec<_>>();
        let f32s = |k: &str| -> Result<Array> {
            let t = tensor(k)?;
            Ok(Array::from_slice(&t.to_f32(), &shape(t)))
        };
        let speaker = f32s("t3.speaker_emb")?;
        let prompt = tensor("t3.cond_prompt_speech_tokens")?.to_i32();
        let mut gen = HashMap::new();
        for k in ["gen.embedding", "gen.prompt_feat"] {
            gen.insert(k.to_owned(), f32s(k)?);
        }
        let pt_tok = tensor("gen.prompt_token")?;
        gen.insert("gen.prompt_token".to_owned(), Array::from_slice(&pt_tok.to_i32(), &shape(pt_tok)));

        let t3 = T3::load(&dir.join("t3.safetensors"), Dtype::Float16)?;
        let s3 = S3Gen::load(&dir.join("s3gen.safetensors"), Dtype::Float16)?;
        let cond = t3.cond(&speaker, &prompt)?;
        transforms::eval([&cond])?;
        Ok(Engine { t3, s3, tok: tokenizer(dir)?, cond, gen })
    }

    /// Text -> token ids, as the reference tokenizes it.
    pub fn ids(&self, text: &str) -> Result<Vec<i32>> {
        let enc = self.tok.encode(t3::punc_norm(text), false).map_err(|e| anyhow!("{e}"))?;
        Ok(enc.get_ids().iter().map(|&i| i as i32).collect())
    }

    /// Speaks `text`, handing 24 kHz mono samples to `out` as they are made. `out` returns false
    /// to stop (the user talked over it); then nothing more is generated.
    pub fn speak(&self, text: &str, seed: u64, out: &mut dyn FnMut(&[f32]) -> bool) -> Result<()> {
        let ids = self.ids(text)?;
        if ids.is_empty() {
            return Ok(());
        }
        let mut stream = Stream::new(seed)?;
        let mut sampler = Sampler::turbo(seed);
        let mut tokens: Vec<i32> = Vec::new();
        let mut next = FIRST;
        let mut stopped = false;
        t3::generate(&self.t3, &self.cond, &ids, &mut sampler, &mut |tok| {
            if tok < VOCAB {
                tokens.push(tok);
            }
            if tokens.len() >= next {
                next += STEP;
                if !stream.step(self, &tokens, false, out)? {
                    stopped = true;
                    return Ok(false);
                }
            }
            Ok(true)
        })?;
        if stopped || tokens.is_empty() {
            return Ok(());
        }
        tokens.extend([SIL; 3]);
        stream.step(self, &tokens, true, out)?;
        Ok(())
    }
}

/// One sentence's streaming state.
struct Stream {
    seed: u64,
    /// Flow noise for every frame the sentence can have.
    z: Array,
    /// Source phases for harmonics 2..9 (the first is 0).
    phase: Array,
    /// Vocoder noise, one second per block, made as needed.
    noise: Vec<Array>,
    /// Frozen mel frames (1, F, 80).
    mel: Option<Array>,
    frozen: i32,
    /// Samples handed on so far.
    sent: usize,
    /// The samples just after `sent` from the last run, to blend with the next.
    tail: Vec<f32>,
}

impl Stream {
    fn new(seed: u64) -> Result<Self> {
        let z = random::normal::<f32>(&[1, MAX_FRAMES, 80], None, None, Some(&random::key(seed)?))?;
        let ph = random::uniform::<_, f32>(-std::f32::consts::PI, std::f32::consts::PI, &[1, 1, 8], Some(&random::key(seed ^ 0x9e37_79b9)?))?;
        let phase = ops::concatenate(&[ops::zeros::<f32>(&[1, 1, 1])?, ph], -1)?;
        transforms::eval([&z, &phase])?;
        Ok(Stream { seed, z, phase, noise: Vec::new(), mel: None, frozen: 0, sent: 0, tail: Vec::new() })
    }

    /// Vocoder noise covering `len` samples: (1, >= len, 9).
    fn noise(&mut self, len: i32) -> Result<Array> {
        while (self.noise.len() as i32) * NOISE_BLOCK < len {
            let key = random::key(self.seed.wrapping_mul(1_000_003).wrapping_add(self.noise.len() as u64 + 1))?;
            self.noise.push(random::normal::<f32>(&[1, NOISE_BLOCK, 9], None, None, Some(&key))?);
        }
        Ok(ops::concatenate(&self.noise, 1)?)
    }

    /// Runs the flow and vocoder on `tokens` and sends the samples that are now settled.
    /// Returns false when `out` asked to stop.
    fn step(&mut self, e: &Engine, tokens: &[i32], last: bool, out: &mut dyn FnMut(&[f32]) -> bool) -> Result<bool> {
        let mel = e.s3.mel(&e.gen, tokens, &self.z)?;
        let frames = mel.dim(1);
        let keep = if last { frames } else { (frames - MEL_HOLD).max(self.frozen) };
        if keep > self.frozen {
            let new = mel.index((.., self.frozen..keep, ..));
            self.mel = Some(match self.mel.take() {
                Some(m) => ops::concatenate(&[m, new], 1)?,
                None => new,
            });
            self.frozen = keep;
        }
        let Some(mel) = self.mel.as_ref() else { return Ok(true) };
        let noise = self.noise(self.frozen * UP)?;
        let wav = e.s3.wav(mel, &noise, &self.phase)?;
        transforms::eval([&wav])?;
        let wav = wav.as_slice::<f32>();
        let upto = if last { wav.len() } else { wav.len().saturating_sub((WAV_HOLD * UP) as usize) };
        if upto <= self.sent {
            return Ok(true);
        }
        let mut piece = wav[self.sent..upto].to_vec();
        for (i, (s, old)) in piece.iter_mut().zip(&self.tail).enumerate() {
            let w = (i + 1) as f32 / (XFADE + 1) as f32;
            *s = *old * (1.0 - w) + *s * w;
        }
        if self.sent == 0 {
            s3gen::trim_fade(&mut piece);
        }
        self.tail = wav[upto..(upto + XFADE).min(wav.len())].to_vec();
        self.sent = upto;
        Ok(out(&piece))
    }
}

/// The GPT-2 tokenizer with Chatterbox's added tokens (the [laugh]-style tags), built from the
/// files in the model folder.
fn tokenizer(dir: &Path) -> Result<tokenizers::Tokenizer> {
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).with_context(|| name.to_owned());
    let vocab: serde_json::Value = serde_json::from_str(&read("vocab.json")?)?;
    let merges: Vec<String> = read("merges.txt")?.lines().filter(|l| !l.starts_with("#version") && !l.trim().is_empty()).map(str::to_owned).collect();
    let added: HashMap<String, u32> = serde_json::from_str(&read("added_tokens.json")?)?;
    let mut added: Vec<(String, u32)> = added.into_iter().collect();
    added.sort_by_key(|(_, id)| *id);
    let added: Vec<serde_json::Value> = added
        .into_iter()
        .map(|(content, id)| {
            let special = content == "<|endoftext|>";
            serde_json::json!({"id": id, "content": content, "single_word": false, "lstrip": false, "rstrip": false, "normalized": !special, "special": special})
        })
        .collect();
    let byte_level = serde_json::json!({"type": "ByteLevel", "add_prefix_space": false, "trim_offsets": true, "use_regex": true});
    let json = serde_json::json!({
        "version": "1.0",
        "truncation": null,
        "padding": null,
        "added_tokens": added,
        "normalizer": null,
        "pre_tokenizer": byte_level,
        "post_processor": null,
        "decoder": byte_level,
        "model": {
            "type": "BPE", "dropout": null, "unk_token": null, "continuing_subword_prefix": "",
            "end_of_word_suffix": "", "fuse_unk": false, "byte_fallback": false, "ignore_merges": false,
            "vocab": vocab, "merges": merges,
        },
    });
    tokenizers::Tokenizer::from_bytes(serde_json::to_vec(&json)?).map_err(|e| anyhow!("tokenizer: {e}"))
}
