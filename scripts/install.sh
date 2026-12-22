#!/bin/sh
# Builds Extendisplay and puts it in the Applications folder.
set -eu
cd "$(dirname "$0")/.."
target="/Applications/Extendisplay.app"
if pgrep -f "Extendisplay.app/Contents/MacOS/host" >/dev/null; then
    echo "quit Extendisplay from its menu bar icon first" >&2
    exit 1
fi
scripts/bundle.sh host Extendisplay >/dev/null
rm -rf "$target"
ditto target/Extendisplay.app "$target"
echo "$target"
