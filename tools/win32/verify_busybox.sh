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

# The shell's own redirections: `>` `>>` `2>` and `<` (no guest process is
# involved - busybox's nofork path, which is what the Win32 layer must support).
redir_ok=1
"$host" "$bb" sh -c "echo hi > $G/r.txt" >/dev/null 2>&1
"$host" "$bb" sh -c "echo again >> $G/r.txt" >/dev/null 2>&1
body=$(tr '\n' ' ' < "$work/r.txt" 2>/dev/null)
[ "$body" = "hi again " ] || { echo "FAIL shell > and >> (got: $body)"; redir_ok=0; }
out=$("$host" "$bb" sh -c "ls $G/absent 2> $G/err.txt" 2>&1); rc=$?
[ "$rc" = 1 ] || { echo "FAIL shell 2> exit code ($rc)"; redir_ok=0; }
grep -qF "No such file" "$work/err.txt" 2>/dev/null || { echo "FAIL shell 2> wrote nothing"; redir_ok=0; }
for c in "wc -l < $G/f.txt:4" "wc -c < $G/f.txt:26" "sort < $G/f.txt:apple"; do
    cmd="${c%:*}"
    want="${c##*:}"
    out=$("$host" "$bb" sh -c "$cmd" 2>&1); rc=$?
    first=$(printf '%s\n' "$out" | head -1)
    if [ "$rc" != 0 ] || { [ "$want" = "apple" ] && [ "$first" != "apple" ]; } ||
        { [ "$want" != "apple" ] && [ "$(printf '%s' "$out" | tr -d ' \n')" != "$want" ]; }; then
        echo "FAIL shell < ($cmd): rc=$rc out=$out"
        redir_ok=0
    fi
done
if [ "$redir_ok" = 1 ]; then
    echo "ok   shell redirects (> >> 2> <)"; pass=$((pass+1))
else
    fail=$((fail+1))
fi

echo "pass=$pass fail=$fail"
[ "$fail" -eq 0 ]