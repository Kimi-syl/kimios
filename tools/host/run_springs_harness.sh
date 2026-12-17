#!/bin/bash
# Build the current tree for aarch64-linux-gnu and run the VRM spring-bone
# harness on the two real VRoid samples under assets/models.
#
# Prints, per model: parsed chains/joints/colliders, 60-frame cone+NaN verdict,
# solver cost for 600 steps, and the frame2-vs-frame45 pixel difference of the
# rendered pet (idle bob disabled, fixed camera).
set -e
export HOME=${HOME:-/home/kimi}
SRC=/mnt/c/Users/Siu/Documents/kimios
H=$SRC/tools/host
DST=$HOME/kimios-s
mkdir -p "$DST" "$HOME/harness-out" "$H/out"
rsync -a --delete --exclude target --exclude .git --exclude '*.tmpdir' --exclude '*.tmp' \
  "$SRC/user/" "$DST/user/" || [ $? -eq 24 ]
cd "$DST/user"
export PATH="$HOME/.cargo/bin:$PATH"
KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
  cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu 2>&1 | tail -2
cp target/aarch64-unknown-linux-gnu/release/libkimi_gui.a "$HOME/lib_springs.a"
CC="aarch64-linux-gnu-gcc --sysroot=/usr/aarch64-redhat-linux/sys-root/fc44 -fno-link-libatomic -O2"
$CC -o "$HOME/harness-out/springs" "$H/harness_springs.c" \
  "$H/kimi_host_fs.c" "$H/rust_eh_stub.c" "$HOME/lib_springs.a" \
  -lpthread -lm -static
echo BUILD_DONE
cd "$SRC"
echo "=== AvatarSample_A.vrm (VRM 0.x, 10 bone groups, 10 collider groups) ==="
qemu-aarch64-static "$HOME/harness-out/springs" \
  "$SRC/assets/models/AvatarSample_A.vrm" "$H/out/springs_avatar"
echo "=== fem_vroid.vrm (VRM 0.x, 1 bone group) ==="
qemu-aarch64-static "$HOME/harness-out/springs" \
  "$SRC/assets/models/fem_vroid.vrm" "$H/out/springs_fem"
echo "=== non-spring model (must cost nothing and report springs=0) ==="
qemu-aarch64-static "$HOME/harness-out/springs" \
  "$SRC/assets/models/testchar.glb" || true
echo DONE