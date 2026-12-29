# whisp on Linux and Windows

The engine and the terminal UI run on Linux and Windows. The app window is only for the Mac so far,
and so are the parts that look inside other programs.

| | Mac | Windows 10 and 11 | Linux, X11 | Linux, Wayland |
|---|---|---|---|---|
| Hold a key, talk, and the text is typed | yes | yes | yes | bind `whisp dictate` to a shortcut; the text is copied, you press Ctrl+V |
| Meetings: you and everything the computer plays | yes | yes | yes | yes |
| Starts recording when a call starts | yes | yes | yes | yes, except calls in a browser |
| Voices told apart, summary and action items | yes | yes | yes | yes |
| Everyone's real name, from the call's window | yes | no | no | no |
| Notes: search, export, MCP | yes | yes | yes | yes |
| Updates itself; the app and a downloaded whisp check whisp's signature first | yes | yes | yes | yes |
| App window, menu bar, floating pill | yes | no | no | no |
| Voice agent, natural voice | yes | no | no | no |

Ubuntu starts a Wayland session unless you pick "Ubuntu on Xorg" on the sign-in screen, and Ubuntu
26.04 has nothing else. There, no program can see the keyboard or type into another one, by design.

## What it needs

- 64-bit Intel or AMD, with AVX2: Intel since 2013, AMD since 2015. No ARM yet.
- Linux: glibc 2.35 or later (Ubuntu 22.04, Debian 12, Fedora 36), and PulseAudio or PipeWire.
- **A graphics card, for speed.** whisp uses any card with a Vulkan driver, the one inside an Intel
  or AMD processor too; the driver you have is almost always enough. `whisp doctor` says which one it
  found. Without one the processor does the work: on four cores a sentence then takes about ten
  seconds instead of a moment, and the text of a meeting comes half a minute to a minute late, later
  still on an older processor. Recordings are complete either way.

If a driver misbehaves, `WHISP_GPU=off` in the environment keeps whisp away from it. A smaller speech
model is quicker and makes more mistakes: `whisper = "ggml-small-q5_1.bin"` under `[models]`.

## Install

```sh
npm install -g whisp-cli
whisp models pull     # about 575 MB, once
whisp
```

On Windows, type them in the Command Prompt. PowerShell, as Windows sets it up, refuses commands that
npm installed ("running scripts is disabled on this system").

Or take the archive for your system from the [releases](https://github.com/twok020101/whisp/releases).
From source, `cargo build --release --features vulkan`; the comment beside `vulkan` in
[Cargo.toml](../Cargo.toml) says what it needs.

On a company network, whisp trusts the certificates your computer trusts, also where the company
inspects traffic, and goes through the proxy named in `HTTPS_PROXY`.

**Windows** may warn about a program from an unknown publisher when you start one downloaded with a
browser: whisp's is not signed. Installed through npm it starts without. A company's computer may
refuse unsigned programs altogether, and then only your IT can allow it.

**Permissions.** Linux asks for none. On Windows, "Let desktop apps access your microphone" has to be
on, under Settings → Privacy & security → Microphone.

## Shortcuts

Hold right Ctrl to dictate, or tap it to talk with your hands free. Ctrl+Alt+M starts and stops a
meeting. Both can be changed under `[dictation]` and `[meeting]`, or in the terminal UI.

On Wayland, open your desktop's keyboard settings and give these commands a shortcut each, with
`whisp` or `whisp run` running:

- `whisp dictate`: once starts listening, again finishes and copies the text. A notification says when
  it is there to paste.
- `whisp record`: starts and stops a meeting.

## Where things are

| | Linux | Windows |
|---|---|---|
| Settings | `~/.config/whisp/config.toml` | `%USERPROFILE%\.config\whisp\config.toml` |
| Models, voices, temporary recordings | `~/.local/share/whisp` | `%APPDATA%\whisp` |

What leaves the computer is the same as [on the Mac](privacy.md).
