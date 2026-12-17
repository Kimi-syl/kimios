"""mod.rs additions for the rem base and vertical-align.

Both are appended so the single-writer rule holds: css.rs fills them, layout and
paint read them, nobody else has to move fields around.
"""
import io
import sys

P = "user/kimi-gui/src/web/mod.rs"

with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

# 1. Val::Rem right after Vh, so rem lengths stay symbolic until cascade time.
old = """    /// Viewport width/height in hundredths (2500 = 25vw / 25vh).
    Vw(i16),
    Vh(i16),
    Color(u32),"""
new = """    /// Viewport width/height in hundredths (2500 = 25vw / 25vh).
    Vw(i16),
    Vh(i16),
    /// Length in hundredths of the ROOT element's font size (200 = 2rem),
    /// resolved at cascade time so `html { font-size: 62.5% }` moves it.
    Rem(i16),
    Color(u32),"""
if old not in src:
    sys.exit("Val anchor not found")
src = src.replace(old, new, 1)

with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("Val::Rem added")

# 2. Style::valign as the last field + Style::EMPTY.
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

idx = src.find("pub struct Style {")
if idx < 0:
    sys.exit("Style not found")
end = src.find("\n}", idx)
if end < 0:
    sys.exit("Style end not found")
block = src[idx:end]
if "pub valign" in block:
    print("valign already present")
else:
    newblock = block + (
        "\n    /// Baseline shift for `vertical-align`, in hundredths of the\n"
        "    /// element's own font size; positive moves the baseline DOWN\n"
        "    /// (`<sub>` = +35, `<sup>` = -35)."
        "\n    pub valign: i8,"
    )
    src = src[:idx] + newblock + src[end:]
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(src)
    print("Style.valign added")

# 3. Style::EMPTY initialiser.
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()
idx = src.find("impl Style {")
if idx < 0:
    sys.exit("impl Style not found")
end = src.find("\n}", idx)
block = src[idx:end]
if "valign:" in block:
    print("EMPTY already set")
else:
    # Insert before the closing brace of the EMPTY const initialiser.
    last = block.rfind("\n    };")
    if last < 0:
        sys.exit("EMPTY initialiser end not found")
    newblock = block[:last] + "\n        valign: 0," + block[last:]
    src = src[:idx] + newblock + src[end:]
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(src)
    print("Style::EMPTY.valign added")