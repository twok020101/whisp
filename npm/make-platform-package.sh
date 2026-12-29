#!/usr/bin/env bash
# Usage: npm/make-platform-package.sh <version> <platform> <path to whisp binary> <out dir> [Whisp.app]
# The platform is what Node calls it: darwin-arm64, darwin-x64, linux-x64 or win32-x64.
# With a Whisp.app, the package also carries it as app/Whisp.app.tar.gz (tar keeps the file
# modes and signature that npm and Actions artifacts would lose); `whisp app install` unpacks it.
set -euo pipefail
version="$1"; platform="$2"; binary="$3"; out="$4"; app="${5:-}"
os="${platform%-*}"; cpu="${platform##*-}"
name="whisp-cli-$platform"; bin="bin/whisp"; libc=""
case "$os" in
  darwin) system="macOS" ;;
  linux) system="Linux"; libc='
  "libc": ["glibc"],' ;;
  # npm takes a name like this for spam, unless it is in an account's own scope.
  win32) system="Windows"; bin="bin/whisp.exe"; name="@twok211/$name" ;;
  *) echo "unknown platform: $platform" >&2; exit 1 ;;
esac
mkdir -p "$out/bin"
cp "$binary" "$out/$bin"
chmod 755 "$out/$bin"
files="\"$bin\""
if [ -n "$app" ]; then
  mkdir -p "$out/app"
  tar -czf "$out/app/Whisp.app.tar.gz" -C "$(dirname "$app")" "$(basename "$app")"
  files="$files, \"app/Whisp.app.tar.gz\""
fi
cat > "$out/package.json" <<JSON
{
  "name": "$name",
  "version": "$version",
  "description": "The $system $cpu binary for whisp-cli. Install whisp-cli instead.",
  "license": "MIT",
  "repository": { "type": "git", "url": "git+https://github.com/twok020101/whisp.git" },
  "files": [$files],
  "os": ["$os"],$libc
  "cpu": ["$cpu"]
}
JSON
