# The same setup on several Macs

There is no whisp account. Your dictionary and settings travel through a file or a folder that
you choose, and whisp's makers never see them.

## Keep them the same

Pick a folder all your Macs can see (iCloud Drive, OneDrive, Dropbox, a git checkout) and run this
once on each Mac:

```sh
mkdir -p ~/Library/Mobile\ Documents/com~apple~CloudDocs/whisp
whisp sync ~/Library/Mobile\ Documents/com~apple~CloudDocs/whisp
```

From then on a running whisp looks at the folder every 15 minutes; `whisp sync` does it now, and
`whisp sync --off` stops. In Whisp.app it is under Settings → Updates.

The first Mac's setup is the starting point. A Mac that joins takes its settings and adds its own
words. After that the newest change wins, one word or one setting at a time, so words added on two
Macs are both kept. Changed shortcuts apply from the next start.

## Move them once

```sh
whisp export                    # writes whisp-setup.json
whisp import whisp-setup.json   # on the other Mac
```

What the file has wins, and what only that Mac has stays.

## What travels

| | |
|---|---|
| Always | dictionary words and replacements, shortcuts, language, your name, dictation and meeting settings, the agent's voice and wake word |
| Only with `--people` | voiceprints of the people you named, and the words each of them uses |
| Never | AWS profile, model provider and address, keys, folders, speech model, whether the agent is on, what it may touch and when it asks |

The "never" row is on purpose. A Mac that syncs cannot be made to send its text somewhere else or
to run a command by someone who can write to the folder.

**Voiceprints** are numbers, not audio, but they can recognise a person by voice, and in some
places the law treats them as biometric data. They stay on the Mac unless you add `--people`, and
whisp does not encrypt them in the folder. Use only a folder that is yours.

What the agent was taught (`agent-memory.json`) and your meeting notes are not part of this. Notes
are plain Markdown: point `[meeting] notes_dir` at a synced folder if you want them everywhere.

## A dictionary for the team

Put product names, acronyms and the usual mishearings in one TOML file that everyone can read:

```toml
# whisp-words.toml
words = ["Kubernetes", "Wakanda", "SRE"]

[replacements]
"cube control" = "kubectl"
"sequel" = "SQL"
```

Each person points whisp at it once, in Settings → Dictation or in the config:

```toml
[dictation]
team_file = "~/code/handbook/whisp-words.toml"
```

whisp only reads the file. Your own entries win over the team's, and changes to the file are used
from whisp's next start. Whisper has room for about 200 short words of hints, so keep the list to
what it really gets wrong.
