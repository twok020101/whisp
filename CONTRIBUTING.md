# Contributing to whisp

Thank you for helping. Bug reports, fixes, speaker names for more call apps and new model
providers are all welcome.

## Build and test

You need Rust (1.91 or later) and cmake.

```sh
git clone https://github.com/twok020101/whisp && cd whisp
cargo test              # runs anywhere; the macOS parts are stubbed on other systems
cargo build --release   # the `whisp` program, in target/release
app/build.sh target/release/whisp   # Whisp.app, on a Mac
```

CI runs the tests and clippy on Linux for every push, and builds and tests on Apple Silicon for
pull requests.

whisper.cpp is patched while it builds: `.cargo/config.toml` hands `patches/whisper.cmake` to
cmake. After changing the patch, run `cargo clean -p whisper-rs-sys`, since cargo does not watch
that file. If an update of `whisper-rs` changes the lines it edits, the build stops and says so.

Please do not run `cargo fmt --all`: the repo is not formatted with rustfmt's defaults, and it
would rewrite every file. Match the style of the code around your change.

## Rules that keep whisp what it is

1. **Nothing leaves the Mac unless the user's own model needs it.** No accounts, and no
   analytics except the numbers on
   [the privacy page](docs/privacy.md#sharing-how-whisp-is-doing), sent only after a yes. A new
   number goes on that page in the same pull request, and is never text, a name or a file.
2. **A new network host is documented.** If your change contacts a host that
   [docs/privacy.md](docs/privacy.md) does not list, add it there in the same pull request.
3. **Don't guess.** When whisp cannot tell who spoke or what was said, it says so (`Speaker 1`,
   the raw text) instead of inventing an answer.
4. **Stay light.** Nothing loads until it is used, and models are freed when idle.
5. **No credentials** in the repo, the config or the logs.

## Good places to start

- **Speaker names for another call app.** `src/callview.rs` says which parts of a call's
  window are people, app by app; its tests are windows written as text. The first step for any app needs no Rust: during a call, run
  `whisp probe-app zoom.us --seconds 60` (or `WhatsApp`, `Discord`, `"Google Chrome"`). It writes down
  what the window tells a screen reader, with every name and sentence turned into `Xxxxx`, so you
  can attach it to the issue for that app.
- **A model provider.** Most servers already work through `provider = "openai"`
  ([docs/models.md](docs/models.md)). For one that doesn't, a provider only has to clean a
  dictation and write meeting notes; see the top of `src/llm.rs`.
- **A measurement.** Run [`bench/apps.sh`](bench/README.md) on your Mac and share the table.
- **A language.** Meeting language detection is tuned for English and Hindi today.
- Anything on the [roadmap](ROADMAP.md), and issues labelled `good first issue`.

## Pull requests

- One change per pull request, with a short description of what you tested and how.
- Add or update tests for behaviour that can be tested without a Mac.
- Update the README or `docs/` when behaviour or settings change.
- For changes you can see or hear (the app, captions, the voice), add a screenshot or a short
  before-and-after.

## Reporting bugs

Open an issue with the output of `whisp doctor` and what you expected. Logs hold what you
dictated, so read a log before attaching any part of it. For security problems, follow
[SECURITY.md](SECURITY.md) instead of opening a public issue.
