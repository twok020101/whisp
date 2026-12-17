//! Fetches the natural voice on first use: only the tensors it needs from the two model files
//! (HTTP range requests on Hugging Face), stored as half floats, plus the text tokenizer and the
//! default voice. About 2 GB is read and about 1 GB kept.

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use serde_json::{Map, Value};

/// Chatterbox Turbo by Resemble AI (MIT), pinned to one revision.
pub const REPO: &str = "https://huggingface.co/ResembleAI/chatterbox-turbo/resolve/749d1c1a46eb10492095d68fbcf55691ccf137cd";
/// Kept beside the model so a later change of revision fetches again.
pub const REVISION: &str = "749d1c1a46eb10492095d68fbcf55691ccf137cd";

/// Small files copied as they are.
const PLAIN: [&str; 4] = ["vocab.json", "merges.txt", "added_tokens.json", "conds.pt"];

/// The model files and which tensors of each the voice uses.
type Subset = (&'static str, &'static str, fn(&str) -> bool);

fn subsets() -> [Subset; 2] {
    [
        // The text head and GPT-2's own word table aren't used for speech.
        ("t3_turbo_v1.safetensors", "t3.safetensors", |k| !k.starts_with("text_head") && k != "tfmr.wte.weight"),
        // The speech tokenizer and speaker encoder only matter for cloning a new voice.
        ("s3gen_meanflow.safetensors", "s3gen.safetensors", |k| k.starts_with("flow.") || k.starts_with("mel2wav.")),
    ]
}

pub fn ready(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("READY")).is_ok_and(|r| r.trim() == REVISION)
}

/// Downloads whatever is missing into `dir`. `progress` gets a line now and then.
pub async fn fetch(dir: &Path, progress: &(dyn Fn(&str) + Sync)) -> Result<()> {
    if ready(dir) {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    drop_stale_parts(dir);
    let client = reqwest::Client::builder().user_agent("whisp").build()?;
    for name in PLAIN {
        let dest = dir.join(name);
        if dest.exists() {
            continue;
        }
        let resp = client.get(format!("{REPO}/{name}")).send().await?.error_for_status().with_context(|| name.to_owned())?;
        let bytes = resp.bytes().await?;
        write_atomically(&dest, &bytes)?;
    }
    for (remote, local, keep) in subsets() {
        let dest = dir.join(local);
        if dest.exists() {
            continue;
        }
        fetch_subset(&client, &format!("{REPO}/{remote}"), &dest, keep, progress).await.with_context(|| remote.to_owned())?;
    }
    std::fs::write(dir.join("READY"), REVISION)?;
    progress("natural voice downloaded");
    Ok(())
}

/// MLX's compiled Metal kernels, built with the same mlx-rs as this binary. Release builds
/// upload it beside the binaries; it is fetched from this version's release, else the latest.
pub const MLX_RS: &str = "0.34.0";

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
    for url in [format!("{base}/download/v{}/{asset}", env!("CARGO_PKG_VERSION")), format!("{base}/latest/download/{asset}")] {
        match client.get(&url).send().await.and_then(reqwest::Response::error_for_status) {
            Ok(resp) => {
                progress("downloading the GPU kernels for the natural voice");
                let packed = resp.bytes().await?;
                let mut raw = Vec::with_capacity(packed.len() * 3);
                std::io::Read::read_to_end(&mut bzip2::read::BzDecoder::new(packed.as_ref()), &mut raw)?;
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
    let part = part_path(dest);
    std::fs::write(&part, bytes)?;
    finish(&part, dest)
}

/// Each process writes its own partial file, so two whisps fetching at once (the app's engine
/// and a terminal) never write into or rename away each other's.
fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.part", std::process::id()));
    dest.with_file_name(name)
}

/// Partial files left by a download that stopped (nothing has written to them for 10 minutes).
fn drop_stale_parts(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let stale = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age.as_secs() > 600));
        if stale && e.file_name().to_string_lossy().ends_with(".part") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Moves a finished partial file into place. If another whisp put the same file there first,
/// that copy is kept and ours is dropped.
fn finish(part: &Path, dest: &Path) -> Result<()> {
    match std::fs::rename(part, dest) {
        Ok(()) => Ok(()),
        Err(_) if dest.exists() => {
            let _ = std::fs::remove_file(part);
            Ok(())
        }
        Err(e) => Err(e).with_context(|| format!("moving {} into place", dest.display())),
    }
}

async fn get_range(client: &reqwest::Client, url: &str, start: u64, end: u64) -> Result<reqwest::Response> {
    let resp = client.get(url).header(reqwest::header::RANGE, format!("bytes={start}-{}", end - 1)).send().await?.error_for_status()?;
    if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        bail!("the server sent the whole file instead of part of it ({})", resp.status());
    }
    Ok(resp)
}

async fn fetch_subset(client: &reqwest::Client, url: &str, dest: &Path, keep: fn(&str) -> bool, progress: &(dyn Fn(&str) + Sync)) -> Result<()> {
    let n = get_range(client, url, 0, 8).await?.bytes().await?;
    let n = u64::from_le_bytes(n.as_ref().try_into().map_err(|_| anyhow!("short header"))?);
    if n > 100_000_000 {
        bail!("header of {n} bytes looks wrong");
    }
    let header = get_range(client, url, 8, 8 + n).await?.bytes().await?;
    let plan = Plan::new(&header, keep)?;
    let base = 8 + n;
    let total: u64 = plan.spans.iter().map(|s| s.1 - s.0).sum();
    let part = part_path(dest);
    let mut out = BufWriter::with_capacity(1 << 20, std::fs::File::create(&part)?);
    out.write_all(&plan.header)?;
    let mut conv = Converter::new(&plan);
    let mut done = 0u64;
    let mut shown = 0u64;
    let name = dest.file_name().unwrap_or_default().to_string_lossy().into_owned();
    for &(a, b) in &plan.spans {
        let resp = get_range(client, url, base + a, base + b).await?;
        let mut pos = a;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            conv.feed(pos, &chunk, &mut out)?;
            pos += chunk.len() as u64;
            done += chunk.len() as u64;
            let pct = done * 100 / total.max(1);
            if pct >= shown + 10 {
                shown = pct - pct % 10;
                progress(&format!("downloading the natural voice: {name} {shown}% of {} MB", total / 1_000_000));
            }
        }
        if pos != b {
            bail!("download cut short ({pos} of {b} bytes)");
        }
    }
    out.flush()?;
    let file = out.into_inner().map_err(|e| anyhow!("{e}"))?;
    file.sync_all()?;
    let size = file.metadata()?.len();
    if size != plan.out_len {
        bail!("wrote {size} bytes, expected {}", plan.out_len);
    }
    drop(file);
    finish(&part, dest)
}

/// One tensor to copy: where it is in the source data, and how it is stored on our side.
#[derive(Debug, Clone)]
struct Item {
    start: u64,
    end: u64,
    /// F32 in the source becomes F16 here.
    half: bool,
}

/// What to fetch and how the output file is laid out.
#[derive(Debug)]
struct Plan {
    items: Vec<Item>,
    /// Byte ranges of the source data section to request, merged across small gaps.
    spans: Vec<(u64, u64)>,
    /// The output's length-prefixed JSON header.
    header: Vec<u8>,
    out_len: u64,
}

/// Gaps smaller than this between kept tensors are downloaded and thrown away rather than
/// costing another request.
const MERGE_GAP: u64 = 8 << 20;

impl Plan {
    fn new(header: &[u8], keep: fn(&str) -> bool) -> Result<Self> {
        let parsed: Map<String, Value> = serde_json::from_slice(header)?;
        let mut kept: Vec<(String, String, Vec<u64>, u64, u64)> = Vec::new();
        for (name, v) in &parsed {
            if name == "__metadata__" || !keep(name) {
                continue;
            }
            let dtype = v["dtype"].as_str().ok_or_else(|| anyhow!("{name}: no dtype"))?.to_owned();
            let shape: Vec<u64> = v["shape"].as_array().ok_or_else(|| anyhow!("{name}: no shape"))?.iter().filter_map(Value::as_u64).collect();
            let off = v["data_offsets"].as_array().ok_or_else(|| anyhow!("{name}: no offsets"))?;
            let (Some(a), Some(b)) = (off.first().and_then(Value::as_u64), off.get(1).and_then(Value::as_u64)) else {
                bail!("{name}: bad offsets");
            };
            kept.push((name.clone(), dtype, shape, a, b));
        }
        if kept.is_empty() {
            bail!("none of the expected tensors are in the file");
        }
        kept.sort_by_key(|k| k.3);
        let mut items = Vec::new();
        let mut out_header = Map::new();
        let mut at = 0u64;
        for (name, dtype, shape, a, b) in &kept {
            let half = dtype == "F32";
            let len = if half { (b - a) / 2 } else { b - a };
            out_header.insert(
                name.clone(),
                serde_json::json!({ "dtype": if half { "F16" } else { dtype.as_str() }, "shape": shape, "data_offsets": [at, at + len] }),
            );
            items.push(Item { start: *a, end: *b, half });
            at += len;
        }
        let mut spans: Vec<(u64, u64)> = Vec::new();
        for it in &items {
            match spans.last_mut() {
                Some(last) if it.start <= last.1 + MERGE_GAP => last.1 = last.1.max(it.end),
                _ => spans.push((it.start, it.end)),
            }
        }
        let mut json = serde_json::to_vec(&Value::Object(out_header))?;
        while json.len() % 8 != 0 {
            json.push(b' ');
        }
        let mut header = (json.len() as u64).to_le_bytes().to_vec();
        header.extend_from_slice(&json);
        let out_len = header.len() as u64 + at;
        Ok(Plan { items, spans, header, out_len })
    }
}

/// Turns the downloaded byte stream into the output data section, item by item.
struct Converter<'a> {
    plan: &'a Plan,
    /// The item being copied (index into plan.items).
    cur: usize,
    /// Bytes of a float split across two chunks.
    carry: Vec<u8>,
}

impl<'a> Converter<'a> {
    fn new(plan: &'a Plan) -> Self {
        Self { plan, cur: 0, carry: Vec::with_capacity(4) }
    }

    /// `pos` is where `chunk` starts in the source data section.
    fn feed(&mut self, pos: u64, chunk: &[u8], out: &mut impl Write) -> Result<()> {
        let end = pos + chunk.len() as u64;
        while let Some(it) = self.plan.items.get(self.cur) {
            if it.start >= end {
                break;
            }
            let a = it.start.max(pos);
            let b = it.end.min(end);
            if a < b {
                let bytes = &chunk[(a - pos) as usize..(b - pos) as usize];
                if it.half {
                    let mut rest = bytes;
                    if !self.carry.is_empty() {
                        let need = 4 - self.carry.len();
                        let take = need.min(rest.len());
                        self.carry.extend_from_slice(&rest[..take]);
                        rest = &rest[take..];
                        if self.carry.len() == 4 {
                            let v = f32::from_le_bytes([self.carry[0], self.carry[1], self.carry[2], self.carry[3]]);
                            out.write_all(&f32_to_f16(v).to_le_bytes())?;
                            self.carry.clear();
                        }
                    }
                    let whole = rest.len() / 4 * 4;
                    let mut buf = Vec::with_capacity(whole / 2);
                    for c in rest[..whole].chunks_exact(4) {
                        buf.extend_from_slice(&f32_to_f16(f32::from_le_bytes([c[0], c[1], c[2], c[3]])).to_le_bytes());
                    }
                    out.write_all(&buf)?;
                    self.carry.extend_from_slice(&rest[whole..]);
                } else {
                    out.write_all(bytes)?;
                }
            }
            if it.end <= end {
                self.cur += 1;
            } else {
                break;
            }
        }
        Ok(())
    }
}

/// IEEE half from single, rounding to nearest even (what numpy and MLX do).
pub fn f32_to_f16(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = m >> shift;
        let rem = m & ((1 << shift) - 1);
        let mid = 1 << (shift - 1);
        let round = rem > mid || (rem == mid && half & 1 == 1);
        return sign | (half + round as u32) as u16;
    }
    let half = ((e as u32) << 10) | (man >> 13);
    let rem = man & 0x1fff;
    let round = rem > 0x1000 || (rem == 0x1000 && half & 1 == 1);
    sign | (half + round as u32) as u16
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_file_another_whisp_finished_first_is_kept() {
        let dir = std::env::temp_dir().join(format!("whisp-finish-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("t3.safetensors");
        std::fs::write(&dest, b"theirs").unwrap();
        // Our partial file was never written (or was moved away): the copy in place counts.
        super::finish(&super::part_path(&dest), &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"theirs");
        let part = super::part_path(&dest);
        std::fs::write(&part, b"ours").unwrap();
        super::finish(&part, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"ours");
        assert!(!part.exists());
        assert!(super::finish(&dir.join("x.part"), &dir.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    use super::*;
    use crate::voice::torch_pt::f16_to_f32;

    #[test]
    fn halves_round_like_numpy() {
        for v in [0.0f32, 1.0, -2.0, 0.1, 65504.0, 1e-5, -2.5, 6.1e-5] {
            let back = f16_to_f32(f32_to_f16(v));
            assert!((back - v).abs() <= v.abs() * 1e-3 + 1e-7, "{v} -> {back}");
        }
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(0.1), 0x2e66);
        assert_eq!(f32_to_f16(1e6), 0x7c00, "too big becomes infinity");
        assert_eq!(f32_to_f16(2049.0), 0x6800, "ties go to even");
    }

    fn safetensors(tensors: &[(&str, &str, Vec<u8>)]) -> (Vec<u8>, Vec<u8>) {
        let mut header = Map::new();
        let mut data = Vec::new();
        for (name, dtype, bytes) in tensors {
            let es = if *dtype == "F32" { 4 } else { 8 };
            header.insert(name.to_string(), serde_json::json!({"dtype": dtype, "shape": [bytes.len() / es], "data_offsets": [data.len(), data.len() + bytes.len()]}));
            data.extend_from_slice(bytes);
        }
        (serde_json::to_vec(&Value::Object(header)).unwrap(), data)
    }

    fn floats(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn keeps_only_wanted_tensors_as_halves_in_any_chunking() {
        let (header, data) = safetensors(&[
            ("flow.a", "F32", floats(&[1.0, 2.0, 3.0])),
            ("tokenizer.x", "F32", floats(&[9.0; 5])),
            ("flow.b", "I64", 5i64.to_le_bytes().to_vec()),
            ("mel2wav.c", "F32", floats(&[-0.5])),
        ]);
        let plan = Plan::new(&header, |k| k.starts_with("flow.") || k.starts_with("mel2wav.")).unwrap();
        assert_eq!(plan.items.len(), 3);
        assert_eq!(plan.spans, vec![(0, data.len() as u64)], "a small gap is fetched in the same request");
        for step in [1usize, 3, 5, 7, 64] {
            let mut out = plan.header.clone();
            let mut conv = Converter::new(&plan);
            let (a, b) = plan.spans[0];
            let mut pos = a;
            for chunk in data[a as usize..b as usize].chunks(step) {
                conv.feed(pos, chunk, &mut out).unwrap();
                pos += chunk.len() as u64;
            }
            assert_eq!(out.len() as u64, plan.out_len, "step {step}");
            let n = u64::from_le_bytes(out[..8].try_into().unwrap()) as usize;
            let h: Map<String, Value> = serde_json::from_slice(&out[8..8 + n]).unwrap();
            assert!(!h.contains_key("tokenizer.x"));
            assert_eq!(h["flow.a"]["dtype"], "F16");
            assert_eq!(h["flow.b"]["dtype"], "I64");
            let body = &out[8 + n..];
            let half = |i: usize| f16_to_f32(u16::from_le_bytes([body[2 * i], body[2 * i + 1]]));
            assert_eq!((half(0), half(1), half(2)), (1.0, 2.0, 3.0));
            assert_eq!(i64::from_le_bytes(body[6..14].try_into().unwrap()), 5);
            assert_eq!(f16_to_f32(u16::from_le_bytes([body[14], body[15]])), -0.5);
        }
    }
}
