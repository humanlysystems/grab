# Sourced by the macOS signing scripts, which run on the maintainer's Mac.
#
# Signing uses the Developer ID Application identity already in the login
# keychain; notarization uses the notarytool profile saved in the same
# keychain, v1ops-notary, which earlier grab releases were notarized with. No
# certificate, password or key passes through these scripts or GitHub.
#
# Sets:
#   MACOS_SIGNING_IDENTITY  SHA-1 of the Developer ID Application identity,
#                           unless already set
#   NOTARY_PROFILE          notarytool keychain profile, default v1ops-notary
#   SIGNING_WORK            a temporary folder, removed when the script exits

if [ -z "${MACOS_SIGNING_IDENTITY:-}" ]; then
  MACOS_SIGNING_IDENTITY=$(security find-identity -v -p codesigning | awk '/"Developer ID Application/ { print $2; exit }')
fi
if [ -z "$MACOS_SIGNING_IDENTITY" ]; then
  echo "No Developer ID Application identity in the keychain." >&2
  exit 1
fi
NOTARY_PROFILE=${NOTARY_PROFILE:-v1ops-notary}
SIGNING_WORK=$(mktemp -d)
# shellcheck disable=SC2064 # the folder is fixed now, on purpose
trap "rm -rf '$SIGNING_WORK'" EXIT
