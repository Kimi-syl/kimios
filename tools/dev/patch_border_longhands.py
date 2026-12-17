"""Per-side border longhands: `border-bottom: 1px solid #ccc` is everywhere.

`Style.border` is already an `Edges` of four widths, so a longhand only needs a
`Prop` of its own; css.rs decides which edge and what colour.
"""
import io
import sys

P = "user/kimi-gui/src/web/mod.rs"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

old = """    /// `float`: keyword `left` / `right`, anything else clears it.
    Float,
}"""
new = """    /// `float`: keyword `left` / `right`, anything else clears it.
    Float,
    /// Per-side borders. The value carries the width and, when the shorthand
    /// spells one out, the colour: `border-bottom: 1px solid #ccc` only sets
    /// the bottom edge, leaving the other three alone.
    BorderTop,
    BorderRight,
    BorderBottom,
    BorderLeft,
}"""
if "BorderTop," in src:
    print("already present")
    sys.exit(0)
if old not in src:
    sys.exit("enum tail not found")
src = src.replace(old, new, 1)
with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("border longhand props added")