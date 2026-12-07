#!/usr/bin/env bash
# Render every fixture page and compare the fragment count with a baseline.
#
# The count is not a correctness proof, but it is a cheap tripwire: a cascade or
# layout change that silently drops half a page, merges every block into one
# fragment, or starts emitting a fragment per character shows up here long
# before anyone looks at a screenshot. Regenerate with `--update`.
#
# Usage: wsl bash tools/host/check-baselines.sh [--update]
set -u

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT="$HERE/kimiroot"
BASE="$HERE/baselines.txt"
OUT="$HERE/out"
QEMU=qemu-aarch64-static
LIB=${KIMI_HOST_LIB:-$HOME/libkimi_gui.a}
SYSROOT=/usr/aarch64-redhat-linux/sys-root/fc44
CC=aarch64-linux-gnu-gcc
mkdir -p "$OUT" "$HOME/harness-out"

EXTRA_ARGS=("$HERE/rust_eh_stub.c")
BRIDGE="$HERE/kimi_host_fs.c"

build() { # name source...
    local name=$1
    shift
    if [ ! -f "$LIB" ]; then
        echo "missing $LIB (run tools/host/build-log.sh)"
        exit 2
    fi
    "$CC" --sysroot="$SYSROOT" -fno-link-libatomic -O2 \
        -o "$HOME/harness-out/$name" "$@" "${EXTRA_ARGS[@]}" "$LIB" \
        -lpthread -lm -static 2>"$OUT/$name.link.txt"
    if [ $? -ne 0 ]; then
        echo "link failed: $name ($OUT/$name.link.txt)"
        return 1
    fi
    return 0
}

# One generic renderer; the page and the pixel buffer are arguments.
RENDER="$HERE/harness_page_render.c"
if [ ! -f "$RENDER" ]; then
    echo "missing $RENDER"
    exit 2
fi
build render "$RENDER" "$BRIDGE" || exit 1

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
new="$tmp/baselines.txt"
: >"$new"

status=0
for page in "$HERE"/pages/*.htm "$HERE"/pages/*.html; do
    [ -f "$page" ] || continue
    name=$(basename "$page")
    line=$("$QEMU" "$HOME/harness-out/render" "$page" "$OUT/base.ppm" "$ROOT" 2>/dev/null |
        grep -F '[render] images=' | head -1)
    if [ -z "$line" ]; then
        echo "RENDER FAIL   $name"
        status=1
        continue
    fi
    # [render] images=4 frags=16 with_px=4
    frags=$(printf '%s' "$line" | sed -n 's/.*frags=\([0-9]*\).*/\1/p')
    imgs=$(printf '%s' "$line" | sed -n 's/.*images=\([0-9]*\).*/\1/p')
    px=$(printf '%s' "$line" | sed -n 's/.*with_px=\([0-9]*\).*/\1/p')
    printf '%-22s frags=%-5s images=%-3s with_px=%s\n' "$name" "$frags" "$imgs" "$px" |
        sed 's/  */ /g' >>"$new"
done

if [ "${1:-}" = "--update" ]; then
    cp "$new" "$BASE"
    echo "baselines updated ($(wc -l <"$BASE") pages)"
    exit 0
fi

if [ ! -f "$BASE" ]; then
    cp "$new" "$BASE"
    echo "no baseline yet; wrote $BASE"
    exit 0
fi

if diff -u "$BASE" "$new" >"$OUT/baseline.diff"; then
    echo "BASELINES OK ($(wc -l <"$new") pages)"
else
    cat "$OUT/baseline.diff"
    echo "BASELINES DRIFTED (full diff in tools/host/out/baseline.diff)"
    echo "If the change is intended: wsl bash tools/host/check-baselines.sh --update"
    status=1
fi
exit $status