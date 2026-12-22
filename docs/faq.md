# Questions people ask

## How is whisp different from other dictation and meeting tools?

Three things together: it names the speakers in Teams calls without a bot, it needs no account
because it uses the AI access you already have (Amazon Bedrock or Claude Code), and it is a small
native app. The table in the [README](../README.md#why-whisp) compares it with the tools people
ask about most. If you only want offline dictation, [Handy](https://github.com/cjpais/Handy) is
excellent.

## Why not use the dictation built into macOS?

macOS dictation has no personal dictionary for names and technical terms, no cleanup step and no
meeting notes. whisp gives Whisper your words as hints, fixes what it still gets wrong with your
replacements, and can tidy the text with a model before pasting.

## Does anything leave my Mac?

Audio never does. Text goes to the model you configured, and only when a feature needs it.
[What leaves your Mac](privacy.md) lists every host, and you can verify it with a network monitor.

## Is it legal to record a call?

That depends on where you and the other people are. Many places require everyone on the call to
know, and some require their consent. whisp records on your own Mac, as a voice recorder would,
and nothing in the call shows it. Tell the people on the call, and follow your company's policy.
`auto_record = false` makes every recording a deliberate key press.

## How accurate are the speaker names?

When one other person is unmuted, the line is theirs, with certainty. When several are unmuted,
whisp uses Teams' live captions and remembered voiceprints, and it writes `Speaker 1` rather than
guess. [Names of the other people](../README.md#names-of-the-other-people) explains each step.

## Does it work with Zoom, Google Meet, WhatsApp or Slack?

Yes. Calls in Teams, Zoom, Google Meet, WhatsApp, Slack and Webex are recorded on their own; turn any
of them off in Settings → Meetings. FaceTime is off until you switch it on. Ctrl+Option+M records anything else. Real
names work on Teams only today; other apps get `Speaker 1`, `Speaker 2`. Names for other apps are the most wanted contribution: see
[CONTRIBUTING.md](../CONTRIBUTING.md).

## How much memory does it use?

About 35 MB for Whisp.app and 20 MB for the engine when idle. The speech model takes about 1 GB
while loaded: it loads on the first dictation or call and is freed after 10 idle minutes
(`unload_after_minutes`).

## I don't have Bedrock. Can I use it?

Yes, with the Claude Code installed on your Mac (`provider = "claude-code"`), or with no model at
all (`provider = "none"`: raw dictation and transcript-only meetings). Other providers, including
local models, are on the [roadmap](../ROADMAP.md).

## Will it stay free and open?

whisp is MIT-licensed, and there is no account, so there is nothing to put behind a paywall.

## Was this written with AI?

Yes. Most of the code was written by Claude Code under the maintainer's direction. It is checked
by a test suite that runs on every change, and by daily use on real calls. Bug reports are welcome
and get fixed.

## Why is it only for the Mac?

Call recording, reading the Teams window and the app use macOS APIs. The engine is portable Rust
and its tests run on Linux. Windows is on the roadmap.
