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

# Companion-DLL fixture: add.dll next to dllapp.exe, with an import library so
# the app binds `add` at load time the way a real tool does.
if [ -f "$here/fixtures/dll_add.c" ]; then
    echo "  DLL add.dll"
    "$cc" -shared -O1 -Wall -o "$out/add.dll" "$here/fixtures/dll_add.c" \
        "$here/fixtures/dll_add.def" -Wl,--out-implib,"$out/libdlladd.a"
fi

for src in "$here"/fixtures/*.c; do
    name=$(basename "$src" .c)
    echo "  CC $name.exe"
    if [ "$name" = ws2_ordinal ]; then
        # Import by ordinal: build a NONAME import library from the .def first.
        x86_64-w64-mingw32-dlltool -d "$here/fixtures/ws2_ordinal.def" \
            -l "$out/libws2ord.a"
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" -L"$out" -lws2ord
    elif [ "$name" = missing_module ]; then
        # The fixture must import from a DLL this layer does not support.
        x86_64-w64-mingw32-dlltool -d "$here/fixtures/missing_module.def" \
            -l "$out/libd3d11probe.a"
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" -L"$out" -ld3d11probe
    elif [ "$name" = versioninfo ]; then
        # The binary must carry a VERSIONINFO resource for the version APIs.
        x86_64-w64-mingw32-windres -O coff -i "$here/fixtures/versioninfo.rc" \
            -o "$out/versioninfo.res.o"
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" "$out/versioninfo.res.o" -lversion
    elif [ "$name" = crt_ext ]; then
        # LoadStringW needs a STRINGTABLE in the fixture image.
        x86_64-w64-mingw32-windres -O coff -i "$here/fixtures/crt_res.rc" \
            -o "$out/crt_ext.res.o"
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" "$out/crt_ext.res.o" -lshlwapi
    elif [ "$name" = rng ]; then
        # BCryptGenRandom lives in bcrypt.dll.
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" -lbcrypt
    elif [ "$name" = dllapp ]; then
        # Imports add.dll from beside the executable, like a real tool ships.
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" -L"$out" -ldlladd
    elif [ "$name" = dll_add ]; then
        : # built above as a DLL, not an .exe
    elif [ "$name" = shadowspace ]; then
        # Its own PE entry point: the CRT is bypassed so the fixture writes the
        # caller shadow space at the exact %rsp the loader hands over.
        "$cc" -O1 -Wall -nostartfiles -Wl,--entry,entry -o "$out/$name.exe" "$src"
    else
        "$cc" -O1 -Wall -o "$out/$name.exe" "$src" -lws2_32
    fi
done

# Second variant of hello: PIE/ASLR style link, exercising the loader with a
# dynamic base and a different import layout.
echo "  CC hello_dyn.exe"
"$cc" -O1 -Wall -Wl,--dynamicbase -o "$out/hello_dyn.exe" "$here/fixtures/hello.c" -lws2_32

echo "build_fixtures: fixtures built in $out"