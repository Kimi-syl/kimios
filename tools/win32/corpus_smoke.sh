#!/usr/bin/env bash
# corpus_smoke.sh - run the real-Windows CLI corpus through the Win32 layer on
# the host and report, per tool: exit code, stdout bytes, first error line and
# the imports the loader could not resolve.  This is the roadmap report for the
# next round; it does not try to make the tools pass.
#
# The binaries are unpacked by tools/win32/download_corpus.py into %TEMP%\
# w32corpus; this script stages the ones each tool needs beside a copy of it in
# tools/win32/bin/corpus/ (git-ignored) so the loader's "companion DLL in the
# exe's directory" search path is exercised exactly as on Windows.
#
# Usage: bash tools/win32/corpus_smoke.sh [corpus-dir]
set -u

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
host="$here/bin/host"
stage="$here/bin/corpus"
corpus=${1:-${W32_CORPUS:-/mnt/c/Users/Siu/AppData/Local/Temp/w32corpus}}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

if [ ! -x "$host" ]; then
    echo "corpus_smoke: $host missing; run tools/win32/build_host.sh first" >&2
    exit 1
fi
if [ ! -d "$corpus" ]; then
    echo "corpus_smoke: no corpus at $corpus (run tools/win32/download_corpus.py)"
    exit 0
fi

rm -rf "$stage"
mkdir -p "$stage"/{jq,rg,sqlite,vim,openssl}

stage_tool() { # stage_tool <dir> <src> [extra files...]
    local dir=$1 src=$2
    shift 2
    cp "$src" "$stage/$dir/" || return 1
    while [ $# -gt 0 ]; do
        cp "$1" "$stage/$dir/" || return 1
        shift
    done
}

stage_tool jq "$corpus/jq.exe" || echo "SKIP jq (absent)" || true
stage_tool rg "$corpus/_dl/rg/ripgrep-14.1.1-x86_64-pc-windows-msvc/rg.exe" 2>/dev/null ||
    echo "SKIP rg (absent)"
stage_tool sqlite "$corpus/_dl/sqlite/sqlite3.exe" 2>/dev/null || echo "SKIP sqlite3 (absent)"
stage_tool vim "$corpus/_dl/vim/vim/vim92/vim.exe" \
    "$corpus/_dl/vim/vim/vim92/vim64.dll" \
    "$corpus/_dl/vim/vim/vim92/libiconv-2.dll" \
    "$corpus/_dl/vim/vim/vim92/libintl-8.dll" \
    "$corpus/_dl/vim/vim/vim92/libsodium.dll" \
    "$corpus/_dl/vim/vim/vim92/winpty64.dll" 2>/dev/null || echo "SKIP vim (absent)"
stage_tool openssl "$corpus/_dl/openssl/x64/bin/openssl.exe" \
    "$corpus/_dl/openssl/x64/bin/libcrypto-3-x64.dll" \
    "$corpus/_dl/openssl/x64/bin/libssl-3-x64.dll" 2>/dev/null || echo "SKIP openssl (absent)"

printf 'alpha\nneedle here\nomega\n' >"$work/text.txt"
printf '{"a":1,"b":[2,3]}\n' >"$work/in.json"

miss="$work/missing.txt"
: >"$miss"

report() { # report <tool> <argv...>
    local tool=$1 exe=$2
    shift 2
    local out err rc first_out first_err bytes
    # KIMI_WIN32_DEBUG names every unresolved import (the aggregated error is
    # capped at 48, the debug trace is not), which is what the roadmap needs.
    out=$( cd "$stage/$tool" 2>/dev/null && KIMI_WIN32_DEBUG=1 timeout 30 "$host" "$exe" "$@" </dev/null 2>"$work/e" )
    rc=$?
    cp "$work/e" "$work/err.$tool" 2>/dev/null || true
    bytes=$(printf '%s' "$out" | wc -c)
    first_out=$(printf '%s' "$out" | grep -v '^[[:space:]]*$' | head -1 | cut -c1-58)
    first_err=$(grep -v '^[[:space:]]*$' "$work/e" 2>/dev/null | head -1 | cut -c1-58)
    miss_n=$(grep -cE 'unresolved [A-Za-z0-9_.]+!' "$work/e" 2>/dev/null)
    printf '%-8s rc=%-3s out=%-5s miss=%-3s | %-50s | %s\n' "$tool" "$rc" "$bytes" \
        "${miss_n:-0}" "$first_out" "$first_err"
    grep -oE 'unresolved [A-Za-z0-9_.]+![A-Za-z0-9_#@$.]+' "$work/e" 2>/dev/null |
        sed 's/^unresolved //' >>"$miss"
}

echo "tool     exit  bytes  | first stdout line                                  | first error line"
echo "-------------------------------------------------------------------------------------------------"
report jq jq.exe --version
report jq jq.exe -c . "Z:$work/in.json"
report rg rg.exe --version
report rg rg.exe needle "Z:$work/text.txt"
report sqlite sqlite3.exe :memory: "select 1+1;"
report sqlite sqlite3.exe -version
report vim vim.exe --version
report vim vim.exe -es -c "echo 42" -c "q" "Z:$work/text.txt"
report openssl openssl.exe version
report openssl openssl.exe dgst -sha256 "Z:$work/text.txt"

echo
echo "== imports the corpus still needs (ranked by number of tools) =="
if [ -s "$miss" ]; then
    sed 's/^/  /' "$miss" | sort | uniq -c | sort -rn | head -25
else
    echo "  none reported"
fi

echo
echo "== per-tool loader errors =="
for tool in jq rg sqlite vim openssl; do
    [ -s "$work/err.$tool" ] || continue
    if grep -q "unresolved imports" "$work/err.$tool"; then
        echo "  $tool:"
        grep -E '^  ' "$work/err.$tool" | head -6 | sed 's/^/    /'
    fi
done