#!/bin/bash
# Mirrors build-host-lib.sh's source sync so this shows the errors from the
# current workspace, not a stale copy under $HOME.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
DST=${KIMIOS_HOST_SRC:-$HOME/kimios}
export PATH="$HOME/.cargo/bin:$PATH"
if command -v rsync >/dev/null 2>&1; then
  rsync -a --checksum --delete \
    --exclude 'target' --exclude '.git' --exclude 'node_modules' \
    "$REPO/user/" "$DST/user/"
  find "$DST/user" -name '*.rs' -exec touch {} +
else
  cp -a "$REPO/user/." "$DST/user/"
fi
cd "$DST/user" || exit 1
KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
  cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu 2>&1 |
  grep -E "^(error|warning: unused|  -->)" -A 6 | head -120
