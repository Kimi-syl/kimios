#!/usr/bin/env bash
# Debug helper: run a guest PE under the host shim with gdb attached.
# Usage: tools/win32/dbg-curl.sh [exe] [guest args...]
set -u
cd "$(dirname "$0")/bin" || exit 1
EXE="${1:-curl.exe}"
shift || true
gdb -q -batch \
    -ex "set pagination off" \
    -ex "set confirm off" \
    -ex "set args ./$EXE $*" \
    -ex "run" \
    -ex "bt 25" \
    -ex "info registers rip rsp rbp" \
    --args ./host "./$EXE"