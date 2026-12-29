#!/usr/bin/env bash
# Usage: npm/try-install.sh <platform package made by make-platform-package.sh>
# Installs whisp-cli with that package the way `npm install -g whisp-cli` would, in a folder of its
# own, and starts it. Nothing is downloaded or published.
set -euo pipefail
package="$(cd "$1" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"
try="$(mktemp -d)"
trap 'rm -rf "$try"' EXIT
cp -r "$here/whisp-cli" "$try/whisp-cli"
version="$(sed -n 's/^  "version": "\(.*\)",$/\1/p' "$package/package.json")"
cd "$try/whisp-cli"
# The other systems' packages are not on npm at this version.
npm pkg delete optionalDependencies
npm pkg set version="$version"
npm pack --silent --pack-destination "$try" >/dev/null
cd "$package"
npm pack --silent --pack-destination "$try" >/dev/null
cd "$try"
npm install --silent --no-audit --no-fund --offline --prefix "$try/there" ./*.tgz
whisp="$try/there/node_modules/.bin/whisp"
"$whisp" --version
"$whisp" --help >/dev/null
"$whisp" models list
