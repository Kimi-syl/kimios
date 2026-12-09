"""Add the anchor harness to the suite runner."""
import io
import sys

P = "tools/host/run-all.sh"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

if "harness_anchor" in src:
    print("already wired")
    sys.exit(0)

anchor = 'if [ -f "$HERE/harness_forms.c" ]'
block = '''if [ -f "$HERE/harness_anchor.c" ] && [ -f "$HERE/pages/anchor.html" ]; then
    section "anchor scroll"
    build out/anchor "$HERE/harness_anchor.c" "$HERE/kimi_host_fs.c" || fail=1
    "$QEMU" "$HOME/harness-out/anchor" "$HERE/pages/anchor.html" || fail=1
fi

'''
if anchor not in src:
    sys.exit("forms block not found")
src = src.replace(anchor, block + anchor, 1)
with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("anchor harness wired")