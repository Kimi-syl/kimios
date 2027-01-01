#!/usr/bin/env bash
# Packaging check for KimiOS.ipa: catches the unsigned / non-executable
# embedded-framework failure that made the app not open after sideload.
set -euo pipefail

IPA="${1:-ios/build/KimiOS.ipa}"
test -f "$IPA" || { echo "ERROR: $IPA not found"; exit 1; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
# ditto, not unzip: the bundled Alpine rootfs contains symlinks that
# unzip refuses to extract ("symlink error: Permission denied").
ditto -x -k "$IPA" "$TMP"
APP="$TMP/Payload/KimiOS.app"
test -d "$APP" || { echo "ERROR: Payload/KimiOS.app missing"; exit 1; }

BUNDLE_ID="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Info.plist")"
[ "$BUNDLE_ID" = "com.kimios.lite" ] || {
  echo "ERROR: bundle id is $BUNDLE_ID, expected com.kimios.lite"; exit 1; }

test -x "$APP/KimiOS" || { echo "ERROR: main executable not executable"; exit 1; }
file "$APP/KimiOS" | grep -q "arm64" || {
  echo "ERROR: main executable is not arm64"; exit 1; }

NODE="$APP/Frameworks/NodeMobile.framework/NodeMobile"
test -f "$NODE" || { echo "ERROR: NodeMobile framework missing"; exit 1; }
test -x "$NODE" || { echo "ERROR: NodeMobile binary not executable"; exit 1; }

test -f "$APP/_CodeSignature/CodeResources" || {
  echo "ERROR: _CodeSignature/CodeResources missing (unsigned app)"; exit 1; }
codesign --verify --deep "$APP"
codesign --verify "$APP/Frameworks/NodeMobile.framework"

echo "IPA packaging OK: $IPA (bundle $BUNDLE_ID, signed, NodeMobile executable)"
