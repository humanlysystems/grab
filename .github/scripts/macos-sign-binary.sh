#!/usr/bin/env bash
# Signs a command-line binary with the hardened runtime and notarizes it.
#
#   macos-sign-binary.sh <binary>
#
# A bare binary cannot carry a stapled ticket, so Gatekeeper checks Apple's
# notary service online the first time it runs; notarizing still has to happen
# for that check to pass. The binary goes to Apple inside a zip, which is the
# only form notarytool takes for it. See macos-common.sh for the identity and
# notary profile it uses.
set -euo pipefail

binary=$1
scripts=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=macos-common.sh
source "$scripts/macos-common.sh"

codesign --force --options runtime --timestamp -s "$MACOS_SIGNING_IDENTITY" "$binary"
codesign --verify --strict "$binary"

zip=$SIGNING_WORK/$(basename "$binary")-notarize.zip
ditto -c -k --keepParent "$binary" "$zip"
bash "$scripts/macos-notarize.sh" "$zip"
