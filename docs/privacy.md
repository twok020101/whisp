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
| What you ask the voice agent, and what it reads from app windows as text | Your model | Only while the agent is on and you talk to it |
| Screenshots | Your model | Only while the agent is on and `[agent] screenshots` is on (the default; set it to `false` to stop them) |

Audio is never sent anywhere. Speech is turned into text on the Mac. While a meeting is recorded,
its audio is kept in a temporary file on the Mac (`~/Library/Application Support/whisp/tmp`) to tell
the voices apart, and deleted once the note is saved. If whisp is cut off during a meeting, that
happens the next time it starts. With `[logs] words = true` (off unless you set it) the last ten requests to the voice agent are
kept as recordings in `agent/heard` beside it, to find out why a word was misheard.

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
| Meeting notes and transcripts | `[meeting] notes_dir` (Markdown files) |
| What `whisp sync` last saw | `sync-state.json` in `~/Library/Application Support/whisp` |
| Settings and your dictionary | `~/.config/whisp/config.toml` |
| Voiceprints (numbers, never audio) | `voices.json`, your own in `my-voice.json`, and those of each meeting's speakers, so that you can name them later, in `meeting-voices/`, all in `~/Library/Application Support/whisp`. A meeting's are deleted a month after its note is gone |
| The words each named colleague uses (counts, never sentences) | `people.json`, same folder |
| The names of your apps and command-line tools, so whisp hears them right. They go to your organization's cleanup model with your dictionary, as spellings; `mac_words = false` stops that | `agent/app-map.json`, same folder |
| What the agent was taught | `agent-memory.json`, same folder |
| Usage counts and timings (never text) | `stats.jsonl`, same folder |
| What you asked the voice agent, each step it took with what came out, and its answers, so you can look back | `agent/activity.jsonl` and one older file, 4 MB each, same folder |
| What commands the agent left running have printed | `agent/tasks/`, same folder |
| Logs: what whisp did and when, how many words were said, never which | `logs/`, same folder; kept for 14 days. An error that is about a file names the file |

Nothing of this is deleted by itself unless the table says so. `[keep] meetings_days` and
`agent_days` (Settings → Meetings and Agent) delete meetings, and what you asked the agent, after as
many days as you say. `[meeting] remember_voices = false` keeps no voices but your own, and deletes
those learnt so far. A company can decide these for everyone: [whisp in a company](companies.md).

whisp's folders open for your account only. So does the notes folder, if whisp made it; one you
chose yourself keeps the rights you gave it.

`[logs] words = true` adds what was said, asked and answered to the logs, for finding out why a
word was misheard. Those go into files of their own (`whisp-<day>.log`), as do the logs of whisp
2.9 and earlier, which all had the words. They are deleted after 14 days too, and `whisp logs
--bundle` leaves them out.

The MCP server (`whisp mcp`) is a local process that a coding agent starts. It reads the notes
folder, changes nothing and makes no network connection. The agent that reads your notes sends
what it reads to its own model, so connect only agents your organization allows.

## Promises

- No analytics or telemetry in the app.
- No account and no whisp-run server. [Sync](several-macs.md) is off until you choose a folder,
  and then only reads and writes files in it.
- A new host is added to this page in the same change that adds it to the code.
