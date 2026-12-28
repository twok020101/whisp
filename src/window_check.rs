//! Checks what patches/whisper.cmake does to whisper.cpp, on a tiny made-up model: a short window
//! must work exactly as a model whose own position table was squeezed to that length.

use std::io::Write;
use std::path::Path;

use whisper_rs::{WhisperContext, WhisperContextParameters};

const STATE: usize = 32;
const MELS: usize = 80;
const VOCAB: usize = 51_866;
const TEXT: usize = 64;
const WHOLE: usize = 1500;
const SHORT: usize = 512;

/// Repeatable numbers between -1 and 1.
struct Numbers(u32);

impl Numbers {
    fn take(&mut self, n: usize, size: f32) -> Vec<f32> {
        let mut next = || {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            (self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0) * size
        };
        (0..n).map(|_| next()).collect()
    }
}

/// Half precision, near enough: no rounding, and nothing below 2^-14.
fn half(x: f32) -> u16 {
    let bits = x.to_bits();
    let exponent = (bits >> 23 & 0xff) as i32 - 112;
    let sign = (bits >> 16 & 0x8000) as u16;
    if exponent <= 0 { sign } else { sign | (exponent as u16) << 10 | (bits >> 13 & 0x3ff) as u16 }
}

/// A whisper.cpp model file with one layer each, its weights the same every time but for the
/// encoder's position table.
fn write_model(path: &Path, positions: &[f32]) {
    let mut out: Vec<u8> = Vec::new();
    let ints = |out: &mut Vec<u8>, v: &[usize]| v.iter().for_each(|i| out.extend((*i as i32).to_le_bytes()));
    let mut numbers = Numbers(7);
    ints(&mut out, &[0x6767_6d6c, VOCAB, positions.len() / STATE, STATE, 2, 1, TEXT, STATE, 2, 1, MELS, 1]);
    ints(&mut out, &[MELS, 201]);
    numbers.take(MELS * 201, 0.01).iter().for_each(|x| out.extend(x.abs().to_le_bytes()));
    ints(&mut out, &[0]); // no words: whisper.cpp numbers them itself

    let mut tensor = |name: &str, dims: &[usize], values: Option<&[f32]>| {
        // As in real files: the large weights in half precision, the rest in full.
        let small = dims.len() > 1 && dims[0] > 1 && !name.contains("positional");
        ints(&mut out, &[dims.len(), name.len(), usize::from(small)]);
        ints(&mut out, dims);
        out.extend(name.as_bytes());
        let made = values.is_none().then(|| numbers.take(dims.iter().product(), 1.0));
        for x in values.or(made.as_deref()).unwrap() {
            if small { out.extend(half(*x).to_le_bytes()) } else { out.extend(x.to_le_bytes()) }
        }
    };
    const S: usize = STATE;
    tensor("encoder.positional_embedding", &[S, positions.len() / S], Some(positions));
    tensor("encoder.conv1.weight", &[3, MELS, S], None);
    tensor("encoder.conv1.bias", &[1, S], None);
    tensor("encoder.conv2.weight", &[3, S, S], None);
    tensor("encoder.conv2.bias", &[1, S], None);
    tensor("encoder.ln_post.weight", &[S], None);
    tensor("encoder.ln_post.bias", &[S], None);
    tensor("decoder.positional_embedding", &[S, TEXT], None);
    tensor("decoder.token_embedding.weight", &[S, VOCAB], None);
    tensor("decoder.ln.weight", &[S], None);
    tensor("decoder.ln.bias", &[S], None);
    for (side, attentions) in [("encoder", &["attn"][..]), ("decoder", &["attn", "cross_attn"])] {
        let at = format!("{side}.blocks.0");
        for a in attentions {
            for part in ["query", "key", "value", "out"] {
                tensor(&format!("{at}.{a}.{part}.weight"), &[S, S], None);
                if part != "key" {
                    tensor(&format!("{at}.{a}.{part}.bias"), &[S], None);
                }
            }
            tensor(&format!("{at}.{a}_ln.weight"), &[S], None);
            tensor(&format!("{at}.{a}_ln.bias"), &[S], None);
        }
        for (part, shape) in [("mlp.0.weight", &[S, 4 * S][..]), ("mlp.0.bias", &[4 * S]), ("mlp.2.weight", &[4 * S, S]), ("mlp.2.bias", &[S]), ("mlp_ln.weight", &[S]), ("mlp_ln.bias", &[S])] {
            tensor(&format!("{at}.{part}"), shape, None);
        }
    }
    std::fs::File::create(path).unwrap().write_all(&out).unwrap();
}

/// How likely the model finds each language in five seconds of a made-up sound.
fn languages(path: &Path, positions: &[f32], audio_ctx: usize) -> Vec<f32> {
    write_model(path, positions);
    let mut params = WhisperContextParameters::default();
    params.use_gpu(false);
    params.flash_attn(true);
    let ctx = WhisperContext::new_with_params(path.to_str().unwrap(), params).unwrap();
    let mut state = ctx.create_state().unwrap();
    let clip: Vec<f32> = Numbers(3).take(5 * 16_000, 0.2).iter().enumerate().map(|(i, x)| x * (i as f32 * 0.0007).sin()).collect();
    state.pcm_to_mel(&clip, 1).unwrap();
    // SAFETY: it only sets a number for this thread.
    unsafe { crate::stt::whisp_set_lang_audio_ctx(audio_ctx as i32) };
    state.lang_detect(0, 1).unwrap().1
}

#[test]
fn a_short_window_squeezes_the_position_table() {
    let path = std::env::temp_dir().join(format!("whisp-tiny-{}.bin", std::process::id()));
    // Waves that go on to the end, so that a table cut off is another table.
    let whole: Vec<f32> = (0..WHOLE * STATE).map(|n| 2.0 * ((n / STATE * (n % STATE + 1)) as f32 / WHOLE as f32).sin()).collect();
    let squeezed: Vec<f32> = (0..SHORT)
        .flat_map(|i| {
            let at = ((i as f64 + 0.5) * WHOLE as f64 / SHORT as f64 - 0.5).clamp(0.0, (WHOLE - 1) as f64);
            let (row, part) = (at as usize, at.fract() as f32);
            let next = (row + 1).min(WHOLE - 1);
            let whole = &whole;
            (0..STATE).map(move |j| whole[row * STATE + j] * (1.0 - part) + whole[next * STATE + j] * part)
        })
        .collect();
    let apart = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);

    let short = languages(&path, &whole, SHORT);
    let made_short = languages(&path, &squeezed, 0);
    let cut_off = languages(&path, &whole[..SHORT * STATE], 0);
    let all = languages(&path, &whole, 0);
    let _ = std::fs::remove_file(&path);
    assert!(apart(&short, &made_short) < 1e-4, "{}", apart(&short, &made_short));
    assert!(apart(&short, &cut_off) > 1e-3, "{}", apart(&short, &cut_off));
    assert!(apart(&short, &all) > 1e-3, "{}", apart(&short, &all));
}

/// Every word and time the model gives for five seconds of a made-up sound in a short window, asked
/// for its language before or not.
#[cfg(not(target_os = "macos"))]
fn read(ctx: &WhisperContext, language_first: bool) -> Vec<(i64, i64, Vec<i32>)> {
    use whisper_rs::{FullParams, SamplingStrategy};
    let clip: Vec<f32> = Numbers(5).take(5 * 16_000, 0.2);
    let mut state = ctx.create_state().unwrap();
    if language_first {
        // Another sound before it, so there is something to mistake it for.
        for sound in [&clip[..2 * 16_000], &clip] {
            state.pcm_to_mel(sound, 1).unwrap();
            // SAFETY: it only sets a number for this thread.
            unsafe { crate::stt::whisp_set_lang_audio_ctx(SHORT as i32) };
            state.lang_detect(0, 1).unwrap();
        }
    }
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some("en"));
    params.set_audio_ctx(SHORT as i32);
    params.set_temperature_inc(0.0);
    params.set_print_progress(false);
    params.set_suppress_blank(false); // it looks for the word " ", which this model lacks
    state.full(params, &clip).unwrap();
    let words = |s: &whisper_rs::WhisperSegment| (0..s.n_tokens()).filter_map(|i| s.get_token(i)).map(|t| t.token_id()).collect();
    state.as_iter().map(|s| (s.start_timestamp(), s.end_timestamp(), words(&s))).collect()
}

#[cfg(not(target_os = "macos"))]
#[test]
fn a_sound_listened_to_for_its_language_reads_the_same_and_its_times_fit_the_window() {
    let path = std::env::temp_dir().join(format!("whisp-tiny-once-{}.bin", std::process::id()));
    write_model(&path, &Numbers(9).take(WHOLE * STATE, 1.0));
    let mut params = WhisperContextParameters::default();
    params.use_gpu(false);
    params.flash_attn(true);
    let ctx = WhisperContext::new_with_params(path.to_str().unwrap(), params).unwrap();
    let _ = std::fs::remove_file(&path);
    let fresh = read(&ctx, false);
    println!("{fresh:?}");
    assert!(!fresh.is_empty());
    assert_eq!(read(&ctx, true), fresh);
    let window = SHORT as i64 * 2; // hundredths of a second
    assert!(fresh.iter().all(|(from, to, _)| from <= to && *to <= window), "{fresh:?}");
}
