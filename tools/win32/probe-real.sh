#!/usr/bin/env bash
# Probe how far the Win32 shim gets with real System32 binaries.
# Usage: tools/win32/probe-real.sh [guest args...]
set -u
cd "$(dirname "$0")/bin" || exit 1
for f in where.exe findstr.exe sort.exe fc.exe choice.exe certutil.exe curl.exe tar.exe; do
    [ -f "$f" ] || continue
    printf '=== %s %s\n' "$f" "$*"
    timeout 20 ./host "./$f" "$@" 2>&1 | head -6
    printf 'rc=%s\n' "${PIPESTATUS[0]}"
done