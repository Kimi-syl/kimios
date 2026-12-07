#!/usr/bin/env bash
# Dev helper: rebuild fixtures and run the new fixtures through the host.
set -u
cd "$(dirname "$0")/../.." || exit 1
bash tools/win32/build_fixtures.sh >/tmp/build.log 2>&1 || { tail -20 /tmp/build.log; exit 1; }
for name in "$@"; do
    echo "=== $name"
    ./tools/win32/bin/host "./tools/win32/bin/$name.exe"
    echo "rc=$?"
done