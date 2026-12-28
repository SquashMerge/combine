#!/bin/sh
# THROWAWAY (#555). Builds the test into work/ and runs it: sh run.sh [rounds] [arms, by number]
# It takes port 443, which Combine's page test `only_named_sites` needs: never beside a full check.
set -eu
cd "$(dirname "$0")"
app=work/links.app/Contents
mkdir -p "$app/MacOS" work/rules
cp Info.plist "$app/Info.plist"
swiftc -suppress-warnings -swift-version 5 -o "$app/MacOS/links" links.swift
codesign -s - -f work/links.app 2>/dev/null
exec "$app/MacOS/links" "$@"
