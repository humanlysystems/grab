#!/usr/bin/env bash
# Signs a command-line binary with the hardened runtime and notarizes it.
#
#   macos-sign-binary.sh <binary>
#
# A bare binary cannot carry a stapled ticket, so Gatekeeper checks Apple's
# notary service online the first time it runs; notarizing still has to happen
# for that check to pass. The binary goes to Apple inside a zip, which is the
# only form notarytool takes for it.
#
# Needs MACOS_SIGNING_IDENTITY (from macos-signing-setup.sh) and what
# macos-notarize.sh needs.
set -euo pipefail

binary=$1
: "${MACOS_SIGNING_IDENTITY:?run macos-signing-setup.sh first}"
scripts=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

codesign --force --options runtime --timestamp -s "$MACOS_SIGNING_IDENTITY" "$binary"
codesign --verify --strict "$binary"

zip=$RUNNER_TEMP/$(basename "$binary")-notarize.zip
rm -f "$zip"
ditto -c -k --keepParent "$binary" "$zip"
bash "$scripts/macos-notarize.sh" "$zip"
rm -f "$zip"
