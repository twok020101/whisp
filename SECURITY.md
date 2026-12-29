# Security

whisp holds sensitive permissions on your Mac (microphone, Accessibility, Input Monitoring, system
audio, and for the voice agent Screen Recording and Full Disk Access), so security reports are
taken seriously.

## Reporting a problem

Please report privately, not in a public issue: on GitHub, open the repo's **Security** tab and
choose **Report a vulnerability**. Include what you found, how to reproduce it and which version
(`whisp --version`).

Things that count:

- A network connection that [docs/privacy.md](docs/privacy.md) does not list.
- Audio, text or screenshots going anywhere other than the model the user configured.
- A way to make the voice agent skip its rules (running a blocked command, acting without the
  confirmation it should ask for, following instructions found in on-screen text or in a
  transcript).
- A way for another local user or app to read notes, voiceprints or logs it should not reach.
- Problems in the update path or the release build.

## What protects your data

- whisp's folders open for your account only, and the logs count words instead of holding them
  ([privacy](docs/privacy.md)).
- The engine behind Whisp.app, which has the macOS permissions, takes orders only from the app and
  from the `whisp` it was released with. The agent's tools answer only what that engine started.
- The voice agent's steps go through rules in whisp's own code, not in the model
  ([voice agent](README.md#voice-agent)).
- The Mac app, and a whisp you downloaded for any system, take an update only when it carries whisp's
  signature. An install through npm is checked by npm, and nothing in the package runs while it installs.
- The models whisp fetches by itself are checked against checksums in its code before they are used.
- When macOS refuses the agent a folder, it stops and tells you, and whisp asks before it goes near
  that folder again.
- A company can decide settings for everyone: [whisp in a company](docs/companies.md).

## Supported versions

Fixes go into the latest release. whisp updates itself once a day unless `[update] auto` is set
to `"notify"` or `"off"`.

## How releases are built

Releases are built by GitHub Actions from this repo (`.github/workflows/release.yml`) and
published to npm with trusted publishing, so no npm token exists to steal. The actions the build uses
are named by commit, and the libraries are looked up in the RustSec advisory database every week.
