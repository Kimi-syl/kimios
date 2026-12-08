#!/usr/bin/env bash
# Build the scratch static library that includes `mod maps;`, then compile and
# run tools/host/map_bugs.c — the interaction regressions found on the device
# (double tap, tap arming/cancel, recentre following the OS fix, edge taps,
# and `busy` reporting owed work).
#
# Expected: `[map_bugs] checks=14 passed=14`, `HARNESS_EXIT=0`. The runner is
set -e
REPO=/mnt/c/Users/Siu/Documents/kimios
SCRATCH=$HOME/kimios-m/use
mkdir -p "$SCRATCH"
rsync -a --exclude target --exclude .git --exclude '*.tmpdir' --exclude '*.tmp' \
    "$REPO/user/" "$SCRATCH/" || [ $? -eq 24 ]
M=$SCRATCH/kimi-gui/src/main.rs
if ! grep -q '^mod maps;' "$M"; then
    sed -i '0,/^mod /s//mod maps;\nmod /' "$M"
fi
mkdir -p "$HOME/harness-out"
cd "$SCRATCH"
KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
    cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu
cp target/aarch64-unknown-linux-gnu/release/libkimi_gui.a "$HOME/lib_map_bugs.a"
cd "$REPO"
aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44 \
    -fno-link-libatomic -O2 -o "$HOME/harness-out/map_bugs" \
    tools/host/map_bugs.c tools/host/rust_eh_stub.c "$HOME/lib_map_bugs.a" \
    -lpthread -lm -static
timeout 120 qemu-aarch64-static "$HOME/harness-out/map_bugs"