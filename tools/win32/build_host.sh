#!/bin/bash
# Build the Win32 layer host driver used by run_host_tests.sh.
# Usage: bash tools/win32/build_host.sh [extra gcc args]
#
# The status of gcc is the status of this script, and a failed build never
# leaves the previous binary behind silently (that once cost an hour of
# debugging a "stale binary" behaviour).
set -u
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
core="$root/android/jni/win32"
log="$(mktemp)"

gcc -O1 -std=c11 -D_GNU_SOURCE -I"$core" \
    -Werror=implicit-function-declaration \
    -Werror=int-conversion \
    "$here/host_main.c" "$core"/*.c \
    -o "$here/bin/host" -lpthread -lm 2>"$log"
rc=$?

grep -v -e '_GNU_SOURCE.*redefined' -e '^ *[0-9]* |' -e '^ *| *\^' \
     -e 'note: this is the location' -e '^ *[0-9]* |#include' "$log" >&2
rm -f "$log"

if [ "$rc" -ne 0 ]; then
    echo "BUILD FAILED (gcc rc=$rc)" >&2
    exit "$rc"
fi
echo "BUILD OK: $here/bin/host ($(stat -c %s "$here/bin/host") bytes)"
exit 0