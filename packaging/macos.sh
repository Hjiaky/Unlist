#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Makes Unlist.app from target/release/unlist in the folder that is named.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
app=$1/Unlist.app/Contents
version=$("$here/target/release/unlist" --version | cut -d' ' -f2)
mkdir -p "$app/MacOS" "$app/Resources"
cp "$here/target/release/unlist" "$app/MacOS/unlist"
sips -s format icns "$here/packaging/unlist.ico" --out "$app/Resources/unlist.icns" > /dev/null
cat > "$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Unlist</string>
  <key>CFBundleIdentifier</key><string>io.github.hjiaky.unlist</string>
  <key>CFBundleExecutable</key><string>unlist</string>
  <key>CFBundleIconFile</key><string>unlist</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
  <key>CFBundleLocalizations</key><array><string>en</string><string>de</string></array>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --sign - "$1/Unlist.app" # no identity: Apple's processors run nothing without this
