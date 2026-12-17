#!/bin/bash
# Clean rebuild of the host library inside $HOME (never on /mnt/c).
set -u
export HOME=/home/kimi
export PATH="$HOME/.cargo/bin:$PATH"
export KIMIOS_VROID_CLIENT_ID=abcdef
export KIMIOS_VROID_CLIENT_SECRET=123456
cd "$HOME/kimios/user" || exit 1
rm -rf target/aarch64-unknown-linux-gnu/release/.fingerprint/kimi-gui-* 2>/dev/null
touch kimi-gui/src/web/mod.rs
cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu > /tmp/build.log 2>&1
rc=$?
grep -E "^error" /tmp/build.log | head -12
grep -E "warning: .*generated|    Finished" /tmp/build.log | tail -3
if [ "$rc" -ne 0 ]; then
  echo "BUILD_FAILED rc=$rc"
  exit 1
fi
cp -f target/aarch64-unknown-linux-gnu/release/libkimi_gui.a "$HOME/libkimi_gui.a" || exit 1
ls -l "$HOME/libkimi_gui.a"
echo "BUILD_DONE"