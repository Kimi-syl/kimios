#!/bin/bash
# Build and run the cascade diagnostic over a few pages.
#
#   tools/host/check-deco.sh [page ...]
#
# Every page is loaded with a "/disk/<name>" base so relative stylesheet hrefs
# resolve inside the fixture root. Prints one "load" and one "render" line per
# page; `underline=` is the interesting number.
set -u
export HOME=${HOME:-/home/kimi}
HERE=$(cd "$(dirname "$0")" && pwd)
LIB=$HOME/libkimi_gui.a
SYSROOT=/usr/aarch64-redhat-linux/sys-root/fc44
CC="aarch64-linux-gnu-gcc --sysroot=$SYSROOT -fno-link-libatomic -O2"
OUT=$HOME/harness-out
ROOT=$HERE/kimiroot
mkdir -p "$OUT"
[ -f "$HERE/rust_eh_stub.c" ] || echo 'void rust_eh_personality(void) {}' > "$HERE/rust_eh_stub.c"
$CC -o "$OUT/decoration" "$HERE/harness_decoration.c" "$HERE/kimi_host_fs.c" \
    "$HERE/rust_eh_stub.c" "$LIB" -lpthread -lm -static || exit 2
if [ "$#" -eq 0 ]; then
    set -- "$HERE/pages/hn.html" "$HERE/pages/td3.html"
fi
rc=0
for page in "$@"; do
    echo "== $page"
    QEMU_LD_PREFIX=$SYSROOT qemu-aarch64-static "$OUT/decoration" "$page" "$ROOT" | grep deco ||
        rc=1
done
exit $rc