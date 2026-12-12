#!/usr/bin/env bash
# Sends one file (.dmg or .zip) to Apple's notary service and waits for the
# verdict. Fails unless Apple accepts it, and prints Apple's log when not.
#
#   macos-notarize.sh <file>
#
# Needs APPLE_API_KEY_PATH (from macos-signing-setup.sh) and the repository
# secrets APPLE_API_KEY_ID and APPLE_API_ISSUER_ID in the environment.
set -euo pipefail

file=$1
: "${APPLE_API_KEY_PATH:?run macos-signing-setup.sh first}"
: "${APPLE_API_KEY_ID:?repository secret APPLE_API_KEY_ID is not set}"
: "${APPLE_API_ISSUER_ID:?repository secret APPLE_API_ISSUER_ID is not set}"

credentials=(--key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID")

# notarytool can exit 0 for a rejected submission, so the status decides.
result=$(xcrun notarytool submit "$file" "${credentials[@]}" --wait --output-format json)
status=$(printf '%s' "$result" | python3 -c 'import json, sys; print(json.load(sys.stdin).get("status", ""))')
submission=$(printf '%s' "$result" | python3 -c 'import json, sys; print(json.load(sys.stdin).get("id", ""))')
echo "Notarization of $(basename "$file"): $status ($submission)"

if [ "$status" != "Accepted" ]; then
  [ -n "$submission" ] && xcrun notarytool log "$submission" "${credentials[@]}" || true
  exit 1
fi
