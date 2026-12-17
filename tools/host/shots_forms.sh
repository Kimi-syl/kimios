#!/bin/bash
# Host screenshots of the form fixture: stage 0 loaded, 1 typed, 2 select open.
set -eu
REPO=/mnt/c/Users/Siu/Documents/kimios
OUT=$REPO/tools/host/out
cc=aarch64-linux-gnu-gcc
SYS=/usr/aarch64-redhat-linux/sys-root/fc44

mkdir -p "$OUT"
cp "$HOME/libkimi_gui.a" "$HOME/lib_forms.a"
$cc --sysroot=$SYS -fno-link-libatomic -O2 -o "$HOME/harness-out/forms_shot" \
    "$REPO/tools/host/harness_forms_shot.c" "$REPO/tools/host/kimi_host_fs.c" \
    "$REPO/tools/host/rust_eh_stub.c" "$HOME/lib_forms.a" -lpthread -lm -static

for s in 0 1 2 3 4 5; do
    qemu-aarch64-static "$HOME/harness-out/forms_shot" \
        "$REPO/tools/host/pages/forms_basic.html" "$OUT/forms_basic_s$s.ppm" "$s"
done
