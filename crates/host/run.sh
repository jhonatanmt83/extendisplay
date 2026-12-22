#!/bin/sh
# Builds and runs the host, showing its messages in this terminal.
# Usage: run.sh [--pattern]. Ctrl+C stops it.
set -eu
cd "$(dirname "$0")/../.."
scripts/bundle.sh host "Extendisplay" >/dev/null
binary="$PWD/target/Extendisplay.app/Contents/MacOS/host"
trap 'pkill -INT -f "^$binary" || true' INT TERM
open -n -W --stdout "$(tty)" --stderr "$(tty)" "target/Extendisplay.app" --args "$@" &
wait $! || true
wait
