# whisp in a company

For the people who look after a company's computers. You can decide any of whisp's settings for
everyone: what you decide wins over the person's own settings, shows a lock in Whisp.app, and
can't be changed there or with `whisp`. What you leave out stays their choice. There is no server
and no account; it is one file on each computer.

What whisp sends, keeps and contacts is on its own page: [What leaves your Mac](privacy.md).

## The file

The file has the same sections and names as whisp's own
[config.toml](../README.md#configuration). Put it here:

| | |
|---|---|
| macOS | `/Library/Application Support/whisp/managed.toml` |
| Linux | `/etc/whisp/managed.toml` |
| Windows | `C:\Program Files\whisp\managed.toml` |

It should belong to the administrator, so that nobody else can change it:

```sh
sudo mkdir -p "/Library/Application Support/whisp"
sudo cp managed.toml "/Library/Application Support/whisp/managed.toml"
sudo chown root:wheel "/Library/Application Support/whisp/managed.toml"
sudo chmod 644 "/Library/Application Support/whisp/managed.toml"
```

This one is strict. Take the lines you want:

```toml
[agent]
enabled = false            # no voice agent: it can run commands and drive apps
# If you allow it, these make it ask before every change, never send a screenshot, and send
# nothing to the model before a request is finished:
# confirm = "all"
# screenshots = false
# early_start = false

[llm]
provider = "bedrock"       # where text goes, or "openai" with your gateway as base_url, or "none"
aws_profile = "work"

[meeting]
auto_record = false        # calls are recorded only when someone starts it
remember_voices = false    # no voiceprints of colleagues

[keep]
meetings_days = 90         # delete a meeting 90 days after it took place
agent_days = 30            # and what the agent was asked, after 30

[logs]
words = false              # never write what was said into the logs

[usage]
share = "no"               # no numbers for whisp's developer, and nobody is asked

[sync]
folder = ""                # no copying of settings through a shared folder

[update]
auto = "off"               # you install new versions yourself
```

Check a file before you send it out. This says what it would decide, and points out names whisp
doesn't have:

```sh
whisp managed managed.toml
```

On a computer that has it, `whisp managed` shows what is in force, and so does `whisp doctor`.

## With a configuration profile

On Macs managed with Jamf, Intune, Kandji and the like, a profile does the same without a file: a
custom settings payload for the preference domain `dev.whisp.app`, installed for the computer (not
for one user), with a dictionary for each section:

```xml
<key>agent</key>
<dict>
    <key>enabled</key>
    <false/>
</dict>
<key>keep</key>
<dict>
    <key>meetings_days</key>
    <integer>90</integer>
</dict>
```

With both, the profile wins, setting by setting.

## Good to know

- whisp reads the settings when it starts, so a change counts from the next start.
- If the file can't be read as settings, whisp doesn't start, and says why in the terminal
  (`whisp doctor`). It won't go on as if there were no rules. A name it doesn't know is only
  pointed out, so one file can serve several versions.
- `[keep]` deletes for good, not into the Trash, and only notes whisp wrote itself. Other files in
  the notes folder are left alone. Copies someone made elsewhere are out of its reach.
- `remember_voices = false` also deletes the voices of colleagues learnt so far. The person's own
  voiceprint stays: it is what keeps other voices out of their dictation.
- Recording people and keeping their voiceprints is regulated in many places. whisp doesn't tell the
  others on a call that it is recording. Agree with your legal team on what people should say, and
  whether `auto_record` and `remember_voices` should be on.
- These are rules for whisp, not a wall around the computer. They don't stop someone from running
  another program, or a whisp they built themselves.
- whisp 2.9.2 and older don't read this file.
