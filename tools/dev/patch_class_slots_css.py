"""css.rs half of the class-slot widening (mod.rs arrays are already 6)."""
import io
import sys

C = "user/kimi-gui/src/web/css.rs"
SLOTS = 6

with io.open(C, "r", encoding="utf-8", newline="") as f:
    c = f.read()

subs = [
    ("struct Compound {\n    tag: Tag,\n    id: Str,\n    classes: [Str; 3],",
     "struct Compound {\n    tag: Tag,\n    id: Str,\n    classes: [Str; %d]," % SLOTS),
    ("        classes: [Str::EMPTY; 3],", "        classes: [Str::EMPTY; %d]," % SLOTS),
    ("if (c.nclass as usize) >= 3 {", "if (c.nclass as usize) >= %d {" % SLOTS),
    ("if c.nclass > 3 {\n        c.nclass = 3;", "if c.nclass as usize > %d {\n        c.nclass = %d as u8;" % (SLOTS, SLOTS)),
    ("let n = (nclass as usize).min(3);", "let n = (nclass as usize).min(%d);" % SLOTS),
]

for old, new in subs:
    if old not in c:
        sys.exit("missing anchor: " + old.splitlines()[0])
    c = c.replace(old, new)

with io.open(C, "w", encoding="utf-8", newline="") as f:
    f.write(c)
print("css.rs widened to %d class slots" % SLOTS)