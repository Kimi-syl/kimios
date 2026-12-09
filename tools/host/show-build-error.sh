#!/bin/bash
# One-off: rebuild the host lib in the WSL tree and show the first real
# compiler error instead of the truncated tail build-host-lib.sh prints.
set -u
export HOME=/home/kimi
export PATH="/home/kimi/.cargo/bin:$PATH"
cd /home/kimi/kimios/user || exit 1
KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
    cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu 2>&1 \
    | grep -A12 '^error' | head -60