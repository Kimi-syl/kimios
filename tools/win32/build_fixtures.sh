#!/usr/bin/env bash
# Build the Windows guest fixtures with the MinGW cross compiler.
# Usage: build_fixtures.sh [output-dir]
set -eu

here=$(cd "$(dirname "$0")" && pwd)
out=${1:-"$here/bin"}
cc=${MINGW_CC:-x86_64-w64-mingw32-gcc}

mkdir -p "$out"

if ! command -v "$cc" >/dev/null 2>&1; then
    echo "build_fixtures: $cc not found (dnf install mingw64-gcc)" >&2
    exit 1
fi

for src in "$here"/fixtures/*.c; do
    name=$(basename "$src" .c)
    echo "  CC $name.exe"
    if [ "$name" = ws2_ordinal ]; then
        # Import by ordinal: build a NONAME import library from the .def first.
        x86_64-w64-mingw32-dlltool -d "$here/fixtures/ws2_ordinal.def" \
            -l "$out/libws2ord.a"
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" -L"$out" -lws2ord
    elif [ "$name" = rng ]; then
        # BCryptGenRandom lives in bcrypt.dll.
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" -lbcrypt
    else
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" -lws2_32
    fi
done

# Second variant of hello: PIE/ASLR style link, exercising the loader with a
# dynamic base and a different import layout.
echo "  CC hello_dyn.exe"
"$cc" -O1 -Wall -Wl,--dynamicbase -o "$out/hello_dyn.exe" "$here/fixtures/hello.c" -lws2_32

echo "build_fixtures: fixtures built in $out"