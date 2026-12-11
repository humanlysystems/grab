#!/usr/bin/env bash
# Unpacks a zip archive into a folder, replacing files that exist.
#
#   extract-zip.sh <archive> <folder>
#
# GitHub's Windows runners no longer ship unzip in Git Bash, so Windows
# falls back to PowerShell's Expand-Archive, which every Windows image has.
set -euo pipefail

archive=$1
folder=$2
mkdir -p "$folder"

if command -v unzip > /dev/null; then
  unzip -o -q "$archive" -d "$folder"
else
  powershell.exe -NoProfile -NonInteractive -Command \
    "Expand-Archive -LiteralPath '$(cygpath -w "$archive")' -DestinationPath '$(cygpath -w "$folder")' -Force"
fi
