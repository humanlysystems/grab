#!/usr/bin/env bash
# Sends one file (.dmg or .zip) to Apple's notary service and waits for the
# verdict. Fails unless Apple accepts it, and prints Apple's log when not.
#
#   macos-notarize.sh <file>
#
# Uses the notarytool keychain profile NOTARY_PROFILE (default v1ops-notary),
# saved in this Mac's keychain.
set -euo pipefail

file=$1
profile=${NOTARY_PROFILE:-v1ops-notary}

# notarytool can exit 0 for a rejected submission, so the status decides.
result=$(xcrun notarytool submit "$file" --keychain-profile "$profile" --wait --output-format json)
status=$(printf '%s' "$result" | python3 -c 'import json, sys; print(json.load(sys.stdin).get("status", ""))')
submission=$(printf '%s' "$result" | python3 -c 'import json, sys; print(json.load(sys.stdin).get("id", ""))')
echo "Notarization of $(basename "$file"): $status ($submission)"

if [ "$status" != "Accepted" ]; then
  [ -n "$submission" ] && xcrun notarytool log "$submission" --keychain-profile "$profile" || true
  exit 1
fi
