#!/usr/bin/env bash
# Usage: npm/make-platform-package.sh <version> <arm64|x64> <path to whisp binary> <out dir> [Whisp.app]
# With a Whisp.app, the package also carries it as app/Whisp.app.tar.gz (tar keeps the file
# modes and signature that npm and Actions artifacts would lose); `whisp app install` unpacks it.
set -euo pipefail
version="$1"; arch="$2"; binary="$3"; out="$4"; app="${5:-}"
name="whisp-cli-darwin-$arch"
mkdir -p "$out/bin"
cp "$binary" "$out/bin/whisp"
chmod 755 "$out/bin/whisp"
files='"bin/whisp"'
if [ -n "$app" ]; then
  mkdir -p "$out/app"
  tar -czf "$out/app/Whisp.app.tar.gz" -C "$(dirname "$app")" "$(basename "$app")"
  files='"bin/whisp", "app/Whisp.app.tar.gz"'
fi
cat > "$out/package.json" <<JSON
{
  "name": "$name",
  "version": "$version",
  "description": "The macOS $arch binary for whisp-cli. Install whisp-cli instead.",
  "license": "MIT",
  "repository": { "type": "git", "url": "git+https://github.com/twok020101/whisp.git" },
  "files": [$files],
  "os": ["darwin"],
  "cpu": ["$arch"]
}
JSON
