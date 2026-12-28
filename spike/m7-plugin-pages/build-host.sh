#!/bin/sh
# Builds the test window with an identifier of its own: build/Spike554.app
set -eu
cd "$(dirname "$0")"
APP=build/Spike554.app/Contents
mkdir -p "$APP/MacOS" out
cat > "$APP/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>com.squashmerge.combine.spike554</string><key>CFBundleName</key><string>Spike554</string><key>CFBundleExecutable</key><string>host</string><key>CFBundlePackageType</key><string>APPL</string><key>LSUIElement</key><true/><key>NSAppTransportSecurity</key><dict><key>NSAllowsArbitraryLoads</key><true/></dict></dict></plist>
P
swiftc -O -swift-version 5 -parse-as-library -target arm64-apple-macos14.0 host/main.swift -o "$APP/MacOS/host"
codesign --force --sign - build/Spike554.app
