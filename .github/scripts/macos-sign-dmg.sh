#!/usr/bin/env bash
# Signs the app inside a Tauri-built dmg, then signs, notarizes and staples
# the dmg itself. The dmg is replaced in place.
#
#   macos-sign-dmg.sh <dmg> <yt-dlp entitlements>
#
# Tauri cannot give yt-dlp the entitlements it needs, so the app is signed
# here instead: open the dmg as a writable image, sign yt-dlp with its
# entitlements, sign the app around it, then compress the image again. This
# keeps the window layout Tauri gave the dmg.
#
# Needs MACOS_SIGNING_IDENTITY (from macos-signing-setup.sh) and what
# macos-notarize.sh needs.
set -euo pipefail

dmg=$1
entitlements=$2
: "${MACOS_SIGNING_IDENTITY:?run macos-signing-setup.sh first}"
scripts=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$RUNNER_TEMP/dmg-signing
writable=$work/writable.dmg
mount=$work/mount
signed=$work/signed.dmg
mkdir -p "$work" "$mount"
rm -f "$writable" "$signed"

hdiutil convert "$dmg" -format UDRW -o "$writable" -quiet
# Signatures add a little to every binary; 64 MB of room (131072 sectors) is plenty.
sectors=$(hdiutil resize -limits "$writable" | awk 'NR == 1 { print $2 }')
hdiutil resize -sectors $((sectors + 131072)) "$writable"
hdiutil attach "$writable" -nobrowse -noautoopen -mountpoint "$mount" -quiet
trap 'hdiutil detach "$mount" -quiet 2> /dev/null || true' EXIT

app=$(find "$mount" -maxdepth 1 -name '*.app' | head -1)
ytdlp=$(find "$app" -type f -name yt-dlp | head -1)
if [ -z "$app" ] || [ -z "$ytdlp" ]; then
  echo "No app with a bundled yt-dlp in $dmg." >&2
  exit 1
fi
# ffmpeg, ffprobe and deno arrive signed by their makers and keep those signatures.
codesign --force --options runtime --timestamp --entitlements "$entitlements" -s "$MACOS_SIGNING_IDENTITY" "$ytdlp"
codesign --force --options runtime --timestamp -s "$MACOS_SIGNING_IDENTITY" "$app"
codesign --verify --deep --strict "$app"

hdiutil detach "$mount" -quiet
trap - EXIT
hdiutil convert "$writable" -format UDZO -o "$signed" -quiet
codesign --timestamp -s "$MACOS_SIGNING_IDENTITY" "$signed"
bash "$scripts/macos-notarize.sh" "$signed"
xcrun stapler staple "$signed"
spctl -a -t open --context context:primary-signature -v "$signed"
mv -f "$signed" "$dmg"
rm -f "$writable"
