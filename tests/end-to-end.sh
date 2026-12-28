#!/usr/bin/env bash
# One dictation and one meeting from beginning to end, with the real speech models: speech is
# played to whisp, and what it types and writes down has to have the words.
#
#   tests/linux-desktop.sh tests/end-to-end.sh <whisp> <speech.wav> "<words in it>" <models folder>
#
# On Windows straight from Git Bash, on a computer nobody is using, whose speaker is wired to its
# microphone (VB-CABLE). Models that are missing from the folder are downloaded.
set -euo pipefail
whisp=$1 speech=$2 words=$3 models=$4

work=$(mktemp -d)
background=()
trap 'status=$?; "$whisp" stop >/dev/null 2>&1 || true; kill "${background[@]}" 2>/dev/null || true
      [ $status = 0 ] || tail -40 "$work/log"; rm -rf "$work"' EXIT

if [ "${OS:-}" = Windows_NT ]; then
    here() { cygpath -m "$1"; }
    say() { powershell -NoProfile -Command "(New-Object Media.SoundPlayer '$(here "$speech")').PlaySync()"; }
    # A program that takes the microphone and plays the speech over and over, as a call would.
    call() {
        powershell -NoProfile -Command "Add-Type -Name M -Namespace W -MemberDefinition '[DllImport(\"winmm.dll\", CharSet=CharSet.Unicode)] public static extern int mciSendString(string c, IntPtr r, int l, IntPtr h);'
            [W.M]::mciSendString('open new type waveaudio alias r', 0, 0, 0); [W.M]::mciSendString('record r', 0, 0, 0)
            (New-Object Media.SoundPlayer '$(here "$speech")').PlayLooping(); Start-Sleep 600"
    }
    editor() {
        powershell -NoProfile -Command "Add-Type -AssemblyName System.Windows.Forms; \$f = New-Object Windows.Forms.Form
            \$t = New-Object Windows.Forms.TextBox; \$t.Multiline = \$true; \$t.Dock = 'Fill'; \$f.Controls.Add(\$t); \$f.TopMost = \$true
            \$t.Add_TextChanged({ [IO.File]::WriteAllText('$(here "$work")/typed', \$t.Text) })
            \$f.Add_Shown({ \$f.Activate(); \$t.Focus(); [IO.File]::WriteAllText('$(here "$work")/typed', '') }); \$f.ShowDialog()"
    }
else
    here() { echo "$1"; }
    say() { paplay --device=voice "$speech"; }  # what the microphone hears
    # A program that takes the microphone and plays the speech over and over, as a call would.
    call() {
        parec --property=application.process.binary=caller >/dev/null &
        while paplay --property=application.process.binary=caller "$speech"; do :; done
    }
    # A terminal hands on a line when it ends, and what is dictated doesn't end one.
    editor() { xterm -u8 -e sh -c "stty -icanon; cat > '$work/typed'"; }
fi

# Waits for a command to succeed. How long that takes is the computer's business.
until_true() { for _ in $(seq 600); do "$@" >/dev/null 2>&1 && return; sleep 0.5; done; echo "never happened: $*" >&2; return 1; }
# Whether the words are in a file, whatever stands between them: where a sentence ends is the model's guess.
has_words() { tr -s '[:space:]' ' ' <"$1" | tr '[:upper:]' '[:lower:]' | tr -d '[:punct:]' | grep -qF "$words"; }
written() { ls "$work"/notes/*"$1"; }
now() { date +%s%N; }
since() { echo "$((($(now) - $1) / 1000000)) ms"; }

cat >"$work/config.toml" <<TOML
[dictation]
cleanup = false
[meeting]
auto_record = false
notes_dir = "$(here "$work")/notes"
[models]
dir = "$(here "$models")"
[llm]
provider = "none"
TOML
run() { "$whisp" --config "$(here "$work/config.toml")" "$@"; }

run models pull
start=$(now)
run transcribe "$(here "$speech")" | tee "$work/file"
echo "✓ a file, in $(since "$start")"
has_words "$work/file"

run run >"$work/log" 2>&1 &
background+=($!)
until_true grep -q "Ctrl+C to quit" "$work/log"
editor &
background+=($!)
until_true test -e "$work/typed"

"$whisp" dictate
say
start=$(now)
until_true has_words "$work/typed"
echo "✓ dictated: $(cat "$work/typed") ($(since "$start") after the last word)"

call >/dev/null 2>&1 &
background+=($!)
until_true sh -c '"$1" calls | grep -q "doesn.t know"' - "$whisp" || { "$whisp" calls; false; }
"$whisp" record
start=$(now)
until_true written .live.txt
until_true has_words "$work"/notes/*.live.txt
echo "✓ the first text of the meeting $(since "$start") after it began"
sleep "${LONGER:-0}"  # seconds of meeting after that, to see whether the text keeps up
cat "$work"/notes/*.live.txt
"$whisp" record
start=$(now)
until_true written .md
echo "✓ its note $(since "$start") after its end"
cat "$work"/notes/*.md
has_words "$work"/notes/*.md
echo "✓ a meeting"
