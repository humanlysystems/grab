#!/usr/bin/env bash
# Signs the app inside a Tauri-built dmg, then signs, notarizes and staples
# the dmg itself. The dmg is replaced in place.
#
#   macos-sign-dmg.sh <dmg> <yt-dlp entitlements>
#
# Tauri cannot sign the files of yt-dlp's folder build or give yt-dlp the
# entitlements it needs, so the app is signed here instead: open the dmg as a
# writable image, sign every binary of the folder build and yt-dlp with its
# entitlements, sign the app around them, then compress the image again. This
# keeps the window layout Tauri gave the dmg.
#
# See macos-common.sh for the identity and notary profile it uses.
set -euo pipefail

dmg=$1
entitlements=$2
scripts=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=macos-common.sh
source "$scripts/macos-common.sh"
work=$SIGNING_WORK
writable=$work/writable.dmg
mount=$work/mount
signed=$work/signed.dmg
mkdir -p "$mount"

hdiutil convert "$dmg" -format UDRW -o "$writable" -quiet
# Signatures add a little to every binary; 64 MB of room (131072 sectors) is plenty.
sectors=$(hdiutil resize -limits "$writable" | awk 'NR == 1 { print $2 }')
hdiutil resize -sectors $((sectors + 131072)) "$writable"
hdiutil attach "$writable" -nobrowse -noautoopen -mountpoint "$mount" -quiet
# Detaches the image as well as removing the work folder if a step fails.
# shellcheck disable=SC2064 # the paths are fixed now, on purpose
trap "hdiutil detach '$mount' -quiet 2> /dev/null || true; rm -rf '$work'" EXIT

app=$(find "$mount" -maxdepth 1 -name '*.app' | head -1)
ytdlp_folder=$app/Contents/Resources/engine/yt-dlp-folder
ytdlp=$ytdlp_folder/yt-dlp_macos
if [ -z "$app" ] || [ ! -f "$ytdlp" ]; then
  echo "No app with a bundled yt-dlp folder build in $dmg." >&2
  exit 1
fi

sign=(codesign --force --options runtime --timestamp -s "$MACOS_SIGNING_IDENTITY")

# yt-dlp's zip stores Python.framework's top-level links as copies, and
# Apple's notary service rejects a framework whose top-level binary is a
# copy. Nothing loads those copies (yt-dlp loads _internal/Python), so they
# become the standard links again. The app copies the folder into its data
# folder without links, which yt-dlp also runs with.
framework=$ytdlp_folder/_internal/Python.framework
if [ -f "$framework/Python" ] && [ ! -L "$framework/Python" ]; then
  rm "$framework/Python"
  ln -s Versions/Current/Python "$framework/Python"
  rm -rf "$framework/Resources"
  ln -s Versions/Current/Resources "$framework/Resources"
fi

# Signs one Mach-O file in place. codesign refuses a binary that sits at the
# top of a .framework folder ("bundle format is ambiguous"), and the folder
# build has one, so each binary is signed as a copy outside the folder and
# written back over the original, which keeps its mode.
sign_binary() {
  local binary=$1 copy
  copy=$work/sign-$(basename "$binary")
  cp "$binary" "$copy"
  "${sign[@]}" --identifier "$(basename "$binary")" "$copy"
  cat "$copy" > "$binary"
  rm -f "$copy"
}

# yt-dlp's folder build ships its Python runtime, extension modules and
# libraries unsigned; notarization needs every one signed.
while IFS= read -r -d '' file; do
  if [ "$file" != "$ytdlp" ] && file -b "$file" | grep -q 'Mach-O'; then
    sign_binary "$file"
  fi
done < <(find "$ytdlp_folder" -type f -print0)
# Each framework version with an Info.plist is a bundle; its own signature
# seals the binary signed above together with its resources.
while IFS= read -r -d '' version; do
  [ -f "$version/Resources/Info.plist" ] && "${sign[@]}" "$version"
done < <(find "$ytdlp_folder" -path '*.framework/Versions/*' -maxdepth 4 -type d -prune -print0)
"${sign[@]}" --entitlements "$entitlements" "$ytdlp"
# ffmpeg, ffprobe and deno arrive signed by their makers and keep those signatures.
"${sign[@]}" "$app"
codesign --verify --deep --strict "$app"

hdiutil detach "$mount" -quiet
# shellcheck disable=SC2064
trap "rm -rf '$work'" EXIT
hdiutil convert "$writable" -format UDZO -o "$signed" -quiet
codesign --timestamp -s "$MACOS_SIGNING_IDENTITY" "$signed"
bash "$scripts/macos-notarize.sh" "$signed"
xcrun stapler staple "$signed"
spctl -a -t open --context context:primary-signature -v "$signed"
mv -f "$signed" "$dmg"
