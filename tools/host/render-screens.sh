#!/bin/bash
# Render every KimiOS screen to an image, with no display and no emulator.
#
#   tools/host/render-screens.sh [screen ...]      # default: all of them
#
# Screens: 0..18 are app indices (music clock settings calculator notes maps
# photos files weather terminal browser apk dvm market monitor plugins ai
# opencode pet), 19 home page 1, 20 home page 2, 21 lock, 22 recents.
#
# The images are written as PPM under a Windows-visible directory so they can be
# opened without copying anything out of WSL:
#
#   C:\Users\<you>\AppData\Local\Temp\kimios-screens\s07.ppm
#
# `--png` additionally converts them with Pillow when it is importable.
set -u
export HOME=${HOME:-/home/kimi}
export PATH="$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin"

HERE=$(cd "$(dirname "$0")" && pwd)
LIB=$HOME/libkimi_gui.a
SYSROOT=/usr/aarch64-redhat-linux/sys-root/fc44
CC="aarch64-linux-gnu-gcc --sysroot=$SYSROOT -fno-link-libatomic -O2"
STUB=$HERE/rust_eh_stub.c
FS=$HERE/kimi_host_fs.c

OUT=${KIMIOS_SCREENS:-/mnt/c/Users/Siu/AppData/Local/Temp/kimios-screens}
ROOT=$OUT/root

[ -f "$LIB" ] || { echo "MISSING $LIB (run build-host-lib.sh)"; exit 2; }
[ -f "$STUB" ] || { echo 'void rust_eh_personality(void) {}' > "$STUB"; }

mkdir -p "$OUT" "$ROOT/screens" "$ROOT/pet" "$HOME/harness-out"

# Seed the pet so the home screen and the Pet app show a real character instead
# of the debug cube the renderer falls back to when /disk/pet/model.glb is
# missing.
MODEL=$(cd "$HERE/../.." && pwd)/assets/models/testchar.glb
if [ -f "$MODEL" ]; then
    cp "$MODEL" "$ROOT/pet/model.glb"
    printf 'testchar.glb' > "$ROOT/pet/active.txt"
fi

$CC -o "$HOME/harness-out/screens" "$HERE/harness_screens.c" "$FS" "$STUB" "$LIB" \
    -lpthread -lm -static || { echo "LINK FAILED: screens"; exit 1; }

qemu-aarch64-static "$HOME/harness-out/screens" "$ROOT" "$@" || exit 1

# The frames are P6 PPM (no encoder in the guest). Convert them on the host:
#   python tools/host/screens_to_png.py <windows path>/root/screens <out dir>
# `python3` inside WSL usually has no Pillow, and the converter needs none, but
# it is easier to run it with whichever interpreter is already on PATH.
echo "frames: $(ls "$ROOT/screens" 2>/dev/null | wc -l) in $ROOT/screens"