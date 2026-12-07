#!/bin/bash
# Build the aarch64 host staticlib used by every harness in this directory.
#
# The build happens inside the WSL filesystem (not /mnt/c): building a Rust
# tree over the 9p mount is several times slower and spins the fans.
#
#   tools/host/build-host-lib.sh
#
# Result: $HOME/libkimi_gui.a
set -u
export HOME=${HOME:-/home/kimi}

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
DST=$HOME/kimios

export PATH="$HOME/.cargo/bin:$PATH"
if ! command -v cargo >/dev/null 2>&1; then
    echo "FATAL: cargo not on PATH ($PATH)"
    exit 1
fi

mkdir -p "$DST"
if command -v rsync >/dev/null 2>&1; then
    rsync -a --delete \
        --exclude 'target' --exclude '.git' --exclude 'node_modules' \
        "$REPO/user/" "$DST/user/"
else
    cp -a "$REPO/user/." "$DST/user/"
fi

cd "$DST/user" || exit 1
OUT=$(KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
    cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu 2>&1)
RC=$?
printf '%s\n' "$OUT" | tail -8
if [ $RC -ne 0 ]; then
    echo "BUILD_FAILED (cargo exit $RC)"
    exit 1
fi

LIB=$DST/user/target/aarch64-unknown-linux-gnu/release/libkimi_gui.a
if [ ! -f "$LIB" ]; then
    echo "BUILD_FAILED: no $LIB"
    exit 1
fi
cp "$LIB" "$HOME/libkimi_gui.a" || exit 1
ls -l "$HOME/libkimi_gui.a"
echo "BUILD_DONE"