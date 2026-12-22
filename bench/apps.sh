#!/bin/bash
# Measures dictation apps the same way: memory, idle CPU, processes and size on disk.
#
#   bench/apps.sh Whisp OpenWhispr "Wispr Flow" Handy
#
# Quit the apps first. Each one is opened in turn, left alone for a minute, measured for 30
# seconds, and quit again. With --pause the script waits for Enter before measuring, so that you
# can put every app in the same state (its window closed, or after one dictation).
#
# Memory is macOS's own "footprint", the number in Activity Monitor's Memory column, summed over
# every process of the app. WebKit helpers belong to macOS and carry no app name, so the ones that
# appear while an app is open are counted as its own: don't open Safari or Mail meanwhile.
set -euo pipefail

SETTLE=${SETTLE:-60} SECONDS_IDLE=${SECONDS_IDLE:-30} PAUSE=
[ "${1:-}" = --pause ] && { PAUSE=1; shift; }
[ $# -gt 0 ] || { sed -n '2,13s/^# \{0,1\}//p' "$0"; exit 1; }

bundle() { for d in "$HOME/Applications" /Applications; do [ -d "$d/$1.app" ] && { echo "$d/$1.app"; return; }; done; return 1; }
# pids whose program is inside the bundle, or that such a process started
app_pids() {
  ps -axo pid=,ppid=,comm= | awk -v app="$1/" '
    { pid=$1; up[pid]=$2; path=$0; sub(/^ *[0-9]+ +[0-9]+ +/, "", path); if (index(path, app) == 1) mine[pid]=1; all[pid]=1 }
    END { do { more=0; for (p in all) if (!mine[p] && mine[up[p]]) { mine[p]=1; more=1 } } while (more); for (p in mine) if (mine[p]) print p }'
}
webkit_pids() { ps -axo pid=,comm= | awk '/com\.apple\.WebKit\./ { print $1 }'; }

# An app this script opened is quit again even if a step fails or you press Ctrl-C.
opened=
quit_opened() { [ -z "$opened" ] || osascript -e "tell application \"$opened\" to quit" >/dev/null 2>&1 || true; opened=; }
trap quit_opened EXIT

echo "$(sysctl -n machdep.cpu.brand_string), $(($(sysctl -n hw.memsize) / 1073741824)) GB, macOS $(sw_vers -productVersion), $(date +%Y-%m-%d)"
echo
echo "| App | Version | Memory | Idle CPU | Processes | On disk |"
echo "|---|---|---|---|---|---|"

for name in "$@"; do
  app=$(bundle "$name") || { echo "$name is not in Applications, skipped" >&2; continue; }
  if [ -n "$(app_pids "$app")" ]; then echo "$name is running: quit it and start again" >&2; continue; fi
  before=$(webkit_pids)
  opened=$app
  open -g "$app"
  if [ -n "$PAUSE" ]; then
    read -r -p "$name is open. Put it in the state to measure, then press Enter. " < /dev/tty
  else
    sleep "$SETTLE"
  fi
  pids=$( { app_pids "$app"; webkit_pids | grep -vxF "${before:-none}" || true; } | sort -un)
  if [ -z "$pids" ]; then echo "$name did not stay open, skipped" >&2; opened=; continue; fi

  # The first sample of top counts CPU since each process began; only the second is used.
  read -r mem cpu count < <(top -l 2 -s "$SECONDS_IDLE" -stats pid,cpu,mem | awk -v want="$(echo $pids)" '
    BEGIN { n=split(want, w, " "); for (i=1; i<=n; i++) mine[w[i]]=1 }
    $1 == "PID" { sample++; next }
    sample == 2 && mine[$1] {
      m=$3; unit=m; gsub(/[^KMGB]/, "", unit); gsub(/[^0-9.]/, "", m)
      mb += unit ~ /^G/ ? m*1024 : unit ~ /^M/ ? m : unit ~ /^K/ ? m/1024 : m/1048576
      cpu += $2; k++
    }
    END { printf "%.0f %.1f %d\n", mb, cpu, k }')
  if [ "$count" -eq 0 ]; then echo "$name could not be measured, skipped" >&2; quit_opened; continue; fi
  version=$(defaults read "$app/Contents/Info" CFBundleShortVersionString 2>/dev/null || echo "?")
  disk=$(du -sm "$app" | cut -f1)
  echo "| $name | $version | $mem MB | $cpu% | $count | $disk MB |"

  quit_opened
  sleep 3
done
