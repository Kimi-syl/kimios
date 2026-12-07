#!/bin/bash
# Rebuild the host static library and dump the full compiler output to a file
# on the Windows side so the error text is readable.
set -u
export HOME=/home/kimi
export PATH="$HOME/.cargo/bin:$PATH"
SRC=/mnt/c/Users/Siu/Documents/kimios/user
DST=$HOME/kimios/user
OUT=/mnt/c/Users/Siu/AppData/Local/Temp/berr.txt
mkdir -p "$DST"
rsync -a --delete \
  --exclude target --exclude .git --exclude node_modules \
  "$SRC"/ "$DST"/
cd "$DST" || exit 1
KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
  cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu > "$OUT" 2>&1
echo "cargo rc=$?" >> "$OUT"
tail -3 "$OUT"