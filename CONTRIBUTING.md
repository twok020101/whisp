# Contributing to whisp

Thank you for helping. Bug reports, fixes, speaker names for more call apps and new model
providers are all welcome.

## Build and test

You need Rust (1.85 or later) and cmake.

```sh
git clone https://github.com/twok020101/whisp && cd whisp
cargo test              # runs anywhere; the macOS parts are stubbed on other systems
cargo build --release   # the `whisp` program, in target/release
app/build.sh target/release/whisp   # Whisp.app, on a Mac
```

CI runs the tests and clippy on Linux for every push, and builds and tests on Apple Silicon for
pull requests.

Please do not run `cargo fmt --all`: the repo is not formatted with rustfmt's defaults, and it
would rewrite every file. Match the style of the code around your change.

## Rules that keep whisp what it is

1. **Nothing leaves the Mac unless the user's own model needs it.** No analytics, no telemetry, no
   accounts.
2. **A new network host is documented.** If your change contacts a host that
   [docs/privacy.md](docs/privacy.md) does not list, add it there in the same pull request.
3. **Don't guess.** When whisp cannot tell who spoke or what was said, it says so (`Speaker 1`,
   the raw text) instead of inventing an answer.
4. **Stay light.** Nothing loads until it is used, and models are freed when idle.
5. **No credentials** in the repo, the config or the logs.

## Good places to start

- **Speaker names for another call app.** The Teams reader is in `src/roster.rs` and
  `src/platform/mac/`. `whisp probe-teams` dumps what a call window exposes to Accessibility;
  the same approach works for Zoom, Meet and Slack. Open an issue first so two people don't do
  the same app.
- **A model provider.** Most servers already work through `provider = "openai"`
  ([docs/models.md](docs/models.md)). For one that doesn't, a provider only has to clean a
  dictation and write meeting notes; see the top of `src/llm.rs`.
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
