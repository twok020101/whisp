# What leaves your Mac

whisp has no account and no server of its own. It tells its developer nothing unless you
[say yes to that](#sharing-how-whisp-is-doing), and then only numbers. This page lists everything it sends
and every host it contacts, so you can check it with a network monitor such as Little Snitch or
LuLu. If you see a connection that is not on this page, that is a bug: please
[report it](../SECURITY.md).

It says Mac, and all of it holds on Linux and Windows too, where whisp has no voice agent yet. The
folders have [other names there](linux-and-windows.md#where-things-are).

## What is sent, and where

| What | Goes to | When |
|---|---|---|
| The text of a dictation | Your model (below) | After each dictation, if `cleanup = true` |
| A meeting's transcript | Your model | Once, when the call ends, to write the notes |
| A question about your meetings, with the names of your meetings and of the people in them, then the lines that match it (at most 40,000 characters; notes and transcripts of whole meetings only when they fit in that) | Your model | Only when you ask, in the app or with `whisp notes ask`. The search itself runs on the Mac. `whisp notes ask --passages` shows the lines without an answer |
| What you ask the voice agent, and what it reads from app windows as text or finds in your meetings to answer | Your model | Only while the agent is on and you talk to it |
| The first words of a request to the voice agent, and what it looks up for them | Your model | While you are still speaking, also when you then throw the request away. `[agent] early_start = false`: only once you have finished |
| Screenshots | Your model | Only while the agent is on and `[agent] screenshots` is on (the default; set it to `false` to stop them) |
| Numbers about how whisp did that day ([all of them](#sharing-how-whisp-is-doing)) | whisp's developer, through PostHog in the EU | Once a day, only after you said yes. This version has nowhere to send them yet, so it neither asks nor sends |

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
| `music.youtube.com`, `itunes.apple.com` | When you ask the agent to play something: the song's name, sent to the search of the player that will play it (YouTube Music's own, or Apple's for Apple Music, which also gets the country set on the Mac, for its store). Nothing else goes along, and nothing is sent for Spotify | Name Spotify, or don't ask the agent for music |
| `registry.npmjs.org` | Once a day, asks which version is the latest. A newer one is installed through `npm` | `[update] auto = "off"` |
| `eu.i.posthog.com` | Once a day, the numbers below, if you said yes to sharing them | Say no, or `whisp usage off`. It is off until you say yes |

Apart from the name of a song you ask for and the last one, these requests carry no identifier and
nothing about you or your use of whisp. The last one carries what the next section lists.

## Sharing how whisp is doing

To repair what whisp gets wrong, and to know which parts are worth building, its developer needs to
see more than their own Mac. So whisp asks once whether it may send numbers. Until you say yes
nothing is sent, and days before the yes never are. You can change your mind under Settings,
Privacy (in the terminal, Settings, About), or with `whisp usage on` and `whisp usage off`.
`[usage] share` in the config holds the answer, and `whisp sync` does not carry it to your other
Macs. **`whisp usage` prints today's report exactly as it would be sent.**

What you said, wrote, corrected or asked is never in it, nor the name of a person, meeting, file,
app or model. Only numbers, yes or no, and words from fixed lists in
[`src/usage.rs`](../src/usage.rs) can be, and a test fills every text whisp keeps with a marker and
checks that it comes out nowhere. A report has a new random id each day: whisp sends nothing that
links your days. PostHog sees the internet address a report comes from, as any server does; whisp asks it
not to look up a place for it, and the project is set to throw the address away.

| Event | Field | What it is |
|---|---|---|
| all | `version` | whisp's version |
| `whisp day` | `dictations`, `dictated_words` | How many |
| | `unsure_dictations`, `mean_confidence` | How sure the speech model was of itself |
| | `checked_dictations`, `checked_words`, `changed_words`, `fixed_dictations` | How many dictated words you changed in the minute after (below) |
| | `mean_kept_by_cleanup`, `mean_transcribe_ms` | How much of the text the cleanup left as heard, and how long the speech model took |
| | `dictionary_words_added` | How many words and replacements were added to your dictionary |
| | `meetings`, `meeting_minutes`, `meetings_without_notes`, `room_meetings` | How many, how long, and how many ended without notes |
| | `lines_english`, `lines_hindi`, `lines_other` | Transcript lines by language |
| | `speakers_named`, `speakers_renamed` | How often you named a speaker, and how often whisp had the wrong name |
| | `agent_requests`, `agent_failed`, `agent_stopped`, `agent_corrected` | Requests to the voice agent, and how many failed, were stopped by you, or were followed by a correction |
| | `notes_read_by_agents` | How often a coding agent read your notes through `whisp mcp` |
| | `model_calls`, `model_failures` | Calls to your text model, and how many failed |
| | `warnings`, `errors`, `crashes` | How many |
| | `days_used_of_28`, `dictation_days_of_28`, `meeting_days_of_28`, `agent_days_of_28` | On how many of the last 28 days each was used, as a range ("2 to 5") |
| | `first_use_this_week`, `first_use_this_month`, `using_whisp_for` | To count people per week and month, and "under a week", "1 to 4 weeks", "1 to 3 months" or "over 3 months" |
| | `cleanup_on`, `agent_on`, `wake_word_on`, `sync_on`, `team_dictionary_on` | Whether each is switched on |
| | `text_model_from`, `agent_brain_from` | The kind of provider: `auto`, `bedrock`, `claude-code`, `openai`, `none`. Never the model or its address |
| `whisp meetings` | `app`, `times`, `minutes`, `speakers_with_name`, `speakers_unsure`, `speakers_without_name`, `words_with_name`, `words_unsure`, `words_without_name` | One line for each calling app, from a fixed list (Teams, Zoom, Google Meet and so on; any other is "other"): how many speakers whisp could name, was unsure of, and could not name. Never a name |
| `whisp task` | `about`, `came_by`, `times`, `failed`, `stopped` | One line for each kind of request to the agent: "mail or calendar", "chat", "browser" and so on, from a fixed list of well-known apps (any other is "another app"), and whether it came by key, wake word or typing |
| `whisp trouble` | `place`, `level`, `times` | Where in whisp's code a warning, error or crash came from, like `src/stt.rs:120`. Never its message |

**How changed words are counted.** While sharing is on, whisp looks at the text field a dictation
went into for one minute, compares it with what it pasted, and keeps two numbers: words dictated and
words changed. The text itself is not kept, logged or sent. Password fields are never read, and an app that
does not show its text to Accessibility is not counted.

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
| Voiceprints (numbers, never audio) | `voices.json`, your own in `my-voice.json`, and those of each meeting's speakers, so that you can name them later, in `meeting-voices/`, all in `~/Library/Application Support/whisp`. A meeting's are deleted a month after its note is gone |
| The words each named colleague uses (counts, never sentences) | `people.json`, same folder |
| The names of your apps and command-line tools, so whisp hears them right. They go to your organization's cleanup model with your dictionary, as spellings; `mac_words = false` stops that | `agent/app-map.json`, same folder |
| What the agent was taught | `agent-memory.json`, same folder |
| How each call app's window shows who is speaking (the name of a style in that app, nothing about people) | `call-marks.json`, same folder |
| Usage counts and timings, and where in the code something went wrong (never text) | `stats.jsonl`, same folder |
| The day of the last report and the size of your dictionary then, if you share numbers | `usage.json`, same folder |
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

While a call is recorded, whisp reads the call's window as text through Accessibility: the names of
the people on it, who is muted, and how their tiles look and how large they are. In a browser it reads the call's page only.
It takes no picture. The names go into the transcript; the rest is forgotten when the call ends.

The MCP server (`whisp mcp`) is a local process that a coding agent starts. It reads the notes
folder, changes nothing and makes no network connection. The agent that reads your notes sends
what it reads to its own model, so connect only agents your organization allows.

## Promises

- Nothing about how you use whisp is sent before you say yes, and never any text, name or sound.
  Each number is on this page.
- No account and no whisp-run server. [Sync](several-macs.md) is off until you choose a folder,
  and then only reads and writes files in it.
- A new host is added to this page in the same change that adds it to the code.
