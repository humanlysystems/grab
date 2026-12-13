#!/usr/bin/env bash
# Signs, notarizes and uploads the macOS files of a release, on the
# maintainer's Mac. The release workflow builds them unsigned and keeps them
# as run artifacts; this script takes them from the tag's finished run and
# adds the signed files to the tag's draft release.
#
#   macos-release.sh desktop-v0.0.4
#   macos-release.sh cli-v0.0.3
#
# Needs `gh` signed in to the repository, the Developer ID Application
# identity in the login keychain, and the notarytool profile described in
# macos-common.sh.
set -euo pipefail

tag=$1
repo=humanlysystems/grab
scripts=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$scripts/../.." && pwd)
targets=(aarch64-apple-darwin x86_64-apple-darwin)

case $tag in
  desktop-v*) workflow=desktop-release.yml ;;
  cli-v*) workflow=cli-release.yml ;;
  *) echo "macos-release.sh: $tag is not a desktop-v or cli-v tag" >&2; exit 1 ;;
esac

# The newest run for the tag; its macOS jobs must have finished.
run=$(gh run list -R "$repo" --workflow "$workflow" --branch "$tag" --limit 1 --json databaseId --jq '.[0].databaseId')
[ -n "$run" ] || { echo "macos-release.sh: no $workflow run for $tag" >&2; exit 1; }
downloads=$(mktemp -d)
trap 'rm -rf "$downloads"' EXIT

sign_desktop() {
  local target=$1 dmg
  gh run download "$run" -R "$repo" -n "macos-dmg-$target" -D "$downloads/$target"
  dmg=$(find "$downloads/$target" -name '*.dmg' | head -1)
  [ -n "$dmg" ] || { echo "macos-release.sh: no dmg for $target" >&2; exit 1; }
  bash "$scripts/macos-sign-dmg.sh" "$dmg" "$root/desktop/macos/ytdlp.entitlements"
  gh release upload "$tag" "$dmg" -R "$repo" --clobber
}

# Packaged as the workflow packages the other systems: the binary, README
# and licences in grab-<version>-<target>/, a .tar.gz and its .sha256.
sign_cli() {
  local target=$1 name archive
  gh run download "$run" -R "$repo" -n "macos-cli-$target" -D "$downloads/$target"
  # Artifacts do not keep file modes.
  chmod +x "$downloads/$target/grab"
  bash "$scripts/macos-sign-binary.sh" "$downloads/$target/grab"
  name=grab-${tag#cli-v}-$target
  mkdir "$downloads/$name"
  cp "$downloads/$target/grab" "$root/README.md" "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$downloads/$name/"
  archive=$downloads/$name.tar.gz
  tar -czf "$archive" -C "$downloads" "$name"
  (cd "$downloads" && shasum -a 256 "$name.tar.gz") > "$archive.sha256"
  gh release upload "$tag" "$archive" "$archive.sha256" -R "$repo" --clobber
}

for target in "${targets[@]}"; do
  case $tag in
    desktop-v*) sign_desktop "$target" ;;
    cli-v*) sign_cli "$target" ;;
  esac
done
echo "Signed macOS files uploaded to the $tag draft release."
