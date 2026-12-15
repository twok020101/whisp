#!/usr/bin/env bash
# Usage: npm/make-platform-package.sh <version> <arm64|x64> <path to whisp binary> <out dir>
set -euo pipefail
version="$1"; arch="$2"; binary="$3"; out="$4"
name="whisp-cli-darwin-$arch"
mkdir -p "$out/bin"
cp "$binary" "$out/bin/whisp"
chmod 755 "$out/bin/whisp"
cat > "$out/package.json" <<JSON
{
  "name": "$name",
  "version": "$version",
  "description": "The macOS $arch binary for whisp-cli. Install whisp-cli instead.",
  "license": "MIT",
  "repository": { "type": "git", "url": "git+https://github.com/twok020101/whisp.git" },
  "files": ["bin/whisp"],
  "os": ["darwin"],
  "cpu": ["$arch"]
}
JSON
