//! Reads the tensors out of a PyTorch `.pt` file (a zip holding a pickle and raw storages),
//! without Python. Only what `torch.save` of nested dicts of tensors produces is understood;
//! anything else in the pickle is kept as an opaque value and ignored.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dtype {
    F32,
    F64,
    F16,
    I64,
    I32,
}

impl Dtype {
    fn size(self) -> usize {
        match self {
            Dtype::F32 | Dtype::I32 => 4,
            Dtype::F64 | Dtype::I64 => 8,
            Dtype::F16 => 2,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Tensor {
    pub dtype: Dtype,
    pub shape: Vec<usize>,
    /// Little-endian element bytes, row-major.
    pub bytes: Vec<u8>,
}

impl Tensor {
    pub fn to_f32(&self) -> Vec<f32> {
        let b = &self.bytes;
        match self.dtype {
            Dtype::F32 => b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
            Dtype::F64 => b.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap_or([0; 8])) as f32).collect(),
            Dtype::F16 => b.chunks_exact(2).map(|c| f16_to_f32(u16::from_le_bytes([c[0], c[1]]))).collect(),
            Dtype::I64 => b.chunks_exact(8).map(|c| i64::from_le_bytes(c.try_into().unwrap_or([0; 8])) as f32).collect(),
            Dtype::I32 => b.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32).collect(),
        }
    }

    pub fn to_i32(&self) -> Vec<i32> {
        let b = &self.bytes;
        match self.dtype {
            Dtype::I64 => b.chunks_exact(8).map(|c| i64::from_le_bytes(c.try_into().unwrap_or([0; 8])) as i32).collect(),
            Dtype::I32 => b.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
            _ => self.to_f32().into_iter().map(|v| v as i32).collect(),
        }
    }
}

pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) as u32) << 31;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = match (exp, man) {
        (0, 0) => sign,
        (0, m) => {
            // subnormal: renormalise
            let mut e = 127 - 15 + 1;
            let mut m = m;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | ((e as u32) << 23) | ((m & 0x3ff) << 13)
        }
        (0x1f, m) => sign | 0x7f80_0000 | (m << 13),
        (e, m) => sign | ((e + 127 - 15) << 23) | (m << 13),
    };
    f32::from_bits(bits)
}

/// Every tensor in the file, keyed by its path through the nested dicts ("t3.speaker_emb").
pub fn load(path: &Path) -> Result<HashMap<String, Tensor>> {
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&data).with_context(|| format!("reading {}", path.display()))
}

pub fn parse(data: &[u8]) -> Result<HashMap<String, Tensor>> {
    let files = zip_entries(data)?;
    let (pkl_name, pkl) = files
        .iter()
        .find(|(n, _)| n.ends_with("data.pkl"))
        .ok_or_else(|| anyhow!("no data.pkl inside"))?;
    let prefix = pkl_name.trim_end_matches("data.pkl");
    let root = Unpickler::new(pkl).run()?;
    let mut out = HashMap::new();
    flatten(&root, "", &mut |key, t: &TensorRef| {
        let name = format!("{prefix}data/{}", t.key);
        let raw = files.iter().find(|(n, _)| *n == name).map(|(_, b)| *b).ok_or_else(|| anyhow!("missing storage {name}"))?;
        let es = t.dtype.size();
        let n: usize = t.shape.iter().product();
        let row_major = {
            let mut want = 1usize;
            let mut ok = t.stride.len() == t.shape.len();
            for (i, &dim) in t.shape.iter().enumerate().rev() {
                ok &= dim <= 1 || t.stride.get(i).copied() == Some(want);
                want *= dim;
            }
            ok
        };
        let bytes = if row_major {
            let start = t.offset * es;
            raw.get(start..start + n * es).ok_or_else(|| anyhow!("{key}: storage too short"))?.to_vec()
        } else {
            // A view (say a transpose): gather the elements in row-major order.
            if t.stride.len() != t.shape.len() {
                bail!("{key}: shape and stride don't match");
            }
            let mut bytes = Vec::with_capacity(n * es);
            let mut idx = vec![0usize; t.shape.len()];
            for _ in 0..n {
                let at = t.offset + idx.iter().zip(&t.stride).map(|(i, s)| i * s).sum::<usize>();
                bytes.extend_from_slice(raw.get(at * es..(at + 1) * es).ok_or_else(|| anyhow!("{key}: storage too short"))?);
                for d in (0..idx.len()).rev() {
                    idx[d] += 1;
                    if idx[d] < t.shape[d] {
                        break;
                    }
                    idx[d] = 0;
                }
            }
            bytes
        };
        out.insert(key.to_owned(), Tensor { dtype: t.dtype, shape: t.shape.clone(), bytes });
        Ok(())
    })?;
    Ok(out)
}

fn flatten(v: &Value, prefix: &str, f: &mut dyn FnMut(&str, &TensorRef) -> Result<()>) -> Result<()> {
    match v {
        Value::Dict(items) => {
            for (k, v) in items {
                if let Value::Str(k) = k {
                    let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                    flatten(v, &key, f)?;
                }
            }
            Ok(())
        }
        Value::Tensor(t) => f(prefix, t),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------- zip (stored entries only)

fn u16_at(d: &[u8], i: usize) -> Result<usize> {
    d.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(|| anyhow!("zip truncated"))
}
fn u32_at(d: &[u8], i: usize) -> Result<usize> {
    d.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or_else(|| anyhow!("zip truncated"))
}

fn zip_entries(d: &[u8]) -> Result<Vec<(String, &[u8])>> {
    let from = d.len().saturating_sub(65_557);
    let eocd = (from..d.len().saturating_sub(21))
        .rev()
        .find(|&i| d[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or_else(|| anyhow!("not a zip file"))?;
    let count = u16_at(d, eocd + 10)?;
    let mut p = u32_at(d, eocd + 16)?;
    if p == 0xffff_ffff {
        bail!("zip64 files are not supported");
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if d.get(p..p + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
            bail!("bad zip directory");
        }
        let method = u16_at(d, p + 10)?;
        let size = u32_at(d, p + 20)?;
        let name_len = u16_at(d, p + 28)?;
        let extra_len = u16_at(d, p + 30)?;
        let comment_len = u16_at(d, p + 32)?;
        let local = u32_at(d, p + 42)?;
        let name = String::from_utf8_lossy(d.get(p + 46..p + 46 + name_len).ok_or_else(|| anyhow!("zip truncated"))?).into_owned();
        p += 46 + name_len + extra_len + comment_len;
        if method != 0 {
            bail!("{name} is compressed; only stored entries are supported");
        }
        if d.get(local..local + 4) != Some(&[0x50, 0x4b, 0x03, 0x04]) {
            bail!("bad zip entry {name}");
        }
        let start = local + 30 + u16_at(d, local + 26)? + u16_at(d, local + 28)?;
        let body = d.get(start..start + size).ok_or_else(|| anyhow!("zip truncated at {name}"))?;
        out.push((name, body));
    }
    Ok(out)
}

// ---------------------------------------------------------------- pickle

#[derive(Debug, Clone)]
struct TensorRef {
    key: String,
    dtype: Dtype,
    offset: usize,
    shape: Vec<usize>,
    stride: Vec<usize>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // the pickle's floats are parsed but never needed
enum Value {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Tuple(Vec<Value>),
    List(Vec<Value>),
    Dict(Vec<(Value, Value)>),
    Global(String),
    Storage(String, Dtype),
    Tensor(TensorRef),
    Mark,
    Other,
}

impl Value {
    fn int(&self) -> Result<i64> {
        match self {
            Value::Int(i) => Ok(*i),
            Value::Bool(b) => Ok(*b as i64),
            other => bail!("expected an integer, found {other:?}"),
        }
    }
    fn ints(&self) -> Result<Vec<usize>> {
        match self {
            Value::Tuple(v) | Value::List(v) => v.iter().map(|x| Ok(x.int()? as usize)).collect(),
            other => bail!("expected a tuple of integers, found {other:?}"),
        }
    }
}

struct Unpickler<'a> {
    d: &'a [u8],
    p: usize,
    stack: Vec<Value>,
    memo: HashMap<usize, Value>,
}

impl<'a> Unpickler<'a> {
    fn new(d: &'a [u8]) -> Self {
        Self { d, p: 0, stack: Vec::new(), memo: HashMap::new() }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self.d.get(self.p..self.p + n).ok_or_else(|| anyhow!("pickle truncated"))?;
        self.p += n;
        Ok(s)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<usize> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
    fn line(&mut self) -> Result<String> {
        let rest = &self.d[self.p..];
        let n = rest.iter().position(|&c| c == b'\n').ok_or_else(|| anyhow!("pickle truncated"))?;
        let s = String::from_utf8_lossy(&rest[..n]).into_owned();
        self.p += n + 1;
        Ok(s)
    }
    fn pop(&mut self) -> Result<Value> {
        self.stack.pop().ok_or_else(|| anyhow!("pickle stack underflow"))
    }
    fn pop_mark(&mut self) -> Result<Vec<Value>> {
        let at = self.stack.iter().rposition(|v| matches!(v, Value::Mark)).ok_or_else(|| anyhow!("pickle mark missing"))?;
        let items = self.stack.split_off(at + 1);
        self.stack.pop();
        Ok(items)
    }
    fn top(&mut self) -> Result<&mut Value> {
        self.stack.last_mut().ok_or_else(|| anyhow!("pickle stack empty"))
    }

    fn run(mut self) -> Result<Value> {
        loop {
            let op = self.byte()?;
            match op {
                0x80 => {
                    self.byte()?;
                }
                0x95 => {
                    self.take(8)?;
                }
                b'.' => return self.pop(),
                b'}' => self.stack.push(Value::Dict(Vec::new())),
                b']' => self.stack.push(Value::List(Vec::new())),
                b')' => self.stack.push(Value::Tuple(Vec::new())),
                b'(' => self.stack.push(Value::Mark),
                b'N' => self.stack.push(Value::None),
                0x88 => self.stack.push(Value::Bool(true)),
                0x89 => self.stack.push(Value::Bool(false)),
                b'X' => {
                    let n = self.u32()?;
                    let s = String::from_utf8_lossy(self.take(n)?).into_owned();
                    self.stack.push(Value::Str(s));
                }
                0x8c => {
                    let n = self.byte()? as usize;
                    let s = String::from_utf8_lossy(self.take(n)?).into_owned();
                    self.stack.push(Value::Str(s));
                }
                b'J' => {
                    let b = self.take(4)?;
                    self.stack.push(Value::Int(i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64));
                }
                b'K' => {
                    let b = self.byte()?;
                    self.stack.push(Value::Int(b as i64));
                }
                b'M' => {
                    let b = self.take(2)?;
                    self.stack.push(Value::Int(u16::from_le_bytes([b[0], b[1]]) as i64));
                }
                0x8a => {
                    let n = self.byte()? as usize;
                    let b = self.take(n)?;
                    let mut v: i64 = 0;
                    for (i, &x) in b.iter().enumerate().take(8) {
                        v |= (x as i64) << (8 * i);
                    }
                    if n > 0 && n < 8 && b[n - 1] & 0x80 != 0 {
                        v -= 1i64 << (8 * n);
                    }
                    self.stack.push(Value::Int(v));
                }
                b'G' => {
                    let b = self.take(8)?;
                    self.stack.push(Value::Float(f64::from_be_bytes(b.try_into()?)));
                }
                b'q' => {
                    let i = self.byte()? as usize;
                    let v = self.top()?.clone();
                    self.memo.insert(i, v);
                }
                b'r' => {
                    let i = self.u32()?;
                    let v = self.top()?.clone();
                    self.memo.insert(i, v);
                }
                0x94 => {
                    let i = self.memo.len();
                    let v = self.top()?.clone();
                    self.memo.insert(i, v);
                }
                b'h' => {
                    let i = self.byte()? as usize;
                    let v = self.memo.get(&i).cloned().ok_or_else(|| anyhow!("pickle memo {i} missing"))?;
                    self.stack.push(v);
                }
                b'j' => {
                    let i = self.u32()?;
                    let v = self.memo.get(&i).cloned().ok_or_else(|| anyhow!("pickle memo {i} missing"))?;
                    self.stack.push(v);
                }
                b'c' => {
                    let module = self.line()?;
                    let name = self.line()?;
                    self.stack.push(Value::Global(format!("{module} {name}")));
                }
                0x93 => {
                    let name = self.pop()?;
                    let module = self.pop()?;
                    match (module, name) {
                        (Value::Str(m), Value::Str(n)) => self.stack.push(Value::Global(format!("{m} {n}"))),
                        _ => self.stack.push(Value::Other),
                    }
                }
                b't' => {
                    let items = self.pop_mark()?;
                    self.stack.push(Value::Tuple(items));
                }
                0x85 => {
                    let a = self.pop()?;
                    self.stack.push(Value::Tuple(vec![a]));
                }
                0x86 => {
                    let b = self.pop()?;
                    let a = self.pop()?;
                    self.stack.push(Value::Tuple(vec![a, b]));
                }
                0x87 => {
                    let c = self.pop()?;
                    let b = self.pop()?;
                    let a = self.pop()?;
                    self.stack.push(Value::Tuple(vec![a, b, c]));
                }
                b's' => {
                    let v = self.pop()?;
                    let k = self.pop()?;
                    if let Value::Dict(d) = self.top()? {
                        d.push((k, v));
                    }
                }
                b'u' => {
                    let items = self.pop_mark()?;
                    if let Value::Dict(d) = self.top()? {
                        let mut it = items.into_iter();
                        while let (Some(k), Some(v)) = (it.next(), it.next()) {
                            d.push((k, v));
                        }
                    }
                }
                b'a' => {
                    let v = self.pop()?;
                    if let Value::List(l) = self.top()? {
                        l.push(v);
                    }
                }
                b'e' => {
                    let items = self.pop_mark()?;
                    if let Value::List(l) = self.top()? {
                        l.extend(items);
                    }
                }
                b'b' => {
                    self.pop()?; // BUILD: object state, not needed
                }
                0x81 => {
                    self.pop()?;
                    self.pop()?;
                    self.stack.push(Value::Other);
                }
                b'Q' => {
                    let pid = self.pop()?;
                    self.stack.push(storage(&pid)?);
                }
                b'R' => {
                    let args = self.pop()?;
                    let func = self.pop()?;
                    self.stack.push(reduce(&func, args)?);
                }
                other => bail!("pickle opcode 0x{other:02x} is not supported"),
            }
        }
    }
}

fn storage(pid: &Value) -> Result<Value> {
    let Value::Tuple(t) = pid else { bail!("unexpected persistent id {pid:?}") };
    match t.as_slice() {
        [Value::Str(kind), Value::Global(ty), Value::Str(key), ..] if kind == "storage" => {
            let dtype = match ty.rsplit(' ').next().unwrap_or("") {
                "FloatStorage" => Dtype::F32,
                "DoubleStorage" => Dtype::F64,
                "HalfStorage" => Dtype::F16,
                "LongStorage" => Dtype::I64,
                "IntStorage" => Dtype::I32,
                other => bail!("storage type {other} is not supported"),
            };
            Ok(Value::Storage(key.clone(), dtype))
        }
        _ => bail!("unexpected persistent id {pid:?}"),
    }
}

fn reduce(func: &Value, args: Value) -> Result<Value> {
    let Value::Global(name) = func else { return Ok(Value::Other) };
    match name.as_str() {
        "torch._utils _rebuild_tensor_v2" | "torch._utils _rebuild_tensor" => {
            let Value::Tuple(a) = args else { bail!("bad tensor arguments") };
            let (Some(Value::Storage(key, dtype)), Some(offset), Some(shape), Some(stride)) = (a.first(), a.get(1), a.get(2), a.get(3)) else {
                bail!("bad tensor arguments");
            };
            Ok(Value::Tensor(TensorRef { key: key.clone(), dtype: *dtype, offset: offset.int()? as usize, shape: shape.ints()?, stride: stride.ints()? }))
        }
        "collections OrderedDict" | "builtins dict" => Ok(Value::Dict(Vec::new())),
        _ => Ok(Value::Other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny `.pt` shaped like Chatterbox's conds.pt (nested dicts, None, OrderedDict hooks,
    /// float and long storages, a stored zip), made by `testdata/make_tiny_pt.py`.
    const TINY: &[u8] = include_bytes!("testdata/tiny.pt");

    #[test]
    fn reads_nested_tensors() {
        let t = parse(TINY).unwrap();
        let emb = &t["t3.speaker_emb"];
        assert_eq!(emb.shape, vec![1, 4]);
        assert_eq!(emb.to_f32(), vec![0.5, -1.0, 2.25, 3.0]);
        let tok = &t["t3.cond_prompt_speech_tokens"];
        assert_eq!(tok.dtype, Dtype::I64);
        assert_eq!(tok.to_i32(), vec![7, 6561, 0]);
        // A view into a shared storage starts at its own offset.
        assert_eq!(t["gen.prompt_feat"].shape, vec![1, 2, 2]);
        assert_eq!(t["gen.prompt_feat"].to_f32(), vec![1.0, 2.0, 3.0, 4.0]);
        // A transposed view comes out in row-major order.
        assert_eq!(t["gen.feat_t"].to_f32(), vec![1.0, 3.0, 2.0, 4.0]);
        assert!(!t.contains_key("t3.clap_emb"), "None values are skipped");
    }

    #[test]
    fn half_floats_convert() {
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x0001), 2f32.powi(-24));
        assert!(f16_to_f32(0x7c00).is_infinite());
    }
}
