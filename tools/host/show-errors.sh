#!/usr/bin/env bash
# Print the first compiler error block from the host-lib build.
set -u
export HOME=/home/kimi
export PATH="/home/kimi/.cargo/bin:$PATH"
cd "$HOME/kimios/user" || exit 1
cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu 2>&1 \
  | grep -m1 -A 24 "^error"