"""Add the position/inset Prop variants and raise MAX_RULES."""
import io

P = "user/kimi-gui/src/web/mod.rs"


def main():
    with io.open(P, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    crlf = "\r\n" in text
    norm = text.replace("\r\n", "\n")

    anchor = "    MinWidth,\n"
    assert anchor in norm, "Prop::MinWidth anchor missing"
    assert "    Position,\n" not in norm, "already patched"
    norm = norm.replace(
        anchor,
        anchor
        + "    /// `position` and the four inset offsets (out-of-flow layout).\n"
        + "    Position,\n"
        + "    Top,\n"
        + "    Right,\n"
        + "    Bottom,\n"
        + "    Left,\n",
        1,
    )

    old = "pub const MAX_RULES: usize = 1024;"
    assert old in norm, "MAX_RULES anchor missing"
    norm = norm.replace(old, "pub const MAX_RULES: usize = 4096;", 1)

    out = norm.replace("\n", "\r\n") if crlf else norm
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(out)
    print("patched mod.rs crlf=%s" % crlf)


if __name__ == "__main__":
    main()