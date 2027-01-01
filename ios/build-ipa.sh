#!/usr/bin/env bash
# Build the KimiOS library-OS iOS app and package an (unsigned) .ipa.
#
# The pure-Rust userland (libkimi + kimi-gui) is compiled as a no_std staticlib
# for aarch64-apple-ios and linked into a Swift/UIKit/Metal shell that implements
# the host syscall dispatcher. No QEMU, no EL1/MMU — native ARM64 on the iPad.
#
# Requires macOS + Xcode + Rust. The .ipa is ad-hoc signed (embedded
# frameworks included); install via Sideloadly / AltStore / LiveContainer
# (re-signs with your Apple ID), or sign with your cert.
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
USER_DIR="$ROOT/user"
APP_DIR="$ROOT/ios/app"
BUILD_DIR="$ROOT/ios/build"

echo "[1/7] building Rust staticlib for aarch64-apple-ios"
rustup target add aarch64-apple-ios
cargo build --release -p kimi-gui --lib --target aarch64-apple-ios \
  --manifest-path "$USER_DIR/Cargo.toml"
cp "$USER_DIR/target/aarch64-apple-ios/release/libkimi_gui.a" "$APP_DIR/libkimi_gui.a"

echo "[1b/7] building iSH (Linux ARM64 guest) static libs"
IOS_DEPLOYMENT_TARGET=15.0 bash "$ROOT/ios/deps/build_ish.sh"

echo "[1c/7] preparing Alpine fakefs rootfs"
bash "$ROOT/ios/deps/prepare_rootfs.sh"

echo "[1d/7] installing guest OpenCode runtime (libstdc++, CA certs, opencode)"
bash "$ROOT/ios/deps/install_guest_runtime.sh"
cp "$ROOT/android/assets/guest-aarch64.list" "$APP_DIR/Resources/guest-aarch64.list"

echo "[2/7] fetching Node 24 mobile runtime"
bash "$ROOT/tools/fetch-node-mobile.sh"

echo "[3/7] building local OpenCode Node server bundle"
bash "$ROOT/tools/build-opencode-node.sh"

echo "[4/7] generating Xcode project (xcodegen)"
command -v xcodegen >/dev/null 2>&1 || brew install xcodegen
(cd "$APP_DIR" && xcodegen generate)

echo "[5/7] xcodebuild (unsigned, iphoneos)"
xcodebuild \
  -project "$APP_DIR/KimiOS.xcodeproj" \
  -scheme KimiOS \
  -configuration Release \
  -sdk iphoneos \
  -derivedDataPath "$BUILD_DIR" \
  CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO CODE_SIGN_IDENTITY="" \
  build

echo "[6/7] packaging .ipa"
APP="$BUILD_DIR/Build/Products/Release-iphoneos/KimiOS.app"
test -d "$APP" || { echo "ERROR: $APP not found"; exit 1; }
echo "[6b/7] bundling Alpine rootfs"
cp -R "$ROOT/ios/deps/rootfs/alpine" "$APP/alpine-rootfs"

echo "[6c/7] ad-hoc signing embedded frameworks, then app"
# xcodebuild ran unsigned, and the embedded NodeMobile framework binary
# shipped non-executable (100644) with no signature at all. Sideload /
# LiveContainer re-signers that only sign the main executable then leave
# dyld unable to load NodeMobile, so the app appears not to open.
# Fix modes and ad-hoc sign inside-out so every Mach-O in the bundle is
# executable and signed before zipping; the installer's own re-sign
# replaces these signatures but keeps the structure valid.
chmod +x "$APP/KimiOS"
if [ -d "$APP/Frameworks" ]; then
  find "$APP/Frameworks" -type f -perm -111 -print0 | while IFS= read -r -d '' f; do
    chmod +x "$f"
  done
  # Framework binaries may lack the exec bit entirely; chmod by name.
  for fw in "$APP"/Frameworks/*.framework; do
    [ -d "$fw" ] || continue
    name="$(basename "$fw" .framework)"
    [ -f "$fw/$name" ] && chmod +x "$fw/$name"
    codesign --force --sign - "$fw"
  done
  for dylib in "$APP"/Frameworks/*.dylib; do
    [ -f "$dylib" ] || continue
    chmod +x "$dylib"
    codesign --force --sign - "$dylib"
  done
fi
codesign --force --sign - "$APP"
codesign --verify --deep "$APP"
test -f "$APP/_CodeSignature/CodeResources" || {
  echo "ERROR: _CodeSignature/CodeResources missing after signing"; exit 1; }
if [ -f "$APP/Frameworks/NodeMobile.framework/NodeMobile" ]; then
  test -x "$APP/Frameworks/NodeMobile.framework/NodeMobile" || {
    echo "ERROR: NodeMobile binary not executable"; exit 1; }
fi

rm -rf "$BUILD_DIR/Payload"
mkdir -p "$BUILD_DIR/Payload"
cp -R "$APP" "$BUILD_DIR/Payload/"
(cd "$BUILD_DIR" && zip -qry KimiOS.ipa Payload)

echo "[7/7] done: $BUILD_DIR/KimiOS.ipa"
ls -la "$BUILD_DIR/KimiOS.ipa"
