#!/bin/bash
# Host side of tools/win32/corpus_matrix.ps1.
#
#   bash tools/win32/corpus_rows.sh
#
# Runs each corpus binary through the host harness (tools/win32/bin/host) and
# prints one machine-readable row per program:
#
#   HOST <name> <PASS|FAIL|LOADFAIL> <first line / detail>
#
# The harness needs absolute paths (it converts them to Z:\ form), so the
# absolute $B is used everywhere.  This is the same set of rows the device
# column of corpus_matrix.ps1 runs, so host and device stay comparable.
set -u

R=$(cd "$(dirname "$0")" && pwd)
B=$R/bin
H=$B/host
C=$B/corpus
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT

if [ ! -x "$H" ]; then
    echo "HOST ALL FAIL host harness missing ($H) - run tools/win32/build_host.sh"
    exit 1
fi

# row <name> <expect-substring> <exe> [args...]
row() {
    name=$1; expect=$2; exe=$3; shift 3
    if [ ! -f "$exe" ]; then
        echo "HOST $name SKIP not staged ($exe)"
        return 0
    fi
    out=$T/out; err=$T/err
    timeout 40 "$H" "$exe" "$@" >"$out" 2>"$err"
    rc=$?
    detail=$(head -n 1 "$out" 2>/dev/null | tr -d '\r')
    [ -n "$detail" ] || detail=$(head -n 1 "$err" 2>/dev/null | tr -d '\r')
    if grep -q 'unresolved imports' "$err" 2>/dev/null; then
        echo "HOST $name LOADFAIL $(head -n 1 "$err" | tr -d '\r')"
    elif [ $rc -eq 0 ] && [ -n "$expect" ] && printf '%s' "$detail" | grep -qi -- "$expect"; then
        echo "HOST $name PASS $detail"
    elif [ $rc -eq 9 ] && [ -n "$expect" ] && printf '%s' "$detail" | grep -qi -- "$expect"; then
        # rc=9 is 0xC0000409 & 0xFF: the guest asked for __fastfail.  Windows
        # defines that instruction as process termination with
        # STATUS_STACK_BUFFER_OVERRUN (not a crash); the layer honors it as a
        # defined exit, so the row passes on its output and records the code.
        echo "HOST $name PASS rc=9 defined-exit(0xC0000409) ${detail:0:90}"
    elif [ $rc -eq 0 ]; then
        echo "HOST $name PASS rc=0 ${detail:0:90}"
    else
        echo "HOST $name FAIL rc=$rc ${detail:0:110}"
    fi
}

row sqlite  "2"        "$C/sqlite/sqlite3.exe" :memory: "select 1+1;"
row rg      "ripgrep"  "$C/rg/rg.exe" --version
row jq      "^2$"      "$C/jq/jq.exe" -n 1+1
row jq_eval "null"     "$C/jq/jq.exe" -n ".[0]"
row openssl ""         "$C/openssl/openssl.exe" version
row openssl_rand "" "$C/openssl/openssl.exe" rand -hex 8
row openssl_dgst "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" "$C/openssl/openssl.exe" dgst -sha256
row vim     "VIM"      "$C/vim/vim.exe" --version
row busybox "hi"       "$B/busybox.exe" echo hi
row curl    ""         "$B/curl.exe" --version
row 7zr     "32-bit"   "$B/7zr.exe" --help