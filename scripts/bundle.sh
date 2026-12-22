#!/bin/sh
# Usage: bundle.sh CRATE "App Name"
# Builds an optimized app, so macOS grants permissions to it and not to the terminal.
# sign.sh keeps those permissions across builds.
set -eu
cd "$(dirname "$0")/.."
crate=$1
name=$2
cargo build --release -p "$crate"
app="target/$name.app"
mkdir -p "$app/Contents/MacOS"
cp "target/release/$crate" "$app/Contents/MacOS/"
if [ -e "crates/$crate/icon.icns" ]; then
    mkdir -p "$app/Contents/Resources"
    cp "crates/$crate/icon.icns" "$app/Contents/Resources/"
fi
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$crate</string>
<key>CFBundleIdentifier</key><string>dev.extendisplay.$crate</string>
<key>CFBundleIconFile</key><string>icon</string>
<key>CFBundleName</key><string>$name</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>LSUIElement</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>Lets your other computer find this Mac.</string>
</dict></plist>
PLIST
scripts/sign.sh "$app"
echo "$app"
