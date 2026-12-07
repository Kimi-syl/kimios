#!/usr/bin/env bash
# Dev helper: catch the abort backtrace for the real curl.exe guest.
set -u
repo=/mnt/c/Users/Siu/Documents/kimios
cd /tmp || exit 1
gdb -q -batch \
    -ex 'run /mnt/c/Windows/System32/curl.exe --version' \
    -ex 'bt 25' \
    "$repo/tools/win32/bin/host" 2>&1 | tail -50