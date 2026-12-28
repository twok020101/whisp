# What leaves your Mac

whisp has no account, no server of its own and no analytics. This page lists everything it sends
and every host it contacts, so you can check it with a network monitor such as Little Snitch or
LuLu. If you see a connection that is not on this page, that is a bug: please
[report it](../SECURITY.md).

## What is sent, and where

| What | Goes to | When |
|---|---|---|
| The text of a dictation | Your model (below) | After each dictation, if `cleanup = true` |
| A meeting's transcript | Your model | Once, when the call ends, to write the notes |
| A question about your meetings, with the names of your meetings and of the people in them, then the lines that match it (at most 40,000 characters; notes and transcripts of whole meetings only when they fit in that) | Your model | Only when you ask, in the app or with `whisp notes ask`. The search itself runs on the Mac. `whisp notes ask --passages` shows the lines without an answer |
| What you ask the voice agent, and what it reads from app windows as text or finds in your meetings to answer | Your model | Only while the agent is on and you talk to it |
| Screenshots | Your model | Only while the agent is on and `[agent] screenshots` is on (the default; set it to `false` to stop them) |

Audio is never sent anywhere. Speech is turned into text on the Mac. While a meeting is recorded,
its audio is kept in a temporary file on the Mac (`~/Library/Application Support/whisp/tmp`) to tell
the voices apart, and deleted once the note is saved. If whisp is cut off during a meeting, that
happens the next time it starts. The last ten requests to the voice agent are kept as recordings in
`agent/heard` beside it, to find out why a word was misheard.

"Your model" is whichever one `[llm] provider` and `[agent] brain` point to:

- **Amazon Bedrock**, in your own AWS account, with the AWS profile already on the Mac. whisp
  calls `bedrock-runtime.<region>.amazonaws.com` (and `bedrock.<region>.amazonaws.com` to list
  models). The AWS SDK may also contact AWS sign-in endpoints (STS, SSO) to refresh that profile.
- **Claude Code**: whisp starts the `claude` program that is already installed and signed in on
  the Mac. That program connects wherever your Claude Code is set up to connect. whisp never reads
  or stores its sign-in.
- **`provider = "openai"`**: the address you typed in `[llm] base_url`, and no other. whisp does
  not follow redirects. If that address is on this Mac (Ollama, LM Studio), the text never leaves
  it. The key comes from an environment variable or a command you name, is sent only to that
  address, and is never written to the config or the logs. `"auto"` never picks this.
- **`provider = "none"`**: nothing is sent. Dictation is pasted as heard and meetings are saved as
  transcripts.

## Hosts whisp contacts by itself

| Host | Why | How to avoid it |
|---|---|---|
| `huggingface.co` | Downloads the voice activity model, the wake-word model, the natural voice and any other Whisper model you choose, the first time each is needed | Copy the files in with `whisp models pull --from <folder>` |
| `github.com` (and the hosts its downloads redirect to) | Downloads [whisp's speech model](speech-model.md) and, once your meetings have Hindi in them, the one for Hindi, the speaker models, the GPU library for the natural voice, and updates for a copy that was not installed through npm | Same as above; `[update] auto = "off"` |
| `raw.githubusercontent.com` | Once a day, LiteLLM's public model price list (the one `ccusage` reads), for the cost estimates | `[update] auto = "off"`; the price list built into whisp is used |
| `registry.npmjs.org` | Once a day, asks which version is the latest. A newer one is installed through `npm` | `[update] auto = "off"` |

These requests carry no identifier and nothing about you or your use of whisp.

## What the voice agent can reach

The voice agent is off by default. When you turn it on, it can run shell commands and drive apps
for you, and those can use the network as any command or app can (for example, starting a dev
server or opening a web page). Every step goes through whisp's own rules first; see
[Voice agent](../README.md#voice-agent).

## What stays on the Mac

| Data | Where |
|---|---|
| Meeting notes and transcripts | `[meeting] notes_dir` (Markdown files). Searches read these files; no index or second copy is made |
| Questions about your meetings and their answers | Nowhere: gone when the app quits |
| What `whisp sync` last saw | `sync-state.json` in `~/Library/Application Support/whisp` |
| Settings and your dictionary | `~/.config/whisp/config.toml` |
| Voiceprints (numbers, never audio) | `voices.json`, and your own in `my-voice.json`, in `~/Library/Application Support/whisp` |
| The words each named colleague uses (counts, never sentences) | `people.json`, same folder |
| The names of your apps and command-line tools, so whisp hears them right. They go to your organization's cleanup model with your dictionary, as spellings; `mac_words = false` stops that | `agent/app-map.json`, same folder |
| What the agent was taught | `agent-memory.json`, same folder |
| Usage counts and timings (never text) | `stats.jsonl`, same folder |
| Logs, which hold what you dictated | `logs/`, same folder; kept for 14 days |

The MCP server (`whisp mcp`) is a local process that a coding agent starts. It reads the notes
folder, changes nothing and makes no network connection. The agent that reads your notes sends
what it reads to its own model, so connect only agents your organization allows.

## Promises

- No analytics or telemetry in the app.
- No account and no whisp-run server. [Sync](several-macs.md) is off until you choose a folder,
  and then only reads and writes files in it.
- A new host is added to this page in the same change that adds it to the code.
