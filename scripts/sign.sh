#!/bin/sh
# Signs an app with the local certificate, or ad hoc when there is none.
# With an ad-hoc signature, macOS drops the app's permissions on every build.
set -eu
dir="$HOME/.local/share/extendisplay"
keychain="$dir/extendisplay-dev.keychain-db"
if [ -e "$keychain" ]; then
    security unlock-keychain -p "$(cat "$dir/keychain-password")" "$keychain"
    codesign --force --keychain "$keychain" --sign "Extendisplay Local Signing" "$1"
else
    echo "no local certificate, signing ad hoc (see scripts/create-signing-identity.sh)" >&2
    codesign --force --sign - "$1"
fi
