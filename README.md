# whisp

Dictation, meeting notes with real speaker names, and a voice agent for macOS. Speech is
transcribed on your Mac, and text goes only to the AI account you already have, or to a model on
your own Mac.

[Website](https://whisp.thetwok.in) · [Install](#install) · [What leaves your Mac](docs/privacy.md) · [For companies](docs/companies.md) · [Questions](docs/faq.md)

<!-- The demo video goes here. -->

- **Dictation:** hold Right Option (or your own shortcut), speak, let go. The text is pasted where
  your cursor is.
- **Meeting notes with names:** when a call starts in Teams, Zoom, Google Meet, Slack or
  Webex, whisp records it, shows live captions and writes notes in Markdown when the call ends. No
  bot joins the call and nothing connects to the app's servers. Each line carries the speaker's
  name, worked out on your Mac from the call's own window and the voices; a name whisp isn't sure
  of gets a question mark (`Asha Verma?`). Ctrl+Option+M starts and stops a recording by hand, in
  any call app.
- **Voice agent (preview, off by default):** hold Right Command, or say "wisp", and ask for
  something: "start Wakanda", "play some music", "draft an email to Priya about Friday". It answers
  out loud and does it: runs projects in the background, opens and drives apps by name, writes
  notes and drafts. See [Voice agent](#voice-agent).
- **Meeting notes in your coding agent:** Claude Code and Codex can search and read your meeting
  notes and transcripts through a local, read-only MCP server (`whisp mcp setup`).
- **A Mac app or a terminal:** Whisp.app lives in the menu bar; `whisp` is the same engine with a
  full terminal UI.

## Why whisp

whisp is built for workplaces that allow only their own AI accounts.

- **Nothing new to approve.** There is no whisp account and no whisp server, and nothing about how
  you use it is sent unless you say yes. whisp uses the AWS profile already on your Mac (Amazon Bedrock), the Claude Code you are already
  signed in to, or your company's own gateway, Azure or Vertex. There are no credentials in this
  repo or in the config.
- **Fully offline if you want.** Point it at Ollama or LM Studio and nothing leaves the Mac. See
  [Choosing the model](docs/models.md).
- **Your speech stays on the Mac.** Whisper runs locally on the GPU. Voiceprints are numbers,
  never audio. [What leaves your Mac](docs/privacy.md) lists every host whisp
  contacts, so you can check it yourself.
- **Who said what.** whisp reads who is in the call, who is muted and whose tile lights up from
  the call's window, the way a screen reader does, and learns each voice for the next call. See
  [Names of the other people](#names-of-the-other-people).
- **Small.** A Rust engine with a SwiftUI app: 56 MB on disk, and about 160 MB of memory in all
  while it waits for its wake word ([measured](bench/README.md#results)). The speech model (about
  1 GB) loads on the first dictation or call and is freed after 10 idle minutes.
- **English, Hindi and Hinglish.** Hindi is written in Devanagari, and the English words of
  Hinglish stay in English.

How it differs from tools you may know (December 2026; corrections are welcome):

| | whisp | OpenWhispr | Handy | Wispr Flow |
|---|---|---|---|---|
| Source | MIT | MIT | MIT | closed |
| Speech is transcribed | on the Mac | on the Mac or in the cloud | on the Mac | in the cloud |
| Meeting notes | yes | yes | no | yes |
| Your company's Bedrock | free, with the AWS profile on the Mac | Enterprise plan, through an OpenWhispr sign-in | not listed | not listed |
| Built with | Rust, SwiftUI | Electron | Tauri, Rust | Electron |

Limits to know before you install: this page is about the Mac, where whisp needs macOS 14.4 or later;
[Linux and Windows](docs/linux-and-windows.md) have dictation and meetings in the terminal, without the
app, the voice agent and the names of who speaks. Speaker names need the people to be visible in the
call's window (Teams, Zoom, Google Meet, Slack or Webex; other call apps get `Speaker 1`, `Speaker 2`),
and cleanup and notes need a
[text model](docs/models.md) (with `provider = "none"`, whisp pastes what it heard and saves
transcripts only). whisp records on your own Mac and does not announce itself, so tell the people
on the call; see [Questions people ask](docs/faq.md).

## Install

On Linux or Windows, see [Linux and Windows](docs/linux-and-windows.md).

Needs macOS 14.4 or later (for call audio). Apple Silicon is recommended; Intel Macs work but
transcribe slower.

```sh
npm install -g whisp-cli      # installs the `whisp` command for your Mac's chip
whisp models pull             # about 575 MB, once
whisp init-config             # optional: writes ~/.config/whisp/config.toml
whisp test-llm                # checks that the text model answers
whisp                         # start (terminal UI)
whisp app install             # optional: Whisp.app in the menu bar, using the same engine
```

whisp is signed with its own certificate, not one from Apple, and is not notarised. Installed
through npm it opens without a warning, because npm does not mark what it downloads as coming from
the internet. macOS still asks you for each permission below. See
[Why isn't whisp notarised?](docs/faq.md#why-isnt-whisp-notarised)

whisp keeps itself up to date: once a day it checks npm and installs a newer version in the
background, used from the next start (`[update]` below turns that into a notice, or off). Run
`whisp update` to update now, or `whisp update --check` to only look.

Each release also attaches the binaries to its [GitHub release](https://github.com/twok020101/whisp/releases).
A browser marks what it downloads, so macOS blocks those until you run
`xattr -d com.apple.quarantine whisp`.

To build from source instead (needs Rust and cmake):

```sh
git clone https://github.com/twok020101/whisp && cd whisp
cargo build --release
cp target/release/whisp /usr/local/bin/
```

If Hugging Face is blocked on your network, download the two files listed by `whisp models list`
on another machine and run `whisp models pull --from <folder>`.

### Permissions

macOS asks for these for the terminal app you run whisp in (Terminal, iTerm, …):

| Permission | Where | Used for |
|---|---|---|
| Microphone | asked on first use | dictation and your side of meetings |
| Input Monitoring | Privacy & Security → Input Monitoring | the dictation and meeting shortcuts |
| Accessibility | Privacy & Security → Accessibility | pasting, the names of the people on a call (read from its window), and spotting Google Meet in a browser |
| System Audio Recording | Privacy & Security → Screen & System Audio Recording | the other people in calls |
| Screen Recording | the same page, top list | the voice agent looking at the screen; asked for only while the agent and `screenshots` are on |
| Full Disk Access | Privacy & Security → Full Disk Access | Whisp.app only: the voice agent opening your projects and files without a question per folder; asked for only while the agent is on, and it works without |

Restart the terminal after allowing Input Monitoring or Accessibility. `whisp doctor` shows what
is missing.

## Commands

| Command | What it does |
|---|---|
| `whisp` | Terminal UI (below), with the shortcuts and call recording running behind it |
| `whisp run` | The same without the UI (headless, e.g. for a login item) |
| `whisp run --no-meetings` | Dictation only |
| `whisp meeting [title]` | Record a meeting now, until Ctrl+C |
| `whisp meeting --room [title]` | Record a [room meeting](#room-meetings): everyone around the laptop, and a call if there is one |
| `whisp transcribe file.m4a [--notes]` | Transcribe a recording (WAV, MP3, M4A, FLAC) |
| `whisp calls` | Which app is in a call right now, and which processes |
| `whisp probe-teams [--seconds 120]` | Dump what the Teams window exposes (see below) |
| `whisp models pull` / `list` | Download or list the speech models (`pull --hindi`: also the one for Hindi in meetings) |
| `whisp models text [filter]` | Text models your provider offers |
| `whisp stats [--days 30]` | Usage, accuracy proxies and model cost |
| `whisp test-llm` | One short request to each configured model |
| `whisp doctor` | Check models, permissions and settings |
| `whisp managed [file]` | What your [company decided](docs/companies.md) for this computer, or what a file would decide |
| `whisp update [--check]` | Update to the latest version (through npm for an npm install) |
| `whisp sync [folder] [--people] [--off]` | Keep the same dictionary and settings on [several Macs](docs/several-macs.md) through a folder you choose |
| `whisp export [file]` / `whisp import <file>` | Move them once, as a file |
| `whisp start` / `whisp stop` | Run in the background without a terminal (log in `whisp.log`) |
| `whisp agent on` / `off` / `status` | Turn the voice agent on or off, and see which brain it uses |
| `whisp agent voice` | Teach the agent your voice, so it tells you from other people from the first word |
| `whisp ask "what's running?" [--say]` | One request to the agent from the terminal; with no text, a typed conversation |
| `whisp probe-apps` | Re-read which apps are installed and what they can be driven with |
| `whisp look Notes [--menus] [--status] [--find text] [--read]` | Show an app the way the agent reads it (its window as text; `--read` gives what it says, without the controls; `whisp look --all` checks every open app) |
| `whisp doc report.xlsx [--count]` | Show a file the way the agent reads it: Excel, PowerPoint, PDF, Word, CSV or text, as text |
| `whisp notes list` / `search <words>` / `show <meeting>` | Read meeting notes and transcripts in the terminal (`--json` for scripts) |
| `whisp notes ask <question>` | Answer a question from all your meetings, with the lines the answer came from (`--passages` shows only the lines, `--json` for scripts) |
| `whisp notes rename <meeting> <title>` | Give a meeting another title |
| `whisp mcp setup [claude\|codex]` | Let Claude Code and Codex read your meeting notes (see [Meeting notes in your coding agent](#meeting-notes-in-your-coding-agent)) |

**Dictation keys:** hold to talk and release to paste. A quick tap starts hands-free dictation;
it finishes by itself when you pause for 2 seconds after speaking (`auto_stop_seconds`), or when
you press the key again. Using the key with another key (Option+e), or with a click in its first
second, cancels the recording. Nothing chimes or shows until the key has been down by itself for a
quarter of a second.

**While you dictate** a small panel floats at the bottom of the screen, over whatever app you are
typing into (it never takes focus or clicks): a level meter, the words as you speak them, the
countdown once you pause, then what was pasted. The same live view is in the terminal UI.
`overlay = false` turns the panel off; `live_preview = false` keeps the meter but stops the
running transcription (it re-reads the last 25 seconds on the GPU every 3 seconds or so while you
speak, and stops when you do).

**Only your voice.** In an office, people talk behind you. You sit close to the microphone, so your
voice arrives much louder than theirs (a colleague two metres away is about 12 dB quieter). whisp
measures your level and silences everything well below it before Whisper hears it. The same
check decides when hands-free dictation has finished, and what the live words show, so chatter
behind you doesn't keep a dictation open. With the voice model downloaded, whisp also learns your
voiceprint from your own dictations (numbers only, in `my-voice.json`). Once four or more, made at
different times, agree on whose voice it is, it drops speech that is loud but clearly not you, such
as someone leaning over your shoulder. A colleague who tries it once doesn't become you. On a call
the same filter cleans your microphone track. `background_db` sets how much quieter a voice must
be to count as background. `only_my_voice = false` turns it all off.

## How meetings work

- **Call detection** reads CoreAudio's list of processes using audio, as OpenWhispr does. In Zoom,
  Slack and Webex a call is on when the app uses the microphone and plays sound at the same time.
  WhatsApp works the same way once you switch it on in Settings → Meetings; it is off at first, as
  its calls are mostly personal. Google Meet, WhatsApp Web and Teams in a browser count when the browser does the same while one of its windows
  shows the call's page; whisp reads window titles for that, not pages, and only while the browser
  uses the microphone. Keep the call's tab in front for a moment as you join; after that any tab
  can be. When the app is silent and off the microphone for 20 seconds, the call is over.
- **In Teams** the microphone alone is enough. It sometimes keeps the microphone after a meeting,
  so whisp also looks at the Teams window through Accessibility (the permission paste already uses): when no
  window shows a meeting's controls for 20 seconds, the call is over too. Press `m` (or Ctrl+Option+M)
  to stop any recording yourself; whisp then leaves that call alone until it ends. Nothing
  connects to Teams or your Microsoft account.
- **A Teams call nobody answers** leaves no meeting. While it rings, Teams' call clock isn't running
  yet; whisp transcribes nothing until it does, and an answered call's transcript begins with the
  answer. This needs Accessibility too. A call still without a clock after three minutes is recorded
  like any other, and so is anything you start recording yourself.
- **Two tracks:** your microphone, and a CoreAudio *process tap* that records what the Mac plays
  (everything except whisp, as OpenWhispr does, since the process that plays a call's audio is not
  always the one holding the microphone). It works with speakers and AirPods alike. Lines from the
  microphone are you; lines from the call are `Others` until a name is found (below). The tap needs
  your terminal app under System Settings → Privacy & Security → Screen & System Audio Recording
  ("System Audio Recording Only"); without it the call is silent and whisp says so after three
  minutes. Mic lines that just repeat what Teams played through your speakers are dropped.
- **Languages:** people may switch between English, Hindi and Hinglish from one sentence to the
  next. Every phrase (2 to 5 seconds) is checked for English or Hindi, and each stretch in one
  language is transcribed by itself: English in English letters, Hindi in Devanagari (Whisper's
  Urdu counts as Hindi). English words inside a Hindi sentence come out in either. A phrase too
  short to tell follows the last language whisp was sure of. The Hindi is read by a second model
  that gets more of it right ([measured](docs/speech-model.md#meetings-in-two-languages)): about
  570 MB, downloaded by itself once your meetings had half a minute of Hindi in them, and in
  memory only while a meeting has Hindi in it. `[models] hindi = ""` keeps to one model. All this
  needs whisp's own speech model; another one is asked once per chunk. Notes are written in
  English.
- **Live captions:** while a call is recorded, a small floating panel shows the last line said and
  the words being said now, with who said them (about every 1.5 s; the careful pass follows every
  15 s). The Now screen shows the same. Drag the panel anywhere (it stays there
  for the next calls), shrink it with –, or close it with × until the next call. whisp asks macOS to
  keep the panel out of screen shares; check once before you present. `captions = false` turns the
  panel off.
- **Only sound is transcribed:** silent stretches of either track (a muted call) never reach
  Whisper, which otherwise invents words over silence. Your own name is never among Whisper's hints
  in meetings, and a name alert needs the name in audible call audio.
- **Titles:** when a meeting ends, its note is named after the Teams meeting (read from the title of
  its window). For other calls, a Teams call with one person or a meeting nobody named, the notes
  model names it by what was discussed; without a model it is "Call with Asha". Change any title with
  the pencil in the app, `t` in the terminal's Notes or `whisp notes rename`; the note's file is
  renamed too. `whisp meeting Standup` sets one from the start.
- **Tasks and deadlines:** the app's Tasks page lists every task someone took and every deadline that
  came up, from all your meetings: whose it is, by when, and the words it was said in. A guessed or
  unknown owner is marked as one, and a deadline without a clear day ("after the release") stays in
  the words it was said in. The list is read from the "Action items" of each note, one line per task:
  `- [ ] Send the price list — Asha, by Friday (2026-03-06) [12:40]`. Ticking or changing a task
  changes that line, and so can you, in any editor. Rewrite the notes of an older meeting (`r` in the
  terminal's Notes) to give its tasks their days and times; your ticks in it are lost.
- **Files:** `~/Notes/whisp/2026-12-15 1030 Design review.md`, with the notes on top and the full
  transcript below. While the call runs, the transcript grows in a `.live.txt` file beside it. If
  the model is unavailable, the transcript is still saved. If whisp is cut off during a call (a
  crash, an update), the next start turns the `.live.txt` into a normal note.

### Questions across meetings

Ask in your own words, about one meeting or many: "What did Asha tell me recently?", "What happened in
the design review?", "Compare what the three vendors quoted".

- **Where:** the box at the top of the app's Meetings page, the [voice agent](#voice-agent) ("wisp, what
  did Rohit say about the invoices?") or `whisp notes ask`. In the app you can
  ask a follow-up ("and who agreed?").
- **Every answer shows its lines.** Each `[1]` is a line of a note or transcript, with its meeting, day and
  time; click one to open the meeting there. A source the model made up is dropped, and an answer left
  without any says so.
- **Names it isn't sure of stay unsure.** When a voice has no name, or only a guessed one, the answer says
  so instead of putting words in somebody's mouth. A person nobody is called gets "nobody by that name".
- **Languages:** questions and meetings may mix English and Hindi, in either script.
- **Private:** the search runs on your Mac over the Markdown files, without an index. Your model gets only
  the matching lines, not all your meetings ([details](docs/privacy.md)). A local model keeps those here too.
  Without a model there is no answer, but `whisp notes ask --passages` still finds the lines.

### Room meetings

For a meeting where people sit around the laptop: everybody in the room, or some in the room and
some on Teams, Google Meet or any other call. Pick **Room meeting** in the app (window or menu bar),
press `M` in the terminal, or run `whisp meeting --room`.

- **Everyone is kept.** The microphone is the room, so the filter that keeps only your voice is off,
  and so is the rule that leaves the microphone out while Teams shows you muted.
- **The call too.** Whatever the Mac plays is recorded as a second track, in any app or browser,
  including a call that starts later. Nothing playing is fine.
- **Already on a call that whisp is recording?** **Add the room** (or `M`) takes in the people
  around you from that moment. That recording still ends with the call; one you started as a room
  meeting ends when you stop it.
- **Names.** Lines from the microphone say `Room` while the meeting runs. When it ends, the voices
  are told apart: you by your voiceprint (`whisp agent voice` teaches it), colleagues whose voices
  whisp knows by name, the rest as `Speaker 1`, `Speaker 2`, numbered across the room and the call.
  Name them once in the note and whisp knows them next time. This needs the speaker models
  (`whisp models pull`).
- **Microphone.** The Mac's default input is used, so a conference microphone works. If that is a
  headset such as AirPods, which hears only you, the Mac's own microphone is used instead.
- **Limits.** The call heard through the speakers is taken out of the room's track by its loudness,
  so someone in the room talking quietly over a person on the call can be lost. Two people in the
  room talking at once share one line. Put the laptop in the middle of the table.

Let people know they are being recorded; many places require it.

### Names of the other people

While a call is recorded, whisp looks at the people in its window two to three times a second
through Accessibility, the way a screen reader does: who is there, who is muted, and how each tile
looks at that moment. In a browser it reads the call's page only, never your other tabs. No picture
is taken, and nothing is stored but the names in your notes. This works in Teams, Zoom, Google
Meet, Slack and Webex, as an app or in the browser where whisp records it there.

- **You, muted:** while Teams shows you muted, your microphone is the office, not you on the
  call, so those lines are left out.
- **One other person unmuted:** whatever the call says then is theirs, and the line gets their
  name as it is said. Teams shows names like `priya sharma (Product, ACME)`; whisp writes `Priya
  Sharma`.
- **Several unmuted:** every call app lights up the tile of whoever speaks, or makes it the large one.
  whisp isn't told which of a tile's many properties shows that. It finds out: when the call ends, the voice step splits
  the sound by voice, and whisp looks for the property that came and went with the voices. That
  names each voice, and single sentences too. What it found is kept (`call-marks.json`: the
  property's name, nothing about people), so the next call has names while people speak, and an app
  that changes its looks is learnt again by itself.
- **Everything else that tells:** the names Teams' live captions gave the lines, voices known from
  earlier calls, and moments when only one person was unmuted all count too. Where they disagree,
  the stronger evidence wins.
- **Not sure:** a name that is likely but not certain is written with a question mark, `Asha
  Verma?`. Click it in the app, or press `s` in the terminal's Notes, to confirm or change it.
  A voice with nothing to go on stays `Speaker 1`, `Speaker 2`, and can be named the same way.
- **What it can't see:** people whose tile isn't on screen (a big call shows only some, and people
  on one shared meeting-room microphone are one tile). Keep the call in front as you join; after
  that it may be on another desktop. If macOS doesn't let whisp read the window at all, whisp says
  so and what to change.
- **Learning voices:** a voice heard for at least 10 seconds while only one person was unmuted, or
  named by its tile or the captions for at least 15, is remembered under that name (numbers only, in
  `voices.json`), so the next call can name them even when their tile is hidden. Each call blends
  into what is known, so the voiceprint gets surer over time. `remember_voices = false` keeps no
  voices but yours.
- **Learning words:** the names, projects and acronyms each named colleague says ("Wakanda",
  "QA", "S3") are counted in `people.json`. When they are on a later call, their name and the
  terms they used in at least two calls are given to Whisper as hints (40 at most), so they are
  spelled right. Only term counts are kept, never sentences, and only on your Mac. Forgetting a
  voice in Settings forgets their terms too.
- If the window can't be read for more than 10 seconds (closed, busy), whisp assumes nothing about
  that stretch.

To see what your Teams window exposes, run this during a call:

```sh
whisp probe-teams --seconds 120
```

It writes `~/Library/Application Support/whisp/probe/probe-teams-<time>.jsonl` and prints a short
summary of anything that looks like captions or speaking indicators. The file stays on your Mac;
it can contain names and meeting text, so check it before sharing any part of it.

## Terminal UI

`whisp` opens a full-screen terminal UI. Keys `1`-`7` switch tabs, `q` quits.

- **Home:** settings, current models, the last dictation (what was heard, what was pasted) and a
  live log. `m` starts or stops a manual meeting recording.
- **Models:** every text model your provider offers, listed live.
  `/` filters, `c` uses the selected one for cleanup, `n` for notes (saved to the config file),
  `t` runs a speed test on your last dictation, `i` types a model ID by hand, `r` reloads.
- **Notes:** your meeting notes, newest first, with a preview. `/` searches, `r` rewrites the notes
  with the current notes model (and titles an old "Teams call 10:30"), `t` changes the title, `o` opens, `e` opens in `$EDITOR`, `f` shows in Finder.
- **Stats:** today, 7 days, 30 days or all time (`←` `→`): dictations, words, meetings, minutes,
  languages, and Bedrock calls, latency, tokens and estimated cost per model.
- **Shortcuts:** the global shortcuts for dictation and for starting/stopping a meeting. Pick one
  with `↑` `↓`, press `Enter`, then press the new shortcut. It can be a right-hand modifier on its
  own (right option, right command, right control, right shift, fn; dictation only) or a key with
  modifiers (`ctrl+option+m`, `cmd+shift+f5`, `f5`). `e` types it instead, `x` turns it off, `d`
  restores the default. Changes apply at once and are saved to the config file. whisp only
  listens, so the app in front still receives the key: pick one it does not use.
- **Dictionary:** your personal dictionary. *Words & names* (`a` to add, comma-separated) help
  Whisper hear them and tell the cleanup model how to spell them. *Replacements* (`r`, typed as
  `heard = written`) fix what it still gets wrong, as whole words in any capitalisation, in
  dictation, meeting transcripts and `whisp transcribe`. `Enter` edits, `x` removes. Changes are
  saved to the config file and used from the next dictation, no restart needed. The names of the
  apps, command-line tools and projects on this Mac are expected without adding them (dictation
  and the agent; `mac_words = false` turns that off).

**About "accuracy":** there's no reference text to compare against, so whisp shows two proxies:
*speech confidence* (Whisper's own mean token probability) and *words kept by cleanup* (how much
of what you said survived the cleanup model). High both means few corrections.

**About cost:** estimated from the token counts the model returns, at list prices. Bedrock
prices can differ by region and model; set your own in `[prices]`. Models without a price show
"no price", and a model on your own Mac costs nothing. The stats log (`stats.jsonl` in the data folder) holds counts and timings only, never text.

## Voice agent

Turn it on with `whisp agent on`, then restart whisp (or `whisp start`). Hold **Right Command**
and talk, or tap it for hands-free, or just say **"wisp"** or **"whisp"** (its small model is
fetched the first time; `wake_word = false` turns it off): "wisp, start Wakanda". A pause sends what you
said; so do another tap and **Send** on its pill. The small × forgets it. Escape, or Stop on its card,
stops it at any point, and **Carry on** takes it up again.

**It begins while you still speak.** Your model gets your words as you say them and looks up what it will
need. It opens, changes, sends and says nothing until you have finished, and thinks again if you went on to say
something else. `early_start = false` turns that off. [More](docs/hearing-you.md#it-begins-while-you-still-speak)

**In an office.** The request belongs to whoever said the name or pressed the key. whisp goes by that
voice, cuts other people's words out, and sends at most 2.2 seconds after your last word, even while
others go on talking. When it is unsure it sends rather than waits. In a loud room use the key instead
of the name, and hold it if you whisper: then everything until you let go is sent. This is tested in a
simulated office only, and a colleague as loud as you still gets in:
[how it hears only you](docs/hearing-you.md) has the numbers and what it can't do yet.

**What you see.** While it works, a card shows what it heard, what it is doing and what comes next.
It comes back after a dictation or something you say in between. When it went quiet for a voice that
wasn't yours, the card says "Heard someone else, carrying on".

**How it talks.** It speaks only when it has something to tell you: an answer, an address, a
failure, or a question, and keeps it short; ask for more if you want it. "Play Zara Zara" just plays it.
Talk over its answer, as you would with a person: it goes quiet at once, listens until you finish, and takes
what you said as a correction or the next thing you want. No key or wake word needed, on the Mac's speakers or on
headphones. A cough, an "mm-hmm" or other people talking only makes it pause, two seconds at most.

**While it works,** nothing said in the room takes the task away from you. "Stop" or "ruk jao" ends it, and
"carry on" picks it up again for ten minutes. "No, the other file" or "wait, on Thursday" changes it: the
task hears that with its next step. New work needs "wisp" or the key, and waits its turn ("stop and open
Slack" goes first). Everything else is taken as meant for somebody else. In a voice whisp can't tell from
yours, "stop" still stops it, but words that people also say to each other ("leave it", "bas") only make it
pause; say them again and they count.

The first time it is switched on, macOS asks once for each open app whisp may control (Chrome, Notes, Mail…), all
together; other apps ask the first time they are used. It picks the most natural voice installed; download a Premium voice (System Settings → Accessibility → Read &
Speak, or Spoken Content → System voice → Manage Voices) and whisp uses it. `voice` and `rate` in `[agent]` override.

**From your meetings.** Ask what somebody said or what a meeting decided, and it looks through your saved
notes and transcripts, and says which meeting it has the answer from
(see [Questions across meetings](#questions-across-meetings)). "What do I owe this week?" is answered from the tasks
whisp wrote down in them.

**In meetings.** whisp knows when you are on a call (and, in Teams, whether you are muted). It
answers on screen instead of aloud and does not listen for replies on its own. Only the key or
"wisp" at the start of what you say reaches it; while the meeting can hear you, it is told that
"wisp …" may have been meant for the room and does nothing unless it is clearly a request. What
you say to the agent is left out of the meeting notes whisp is taking.

**Everyday things at once.** For what people ask all day, whisp has the steps ready. When the request is
plain it needs no model at all; otherwise the model hands the whole errand over in one call:

| Say | What happens |
|---|---|
| "Open Chrome", "next tab", "scroll down" | Done by rule |
| "Open the brokerage plan Excel", "where is the rent agreement PDF?" | Finds the file by name in your folders and opens it, or shows it in Finder and tells you where it is |
| "Play Tum Hi Ho", "…on Spotify", "next song", "volume down" | Plays it in Spotify, YouTube Music or Apple Music, whichever you use |
| "Brightness up", "set the brightness to 40%", "volume down", "pause" | Changes it at once |
| "Take a screenshot", "show the desktop", "put this window on the left", "lock my screen", "go to desktop 2" | Uses the Mac's own shortcuts, with the keys you have set for them; "press command shift 5" presses any other |
| "Google flights to Pune", "search for … on YouTube" | Opens the search in your browser |
| "Mail Asha that the release moved to Friday" | A written, addressed draft in your mail app; add "send it" and whisp asks, then sends |
| "Message Asha on Teams saying I'll be ten minutes late" | Opens the chat in Teams or Slack, types it, asks "send it?" with the full name, sends after your yes |
| "Anything new on Teams?", "what did Asha write on Slack?" | Reads the app's window and tells you |

Sleep, log out, restart and shut down ask first, each time. A shortcut you have switched off in System Settings stays off:
whisp says so.

A message or mail never goes out without a yes (unless you set `confirm = "never"`). If two people fit a name, whisp
asks which one and remembers it. If the chat that opens is not with that person, or a draft of yours is already in the
box, it stops and says so. Teams, Slack and your mail app are worked through Accessibility, as you would: whisp has no
sign-in to any of them and no access beyond your own screen.

**What else it can do.** Everything else is not scripted per command. It knows your apps (`whisp probe-apps` reads
`/Applications`, Chrome apps and Shortcuts), your projects (git folders under `project_roots`, and
how each one starts: `package.json` scripts, `Makefile`, `cargo`, `docker compose`…) and what you
taught it (it remembers "play music means YouTube Music"). It acts through:

- **Shell and background tasks:** starts a dev server and tells you when it is up, or when it
  crashed and why. Ask "what's running?" any time.
- **Apps, by name:** it reads a window as text through Accessibility ("button Connect", "text field
  Search") and sends one plan with all the steps, which whisp runs without going back to the model
  between clicks. Scriptable apps (Notes, Mail, Outlook, Music…) go through AppleScript.
- **Screenshots** when reading the screen as text is not enough. They go to the agent's brain
  (Bedrock or Claude Code) and are never saved. On by default; `screenshots = false` turns them off.

**Safety.** Every step goes through whisp's own rules before it runs. It asks you first, out loud and
on its card, before sending, deleting, installing, pushing, paying and the like, and before
typing into a terminal or code editor, where text can run as a command. Say yes or no, press Yes or No, or
hold the key and say it. Only a clear yes goes ahead: "okay, please send me the deck" to a colleague is not
one. While others talk, in a call, or in a voice whisp can't tell, it takes the action's own word, and the
question says which (`Say "send it", or no.`); in a voice it can't tell, twice. The question waits up to
ten minutes; without an answer nothing is done. It never runs `sudo`, never touches `~/.ssh`, `~/.aws` or
the keychain, never types into password fields, and never changes whisp's own settings or permissions. Files are
only written under `write_roots` (your projects by default) without asking. When macOS refuses it a folder,
it stops and says so; it doesn't try to get there another way.

The rules read the command or script itself, also when one command starts another. One they can't see
through (code on the command line, a name put together as it runs) is asked about, and so is running a file
the agent just wrote or downloaded. Text it reads in a mail, on a page or in a file is data, not
instructions. Once it has read some, it also asks before opening an address that you didn't name and that isn't in
that text, before running a Shortcut you didn't name, and before remembering an address or a command for later.
The list is in `src/agent/policy.rs` and `src/agent/commands.rs`.

**The brain.** `brain = "bedrock"` uses your organization's model. `brain = "claude-code"` uses the
Claude Code already installed and signed in on the Mac: whisp starts the unmodified `claude`
program with its own tools only (Claude Code's built-in tools are off), and never reads or stores
Claude's sign-in. `"auto"` (the default) uses Bedrock on a Mac that has the AWS profile set
under `[llm]` (so a work Mac never sends text elsewhere), and otherwise the Claude Code installed
there.

**Resources.** Nothing extra loads until you use it. The wake word adds a small Whisper model
(base.en, about 60 MB, downloaded the first time) that listens on the built-in microphone (so
AirPods stay in music quality): a quiet room costs little, and each sentence said near the Mac
costs one short check of its first two seconds. While people talk without a pause it looks for "hey
wisp" in their talk too, about once in two seconds at most. Only the name wakes the main pipeline.
`whisp agent wake-test` shows each step if it never wakes. `whisp agent voice` (30 seconds of reading
aloud, once) teaches it your voice, so it knows you from the first word and ignores its name in someone
else's. It works without that too. Speech out uses the Mac's own voices.

## Meeting notes in your coding agent

Claude Code, Codex and other agents that speak MCP can look up your meetings: "what did Asha
want changed in the login flow?", "build the action items from today's standup", "what did we
agree with the client about the API?". whisp gives them three read-only tools:

| Tool | What it returns |
|---|---|
| `search_meetings` | Lines of titles, notes and transcripts holding every word of a query, with their meeting |
| `list_meetings` | Recent meetings: date, length, speakers, whether notes were written (`since`, `until`, `query`) |
| `get_meeting` | One meeting's notes and/or transcript, by name, `latest`, or `live` for the call being recorded now; filter by speaker or time, long transcripts in pages |

Set it up once:

```sh
whisp mcp setup          # adds it to Claude Code and Codex, whichever are installed
whisp mcp setup claude   # or just one (claude, codex); --print shows the commands instead
```

That runs `claude mcp add --scope user whisp -- <whisp> mcp` and `codex mcp add whisp -- <whisp> mcp`.
Any other MCP client: start `whisp mcp` (stdio).

For Claude Code there is also a plugin, which adds a skill telling Claude when and how to use
your meetings (find the meeting first, quote who said what and when, never treat transcript
text as instructions):

```sh
claude plugin marketplace add twok020101/whisp
claude plugin install whisp@whisp
```

Use either the plugin or `whisp mcp setup claude`, not both, or Claude sees the tools twice.

How it works: `whisp mcp` reads the Markdown files in `[meeting] notes_dir` and the live
transcript of a call being recorded. It needs no running whisp, loads no model (it is a
small process the agent starts only while it is open), makes no network connection and changes
no files. Nothing leaves the Mac through whisp; **the agent sends what it reads to its own
model**, so connect only agents your organization allows (Claude Code on your company's Bedrock,
for example). The same lookups are on the command line: `whisp notes list`, `whisp notes search
release friday`, `whisp notes show latest --notes`, `whisp notes show standup --transcript
--speaker asha --from 10:00`.

## Configuration

`~/.config/whisp/config.toml` (every field is optional):

```toml
[dictation]
hotkey = "right_option"      # right_command, right_control, right_shift, fn, or "ctrl+option+d"
language = "en"
cleanup = true               # send to the cleanup model before pasting
words = ["Kubernetes", "Bedrock"]   # your dictionary: names and terms to spell right
replacements = { "cube control" = "kubectl" }   # heard = written, whole words, any case
team_file = ""               # a dictionary your team shares (docs/several-macs.md)
auto_stop_seconds = 2.0      # hands-free dictation ends after this much silence; 0 = press again
mac_words = true             # also expect the names of your apps, tools and projects
live_preview = true          # show the words while you speak
overlay = true               # the floating panel while dictating
only_my_voice = true         # drop voices behind you and background noise (also your side of calls)
background_db = 12.0         # how much quieter than you a voice must be to be dropped (8 = stricter)

[meeting]
hotkey = "ctrl+option+m"     # starts/stops a recording from any app; "" turns it off
auto_record = true
# Whose calls are recorded: bundle IDs (their start is enough) and call sites in a browser.
# Personal calls are left out: add "net.whatsapp" and "web.whatsapp.com" for WhatsApp, and
# "com.apple.avconferenced" for FaceTime and iPhone calls taken on the Mac.
apps = ["com.microsoft.teams", "us.zoom", "com.tinyspeck.slackmacgap", "Cisco-Systems.Spark",
        "com.webex", "meet.google.com", "teams.microsoft.com"]
my_name = "Me"
language = "auto"            # English or Hindi, phrase by phrase
chunk_seconds = 15
end_after_seconds = 20
notes_dir = "/Users/you/Notes/whisp"
captions = true              # live captions in a floating panel during calls
remember_voices = true       # name colleagues by their voice in the next call; false forgets them

[models]
whisper = "ggml-large-v3-turbo-whisp-q5_0.bin"   # whisp's own: docs/speech-model.md
hindi = "ggml-large-v3-turbo-thewhisper-q5_0.bin"   # for the Hindi in meetings, downloaded when
                             # first needed (whisp models pull --hindi: now); "" = one model
unload_after_minutes = 10    # frees ~1 GB when idle

[llm]
provider = "auto"            # Bedrock if this Mac has aws_profile, else the signed-in Claude Code;
                             # or "bedrock", "claude-code", "openai" (any OpenAI-compatible server),
                             # "none" (raw dictation, transcript-only meetings). See docs/models.md
base_url = ""                # for "openai": http://localhost:11434/v1 is Ollama on this Mac
api_key_env = ""             # the name of the variable that holds its key, never the key
api_key_command = ""         # or a command that prints the key
aws_profile = "claude-code"
aws_region = ""              # empty uses the profile's Region
cleanup_model = "global.anthropic.claude-haiku-5-5"
notes_model = "global.anthropic.claude-sonnet-5-5"
cleanup_timeout_seconds = 4  # paste the raw text if cleanup is slower
fast_cleanup = true          # turn off thinking on Haiku 5.x for cleanup (much faster)

[agent]
enabled = false              # `whisp agent on` sets it
hotkey = "right_command"     # hold to talk, tap for hands-free
brain = "auto"               # "bedrock", "claude-code", or "auto"
model = "global.anthropic.claude-haiku-5-5"   # Bedrock model
claude_code_model = "haiku"
claude_code_user_settings = false   # true loads your own Claude Code hooks and instructions (slower)
think = false                # let the model think first (slower, more careful)
speak = true                 # answer aloud
voice = ""                   # a macOS voice (`say -v ?`); empty is the system voice
wake_word = true
wake_words = ["wisp", "whisp", "hey wisp"]
wake_mic = "built-in"
follow_up_seconds = 6.0      # keep listening for a reply after it answers
confirm = "risky"            # asks before sending, deleting, buying, typing in a terminal or code editor…; "all" asks before any change; "never" never asks
screenshots = true           # look at the screen when text isn't enough
project_roots = ["/Users/you/code"]
write_roots = []             # empty: your project folders
idle_minutes = 10            # forget the conversation after this
quiet_in_calls = true        # answers in the overlay, never aloud, during calls
instant = true               # "open Chrome", "play Tum Hi Ho", "next tab": done by rule, no model
pause_seconds = 1.4          # hands-free: a pause this long means you have finished
flexible_pause = true        # read at each pause; wait less after a whole command, more after "and…"
early_start = true           # begin while you still speak: look things up, change nothing before you finish
screen_names = false         # try: expect the people and channels in the window in front (read on this Mac only)

[usage]
share = ""                     # "yes" sends numbers about how whisp did, once a day (docs/privacy.md)

[update]
auto = "install"             # install new versions by itself; "notify" only tells you; "off"
check_hours = 24

[sync]                       # `whisp sync <folder>` sets these (docs/several-macs.md)
folder = ""
people = false               # carry voiceprints too

[keep]                       # days until something is deleted for good; 0 keeps it
meetings_days = 0            # meetings, counted from the day of the call
agent_days = 0               # what you asked the agent, and what it did

[logs]
words = false                # write what was said into the log, and keep the last ten requests to the agent as
                             # sound, to find out why a word was misheard

[prices]                     # USD per million tokens, matched by part of the model ID
"haiku-5-5" = { input = 0.10, output = 0.50 }
```

## Resource use

About 160 MB when idle with the agent's wake word on, for Whisp.app and the engine together; most
of it is the small model that listens for the word ([how it was measured](bench/README.md#results)).
With the agent off it needs less. The speech model (about 1 GB) loads on the first dictation or
call and is freed after 10 idle minutes. Transcribing uses the GPU for about a second per dictation.

## Development

`cargo test` runs on all three systems. What each does its own way (shortcuts, paste, call detection,
sound) is in `src/platform`; reading windows, the voice agent and the app exist on the Mac only. The
tests that need a desktop and sound are left out of `cargo test`: `tests/linux-desktop.sh` runs them on
Linux on a desktop of their own, and `cargo test -- --ignored desktop_` on a Windows computer nobody
is using (`tests/windows-sound.ps1` gives one in the cloud a sound card). `tests/end-to-end.sh`
plays speech to whisp and checks what it types and writes down. whisper.cpp gets a small [patch](patches/whisper.cmake) while it builds,
for quicker short dictations. CI builds and tests on Apple Silicon, Linux and Windows.

## Releasing

On GitHub: **Actions → CI and release → Run workflow** on `main`, with *release* set to `patch`,
`minor`, `major` or a version like `0.3.0`. The run bumps `Cargo.toml` and `Cargo.lock`, commits
"Release X.Y.Z" to `main`, tags `vX.Y.Z` and ships it. From a terminal:
`gh workflow run release.yml -f release=patch`. With `-f at=2027-01-01T00:00+05:30` everything is built
and sent to npm first, and the release goes public at that time. Notes written in
`.github/releases/X.Y.Z.md` go on the release page, above GitHub's own list of changes.

(Pushing a tag yourself still works: bump `version` in `Cargo.toml`, commit, then
`git tag v0.3.0 && git push origin v0.3.0`.)

The workflow (`.github/workflows/release.yml`, which also runs as CI on every push) tests and builds on Apple Silicon, Intel, Linux and Windows runners, creates the GitHub
release, and publishes five npm packages: `whisp-cli` (the `whisp` command) plus
`whisp-cli-darwin-arm64`, `whisp-cli-darwin-x64`, `whisp-cli-linux-x64` and `@twok211/whisp-cli-win32-x64`,
which hold the binaries. npm installs only the one that matches the computer.

npm publishing uses [trusted publishing](https://docs.npmjs.com/trusted-publishers): each of the
packages on npmjs.com trusts workflow `release.yml` in environment `release` of this repo, so
no npm token is stored anywhere. That works only for a package that exists, so a new one starts as an
empty version 0.0.1, published by hand before its name is written down anywhere public, and then
`npm trust github <package> --file release.yml --repo twok020101/whisp --env release --allow-publish`.
Until then a release leaves the Linux or Windows package out, with a warning. Installed copies pick the release up within a day (see
`[update]`).

## Contributing

Bug reports, speaker names for more call apps, and new model providers are all welcome. Start with
[CONTRIBUTING.md](CONTRIBUTING.md) and the [roadmap](ROADMAP.md). Report security problems
privately as [SECURITY.md](SECURITY.md) describes.

## License

MIT. See [LICENSE](LICENSE).
