"""Layout contract additions: percentage max-width, max-height, and float.

Appended at the end of the enums so css.rs, layout.rs and paint.rs can each add
their half without the others' line numbers moving.
"""
import io
import sys

P = "user/kimi-gui/src/web/mod.rs"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

# 1. Prop::MaxHeight and Prop::Float at the end of the enum.
old_prop = """    /// `position` and the four inset offsets (out-of-flow layout).
    Position,
    Top,
    Right,
    Bottom,
    Left,
}"""
new_prop = """    /// `position` and the four inset offsets (out-of-flow layout).
    Position,
    Top,
    Right,
    Bottom,
    Left,
    /// `max-height` (px, or a percentage of the containing block).
    MaxHeight,
    /// `float`: keyword `left` / `right`, anything else clears it.
    Float,
}"""
if "MaxHeight," not in src:
    if old_prop not in src:
        sys.exit("Prop tail anchor not found")
    src = src.replace(old_prop, new_prop, 1)

# 2. Style box fields, next to max_width/min_width.
old_box = """    /// CSS `min-width` in px; 0 = none.
    pub min_width: i16,"""
new_box = """    /// CSS `max-width` as a percentage of the containing block (0 = none).
    /// A percentage can never come back once it has been collapsed to px, so
    /// it lives in its own channel; layout resolves it per containing block.
    pub max_width_pct: u8,
    /// CSS `min-width` in px; 0 = none.
    pub min_width: i16,
    /// CSS `max-height` in px (0 = none) or as a percentage (0 = none). The
    /// header icons on paulgraham.com are literally
    /// `max-width:25px;max-height:30px`, so a px height cap matters as much as
    /// the width one.
    pub max_height: i16,
    pub max_height_pct: u8,
    /// CSS `float`: 0 = none, 1 = left, 2 = right. A floated box is placed at
    /// the edge of the line it starts in and the following inline content wraps
    /// beside it for its height.
    pub float: u8,"""
if "pub max_width_pct" not in src:
    if old_box not in src:
        sys.exit("Style box anchor not found")
    src = src.replace(old_box, new_box, 1)

# 3. Style::EMPTY initialisers.
old_empty = """        min_width: 0,
        margin_auto: 0,"""
new_empty = """        max_width_pct: 0,
        min_width: 0,
        max_height: 0,
        max_height_pct: 0,
        float: 0,
        margin_auto: 0,"""
if "max_width_pct: 0," not in src:
    if old_empty not in src:
        sys.exit("EMPTY anchor not found")
    src = src.replace(old_empty, new_empty, 1)

with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("mod.rs box fields added")