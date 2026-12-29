#!/usr/bin/env bash
# Usage: P12=<base64> P12_PASSWORD=… npm/sign-archives.sh <archive>…
# Puts whisp's signature beside each archive of a release, as <archive>.sig, and checks it with the
# key that is built into whisp (src/signer/public-key.der).
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
[ -n "${P12:-}" ] || { echo "::error::WHISP_SIGN_P12 is not set, and whisp takes no update without a signature"; exit 1; }
umask 077
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
base64 --decode <<<"$P12" >"$work/p12"
# A .p12 made for the Mac's keychain is often packed in an old way that OpenSSL 3 reads only when told.
key() { openssl pkcs12 -in "$work/p12" -passin env:P12_PASSWORD -nocerts -nodes "$@" 2>"$work/why" | openssl pkey -out "$work/key" 2>/dev/null; }
key || key -legacy || { cat "$work/why"; echo "::error::Can't read the key in WHISP_SIGN_P12"; exit 1; }
openssl rsa -RSAPublicKey_in -inform DER -in "$here/src/signer/public-key.der" -pubout -out "$work/public" 2>/dev/null
for archive in "$@"; do
  openssl dgst -sha256 -sign "$work/key" -out "$archive.sig" "$archive"
  openssl dgst -sha256 -verify "$work/public" -signature "$archive.sig" "$archive" >/dev/null || { echo "::error::The key in WHISP_SIGN_P12 is not the one whisp knows"; exit 1; }
  chmod 644 "$archive.sig"
  echo "signed $archive"
done
