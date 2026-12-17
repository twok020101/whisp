# chatterbox-turbo-mlx

[Chatterbox Turbo](https://huggingface.co/ResembleAI/chatterbox-turbo), the open text-to-speech
model by [Resemble AI](https://www.resemble.ai), ported to plain Rust and run on the GPU of a Mac
with Apple silicon through [mlx-rs](https://github.com/oxideai/mlx-rs).

- **No Python, no ONNX export.** The model's own safetensors weights are loaded straight into MLX.
- **Streams.** Audio starts after the first 30 speech tokens (about a second of speech) and keeps
  coming while the rest of the sentence is generated.
- **Fast enough to talk with.** On an M4 MacBook Air, first audio arrives about 0.65 s after the
  call, and an 8.7 s sentence is done in about 4.7 s (4-bit quantized text model, which is the
  default).
- **Checked against a reference.** Compared with the Python
  [chatterbox-mlx](https://pypi.org/project/chatterbox-mlx/) port: with greedy decoding the text
  model produces exactly the same speech tokens, and the flow and vocoder output match to within
  2e-5. Whisper reads the generated audio back word for word.

## Usage

```toml
[dependencies]
chatterbox-turbo-mlx = "0.1"
```

```rust
use chatterbox_turbo_mlx::{download, Engine, SAMPLE_RATE};

let dir = std::path::Path::new("chatterbox-turbo");
download::fetch(dir, &|line| eprintln!("{line}")).await?; // once, about 1 GB kept
let engine = Engine::load(dir)?;
engine.speak("Hello from Rust.", /* seed */ 1, &mut |samples: &[f32]| {
    // 24 kHz mono samples, handed over as they are made. Return false to stop.
    true
})?;
```

Try it:

```sh
cargo run --release --example say -- "Hello from Rust." hello.wav
```

The first build compiles MLX from source with CMake (several minutes) and needs Xcode's Metal
compiler (`xcodebuild -downloadComponent MetalToolchain` on newer Xcode).

### Shipping a binary to other Macs

MLX loads its GPU kernels from a separate `mlx.metallib` at run time. On the machine that built
the binary that just works. To ship the binary elsewhere, build with `MLX_RS_METAL_PATH` set to
a folder, ship (or download) the `mlx.metallib` it writes there, and call
`chatterbox_turbo_mlx::set_metallib_path` before loading the engine. The kernels must come from
the same mlx-rs version (`MLX_RS_VERSION`, pinned exactly).

## What's in it

| Module | What it is |
| --- | --- |
| `t3` | The text-to-speech-token model (GPT-2 medium, 24 layers), 4-bit quantized at load |
| `s3gen` | Speech tokens to waveform: the meanflow flow (2 Euler steps, no CFG) and the HiFT vocoder |
| `engine` | Tokenizing, sampling, and the streaming loop (token generation runs on its own thread and GPU stream) |
| `torch_pt` | A small reader for the `conds.pt` voice file, so no PyTorch is needed |
| `download` | Fetches only the tensors the engine uses from Hugging Face (range requests) and stores them as half floats |

The model revision is pinned (`download::REVISION`). Only the built-in voice is supported: voice
cloning needs the speech tokenizer and speaker encoder, which aren't ported.

Apple silicon only. On other targets the crate still builds, `supported()` returns false and
only `download` is available, so a cross-platform app can depend on it unconditionally.

## No watermark

Resemble AI's reference implementation embeds an imperceptible
[Perth](https://github.com/resemble-ai/perth) neural watermark in every file it generates, so
the audio can later be identified as AI-made. **This port does not add that watermark.** Audio
made with it carries no watermark and can't be detected that way.

If you publish or distribute generated audio, please say that it is synthetic, and don't use it
to impersonate anyone. If you need watermarked output, run Resemble's Perth watermarker on the
result.

## Credits and license

The model, its weights and the reference implementation are by
[Resemble AI](https://github.com/resemble-ai/chatterbox), released under the MIT license. This
crate is an independent port, not affiliated with or endorsed by Resemble AI. It was written for
[whisp](https://github.com/twok020101/whisp), a local dictation and voice-agent app for macOS.

MLX is by Apple; mlx-rs by the oxideai contributors.

This crate is MIT licensed (see `LICENSE`). The model weights are downloaded from Hugging Face
under their own (MIT) license.
