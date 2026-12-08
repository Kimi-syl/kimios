#!/usr/bin/env bash
# busybox shell redirection smoke test on the host layer.
set -u
cd "$(dirname "$0")/../.." || exit 1
H=tools/win32/bin/host
BB=tools/win32/bin/busybox.exe
d=$(mktemp -d)
G="Z:$d"

run() { # run <label> <shell command>
    local out err rc
    out=$(timeout 30 "$H" "$BB" sh -c "$2" 2>"$d/err" </dev/null)
    rc=$?
    printf '%-26s rc=%-3s out=[%s] err=[%s]\n' "$1" "$rc" "$(printf '%s' "$out" | head -c 120 | tr '\n' '|')" "$(head -c 100 "$d/err" | tr '\n' '|')"
}

run 'echo > file'        "echo hi > $G/o1.txt"
echo "   file: $(cat "$d/o1.txt" 2>/dev/null)"
run 'echo >> file'       "echo again >> $G/o1.txt"
echo "   file: $(tr '\n' '|' <"$d/o1.txt" 2>/dev/null)"
run 'write;cat'          "echo round > $G/o2.txt; cat $G/o2.txt"
run '2> stderr file'     "ls $G/nope 2> $G/e1.txt"
echo "   errfile: $(head -c 80 "$d/e1.txt" 2>/dev/null | tr '\n' '|')"
run '2>&1 merged'        "ls $G/nope 2>&1"
run 'wc -l < file'       "printf 'a\nb\n' > $G/in.txt; wc -l < $G/in.txt"
run 'echo hi | wc -c'    "echo hi | wc -c"
rm -rf "$d"