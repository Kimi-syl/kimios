#!/bin/bash
# Build and run the Photos gallery probe, and optionally render a viewer frame.
#
#   tools/host/run_photos.sh            # probe -> PASS
#   tools/host/run_photos.sh --shot     # render out/photos_viewer.ppm as well
#
# Requires build-host-lib.sh to have produced $HOME/libkimi_gui.a.
set -u
export HOME=${HOME:-/home/kimi}
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$HERE/kimiroot
SYSROOT=/usr/aarch64-redhat-linux/sys-root/fc44
OUT=$HERE/out
mkdir -p "$HOME/harness-out" "$OUT"

aarch64-linux-gnu-gcc --sysroot=$SYSROOT -fno-link-libatomic -O2 \
    -o "$HOME/harness-out/photos" "$HERE/harness_photos.c" \
    "$HERE/kimi_host_fs.c" "$HERE/rust_eh_stub.c" "$HOME/libkimi_gui.a" \
    -lpthread -lm -static || { echo "LINK FAILED: photos"; exit 1; }

echo "--- photos"
qemu-aarch64-static "$HOME/harness-out/photos" "$HERE" "$ROOT"
rc=$?
if [ "$1" = "--shot" ] || { [ $# -gt 0 ] && [ "$1" = "shot" ]; }; then
    qemu-aarch64-static "$HOME/harness-out/photos" --shot "$OUT/photos_viewer.ppm" "$ROOT" || rc=1
    qemu-aarch64-static "$HOME/harness-out/photos" --grid "$OUT/photos_grid.ppm" "$ROOT" || rc=1
    echo "viewer frame: $OUT/photos_viewer.ppm"
    echo "grid frame:   $OUT/photos_grid.ppm"
fi
exit $rc