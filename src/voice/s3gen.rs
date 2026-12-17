//! S3Gen: Chatterbox Turbo's speech-token -> waveform model (meanflow flow + HiFT vocoder),
//! on the GPU through MLX. Checked against the reference implementation: mel and waveform
//! match to 2e-5. Layout is channels-last (1, T, C) everywhere, as MLX convolutions want.
use std::collections::HashMap;
use std::f32::consts::PI;
use std::path::Path;

use anyhow::{anyhow, Result};
use mlx_rs::fast::{self, ScaledDotProductAttentionMask};
use mlx_rs::ops::indexing::IndexOp;
use mlx_rs::{nn, ops, transforms, Array, Dtype};

pub const SR: u32 = 24000;
pub const SIL: i32 = 4299;
pub const VOCAB: i32 = 6561;
pub const UP: i32 = 480; // samples per mel frame: 8 * 5 * 3 * hop 4
const NFFT: usize = 16;
const HOP: usize = 4;

fn f(v: f32) -> Array {
    Array::from_f32(v)
}
fn pad_t(x: &Array, left: i32, right: i32) -> Result<Array> {
    Ok(ops::pad(x, &[(0, 0), (left, right), (0, 0)], None, None)?)
}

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
    eps: f32,
}
impl Norm {
    fn f(&self, x: &Array) -> Result<Array> {
        Ok(fast::layer_norm(x, &self.w, &self.b, self.eps)?)
    }
}
struct Conv {
    w: Array, // (out, k, in)
    b: Option<Array>,
    stride: i32,
    pad: i32,
    dil: i32,
}
impl Conv {
    fn f(&self, x: &Array) -> Result<Array> {
        let y = ops::conv1d(x, &self.w, self.stride, self.pad, self.dil, 1)?;
        Ok(match &self.b {
            Some(b) => ops::add(&y, b)?,
            None => y,
        })
    }
}
struct ConvT {
    w: Array, // (out, k, in)
    b: Array,
    stride: i32,
    pad: i32,
}
impl ConvT {
    fn f(&self, x: &Array) -> Result<Array> {
        let y = ops::conv_transpose1d(x, &self.w, self.stride, self.pad, 1, 0, 1)?;
        Ok(ops::add(&y, &self.b)?)
    }
}

/// Torch-named weights from s3gen_meanflow.safetensors, converted on load.
struct W {
    m: HashMap<String, Array>,
    dtype: Dtype,
    keep: Vec<Array>,
}
impl W {
    fn raw(&mut self, k: &str) -> Result<Array> {
        self.m.remove(k).ok_or_else(|| anyhow!("missing {k}"))
    }
    fn get(&mut self, k: &str) -> Result<Array> {
        let a = self.raw(k)?.as_dtype(self.dtype)?;
        self.keep.push(a.clone());
        Ok(a)
    }
    fn opt(&mut self, k: &str) -> Result<Option<Array>> {
        if self.m.contains_key(k) { Ok(Some(self.get(k)?)) } else { Ok(None) }
    }
    fn linear(&mut self, p: &str) -> Result<Linear> {
        let w = ops::transpose(&self.get(&format!("{p}.weight"))?)?;
        self.keep.push(w.clone());
        Ok(Linear { w, b: self.opt(&format!("{p}.bias"))? })
    }
    fn norm(&mut self, p: &str, eps: f32) -> Result<Norm> {
        Ok(Norm { w: self.get(&format!("{p}.weight"))?, b: self.get(&format!("{p}.bias"))?, eps })
    }
    fn conv(&mut self, p: &str, stride: i32, pad: i32, dil: i32) -> Result<Conv> {
        let w = ops::transpose_axes(&self.get(&format!("{p}.weight"))?, &[0, 2, 1])?;
        self.keep.push(w.clone());
        Ok(Conv { w, b: self.opt(&format!("{p}.bias"))?, stride, pad, dil })
    }
    /// weight_norm: w = g * v / |v| (norm over every axis but 0).
    fn wn(&mut self, p: &str) -> Result<Array> {
        let g = self.raw(&format!("{p}.parametrizations.weight.original0"))?.as_dtype(Dtype::Float32)?;
        let v = self.raw(&format!("{p}.parametrizations.weight.original1"))?.as_dtype(Dtype::Float32)?;
        let n = ops::sqrt(&ops::sum_axes(&ops::square(&v)?, &[1, 2], true)?)?;
        let w = ops::multiply(&g, &ops::divide(&v, &ops::add(&n, &f(1e-12))?)?)?;
        Ok(w.as_dtype(self.dtype)?)
    }
    fn wn_conv(&mut self, p: &str, pad: i32, dil: i32) -> Result<Conv> {
        let w = ops::transpose_axes(&self.wn(p)?, &[0, 2, 1])?;
        self.keep.push(w.clone());
        Ok(Conv { w, b: self.opt(&format!("{p}.bias"))?, stride: 1, pad, dil })
    }
    fn wn_convt(&mut self, p: &str, stride: i32, pad: i32) -> Result<ConvT> {
        let w = ops::transpose_axes(&self.wn(p)?, &[1, 2, 0])?;
        self.keep.push(w.clone());
        Ok(ConvT { w, b: self.get(&format!("{p}.bias"))?, stride, pad })
    }
}

// ---------------------------------------------------------------- encoder

/// ESPnet relative positions for length t: rows for p = t-1 .. -(t-1).
fn rel_pos(t: i32, d: usize) -> Array {
    let n = (2 * t - 1) as usize;
    let mut v = vec![0f32; n * d];
    let k = 10000f32.ln() / d as f32;
    for i in 0..n {
        let p = (t - 1 - i as i32) as f32;
        for j in 0..d / 2 {
            let div = (-((2 * j) as f32) * k).exp();
            let a = p * div;
            v[i * d + 2 * j] = (a as f64).sin() as f32;
            v[i * d + 2 * j + 1] = (a as f64).cos() as f32;
        }
    }
    Array::from_slice(&v, &[1, n as i32, d as i32])
}

struct RelAttn {
    q: Linear,
    k: Linear,
    v: Linear,
    out: Linear,
    pos: Linear,
    bu: Array,
    bv: Array,
}
impl RelAttn {
    fn f(&self, x: &Array, pos: &Array) -> Result<Array> {
        let t = x.dim(1);
        let heads = |a: Array, n: i32| -> Result<Array> { Ok(ops::reshape(&a, &[1, n, 8, 64])?) };
        let tr = |a: &Array| -> Result<Array> { Ok(ops::transpose_axes(a, &[0, 2, 1, 3])?) };
        let q = heads(self.q.f(x)?, t)?;
        let k = tr(&heads(self.k.f(x)?, t)?)?;
        let v = tr(&heads(self.v.f(x)?, t)?)?;
        let p = tr(&heads(self.pos.f(pos)?, 2 * t - 1)?)?;
        let qu = tr(&ops::add(&q, &self.bu)?)?;
        let qv = tr(&ops::add(&q, &self.bv)?)?;
        let ac = ops::matmul(&qu, &ops::transpose_axes(&k, &[0, 1, 3, 2])?)?;
        let bd = ops::matmul(&qv, &ops::transpose_axes(&p, &[0, 1, 3, 2])?)?;
        // rel_shift: (t, 2t-1) -> (t, t)
        let z = ops::zeros::<f32>(&[1, 8, t, 1])?.as_dtype(bd.dtype())?;
        let bd = ops::concatenate(&[z, bd], -1)?;
        let bd = ops::reshape(&bd, &[1, 8, 2 * t, t])?;
        let bd = bd.index((.., .., 1.., ..));
        let bd = ops::reshape(&bd, &[1, 8, t, 2 * t - 1])?;
        let bd = bd.index((.., .., .., ..t));
        let scores = ops::multiply(&ops::add(&ac, &bd)?, &f(0.125))?;
        let attn = ops::softmax_axis(&scores.as_dtype(Dtype::Float32)?, -1, None)?.as_dtype(v.dtype())?;
        let o = ops::matmul(&attn, &v)?;
        let o = ops::reshape(&ops::transpose_axes(&o, &[0, 2, 1, 3])?, &[1, t, 512])?;
        self.out.f(&o)
    }
}
struct ConfLayer {
    norm_mha: Norm,
    attn: RelAttn,
    norm_ff: Norm,
    w1: Linear,
    w2: Linear,
}
impl ConfLayer {
    fn load(w: &mut W, p: &str) -> Result<Self> {
        Ok(ConfLayer {
            norm_mha: w.norm(&format!("{p}.norm_mha"), 1e-12)?,
            attn: RelAttn {
                q: w.linear(&format!("{p}.self_attn.linear_q"))?,
                k: w.linear(&format!("{p}.self_attn.linear_k"))?,
                v: w.linear(&format!("{p}.self_attn.linear_v"))?,
                out: w.linear(&format!("{p}.self_attn.linear_out"))?,
                pos: w.linear(&format!("{p}.self_attn.linear_pos"))?,
                bu: w.get(&format!("{p}.self_attn.pos_bias_u"))?,
                bv: w.get(&format!("{p}.self_attn.pos_bias_v"))?,
            },
            norm_ff: w.norm(&format!("{p}.norm_ff"), 1e-12)?,
            w1: w.linear(&format!("{p}.feed_forward.w_1"))?,
            w2: w.linear(&format!("{p}.feed_forward.w_2"))?,
        })
    }
    fn f(&self, x: &Array, pos: &Array) -> Result<Array> {
        let x = ops::add(x, &self.attn.f(&self.norm_mha.f(x)?, pos)?)?;
        let h = self.w2.f(&nn::silu(&self.w1.f(&self.norm_ff.f(&x)?)?)?)?;
        Ok(ops::add(&x, &h)?)
    }
}
struct Encoder {
    embed_lin: Linear,
    embed_norm: Norm,
    pre1: Conv,
    pre2: Conv,
    layers: Vec<ConfLayer>,
    up_conv: Conv,
    up_lin: Linear,
    up_norm: Norm,
    up_layers: Vec<ConfLayer>,
    after_norm: Norm,
}
impl Encoder {
    fn load(w: &mut W) -> Result<Self> {
        let p = "flow.encoder";
        Ok(Encoder {
            embed_lin: w.linear(&format!("{p}.embed.out.0"))?,
            embed_norm: w.norm(&format!("{p}.embed.out.1"), 1e-5)?,
            pre1: w.conv(&format!("{p}.pre_lookahead_layer.conv1"), 1, 0, 1)?,
            pre2: w.conv(&format!("{p}.pre_lookahead_layer.conv2"), 1, 0, 1)?,
            layers: (0..6).map(|i| ConfLayer::load(w, &format!("{p}.encoders.{i}"))).collect::<Result<_>>()?,
            up_conv: w.conv(&format!("{p}.up_layer.conv"), 1, 0, 1)?,
            up_lin: w.linear(&format!("{p}.up_embed.out.0"))?,
            up_norm: w.norm(&format!("{p}.up_embed.out.1"), 1e-5)?,
            up_layers: (0..4).map(|i| ConfLayer::load(w, &format!("{p}.up_encoders.{i}"))).collect::<Result<_>>()?,
            after_norm: w.norm(&format!("{p}.after_norm"), 1e-5)?,
        })
    }
    fn f(&self, xs: &Array) -> Result<Array> {
        let scale = f((512f32).sqrt());
        let n = xs.dim(1);
        let mut x = ops::multiply(&self.embed_norm.f(&self.embed_lin.f(xs)?)?, &scale)?;
        let pos = rel_pos(n, 512).as_dtype(x.dtype())?;
        let y = nn::leaky_relu(&self.pre1.f(&pad_t(&x, 0, 3)?)?, 0.01)?;
        let y = self.pre2.f(&pad_t(&y, 2, 0)?)?;
        x = ops::add(&x, &y)?;
        for l in &self.layers {
            x = l.f(&x, &pos)?;
        }
        let x = Array::repeat_axis::<f32>(&x, 2, 1)?;
        let x = self.up_conv.f(&pad_t(&x, 4, 0)?)?;
        let mut x = ops::multiply(&self.up_norm.f(&self.up_lin.f(&x)?)?, &scale)?;
        let pos = rel_pos(2 * n, 512).as_dtype(x.dtype())?;
        for l in &self.up_layers {
            x = l.f(&x, &pos)?;
        }
        self.after_norm.f(&x)
    }
}

// ---------------------------------------------------------------- decoder (meanflow U-Net)

struct CausalBlock {
    conv: Conv,
    norm: Norm,
}
impl CausalBlock {
    fn load(w: &mut W, p: &str) -> Result<Self> {
        Ok(CausalBlock { conv: w.conv(&format!("{p}.block.0"), 1, 0, 1)?, norm: w.norm(&format!("{p}.block.2"), 1e-5)? })
    }
    fn f(&self, x: &Array) -> Result<Array> {
        Ok(nn::mish(&self.norm.f(&self.conv.f(&pad_t(x, 2, 0)?)?)?)?)
    }
}
struct Resnet {
    b1: CausalBlock,
    b2: CausalBlock,
    mlp: Linear,
    res: Conv,
}
impl Resnet {
    fn load(w: &mut W, p: &str) -> Result<Self> {
        Ok(Resnet {
            b1: CausalBlock::load(w, &format!("{p}.block1"))?,
            b2: CausalBlock::load(w, &format!("{p}.block2"))?,
            mlp: w.linear(&format!("{p}.mlp.1"))?,
            res: w.conv(&format!("{p}.res_conv"), 1, 0, 1)?,
        })
    }
    fn f(&self, x: &Array, temb: &Array) -> Result<Array> {
        let h = self.b1.f(x)?;
        let m = self.mlp.f(&nn::mish(temb)?)?;
        let h = ops::add(&h, &ops::expand_dims(&m, 1)?)?;
        let h = self.b2.f(&h)?;
        Ok(ops::add(&h, &self.res.f(x)?)?)
    }
}
struct Tfm {
    norm1: Norm,
    q: Linear,
    k: Linear,
    v: Linear,
    out: Linear,
    norm3: Norm,
    ff_in: Linear,
    ff_out: Linear,
}
impl Tfm {
    fn load(w: &mut W, p: &str) -> Result<Self> {
        Ok(Tfm {
            norm1: w.norm(&format!("{p}.norm1"), 1e-5)?,
            q: w.linear(&format!("{p}.attn1.to_q"))?,
            k: w.linear(&format!("{p}.attn1.to_k"))?,
            v: w.linear(&format!("{p}.attn1.to_v"))?,
            out: w.linear(&format!("{p}.attn1.to_out.0"))?,
            norm3: w.norm(&format!("{p}.norm3"), 1e-5)?,
            ff_in: w.linear(&format!("{p}.ff.net.0.proj"))?,
            ff_out: w.linear(&format!("{p}.ff.net.2"))?,
        })
    }
    fn f(&self, x: &Array) -> Result<Array> {
        let t = x.dim(1);
        let n = self.norm1.f(x)?;
        let heads = |a: Array| -> Result<Array> {
            Ok(ops::transpose_axes(&ops::reshape(&a, &[1, t, 8, 64])?, &[0, 2, 1, 3])?)
        };
        let q = heads(self.q.f(&n)?)?;
        let k = heads(self.k.f(&n)?)?;
        let v = heads(self.v.f(&n)?)?;
        let none: Option<ScaledDotProductAttentionMask> = None;
        let o = fast::scaled_dot_product_attention(&q, &k, &v, 0.125, none, None)?;
        let o = ops::reshape(&ops::transpose_axes(&o, &[0, 2, 1, 3])?, &[1, t, 512])?;
        let x = ops::add(x, &self.out.f(&o)?)?;
        let h = self.ff_out.f(&nn::gelu(&self.ff_in.f(&self.norm3.f(&x)?)?)?)?;
        Ok(ops::add(&x, &h)?)
    }
}
struct Stage {
    res: Resnet,
    tfs: Vec<Tfm>,
}
impl Stage {
    fn load(w: &mut W, p: &str) -> Result<Self> {
        Ok(Stage {
            res: Resnet::load(w, &format!("{p}.0"))?,
            tfs: (0..4).map(|j| Tfm::load(w, &format!("{p}.1.{j}"))).collect::<Result<_>>()?,
        })
    }
    fn f(&self, x: &Array, temb: &Array) -> Result<Array> {
        let mut h = self.res.f(x, temb)?;
        for t in &self.tfs {
            h = t.f(&h)?;
        }
        Ok(h)
    }
}
struct Estimator {
    t1: Linear,
    t2: Linear,
    mixer: Linear,
    down: Stage,
    down_conv: Conv,
    mids: Vec<Stage>,
    up: Stage,
    up_conv: Conv,
    final_block: CausalBlock,
    final_proj: Conv,
}
impl Estimator {
    fn load(w: &mut W) -> Result<Self> {
        let p = "flow.decoder.estimator";
        Ok(Estimator {
            t1: w.linear(&format!("{p}.time_mlp.linear_1"))?,
            t2: w.linear(&format!("{p}.time_mlp.linear_2"))?,
            mixer: w.linear(&format!("{p}.time_embed_mixer"))?,
            down: Stage::load(w, &format!("{p}.down_blocks.0"))?,
            down_conv: w.conv(&format!("{p}.down_blocks.0.2"), 1, 0, 1)?,
            mids: (0..12).map(|i| Stage::load(w, &format!("{p}.mid_blocks.{i}"))).collect::<Result<_>>()?,
            up: Stage::load(w, &format!("{p}.up_blocks.0"))?,
            up_conv: w.conv(&format!("{p}.up_blocks.0.2"), 1, 0, 1)?,
            final_block: CausalBlock::load(w, &format!("{p}.final_block"))?,
            final_proj: w.conv(&format!("{p}.final_proj"), 1, 0, 1)?,
        })
    }
    fn time(&self, t: f32, dtype: Dtype) -> Result<Array> {
        let half = 160;
        let k = 10000f32.ln() / (half - 1) as f32;
        let mut v = vec![0f32; 320];
        for i in 0..half {
            let a = 1000.0 * t * (-(i as f32) * k).exp();
            v[i] = a.sin();
            v[half + i] = a.cos();
        }
        let e = Array::from_slice(&v, &[1, 320]).as_dtype(dtype)?;
        self.t2.f(&nn::silu(&self.t1.f(&e)?)?)
    }
    fn f(&self, x: &Array, mu: &Array, spk: &Array, cond: &Array, t: f32, r: f32) -> Result<Array> {
        let dt = x.dtype();
        let temb = ops::concatenate(&[self.time(t, dt)?, self.time(r, dt)?], -1)?;
        let temb = self.mixer.f(&temb)?;
        let n = x.dim(1);
        let spk = ops::broadcast_to(&ops::reshape(spk, &[1, 1, 80])?, &[1, n, 80])?;
        let h = ops::concatenate(&[x.clone(), mu.clone(), spk, cond.clone()], -1)?;
        let h = self.down.f(&h, &temb)?;
        let skip = h.clone();
        let mut h = self.down_conv.f(&pad_t(&h, 2, 0)?)?;
        for m in &self.mids {
            h = m.f(&h, &temb)?;
        }
        let h = ops::concatenate(&[h.index((.., ..skip.dim(1), ..)), skip], -1)?;
        let h = self.up.f(&h, &temb)?;
        let h = self.up_conv.f(&pad_t(&h, 2, 0)?)?;
        let h = self.final_block.f(&h)?;
        self.final_proj.f(&h)
    }
}

struct Flow {
    embed: Array,
    spk_affine: Linear,
    encoder: Encoder,
    proj: Linear,
    est: Estimator,
}
impl Flow {
    fn load(w: &mut W) -> Result<Self> {
        Ok(Flow {
            embed: w.get("flow.input_embedding.weight")?,
            spk_affine: w.linear("flow.spk_embed_affine_layer")?,
            encoder: Encoder::load(w)?,
            proj: w.linear("flow.encoder_proj")?,
            est: Estimator::load(w)?,
        })
    }
    /// tokens -> mel (1, F, 80). `noise` covers prompt + new frames, (1, 2N, 80).
    fn f(&self, conds: &HashMap<String, Array>, tokens: &[i32], noise: &Array, dtype: Dtype) -> Result<Array> {
        let emb = conds["gen.embedding"].as_dtype(dtype)?;
        let nrm = ops::sqrt(&ops::sum_axis(&ops::square(&emb)?, 1, true)?)?;
        let emb = ops::divide(&emb, &ops::add(&nrm, &f(1e-8))?)?;
        let spk = self.spk_affine.f(&emb)?;
        let mut ids: Vec<i32> = conds["gen.prompt_token"].as_slice::<i32>().to_vec();
        ids.extend(tokens.iter().map(|&t| t.clamp(0, VOCAB - 1)));
        let idx = Array::from_slice(&ids, &[ids.len() as i32]);
        let x = ops::expand_dims(&self.embed.take_axis(&idx, 0)?, 0)?;
        let enc = self.encoder.f(&x)?;
        let mu = self.proj.f(&enc)?;
        let prompt_feat = conds["gen.prompt_feat"].as_dtype(dtype)?;
        let l1 = prompt_feat.dim(1);
        let total = mu.dim(1);
        let cond = ops::concatenate(&[prompt_feat, ops::zeros::<f32>(&[1, total - l1, 80])?.as_dtype(dtype)?], 1)?;
        let mut z = noise.index((.., ..total, ..)).as_dtype(dtype)?;
        for (t, r) in [(0.0f32, 0.5f32), (0.5, 1.0)] {
            let v = self.est.f(&z, &mu, &spk, &cond, t, r)?;
            z = ops::add(&z, &ops::multiply(&v, &f(r - t))?)?;
        }
        let mel = z.index((.., l1.., ..)).as_dtype(Dtype::Float32)?;
        Ok(mel)
    }
}

// ---------------------------------------------------------------- HiFT vocoder

struct ResBlock {
    c1: Vec<Conv>,
    c2: Vec<Conv>,
    a1: Vec<Array>,
    a2: Vec<Array>,
}
fn snake(x: &Array, alpha: &Array) -> Result<Array> {
    let inv = ops::divide(&f(1.0), &ops::add(alpha, &f(1e-9))?)?;
    let s = ops::square(&ops::sin(&ops::multiply(x, alpha)?)?)?;
    Ok(ops::add(x, &ops::multiply(&inv, &s)?)?)
}
impl ResBlock {
    fn load(w: &mut W, p: &str, k: i32) -> Result<Self> {
        let mut r = ResBlock { c1: vec![], c2: vec![], a1: vec![], a2: vec![] };
        for (i, d) in [1, 3, 5].into_iter().enumerate() {
            r.c1.push(w.wn_conv(&format!("{p}.convs1.{i}"), (k * d - d) / 2, d)?);
            r.c2.push(w.wn_conv(&format!("{p}.convs2.{i}"), (k - 1) / 2, 1)?);
            r.a1.push(w.get(&format!("{p}.activations1.{i}.alpha"))?);
            r.a2.push(w.get(&format!("{p}.activations2.{i}.alpha"))?);
        }
        Ok(r)
    }
    fn f(&self, x: &Array) -> Result<Array> {
        let mut x = x.clone();
        for i in 0..3 {
            let t = self.c1[i].f(&snake(&x, &self.a1[i])?)?;
            let t = self.c2[i].f(&snake(&t, &self.a2[i])?)?;
            x = ops::add(&x, &t)?;
        }
        Ok(x)
    }
}
struct Hift {
    f0: Vec<Conv>,
    cls: Linear,
    l_lin: Linear,
    conv_pre: Conv,
    ups: Vec<ConvT>,
    sdowns: Vec<Conv>,
    sres: Vec<ResBlock>,
    res: Vec<ResBlock>,
    conv_post: Conv,
    stft: Array,  // (16, 18): windowed rfft, real then imag
    istft: Array, // (18, 16): irfft then window
}
fn hann() -> Vec<f32> {
    (0..NFFT).map(|n| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / NFFT as f64).cos()) as f32).collect()
}
impl Hift {
    fn load(w: &mut W) -> Result<Self> {
        let p = "mel2wav";
        let f0 = [0, 2, 4, 6, 8]
            .iter()
            .map(|i| w.wn_conv(&format!("{p}.f0_predictor.condnet.{i}"), 1, 1))
            .collect::<Result<_>>()?;
        let ups = [(16, 8), (11, 5), (7, 3)]
            .iter()
            .enumerate()
            .map(|(i, &(k, u))| w.wn_convt(&format!("{p}.ups.{i}"), u, (k - u) / 2))
            .collect::<Result<_>>()?;
        // source downsampling: cumulative rates [15, 3, 1]
        let sdowns = vec![
            w.conv(&format!("{p}.source_downs.0"), 15, 7, 1)?,
            w.conv(&format!("{p}.source_downs.1"), 3, 1, 1)?,
            w.conv(&format!("{p}.source_downs.2"), 1, 0, 1)?,
        ];
        let sres = [7, 7, 11]
            .iter()
            .enumerate()
            .map(|(i, &k)| ResBlock::load(w, &format!("{p}.source_resblocks.{i}"), k))
            .collect::<Result<_>>()?;
        let mut res = vec![];
        for i in 0..9 {
            res.push(ResBlock::load(w, &format!("{p}.resblocks.{i}"), [3, 7, 11][i % 3])?);
        }
        let win = hann();
        let mut st = vec![0f32; NFFT * 18];
        let mut ist = vec![0f32; 18 * NFFT];
        for n in 0..NFFT {
            for k in 0..9 {
                let a = 2.0 * std::f64::consts::PI * (k * n) as f64 / NFFT as f64;
                st[n * 18 + k] = (win[n] as f64 * a.cos()) as f32;
                st[n * 18 + 9 + k] = (-(win[n] as f64) * a.sin()) as f32;
                let c = if k == 0 || k == 8 { 1.0 } else { 2.0 } / NFFT as f64;
                ist[k * NFFT + n] = (c * a.cos() * win[n] as f64) as f32;
                ist[(9 + k) * NFFT + n] = (-c * a.sin() * win[n] as f64) as f32;
            }
        }
        Ok(Hift {
            f0,
            cls: w.linear(&format!("{p}.f0_predictor.classifier"))?,
            l_lin: w.linear(&format!("{p}.m_source.l_linear"))?,
            conv_pre: w.wn_conv(&format!("{p}.conv_pre"), 3, 1)?,
            ups,
            sdowns,
            sres,
            res,
            conv_post: w.wn_conv(&format!("{p}.conv_post"), 3, 1)?,
            stft: Array::from_slice(&st, &[NFFT as i32, 18]),
            istft: Array::from_slice(&ist, &[18, NFFT as i32]),
        })
    }
    fn f0(&self, mel: &Array) -> Result<Array> {
        let mut x = mel.clone();
        for c in &self.f0 {
            x = nn::elu(&c.f(&x)?, 1.0)?;
        }
        Ok(ops::abs(&self.cls.f(&x)?)?)
    }
    /// Harmonic source (1, L): 9 harmonics of f0, noise where unvoiced.
    /// `noise` is (1, >= L, 9) and `phase` (1, 1, 9), both fixed per sentence so a re-run on a
    /// longer mel reproduces the samples already played.
    fn source(&self, f0: &Array, noise: &Array, phase: &Array) -> Result<Array> {
        let f0u = Array::repeat_axis::<f32>(f0, UP, 1)?; // (1, L, 1)
        let l = f0u.dim(1);
        let harm: Vec<f32> = (1..=9).map(|i| i as f32 / SR as f32).collect();
        let fmat = ops::multiply(&f0u, &Array::from_slice(&harm, &[1, 1, 9]))?;
        let theta = ops::multiply(&ops::remainder(&ops::cumsum(&fmat, 1, None, None)?, &f(1.0))?, &f(2.0 * PI))?;
        let noise = noise.index((.., ..l, ..));
        let sine = ops::multiply(&ops::sin(&ops::add(&theta, phase)?)?, &f(0.1))?;
        let uv = f0u.gt(&f(10.0))?.as_dtype(Dtype::Float32)?;
        let amp = ops::add(&ops::multiply(&uv, &f(0.003))?, &ops::multiply(&ops::subtract(&f(1.0), &uv)?, &f(0.1 / 3.0))?)?;
        let sine = ops::add(&ops::multiply(&sine, &uv)?, &ops::multiply(&amp, &noise)?)?;
        let s = ops::tanh(&self.l_lin.f(&sine)?)?;
        Ok(ops::reshape(&s, &[1, l])?)
    }
    fn wav(&self, mel: &Array, noise: &Array, phase: &Array) -> Result<Array> {
        let f0 = self.f0(mel)?;
        let s = self.source(&f0, noise, phase)?;
        let l = s.dim(1) as i64;
        // STFT (reflect pad 8, hop 4) as a gather + matmul
        let nf = (l / HOP as i64 + 1) as usize;
        let mut idx = Vec::with_capacity(nf * NFFT);
        for fr in 0..nf as i64 {
            for n in 0..NFFT as i64 {
                let mut p = fr * HOP as i64 + n - (NFFT / 2) as i64;
                if p < 0 {
                    p = -p;
                }
                if p >= l {
                    p = 2 * (l - 1) - p;
                }
                idx.push(p as i32);
            }
        }
        let idx = Array::from_slice(&idx, &[(nf * NFFT) as i32]);
        let frames = ops::reshape(&s.take_axis(&idx, 1)?, &[1, nf as i32, NFFT as i32])?;
        let spec = ops::matmul(&frames, &self.stft)?; // (1, nf, 18)

        let mut x = self.conv_pre.f(mel)?;
        for i in 0..3 {
            x = nn::leaky_relu(&x, 0.1)?;
            x = self.ups[i].f(&x)?;
            if i == 2 {
                x = ops::concatenate(&[x.index((.., ..1, ..)), x.clone()], 1)?;
            }
            let si = self.sres[i].f(&self.sdowns[i].f(&spec)?)?;
            x = ops::add(&x, &si)?;
            let mut xs = self.res[3 * i].f(&x)?;
            for j in 1..3 {
                xs = ops::add(&xs, &self.res[3 * i + j].f(&x)?)?;
            }
            x = ops::divide(&xs, &f(3.0))?;
        }
        x = nn::leaky_relu(&x, 0.1)?;
        let x = self.conv_post.f(&x)?; // (1, nf, 18)
        let mag = ops::minimum(&ops::exp(&x.index((.., .., ..9)))?, &f(100.0))?;
        let ph = ops::sin(&x.index((.., .., 9..)))?;
        let re = ops::multiply(&mag, &ops::cos(&ph)?)?;
        let im = ops::multiply(&mag, &ops::sin(&ph)?)?;
        let frames = ops::matmul(&ops::concatenate(&[re, im], -1)?, &self.istft)?; // (1, nf, 16)
        // overlap-add with hop 4: 4 shifted copies of the 4 chunks of each frame
        let fr = ops::reshape(&frames, &[1, nf as i32, 4, 4])?;
        let mut acc: Option<Array> = None;
        for c in 0..4 {
            let part = ops::pad(&fr.index((.., .., c, ..)), &[(0, 0), (c, 3 - c), (0, 0)], None, None)?;
            acc = Some(match acc {
                Some(a) => ops::add(&a, &part)?,
                None => part,
            });
        }
        let out_len = (nf - 1) * HOP + NFFT;
        let out = ops::reshape(&acc.unwrap(), &[1, out_len as i32])?;
        let win = hann();
        let mut norm = vec![0f32; out_len];
        for fr in 0..nf {
            for n in 0..NFFT {
                norm[fr * HOP + n] += win[n] * win[n];
            }
        }
        let norm: Vec<f32> = norm.into_iter().map(|v| v.max(1e-8)).collect();
        let out = ops::divide(&out, &Array::from_slice(&norm, &[1, out_len as i32]))?;
        let out = out.index((.., (NFFT / 2) as i32..(out_len - NFFT / 2) as i32));
        let out = ops::maximum(&ops::minimum(&out, &f(0.99))?, &f(-0.99))?;
        Ok(out)
    }
}


/// Fade the first 40 ms in (20 ms silent, 20 ms cosine), as the reference does.
pub fn trim_fade(wav: &mut [f32]) {
    let n = (SR / 50) as usize;
    for (i, s) in wav.iter_mut().enumerate().take(2 * n) {
        if i < n {
            *s = 0.0;
        } else {
            let j = (i - n) as f32 / (n - 1) as f32;
            *s *= ((PI * (1.0 - j)).cos() + 1.0) / 2.0;
        }
    }
}

/// The loaded model. Speaker conditioning comes from conds.pt (`gen.*` entries).
pub struct S3Gen {
    flow: Flow,
    hift: Hift,
    pub dtype: Dtype,
}

impl S3Gen {
    pub fn load(path: &Path, dtype: Dtype) -> Result<Self> {
        let mut w = W { m: Array::load_safetensors(path)?, dtype, keep: vec![] };
        let flow = Flow::load(&mut w)?;
        let hift = Hift::load(&mut w)?;
        transforms::eval(w.keep.iter())?;
        Ok(S3Gen { flow, hift, dtype })
    }
    /// Speech tokens -> mel (1, 2 * tokens, 80) in f32. `noise` is (1, >= 2 * (250 + tokens), 80).
    pub fn mel(&self, conds: &HashMap<String, Array>, tokens: &[i32], noise: &Array) -> Result<Array> {
        self.flow.f(conds, tokens, noise, self.dtype)
    }
    /// Mel (1, F, 80) -> waveform (1, F * 480) in f32, clipped to +-0.99.
    pub fn wav(&self, mel: &Array, noise: &Array, phase: &Array) -> Result<Array> {
        Ok(self.hift.wav(&mel.as_dtype(self.dtype)?, noise, phase)?.as_dtype(Dtype::Float32)?)
    }
}
