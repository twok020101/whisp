//! T3: Chatterbox Turbo's text-to-speech-token model (GPT-2 medium), on the GPU through MLX.
//! Checked against the reference implementation: identical tokens with greedy decoding.
use std::path::Path;

use anyhow::{anyhow, Result};
use mlx_rs::fast::{self, ScaledDotProductAttentionMask};
use mlx_rs::ops::indexing::IndexOp;
use mlx_rs::{ops, transforms, Array, Dtype};

pub const START: i32 = 6561;
pub const STOP: i32 = 6562;
const NH: i32 = 16;
const HD: i32 = 64;
const D: i32 = 1024;
const MAX_GEN: usize = 1000;

struct Linear {
    w: Array, // (in, out)
    b: Option<Array>,
}
impl Linear {
    fn f(&self, x: &Array) -> Result<Array> {
        let y = ops::matmul(x, &self.w)?;
        Ok(match &self.b {
            Some(b) => ops::add(&y, b)?,
            None => y,
        })
    }
}
struct Norm {
    w: Array,
    b: Array,
}
impl Norm {
    fn f(&self, x: &Array) -> Result<Array> {
        Ok(fast::layer_norm(x, &self.w, &self.b, 1e-5)?)
    }
}
struct Block {
    ln1: Norm,
    c_attn: Linear,
    c_proj: Linear,
    ln2: Norm,
    fc: Linear,
    fc_proj: Linear,
}
pub struct T3 {
    blocks: Vec<Block>,
    wpe: Array,
    ln_f: Norm,
    text_emb: Array,
    speech_emb: Array,
    head: Linear,
    spkr: Linear,
    dtype: Dtype,
}

type Cache = Vec<Option<(Array, Array)>>;

impl T3 {
    pub fn load(path: &Path, dtype: Dtype) -> Result<Self> {
        let mut m = Array::load_safetensors(path)?;
        let mut get = |k: &str| -> Result<Array> {
            let a = m.remove(k).ok_or_else(|| anyhow!("missing {k}"))?;
            Ok(a.as_dtype(dtype)?)
        };
        // HF Conv1D: weight is (in, out) already.
        let conv = |get: &mut dyn FnMut(&str) -> Result<Array>, p: &str| -> Result<Linear> {
            Ok(Linear { w: get(&format!("{p}.weight"))?, b: Some(get(&format!("{p}.bias"))?) })
        };
        let norm = |get: &mut dyn FnMut(&str) -> Result<Array>, p: &str| -> Result<Norm> {
            Ok(Norm { w: get(&format!("{p}.weight"))?, b: get(&format!("{p}.bias"))? })
        };
        let mut blocks = Vec::new();
        for i in 0..24 {
            let p = format!("tfmr.h.{i}");
            blocks.push(Block {
                ln1: norm(&mut get, &format!("{p}.ln_1"))?,
                c_attn: conv(&mut get, &format!("{p}.attn.c_attn"))?,
                c_proj: conv(&mut get, &format!("{p}.attn.c_proj"))?,
                ln2: norm(&mut get, &format!("{p}.ln_2"))?,
                fc: conv(&mut get, &format!("{p}.mlp.c_fc"))?,
                fc_proj: conv(&mut get, &format!("{p}.mlp.c_proj"))?,
            });
        }
        // torch nn.Linear: weight is (out, in).
        let lin = |get: &mut dyn FnMut(&str) -> Result<Array>, p: &str| -> Result<Linear> {
            let w = get(&format!("{p}.weight"))?;
            let w = ops::transpose(&w)?;
            Ok(Linear { w, b: Some(get(&format!("{p}.bias"))?) })
        };
        let t3 = T3 {
            wpe: get("tfmr.wpe.weight")?,
            ln_f: norm(&mut get, "tfmr.ln_f")?,
            text_emb: get("text_emb.weight")?,
            speech_emb: get("speech_emb.weight")?,
            head: lin(&mut get, "speech_head")?,
            spkr: lin(&mut get, "cond_enc.spkr_enc")?,
            blocks,
            dtype,
        };
        let mut all = vec![&t3.wpe, &t3.text_emb, &t3.speech_emb, &t3.head.w, &t3.spkr.w];
        for b in &t3.blocks {
            all.extend([&b.c_attn.w, &b.c_proj.w, &b.fc.w, &b.fc_proj.w]);
        }
        transforms::eval(all)?;
        Ok(t3)
    }

    fn embed(&self, table: &Array, ids: &[i32]) -> Result<Array> {
        let idx = Array::from_slice(ids, &[ids.len() as i32]);
        Ok(ops::expand_dims(&table.take_axis(&idx, 0)?, 0)?)
    }

    pub fn cond(&self, speaker_emb: &Array, prompt: &[i32]) -> Result<Array> {
        let spk = ops::reshape(&speaker_emb.as_dtype(self.dtype)?, &[1, 1, 256])?;
        let spk = self.spkr.f(&spk)?;
        let pr = self.embed(&self.speech_emb, prompt)?;
        Ok(ops::concatenate(&[spk, pr], 1)?)
    }

    fn attn(&self, b: &Block, x: &Array, cache: &mut Option<(Array, Array)>) -> Result<Array> {
        let t = x.dim(1);
        let qkv = b.c_attn.f(x)?;
        let parts = ops::split_equal(&qkv, 3, -1)?;
        let heads = |a: &Array| -> Result<Array> {
            Ok(ops::transpose_axes(&ops::reshape(a, &[1, t, NH, HD])?, &[0, 2, 1, 3])?)
        };
        let q = heads(&parts[0])?;
        let mut k = heads(&parts[1])?;
        let mut v = heads(&parts[2])?;
        if let Some((pk, pv)) = cache.take() {
            k = ops::concatenate(&[pk, k], 2)?;
            v = ops::concatenate(&[pv, v], 2)?;
        }
        let mask = if t > 1 { Some(ScaledDotProductAttentionMask::Causal) } else { None };
        let o = fast::scaled_dot_product_attention(&q, &k, &v, (HD as f32).powf(-0.5), mask, None)?;
        *cache = Some((k, v));
        let o = ops::reshape(&ops::transpose_axes(&o, &[0, 2, 1, 3])?, &[1, t, D])?;
        b.c_proj.f(&o)
    }

    /// x: (1, T, D) embeddings without positions; pos0: absolute position of x[0].
    fn forward(&self, x: &Array, pos0: i32, cache: &mut Cache) -> Result<Array> {
        let t = x.dim(1);
        let pos = Array::from_iter(pos0..pos0 + t, &[t]);
        let mut h = ops::add(x, &self.wpe.take_axis(&pos, 0)?)?;
        for (i, b) in self.blocks.iter().enumerate() {
            let a = self.attn(b, &b.ln1.f(&h)?, &mut cache[i])?;
            h = ops::add(&h, &a)?;
            let m = b.fc_proj.f(&mlx_rs::nn::gelu_approximate(&b.fc.f(&b.ln2.f(&h)?)?)?)?;
            h = ops::add(&h, &m)?;
        }
        let last = h.index((.., t - 1, ..));
        let last = self.ln_f.f(&last)?;
        Ok(self.head.f(&last)?.as_dtype(Dtype::Float32)?)
    }
}

pub struct Sampler {
    pub temperature: f32,
    pub top_k: usize,
    pub top_p: f32,
    pub penalty: f32,
    pub state: u64,
}
impl Sampler {
    fn next_f32(&mut self) -> f32 {
        // splitmix64
        self.state = self.state.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
    /// Upstream order (HF chain as T3.inference_turbo builds it): temperature,
    /// top-k, top-p, then the repetition penalty on the survivors, then sample.
    pub fn pick(&mut self, logits: &mut [f32], present: &[bool]) -> i32 {
        if self.temperature > 0.0 && self.temperature != 1.0 {
            for l in logits.iter_mut() {
                *l /= self.temperature;
            }
        }
        let mut order: Vec<usize> = (0..logits.len()).collect();
        order.sort_by(|&a, &b| logits[b].partial_cmp(&logits[a]).unwrap());
        order.truncate(self.top_k.clamp(1, logits.len()));
        if self.top_p < 1.0 && order.len() > 1 {
            let max = logits[order[0]];
            let probs: Vec<f32> = order.iter().map(|&i| (logits[i] - max).exp()).collect();
            let sum: f32 = probs.iter().sum();
            // HF: ascending cumulative <= 1 - top_p is removed (the top one always stays).
            let mut keep = order.len();
            let mut tail = 0.0;
            for j in (1..order.len()).rev() {
                tail += probs[j] / sum;
                if tail <= 1.0 - self.top_p {
                    keep = j;
                } else {
                    break;
                }
            }
            order.truncate(keep);
        }
        let vals: Vec<f32> = order
            .iter()
            .map(|&i| {
                let l = logits[i];
                if present[i] && self.penalty != 1.0 {
                    if l < 0.0 { l * self.penalty } else { l / self.penalty }
                } else {
                    l
                }
            })
            .collect();
        if order.len() == 1 {
            return order[0] as i32;
        }
        let max = vals.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let probs: Vec<f32> = vals.iter().map(|v| (v - max).exp()).collect();
        let sum: f32 = probs.iter().sum();
        let mut r = self.next_f32() * sum;
        for (j, p) in probs.iter().enumerate() {
            r -= p;
            if r <= 0.0 {
                return order[j] as i32;
            }
        }
        order[order.len() - 1] as i32
    }
}

impl Sampler {
    /// The reference settings for Turbo.
    pub fn turbo(seed: u64) -> Self {
        Self { temperature: 0.8, top_k: 1000, top_p: 0.95, penalty: 1.2, state: seed }
    }
}

/// Generates speech tokens for `ids`, handing each to `on_token` as it comes (STOP excluded).
/// `on_token` returns false to stop early.
pub fn generate(t3: &T3, cond: &Array, ids: &[i32], s: &mut Sampler, on_token: &mut dyn FnMut(i32) -> Result<bool>) -> Result<()> {
    let text = t3.embed(&t3.text_emb, ids)?;
    let sos = t3.embed(&t3.speech_emb, &[START])?;
    let x = ops::concatenate(&[cond.clone(), text, sos], 1)?;
    let mut cache: Cache = (0..24).map(|_| None).collect();
    let mut pos = x.dim(1);
    let logits = t3.forward(&x, 0, &mut cache)?;
    let mut present = vec![false; 6563];
    present[START as usize] = true;
    let mut lv: Vec<f32> = logits.as_slice::<f32>().to_vec();
    let mut tok = s.pick(&mut lv, &present);
    present = vec![false; 6563];
    present[tok as usize] = true;
    let mut count = 1;
    loop {
        // As the reference does, the first token never ends it (a STOP there is just dropped).
        if tok < START && !on_token(tok)? {
            return Ok(());
        }
        if count >= MAX_GEN {
            return Ok(());
        }
        let x = t3.embed(&t3.speech_emb, &[tok])?;
        let logits = t3.forward(&x, pos, &mut cache)?;
        pos += 1;
        let mut lv: Vec<f32> = logits.as_slice::<f32>().to_vec();
        tok = s.pick(&mut lv, &present);
        count += 1;
        present[tok as usize] = true;
        if tok == STOP {
            return Ok(());
        }
    }
}

/// Chatterbox's text clean-up before tokenizing.
pub fn punc_norm(text: &str) -> String {
    if text.is_empty() {
        return "You need to add some text for me to talk.".into();
    }
    let mut t: String = {
        let mut c = text.chars();
        let f = c.next().unwrap();
        if f.is_lowercase() { f.to_uppercase().chain(c).collect() } else { text.to_string() }
    };
    t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    for (a, b) in [("…", ", "), (":", ","), ("—", "-"), ("–", "-"), (" ,", ","), ("“", "\""), ("”", "\""), ("‘", "'"), ("’", "'")] {
        t = t.replace(a, b);
    }
    let t = t.trim_end_matches(' ').to_string();
    if [".", "!", "?", "-", ","].iter().any(|p| t.ends_with(p)) { t } else { t + "." }
}

