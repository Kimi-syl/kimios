"""Browser::poll also settles image boxes after a reflow is due."""
import io
import sys

A = "user/kimi-gui/src/apps.rs"
with io.open(A, "r", encoding="utf-8", newline="") as f:
    src = f.read()

old = """        let mut dirty = eng.step_styles().unwrap_or(false);
        dirty |= eng.step_images();"""
new = """        let mut dirty = eng.step_styles().unwrap_or(false);
        dirty |= eng.step_images();
        // A picture that arrived after layout may have changed the box around
        // it, so the page gets one more layout pass once the queue is quiet.
        dirty |= eng.settle();"""
if new in src:
    print("already patched")
    sys.exit(0)
if old not in src:
    sys.exit("poll body anchor not found")
src = src.replace(old, new, 1)
with io.open(A, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("poll settles images")