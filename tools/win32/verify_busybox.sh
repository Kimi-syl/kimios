#!/usr/bin/env bash
# verify_busybox.sh - end-to-end check of the required busybox applets.
set -u
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
cd "$root" || exit 1
bb="$root/tools/win32/bin/busybox.exe"
host="$root/tools/win32/bin/host"
work="$(mktemp -d)"
printf 'banana\napple\ncherry\napple\n' > "$work/f.txt"
printf 'one\ntwo\nthree\n' > "$work/lines.txt"
G="Z:$work"   # guest spelling of the fixture directory (Z: is the host root)

pass=0
fail=0
check() { # name expected_substring expected_rc -- busybox args...
    local name="$1" want="$2" wrc="$3"
    local out rc
    shift 4
    out=$("$host" "$bb" "$@" 2>&1); rc=$?
    if [ "$rc" = "$wrc" ] && printf '%s' "$out" | grep -qF -- "$want"; then
        echo "ok   $name"; pass=$((pass+1))
    else
        echo "FAIL $name (rc=$rc want=$wrc)"; echo "     out: $out"; fail=$((fail+1))
    fi
}

check "uname -a" "Windows_NT" 0 -- uname -a
out=$("$host" "$bb" ls -l "$G" 2>&1); rc=$?
if [ "$rc" = 0 ] && printf '%s' "$out" | grep -qF "total"; then
    echo "ok   ls -l"; pass=$((pass+1))
else
    echo "FAIL ls -l (rc=$rc): $out"; fail=$((fail+1))
fi

check "cat file" "cherry" 0 -- cat "$G/f.txt"
check "md5sum" "763c338aa6f038f8ef266c493c28b213" 0 -- md5sum "$G/f.txt"
check "wc -l" "3" 0 -- wc -l "$G/lines.txt"
check "sort" "one" 0 -- sort "$G/lines.txt"
check "printf" "XY" 0 -- printf 'X%s\n' Y

out=$("$host" "$bb" sort "$G/f.txt" 2>&1); rc=$?
first=$(printf '%s\n' "$out" | head -1)
if [ "$rc" = 0 ] && [ "$first" = "apple" ]; then
    echo "ok   sort orders lines"; pass=$((pass+1))
else
    echo "FAIL sort orders lines (rc=$rc first=$first)"; fail=$((fail+1))
fi

# A pipe on the host side: the guest reads its stdin, which must reach wc.
out=$(printf 'hi\n' | "$host" "$bb" wc -c 2>&1); rc=$?
if [ "$rc" = 0 ] && [ "$(printf '%s' "$out" | tr -d ' \n')" = "3" ]; then
    echo "ok   stdin pipe to wc -c"; pass=$((pass+1))
else
    echo "FAIL stdin pipe to wc -c (rc=$rc): $out"; fail=$((fail+1))
fi

# Two heap-heavy passes in one process, to catch the freed-block registry bug.
out=$("$host" "$bb" sort -u "$G/f.txt" 2>&1); rc=$?
if [ "$rc" = 0 ] && [ "$(printf '%s' "$out" | tr '\n' ' ')" = "apple banana cherry" ]; then
    echo "ok   sort -u (heap reuse)"; pass=$((pass+1))
else
    echo "FAIL sort -u (rc=$rc): $out"; fail=$((fail+1))
fi

echo "pass=$pass fail=$fail"
[ "$fail" -eq 0 ]