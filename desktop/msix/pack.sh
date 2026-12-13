#!/usr/bin/env bash
# Builds the Microsoft Store package from a finished Windows release build.
#
#   pack.sh <rust target> <engine dir> <output dir>
#
# Runs in Git Bash on a GitHub Windows runner, which has the Windows SDK
# (makeappx, makepri) installed. The package is left unsigned because the
# Store signs it.
set -euo pipefail
# Git Bash rewrites arguments like /p into drive paths; the SDK tools need
# their switches as written, and every path below is converted with cygpath.
export MSYS_NO_PATHCONV=1

target=$1
engine=$2
out=$3
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

case $target in
  x86_64-pc-windows-msvc) arch=x64 ;;
  aarch64-pc-windows-msvc) arch=arm64 ;;
  *) echo "pack.sh: no MSIX for $target" >&2; exit 1 ;;
esac

# The Store wants four parts with the last one 0: 0.1.2 -> 0.1.2.0.
version=$(sed -n 's/^  "version": "\(.*\)",$/\1/p' "$root/desktop/tauri.conf.json").0
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+\.0$ ]] || { echo "pack.sh: bad version $version" >&2; exit 1; }

# Newest SDK tools; the x64 build also runs on ARM64 runners under emulation.
sdk=$(ls -d "/c/Program Files (x86)/Windows Kits/10/bin/"10.*/ | sort -V | tail -1)
tools="$sdk/x64"
[ -x "$tools/makeappx.exe" ] || { echo "pack.sh: makeappx not found in $tools" >&2; exit 1; }

layout=$(mktemp -d)
cp "$root/target/$target/release/grab-desktop.exe" "$layout/grab.exe"
mkdir "$layout/engine"
cp "$engine"/*.exe "$layout/engine/"
# yt-dlp's folder build, as a folder (spec §1.2).
cp -r "$engine/yt-dlp-folder" "$layout/engine/"
cp -r "$here/Assets" "$layout/Assets"
sed -e "s/@VERSION@/$version/" -e "s/@ARCH@/$arch/" "$here/AppxManifest.xml" > "$layout/AppxManifest.xml"

# resources.pri lets Windows pick the right icon size (scale-200, targetsize-24, ...).
config=$(mktemp -d)/priconfig.xml
"$tools/makepri.exe" createconfig /cf "$(cygpath -w "$config")" /dq en-US /pv 10.0.0 /o
"$tools/makepri.exe" new /pr "$(cygpath -w "$layout")" /cf "$(cygpath -w "$config")" \
  /mn "$(cygpath -w "$layout/AppxManifest.xml")" /of "$(cygpath -w "$layout/resources.pri")" /o

mkdir -p "$out"
package="$out/grab_${version}_${arch}.msix"
"$tools/makeappx.exe" pack /d "$(cygpath -w "$layout")" /p "$(cygpath -w "$package")" /o
echo "$package"
