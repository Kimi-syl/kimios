#!/bin/bash
# Rebuild the host lib from the WSL mirror and print the first N compiler
# errors with their file:line headers, for triage of a shared red tree.
set -u
export HOME=/home/kimi
export PATH="/home/kimi/.cargo/bin:$PATH"
N=${1:-8}
cd /home/kimi/kimios/user || exit 1
KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
    cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu 2>&1 \
    | grep -A4 '^error\[' | head -$((N * 6))