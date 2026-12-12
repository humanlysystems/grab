#!/usr/bin/env bash
# Prepares a macOS runner to sign and notarize.
#
#   macos-signing-setup.sh
#
# Reads these repository secrets from the environment and fails when any is
# missing, so a release never ships unsigned:
#   MACOS_CERTIFICATE_P12_BASE64  Developer ID Application certificate and key, .p12, base64
#   MACOS_CERTIFICATE_PASSWORD    password of that .p12
#   APPLE_API_KEY_P8_BASE64       App Store Connect API key for notarytool, .p8, base64
#
# Imports the certificate into a temporary keychain and writes to GITHUB_ENV:
#   MACOS_SIGNING_IDENTITY   SHA-1 of the Developer ID Application identity
#   MACOS_SIGNING_KEYCHAIN   the temporary keychain, removed by macos-signing-cleanup.sh
#   APPLE_API_KEY_PATH       the .p8 key file for macos-notarize.sh
set -euo pipefail

: "${MACOS_CERTIFICATE_P12_BASE64:?repository secret MACOS_CERTIFICATE_P12_BASE64 is not set}"
: "${MACOS_CERTIFICATE_PASSWORD:?repository secret MACOS_CERTIFICATE_PASSWORD is not set}"
: "${APPLE_API_KEY_P8_BASE64:?repository secret APPLE_API_KEY_P8_BASE64 is not set}"

work=$RUNNER_TEMP/signing
mkdir -p "$work"
keychain=$work/signing.keychain-db
# The keychain lives only for this job, so its password is random and unseen.
keychain_password=$(openssl rand -hex 24)

security create-keychain -p "$keychain_password" "$keychain"
security set-keychain-settings -lut 21600 "$keychain"
security unlock-keychain -p "$keychain_password" "$keychain"

printf '%s' "$MACOS_CERTIFICATE_P12_BASE64" | base64 --decode > "$work/certificate.p12"
security import "$work/certificate.p12" -k "$keychain" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign > /dev/null
rm -f "$work/certificate.p12"
# Lets codesign use the key without a password prompt, which a runner cannot answer.
security set-key-partition-list -S apple-tool:,apple: -s -k "$keychain_password" "$keychain" > /dev/null

# Adds the keychain to the search list so codesign finds the identity by hash.
existing=$(security list-keychains -d user | tr -d '"')
# shellcheck disable=SC2086 # the existing keychain paths contain no spaces on runners
security list-keychains -d user -s "$keychain" $existing

identity=$(security find-identity -v -p codesigning "$keychain" | awk '/Developer ID Application/ { print $2; exit }')
if [ -z "$identity" ]; then
  echo "The certificate holds no Developer ID Application identity." >&2
  exit 1
fi

printf '%s' "$APPLE_API_KEY_P8_BASE64" | base64 --decode > "$work/notary-key.p8"
chmod 600 "$work/notary-key.p8"

{
  echo "MACOS_SIGNING_IDENTITY=$identity"
  echo "MACOS_SIGNING_KEYCHAIN=$keychain"
  echo "APPLE_API_KEY_PATH=$work/notary-key.p8"
} >> "$GITHUB_ENV"
echo "Signing identity ready."
