"""Rewrite the anchor harness block to match the runner's own idiom."""
import io
import sys

P = "tools/host/run-all.sh"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

old = '''# Form controls: focus, type, submit, and the resulting URL.
if [ -f "$HERE/harness_anchor.c" ] && [ -f "$HERE/pages/anchor.html" ]; then
    section "anchor scroll"
    build out/anchor "$HERE/harness_anchor.c" "$HERE/kimi_host_fs.c" || fail=1
    "$QEMU" "$HOME/harness-out/anchor" "$HERE/pages/anchor.html" || fail=1
fi
'''
new = '''# In-page anchors: "#section" must scroll the document, not refetch it.
if [ -f "$HERE/harness_anchor.c" ] && [ -f "$HERE/pages/anchor.html" ]; then
    $CC -o "$HOME/harness-out/anchor" "$HERE/harness_anchor.c" "$FS" "$STUB" "$LIB" \\
        -lpthread -lm -static || { echo "LINK FAILED: anchor"; fail=1; }
    echo "--- anchor"
    qemu-aarch64-static "$HOME/harness-out/anchor" "$HERE/pages/anchor.html" || fail=1
fi

# Form controls: focus, type, submit, and the resulting URL.
'''
if old not in src:
    sys.exit("anchor block not found")
src = src.replace(old, new, 1)
with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("anchor block rewritten")