#!/bin/bash
# Identity proof for the paint-zoom rewrite: at zoom 1000 the paint output must
# match the pre-zoom engine (commit 6039739, "Web: virtual layout viewport").
# The page carries width=device-width so both builds lay out at 440 CSS px 1:1.
set -e
export HOME=/home/kimi
SRC=/mnt/c/Users/Siu/Documents/kimios
H=$SRC/tools/host
OLD=$HOME/kimios-pre-zoom
rm -rf "$OLD"
mkdir -p "$OLD"
cd "$SRC"
git archive 6039739 user | tar -x -C "$OLD"
cd "$OLD/user"
KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
  cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu 2>&1 | tail -2
cp target/aarch64-unknown-linux-gnu/release/libkimi_gui.a "$HOME/lib_pre_zoom.a"
CC="aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44 -fno-link-libatomic -O2"
$CC -o "$HOME/harness-out/page_render_pre_zoom" "$H/harness_page_render.c" \
  "$H/kimi_host_fs.c" "$H/rust_eh_stub.c" "$HOME/lib_pre_zoom.a" -lpthread -lm -static
P="/mnt/c/Users/Siu/AppData/Local/Temp/fields_meta.html"
qemu-aarch64-static "$HOME/harness-out/page_render_pre_zoom" "$P" "$H/out/id2_pre.ppm" >/dev/null
qemu-aarch64-static "$HOME/harness-out/page_render" "$P" "$H/out/id2_new.ppm" >/dev/null
python3 - "$H/out/id2_pre.ppm" "$H/out/id2_new.ppm" <<'PY'
import sys
def rd(p):
    d = open(p, "rb").read()
    i = d.index(b"255\n") + 4
    return d[i:]
a, b = rd(sys.argv[1]), rd(sys.argv[2])
W = H = 0
# 480x800 frame
W, HH = 480, 800
n = 0
minx, miny, maxx, maxy = W, HH, -1, -1
rows = {}
for y in range(HH):
    c = 0
    for x in range(W):
        i = (y * W + x) * 3
        if a[i:i+3] != b[i:i+3]:
            n += 1
            c += 1
            if x < minx: minx = x
            if y < miny: miny = y
            if x > maxx: maxx = x
            if y > maxy: maxy = y
    if c:
        rows[y] = c
print("diff px", n, "bbox", minx, miny, maxx, maxy, "rows", len(rows))
PY