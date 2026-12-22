#!/bin/sh
# Builds "Extendisplay Pen Test.app", so the input permission belongs to this app only.
# The ad-hoc signature changes with the code: after a code change, macOS may ask again.
set -eu
cd "$(dirname "$0")/../.."
cargo build -p pen-injection-poc
app="target/Extendisplay Pen Test.app"
mkdir -p "$app/Contents/MacOS"
cp target/debug/pen-injection-poc "$app/Contents/MacOS/"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>pen-injection-poc</string>
<key>CFBundleIdentifier</key><string>dev.extendisplay.pen-injection-poc</string>
<key>CFBundleName</key><string>Extendisplay Pen Test</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>LSUIElement</key><true/>
</dict></plist>
PLIST
codesign --force --sign - "$app"
echo "$app"
