#!/bin/bash
# Build the current tree for aarch64-linux-gnu and run the host harnesses:
# zoom contract (paint+hit-test at 449/1000), forms regression, and the zoom
# shots used for visual inspection.
#
# Robust against concurrent agents:
#   * rsync skips another editor's temp files (code 24 = vanished source).
#   * a transient foreign edit in svg.rs (mid-refactor call arity) is patched
#     ONLY in this scratch copy; the repo is never touched.
set -e
export HOME=/home/kimi
SRC=/mnt/c/Users/Siu/Documents/kimios
H=$SRC/tools/host
DST=$HOME/kimios-z
mkdir -p "$DST" "$HOME/harness-out"
rsync -a --delete --exclude target --exclude .git --exclude '*.tmpdir' --exclude '*.tmp' \
  "$SRC/user/" "$DST/user/" || [ $? -eq 24 ]
cd "$DST/user"
sed -i 's/draw_text(b, out, w, h, d, &mut q, &a2, t2.nattr, &m2);/draw_text(out, w, h, d, \&mut q, \&a2, t2.nattr, \&m2, tint);/' \
  kimi-gui/src/web/svg.rs 2>/dev/null || true
KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
  cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu 2>&1 | tail -2
cp target/aarch64-unknown-linux-gnu/release/libkimi_gui.a "$HOME/lib_zoom.a"
CC="aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44 -fno-link-libatomic -O2"
bld() {
  $CC -o "$HOME/harness-out/$1" "$2" "$H/kimi_host_fs.c" "$H/rust_eh_stub.c" \
    "$HOME/lib_zoom.a" -lpthread -lm -static
}
bld zoom "$H/harness_zoom.c"
bld zoom_shot "$H/harness_zoom_shot.c"
bld forms_ui "$H/harness_forms_ui.c"
bld forms_probe "$H/harness_forms_probe.c"
bld forms_shot "$H/harness_forms_shot.c"
bld forms2 "$H/harness_forms.c"
bld page_render "$H/harness_page_render.c"
bld viewport "$H/harness_viewport.c"
echo BUILD_DONE
echo "=== zoom contract ==="
qemu-aarch64-static "$HOME/harness-out/zoom" "$H/pages/zoom_probe.html"
echo "=== forms regression (bits must stay 0xfff) ==="
qemu-aarch64-static "$HOME/harness-out/forms_ui" "$H/pages/forms_basic.html" | tail -2
qemu-aarch64-static "$HOME/harness-out/forms_probe" "$H/pages/forms_basic.html" | head -3
echo "=== viewport contract (web-html) ==="
qemu-aarch64-static "$HOME/harness-out/viewport" "$H/pages/viewport_none.html" | tail -1
echo "=== zoom shots ==="
qemu-aarch64-static "$HOME/harness-out/zoom_shot" "$H/pages/zoom_probe.html" \
  "$H/out/zoom_probe_1000.ppm" "$H/out/zoom_probe_449.ppm"
qemu-aarch64-static "$HOME/harness-out/zoom_shot" "$H/pages/viewport_none.html" \
  "$H/out/viewport_none_1000.ppm" "$H/out/viewport_none_auto.ppm"
qemu-aarch64-static "$HOME/harness-out/page_render" "$H/pages/fields.html" \
  "$H/out/fields_zoom.ppm" >/dev/null
echo DONE