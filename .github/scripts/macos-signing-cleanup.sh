#!/usr/bin/env bash
# Removes the temporary keychain and notary key that macos-signing-setup.sh made.
# Runs even after a failed step; a missing file is not an error here.
set -uo pipefail

if [ -n "${MACOS_SIGNING_KEYCHAIN:-}" ]; then
  security delete-keychain "$MACOS_SIGNING_KEYCHAIN" 2> /dev/null || true
fi
if [ -n "${APPLE_API_KEY_PATH:-}" ]; then
  rm -f "$APPLE_API_KEY_PATH"
fi
