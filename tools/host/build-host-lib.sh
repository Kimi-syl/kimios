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
    # --checksum matters: rsync's default quick check compares size and mtime
    # only, and a Windows-side edit can keep both while changing the bytes, so
    # a stale copy silently survived and produced "Finished in 0.01s" builds of
    # the previous source.
    rsync -a --checksum --delete \
        --exclude 'target' --exclude '.git' --exclude 'node_modules' \
        "$REPO/user/" "$DST/user/"
    # rsync keeps the source mtime, and cargo decides freshness from mtime. A
    # Windows-side edit that lands within the same second therefore produced a
    # "Finished in 0.01s" build of the *previous* source (twice, and the
    # harnesses then linked against a lib that lacked the new symbols). Touch
    # every source after the sync so cargo always recompiles what it was given.
    find "$DST/user" -name '*.rs' -exec touch {} +
else
    cp -a "$REPO/user/." "$DST/user/"
fi

# The crate's library root is src/main.rs; declare the modules that only the
# host harnesses need there. The guard keeps this a no-op once the repository's
# main.rs carries the declaration itself, and it never edits the repo copy.
MAIN_RS="$DST/user/kimi-gui/src/main.rs"
if [ -f "$MAIN_RS" ] && ! grep -qE '^ *(pub )?mod notes_app;' "$MAIN_RS"; then
    printf '\npub mod notes_app;\n' >> "$MAIN_RS"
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