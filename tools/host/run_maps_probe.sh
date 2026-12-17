#!/usr/bin/env bash
# Build the scratch static library that includes `mod maps;` (the repo's
# main.rs is owned by the Lead and does not declare the module yet), then
# compile and run tools/host/harness_maps.c against it.
set -e
REPO=/mnt/c/Users/Siu/Documents/kimios
SCRATCH=$HOME/kimios-m/use
mkdir -p "$SCRATCH"
rsync -a --exclude target --exclude .git --exclude '*.tmpdir' --exclude '*.tmp' \
    "$REPO/user/" "$SCRATCH/" || [ $? -eq 24 ]
M=$SCRATCH/kimi-gui/src/main.rs
grep -q '^mod maps;' "$M" || sed -i '0,/^mod /s//mod maps;\nmod /' "$M"
cd "$SCRATCH"
KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
    cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu
cp target/aarch64-unknown-linux-gnu/release/libkimi_gui.a "$HOME/lib_maps.a"
cd "$REPO"
aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44 \
    -fno-link-libatomic -O2 -o "$HOME/harness-out/maps_probe" \
    tools/host/harness_maps.c tools/host/rust_eh_stub.c "$HOME/lib_maps.a" \
    -lpthread -lm -static
qemu-aarch64-static "$HOME/harness-out/maps_probe"