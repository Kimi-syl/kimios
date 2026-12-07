#!/usr/bin/env bash
# Dev helper: syntax-check the portable win32 core with the Android NDK clang.
set -u
NDK=/mnt/c/Users/Siu/AppData/Local/Android/Sdk/ndk/26.1.10909125
CLANG="$NDK/toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe"
repo=/mnt/c/Users/Siu/Documents/kimios
cd "$repo/android/jni" || exit 1
rc=0
for f in win32/*.c kimi_win32.c; do
    echo "== $f"
    "$CLANG" --target=x86_64-linux-android26 -fsyntax-only -fPIC -O2 -Wall -Wextra -I. "$f" || rc=1
done
exit "$rc"