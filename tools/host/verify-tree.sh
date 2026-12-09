#!/bin/bash
# Verify the Lead's own shell work while teammates have half-written files in
# the shared tree: copy the repo into $HOME/verify, restore every path given on
# the command line from the last commit, then build and link a harness against
# it. The shared cargo target dir is reused, so this stays incremental.
#
#   tools/host/verify-tree.sh restore <path> [<path>...] -- <harness.c> [harness args]
#
# Example: tools/host/verify-tree.sh restore user/kimi-gui/src/weather_app.rs \
#              -- tools/host/harness_notice.c
set -u
export HOME=${HOME:-/home/kimi}
export PATH="$HOME/.cargo/bin:$PATH"

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
SRC=$HOME/verify
SYSROOT=/usr/aarch64-redhat-linux/sys-root/fc44
CC="aarch64-linux-gnu-gcc --sysroot=$SYSROOT -fno-link-libatomic -O2"

mode=${1:-}; shift || true
restore=()
while [ $# -gt 0 ]; do
    case $1 in
        --) shift; break ;;
        *) restore+=("$1"); shift ;;
    esac
done

mkdir -p "$SRC"
rsync -a --checksum --delete --exclude 'target' --exclude '.git' --exclude 'node_modules' \
    "$REPO/user/" "$SRC/user/"
find "$SRC/user" -name '*.rs' -exec touch {} +

for path in "${restore[@]:-}"; do
    [ -n "$path" ] || continue
    rel=${path#user/}
    if git -C "$REPO" show "HEAD:$path" > "$SRC/user/$rel" 2>/dev/null; then
        echo "restored $path from HEAD"
    else
        echo "FAILED to restore $path" >&2
        exit 1
    fi
done

MAIN_RS="$SRC/user/kimi-gui/src/main.rs"
if ! grep -qE '^ *(pub )?mod notes_app;' "$MAIN_RS"; then
    printf '\npub mod notes_app;\n' >> "$MAIN_RS"
fi

(cd "$SRC/user" && CARGO_TARGET_DIR="$HOME/kimios/user/target" \
    KIMIOS_VROID_CLIENT_ID=abcdef KIMIOS_VROID_CLIENT_SECRET=123456 \
    cargo build --release -p kimi-gui --lib --target aarch64-unknown-linux-gnu 2>&1 \
    | grep -A8 '^error' | head -40)
LIB=$HOME/kimios/user/target/aarch64-unknown-linux-gnu/release/libkimi_gui.a
[ -f "$LIB" ] || { echo "BUILD_FAILED: no lib"; exit 1; }
echo "VERIFY_LIB=$LIB"

[ -n "${1:-}" ] || exit 0
harness=$1; shift
out=$HOME/harness-out/verify-$(basename "$harness" .c)
mkdir -p "$HOME/harness-out"
$CC -o "$out" "$harness" "$HERE/kimi_host_fs.c" "$HERE/rust_eh_stub.c" "$LIB" \
    -lpthread -lm -static || {
        # Harnesses that stub the kernel hooks themselves must not also link
        # the filesystem bridge (it defines the same symbols).
        $CC -o "$out" "$harness" "$HERE/rust_eh_stub.c" "$LIB" \
            -lpthread -lm -static || { echo "LINK_FAILED"; exit 1; }
    }
qemu-aarch64-static "$out" "$@"