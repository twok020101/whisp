#!/bin/bash
# Builds Whisp.app: the SwiftUI app with the whisp engine inside.
#
#   app/build.sh <path to the whisp binary> [out dir]   (default out: target/app)
#
# Signs with the certificate named by WHISP_SIGN_IDENTITY when set (a stable identity keeps
# macOS permissions across updates), otherwise ad hoc for local testing. WHISP_SIGN_KEYCHAIN
# names the keychain that holds it, when it isn't in the search list (CI).
set -euo pipefail
cd "$(dirname "$0")"
engine="${1:?path to the whisp binary}"
out="${2:-../target/app}"
version="$(grep -m1 '^version' ../Cargo.toml | cut -d'"' -f2)"
arch="${ARCH:-$(uname -m)}"
app="$out/Whisp.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Helpers" "$app/Contents/Resources"
sed "s/VERSION/$version/g" Info.plist > "$app/Contents/Info.plist"
swiftc -O -parse-as-library -swift-version 5 \
    -target "$arch-apple-macos14.0" \
    -o "$app/Contents/MacOS/Whisp" Sources/*.swift
cp "$engine" "$app/Contents/Helpers/whisp"
chmod 755 "$app/Contents/Helpers/whisp"
icons="$(mktemp -d)"
swift tools/icon.swift "$icons/AppIcon.iconset" && iconutil -c icns "$icons/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"
rm -rf "$icons"
identity="${WHISP_SIGN_IDENTITY:--}"
keychain=()
if [ -n "${WHISP_SIGN_KEYCHAIN:-}" ]; then keychain=(--keychain "$WHISP_SIGN_KEYCHAIN"); fi
# Inside out: the engine first, then the app, both with the hardened runtime off (the engine
# loads Metal shaders it compiles at run time).
codesign --force --sign "$identity" ${keychain[@]+"${keychain[@]}"} --identifier dev.whisp.engine "$app/Contents/Helpers/whisp"
codesign --force --sign "$identity" ${keychain[@]+"${keychain[@]}"} --entitlements entitlements.plist "$app"
codesign --verify --deep --strict "$app"
echo "$app"
