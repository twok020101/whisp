#!/bin/bash
# Usage: run.sh <app/Sources folder> <results folder>. Builds only the window (no engine) and
# runs it against made-up meetings. Never touches the installed whisp or its files.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"; src="$1"; out="$2"; mkdir -p "$out"; out="$(cd "$out" && pwd)"
w="$(mktemp -d /tmp/whispms.XXXX)"; cp "$src"/*.swift "$here/Probe.swift" "$w/"
sed -i '' 's|static let dataDir: URL = .*|static let dataDir: URL = URL(fileURLWithPath: "'"$w"'", isDirectory: true); static let unused = URL(fileURLWithPath: "/tmp")|' "$w/Engine.swift"
sed -i '' 's|static func executable() -> URL? {|static func executable() -> URL? { if true { return nil }|' "$w/Engine.swift"
sed -i '' 's|AppModel.shared.start()|AppModel.shared.start(); Probe.start()|' "$w/WhispApp.swift"
app="$w/Probe.app/Contents"; mkdir -p "$app/MacOS"
sed 's/VERSION/0.0.0/g; s/dev\.whisp\.app/dev.whisp.probe/g' "$src/../Info.plist" > "$app/Info.plist"
[ "${REAL:-}" = 1 ] || sed -i "" "s/NSEvent\.mouseLocation/Probe.mouse/g" "$w/Panels.swift"
nice swiftc -Onone -parse-as-library -swift-version 5 -target arm64-apple-macos14.0 -o "$app/MacOS/Whisp" "$w"/*.swift 2> "$out/build.log" || { tail -20 "$out/build.log"; exit 1; }
defaults delete dev.whisp.probe >/dev/null 2>&1
python3 "$here/engine.py" "$w/engine.sock" > "$out/engine.log" 2>&1 & e=$!
sleep 1
PROBE_OUT="$out" "$app/MacOS/Whisp" -setupDone YES 2> "$out/run.log" & p=$!
( sleep 60; kill -9 $p 2>/dev/null ) & k=$!
wait $p; code=$?
kill $e $k 2>/dev/null
echo "exit code $code" | tee -a "$out/run.log"; sw_vers -productVersion | tee -a "$out/run.log"
grep -v '^$' "$out/run.log" | tail -40
defaults delete dev.whisp.probe >/dev/null 2>&1
grep dictate "$out/engine.log"
rm -rf "$w"
