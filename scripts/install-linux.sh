#!/bin/sh
# Installs the viewer for the current Linux user, with an icon in the applications menu.
# Usage: install-linux.sh [BINARY]. Without a binary, builds it first.
set -eu
binary=${1:-}
# The next line changes the folder, so a relative path would point somewhere else.
[ -z "$binary" ] || binary=$(realpath -e -- "$binary")
cd "$(dirname "$0")/.."
if [ -z "$binary" ]; then
    cargo build --release -p viewer
    binary="${CARGO_TARGET_DIR:-target}/release/viewer"
fi
data="${XDG_DATA_HOME:-$HOME/.local/share}"
target="$HOME/.local/bin/extendisplay"
install -Dm755 "$binary" "$target"
install -Dm644 crates/host/icon.svg "$data/icons/hicolor/scalable/apps/extendisplay.svg"
mkdir -p "$data/applications"
cat > "$data/applications/extendisplay.desktop" <<ENTRY
[Desktop Entry]
Type=Application
Name=Extendisplay
Comment=Use this computer as a display and pen tablet for a Mac
Exec="$target"
Icon=extendisplay
Categories=Utility;
StartupWMClass=extendisplay
ENTRY
echo "$target"
