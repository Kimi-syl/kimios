"""Repair the Style position/inset block that PowerShell mangled (backticks)."""
import io
import re

P = "user/kimi-gui/src/web/mod.rs"
GOOD = """    /// Box auto margins: bit0 = margin-left auto, bit1 = margin-right auto.
    pub margin_auto: u8,
    /// CSS `position`: 0 = static, 1 = relative, 2 = absolute, 3 = fixed,
    /// 4 = sticky. Out-of-flow positions do not advance the parent's flow.
    pub position: u8,
    /// Offsets: [top, right, bottom, left] in CSS px. A side is auto when its
    /// bit is set in `inset_auto`; a side is a percentage of the containing
    /// block when its bit is set in `inset_pct` (layout resolves those).
    pub inset: [i16; 4],
    pub inset_pct: u8,
    pub inset_auto: u8,
"""


def main():
    with io.open(P, "r", encoding="utf-8", newline="", errors="surrogateescape") as f:
        text = f.read()
    start = text.index("    /// Box auto margins:")
    end = text.index("pub inset_auto: u8,") + len("pub inset_auto: u8,")
    text = text[:start] + GOOD.rstrip("\n") + text[end:]
    with io.open(P, "w", encoding="utf-8", newline="", errors="surrogateescape") as f:
        f.write(text)
    print("repaired")


if __name__ == "__main__":
    main()