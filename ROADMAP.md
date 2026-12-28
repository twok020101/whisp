# Roadmap

What is planned, roughly in order. Nothing here is a promise of a date. To ask for something or
to take one of these on, open an issue.

## Next

- **Speaker names in more call apps** (below).
- **The voice agent on other models.** Cleanup and notes work with any OpenAI-compatible server
  ([how](docs/models.md)); the agent still needs Bedrock or Claude Code.
- **Encrypted voiceprints in a [sync folder](docs/several-macs.md).** They stay on the Mac unless
  you ask, and are not encrypted when you do.

## Wanted: speaker names for more call apps

whisp reads names from the windows of Teams, Zoom, Google Meet, Slack and Webex. Teaching it another
app means telling it which parts of the window are people (see [CONTRIBUTING.md](CONTRIBUTING.md));
it finds out by itself how that app shows who speaks. Wanted:

- WhatsApp and FaceTime
- Discord

## Later

- An optional notice pasted into the meeting chat, saying the call is being transcribed.
- More languages for meetings, beyond English and Hindi.
- On [Linux and Windows](docs/linux-and-windows.md): an app window, names from Teams, and the voice agent.
  Shortcuts and pasting on Wayland, through the desktop's own portals.
- A notarised download and a Homebrew cask. Both need a paid Apple Developer account; the npm
  install works without one ([why](docs/faq.md#why-isnt-whisp-notarised)).

## Not planned

- Accounts or a hosted service run by this project.
- Analytics that run without asking, or that carry anything you said, wrote or asked. whisp can
  share [a page of numbers](docs/privacy.md#sharing-how-whisp-is-doing), and only after a yes.
- A bot that joins calls.
