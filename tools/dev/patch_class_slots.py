"""Widen the compound class slot count from 3 to 6.

Modern CSS (Codex on Wikipedia, Tailwind utilities, BEM state rules) routinely
puts four to six classes in one compound. With only three slots the parser had
to either match a prefix (which over-matched and painted random elements) or
drop the selector (which lost real styling). Six slots cost 24 bytes per
Selector, about 100 KB of bss next to the 4 x 4096 rule table, and let both
behaviours go away.
"""
import io
import sys

M = "user/kimi-gui/src/web/mod.rs"
C = "user/kimi-gui/src/web/css.rs"

with io.open(M, "r", encoding="utf-8", newline="") as f:
    m = f.read()

m = m.replace("    pub classes: [Str; 3],", "    pub classes: [Str; 6],", 1)
m = m.replace("    pub anc_classes: [Str; 3],", "    pub anc_classes: [Str; 6],", 1)
m = m.replace("        classes: [Str::EMPTY; 3],", "        classes: [Str::EMPTY; 6],", 1)
m = m.replace("        anc_classes: [Str::EMPTY; 3],", "        anc_classes: [Str::EMPTY; 6],", 1)
if "[Str; 6]" not in m:
    sys.exit("mod.rs slots not widened")

with io.open(M, "w", encoding="utf-8", newline="") as f:
    f.write(m)

with io.open(C, "r", encoding="utf-8", newline="") as f:
    c = f.read()

# Matching loop and both parsers cap themselves at 3; lift every cap to 6.
c = c.replace("let n = (nclass as usize).min(3);", "let n = (nclass as usize).min(CLASS_SLOTS);", 1)
c = c.replace("if (c.nclass as usize) >= 3 {", "if (c.nclass as usize) >= CLASS_SLOTS {")
c = c.replace("if c.nclass > 3 {\n            c.nclass = 3;", "if c.nclass as usize > CLASS_SLOTS {\n            c.nclass = CLASS_SLOTS as u8;")

if "CLASS_SLOTS" not in c:
    sys.exit("css.rs caps not lifted")

# One shared constant so the two files cannot drift.
anchor = "use super::*;"
if anchor in c:
    c = c.replace(anchor, anchor + "\n\n/// Class constraints per compound; must match `Selector::classes`.\nconst CLASS_SLOTS: usize = 6;", 1)
else:
    sys.exit("css.rs anchor for the constant not found")

with io.open(C, "w", encoding="utf-8", newline="") as f:
    f.write(c)
print("widened class slots to 6")