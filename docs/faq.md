# Questions people ask

## How is whisp different from other dictation and meeting tools?

Three things together: it names the speakers in Teams calls without a bot, it needs no account
because it uses the AI access you already have (Amazon Bedrock, Claude Code, your company's
gateway, or a model on your own Mac), and it is a small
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
whisp goes by whose tile lights up in the call's window, Teams' live captions and the voices it
knows. In simulated calls with several people unmuted, 93 to 97% of
what the others said got the right name and 3 to 5% a wrong one. A name whisp isn't sure of gets a question
mark (`Asha Verma?`), and one it can't tell stays `Speaker 1`. [Names of the other people](../README.md#names-of-the-other-people) explains each step.

## Does it work with Zoom, Google Meet, WhatsApp or Slack?

Yes. Calls in Teams, Zoom, Google Meet, Slack and Webex are recorded on their own; turn any of
them off in Settings → Meetings. WhatsApp and FaceTime are off until you switch them on there. Ctrl+Option+M records anything else.
Names come from the call's window in Teams, Zoom, Google Meet, Slack and Webex. In other apps people
are `Speaker 1`, `Speaker 2`, unless whisp knows the voice.

## Does the voice agent work in a noisy office?

Better than it did, not perfectly. It goes by the voice of whoever said the name or pressed the key,
cuts other people out, and no longer waits for the room to go quiet. So far that is tested in a
simulated office only, where about half of all requests came out right, against a fifth before. The
key is surer than the name in a loud room, and holding it is surest. [How it hears only
you](hearing-you.md) says what colleagues' talk can and cannot do, and what doesn't work yet.

## The agent misheard me. What can I send?

`whisp logs --bundle` puts the last three days of logs and your settings into a zip on the Desktop.
Nothing anyone said or wrote is in it, and no names: the log says that eleven words were heard and how
long that took, not which. So it is safe to attach to a bug report.

If the words matter, set `[logs] words = true`, restart whisp and say it again. `whisp logs --lines 50`
then shows what was heard, and `whisp logs --bundle --recordings` adds your last ten requests as sound.
Your colleagues may be in those recordings, so listen before you send them, and turn it off again.

## How much memory does it use?

About 160 MB when idle, for Whisp.app and the engine together, with the agent on and listening for
its wake word ([how it was measured](../bench/README.md#results)). With the agent off it needs
less. The speech model takes about 1 GB while loaded: it loads on the first dictation or call and is freed after 10 idle minutes
(`unload_after_minutes`).

## I don't have Bedrock. Can I use it?

Yes: with the Claude Code installed on your Mac, with a model on your own Mac (Ollama, LM Studio),
or with anything that speaks OpenAI's protocol, such as Azure, Vertex or a company gateway.
[Choosing the model](models.md) has a config for each. With `provider = "none"` it works with no
model at all: raw dictation and transcript-only meetings.

The voice agent is the exception: it needs Bedrock or Claude Code.

## Can it work with nothing leaving the Mac?

Yes. Speech is always transcribed on the Mac. Add a [local text model](models.md#on-this-mac-offline)
and set `[update] auto = "off"`, and after the first download of the speech models whisp contacts
no outside host.

## Why isn't whisp notarised?

Notarising needs a paid Apple Developer account, and whisp doesn't have one today. Whisp.app is
signed with the project's own certificate, which stays the same between releases, so macOS keeps
the permissions you gave it after an update.

What that means for you:

- **Installed through npm:** no warning. macOS checks an app when it carries the mark that browsers
  put on downloads, and npm doesn't put it there. `whisp app install` checks the signature itself
  and stops if the app was damaged or changed.
- **Downloaded in a browser:** macOS says it can't check the app for malicious software. If you
  trust it, open System Settings → Privacy & Security and choose Open Anyway.
- **On a managed Mac:** your company may allow only notarised apps. Then ask IT to allow it, or
  [build it from source](../README.md#install).

You don't have to take the binary on trust: releases are built by GitHub Actions from this
repository and published from there, and you can build the same thing yourself.

## Why is there no Homebrew cask?

Homebrew's own collection takes only apps that pass Apple's check, so it needs notarisation too.
npm does the job without it. If you have Homebrew but not Node, `brew install node` first.

## Can I have the same setup on two Macs?

Yes, without an account: see [The same setup on several Macs](several-macs.md).

## Will it stay free and open?

whisp is MIT-licensed, and there is no account, so there is nothing to put behind a paywall.

## Was this written with AI?

Yes. Most of the code was written by Claude Code under the maintainer's direction. It is checked
by a test suite that runs on every change, and by daily use on real calls. Bug reports are welcome
and get fixed.

## Does it run on Windows or Linux?

The engine and the terminal UI do: dictation, meetings with voices told apart, notes and search.
The app window, names from Teams and the voice agent are only for the Mac so far.
[Linux and Windows](linux-and-windows.md) lists what each has, and what it needs to be quick.
