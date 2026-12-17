//! T3: Chatterbox Turbo's text-to-speech-token model (GPT-2 medium), on the GPU through MLX.
//! Checked against the reference implementation: identical tokens with greedy decoding.
use std::path::Path;

use anyhow::{anyhow, Result};
use mlx_rs::fast::{self, ScaledDotProductAttentionMask};
use mlx_rs::ops::indexing::IndexOp;
use mlx_rs::{ops, random, transforms, Array, Dtype};

pub const START: i32 = 6561;
pub const STOP: i32 = 6562;
const NH: i32 = 16;
const HD: i32 = 64;
const D: i32 = 1024;
const MAX_GEN: usize = 1000;

struct Linear {
    w: Array, // (in, out)
    b: Option<Array>,
    /// The weight packed to fewer bits (packed, scales, biases, bits), read instead of `w`.
    q: Option<(Array, Array, Array, i32)>,
}
impl Linear {
    /// Packs the weight to `bits` per value (groups of 64): GPT-2 decoding is limited by how
    /// fast the weights stream from memory, so fewer bytes per token is faster.
    fn pack(&mut self, bits: i32) -> Result<()> {
        let wt = ops::transpose(&self.w)?; // (out, in): groups run along the inputs
        let (w, scales, biases) = ops::quantize(&wt, ops::QuantizeOptions { group_size: Some(64), bits: Some(bits), ..Default::default() })
            .map_err(|e| anyhow!("packing weights: {e}"))?;
        let biases = biases.ok_or_else(|| anyhow!("packing weights: no biases"))?;
        transforms::eval([&w, &scales, &biases])?;
        self.q = Some((w, scales, biases, bits));
        self.w = Array::from_slice(&[0f32], &[1]);
        Ok(())
    }

    fn f(&self, x: &Array) -> Result<Array> {
        let y = match &self.q {
            Some((w, scales, biases, bits)) => ops::quantized_matmul(
                x,
                w,
                scales,
                Some(biases),
                ops::QuantizedMatmulOptions { group_size: Some(64), bits: Some(*bits), transpose: true, ..Default::default() },
            )
            .map_err(|e| anyhow!("{e}"))?,
            None => ops::matmul(x, &self.w)?,
        };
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
            Ok(Linear { w: get(&format!("{p}.weight"))?, b: Some(get(&format!("{p}.bias"))?), q: None })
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
            Ok(Linear { w, b: Some(get(&format!("{p}.bias"))?), q: None })
        };
        // 8 bits by default (WHISP_VOICE_BITS=0 keeps half floats, 4 is smaller still).
        let bits = std::env::var("WHISP_VOICE_BITS").ok().and_then(|v| v.parse::<i32>().ok()).unwrap_or(8);
        if bits > 0 {
            for b in &mut blocks {
                for l in [&mut b.c_attn, &mut b.c_proj, &mut b.fc, &mut b.fc_proj] {
                    l.pack(bits)?;
                }
            }
        }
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
        // Everything is read in now: the speech tokens are made on another thread, and a weight
        // still waiting to be read would be read on this thread's queue, which that one can't use.
        let mut all = vec![&t3.wpe, &t3.text_emb, &t3.speech_emb, &t3.ln_f.w, &t3.ln_f.b];
        for l in [&t3.head, &t3.spkr] {
            all.extend([&l.w].into_iter().chain(l.b.as_ref()));
        }
        for b in &t3.blocks {
            all.extend([&b.ln1.w, &b.ln1.b, &b.ln2.w, &b.ln2.b]);
            for l in [&b.c_attn, &b.c_proj, &b.fc, &b.fc_proj] {
                all.extend([&l.w].into_iter().chain(l.b.as_ref()));
            }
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

/// Sampling settings. The chain (Chatterbox's HF order) runs on the GPU in [`generate`].
pub struct Sampler {
    pub temperature: f32,
    pub top_k: usize,
    pub top_p: f32,
    pub penalty: f32,
    pub seed: u64,
}

impl Sampler {
    /// The reference settings for Turbo.
    pub fn turbo(seed: u64) -> Self {
        Self { temperature: 0.8, top_k: 1000, top_p: 0.95, penalty: 1.2, seed }
    }
}

/// [`Sampler`]'s chain as GPU ops: temperature, top-k, top-p, then the repetition penalty on
/// the survivors, then a draw. Nothing is read back, so the next step can be queued behind it.
struct GpuSampler {
    inv_t: Array,
    penalty: Array,
    tail: Array, // 1 - top_p
    top_k: i32,
    top_p: bool,
    zero: Array,
    inf: Array,
    ninf: Array,
    ids: Array, // (1, V) 0..V
    seed: u64,
    step: u64,
}

impl GpuSampler {
    fn new(s: &Sampler, vocab: i32) -> Result<Self> {
        let t = if s.temperature > 0.0 { s.temperature } else { 1.0 };
        Ok(Self {
            inv_t: Array::from_f32(1.0 / t),
            penalty: Array::from_f32(s.penalty),
            tail: Array::from_f32(1.0 - s.top_p),
            top_k: (s.top_k as i32).clamp(1, vocab),
            top_p: s.top_p < 1.0,
            zero: Array::from_f32(0.0),
            inf: Array::from_f32(f32::INFINITY),
            ninf: Array::from_f32(f32::NEG_INFINITY),
            ids: ops::reshape(&Array::from_iter(0..vocab, &[vocab]), &[1, vocab])?,
            seed: s.seed,
            step: 0,
        })
    }

    /// The (1, V) mask of `tok` (a 1-element token array).
    fn mask(&self, tok: &Array) -> Result<Array> {
        Ok(self.ids.eq(&ops::reshape(&tok.as_dtype(Dtype::Int32)?, &[1, 1])?)?)
    }

    /// logits: (1, V) f32; seen: (1, V) bool. Returns the token as a 1-element array.
    fn pick(&mut self, logits: &Array, seen: &Array) -> Result<Array> {
        let l = ops::multiply(logits, &self.inv_t)?;
        // The top k, ascending (a partial sort, then a sort of those k).
        let top = ops::sort_axis(&mlx_rs::ops::indexing::topk_axis(&l, self.top_k, -1)?, -1)?;
        let mut floor = top.index((.., 0..1));
        if self.top_p && self.top_k > 1 {
            // HF: ascending cumulative <= 1 - top_p is removed (the top one always stays).
            let cum = ops::cumsum(&ops::softmax_axis(&top, -1, None)?, -1, None, None)?;
            floor = ops::select(&cum.le(&self.tail)?, &self.inf, &top)?.min_axis(-1, true)?;
        }
        let l = ops::select(&l.lt(&floor)?, &self.ninf, &l)?;
        let damped = ops::select(&l.lt(&self.zero)?, &ops::multiply(&l, &self.penalty)?, &ops::divide(&l, &self.penalty)?)?;
        let l = ops::select(seen, &damped, &l)?;
        let key = random::key(self.seed.wrapping_add(self.step))?;
        self.step += 1;
        Ok(random::categorical(&l, -1, None, &key)?)
    }
}

/// Generates speech tokens for `ids`, handing each to `on_token` as it comes (STOP excluded).
/// `on_token` returns false to stop early. Each step is queued on the GPU before the token
/// before it is read, so building the next step overlaps the GPU running this one.
pub fn generate(t3: &T3, cond: &Array, ids: &[i32], s: &Sampler, on_token: &mut dyn FnMut(i32) -> Result<bool>) -> Result<()> {
    let text = t3.embed(&t3.text_emb, ids)?;
    let sos = t3.embed(&t3.speech_emb, &[START])?;
    let x = ops::concatenate(&[cond.clone(), text, sos], 1)?;
    let mut cache: Cache = (0..24).map(|_| None).collect();
    let mut pos = x.dim(1);
    let logits = t3.forward(&x, 0, &mut cache)?;
    let mut g = GpuSampler::new(s, logits.dim(-1))?;
    // As the reference does, the first step penalises only START, and later steps everything
    // generated (START no longer counts).
    let start = g.mask(&Array::from_slice(&[START], &[1]))?;
    let mut y = g.pick(&logits, &start)?;
    let mut seen = g.mask(&y)?;
    let step = |y: &Array, seen: &Array, pos: i32, cache: &mut Cache, g: &mut GpuSampler| -> Result<(Array, Array)> {
        let x = ops::expand_dims(&t3.speech_emb.take_axis(&ops::reshape(y, &[1])?, 0)?, 0)?;
        let next = g.pick(&t3.forward(&x, pos, cache)?, seen)?;
        let seen = ops::logical_or(seen, &g.mask(&next)?)?;
        transforms::async_eval([&next, &seen])?;
        Ok((next, seen))
    };
    let mut queued = step(&y, &seen, pos, &mut cache, &mut g)?;
    pos += 1;
    let mut count = 1;
    loop {
        // Read y itself: a conversion would be queued behind the next step and wait for it.
        let tok = match y.dtype() {
            Dtype::Uint32 => y.as_slice::<u32>()[0] as i32,
            _ => y.as_slice::<i32>()[0],
        };
        // The first token never ends it (a STOP there is just dropped).
        if tok == STOP && count > 1 {
            return Ok(());
        }
        if tok < START && !on_token(tok)? {
            return Ok(());
        }
        if count >= MAX_GEN {
            return Ok(());
        }
        (y, seen) = queued;
        queued = step(&y, &seen, pos, &mut cache, &mut g)?;
        pos += 1;
        count += 1;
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

