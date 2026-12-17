"""Update docs/web-engine.md for out-of-flow layout, srcset and the new limits."""
import io

P = "docs/web-engine.md"

OLD_TABLE = """| Limit | Value | Where |
| --- | --- | --- |
| DOM nodes | 4096 | `mod.rs: MAX_NODES` |
| CSS rules | 1024 | `MAX_RULES` |
| Fragments | 8192 | `MAX_FRAGS` |
| Images per page | 24 | `MAX_IMAGES` |
| Image pixels | 512K | `MAX_IMG_PX` |
| Page HTML | 256 KiB | `engine::PAGE_BUF_LEN` |
| Image file | 256 KiB | `engine::IMG_BUF_LEN` |
| Document height | `MAX_DOC_HEIGHT` | `mod.rs` |"""

NEW_TABLE = """| Limit | Value | Where |
| --- | --- | --- |
| DOM nodes | 16384 | `mod.rs: MAX_NODES` |
| Text arena | 1 MiB | `mod.rs: TEXT_CAP` |
| CSS rules | 4096 | `mod.rs: MAX_RULES` |
| Fragments | 32768 | `mod.rs: MAX_FRAGS` |
| Images per page | 32 | `MAX_IMAGES` |
| Image pixels | 512K | `MAX_IMG_PX` |
| Page HTML | 1 MiB | `engine::PAGE_BUF_LEN` |
| Stylesheet | 256 KiB | `engine::CSS_BUF_LEN` |
| Image file | 512 KiB | `engine::IMG_BUF_LEN` |
| Out-of-flow children per container | 16 | `layout::MAX_OUT` |
| Document height | `MAX_DOC_HEIGHT` | `mod.rs` |"""

SECTION = """
## Positioning and off-canvas content

`position: absolute`, `fixed` and `sticky` boxes leave the normal flow: they add
no height, no margins and no sequence slot to their parent, are blockified, and
are laid out after the container's flow so they paint above it. `fixed` and
`sticky` resolve their insets against the initial containing block (the content
rect), `absolute` against the nearest positioned ancestor and otherwise against
the same containing block. `left`/`right`/`top`/`bottom` accept px, `em`/`rem`,
`ex`/`ch`, `vw`/`vh`, `%` and `auto`, and a pair of opposite insets stretches the
box when no width is given.

Because those boxes are already expressed in viewport coordinates, the painter
skips the scroll offset for them *and for everything nested inside them*, so a
site header built as `position: fixed` stays on screen while the page scrolls.
Out-of-flow boxes treat an explicit `height` as the border-box height and their
overflowing content is trimmed at the box edge.

Hidden content is detected rather than guessed: `visibility: hidden`,
`opacity: 0`, a `translate` that moves a box more than half a viewport away,
`left`/`right` offsets of 500 px or more, `clip: rect(...)` / `clip-path:
inset(50%)`, `hidden` and `aria-hidden="true"` all stop a subtree from painting.
`pointer-events: none` additionally removes it from link and control hit
testing.

## Images: `srcset`, `<picture>` and the background queue

`srcset` is parsed into the existing `Node.src` (smallest candidate at least as
wide as the viewport, otherwise the widest one); a `src` attribute always wins.
An `<img>` inside `<picture>` inherits the first `<source srcset>` when it has
neither of its own. `loading`, `decoding`, `sizes` and `fetchpriority` are
ignored.

Remote pictures are not fetched during parsing: `Engine::step_images()` starts
one asynchronous download at a time, decodes it into the image store and
remaps the fragments, so a page with twenty photographs appears immediately and
fills in as the pictures arrive. Stylesheets work the same way through
`Engine::step_styles()`, and the engine recomputes the cascade when one lands.
"""


def main():
    with io.open(P, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    crlf = "\r\n" in text
    norm = text.replace("\r\n", "\n")
    assert OLD_TABLE in norm, "limits table anchor missing"
    norm = norm.replace(OLD_TABLE, NEW_TABLE, 1)
    anchor = "## Text rendering\n"
    assert anchor in norm, "text rendering anchor missing"
    norm = norm.replace(anchor, SECTION.lstrip("\n") + "\n" + anchor, 1)
    out = norm.replace("\n", "\r\n") if crlf else norm
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(out)
    print("docs updated")


if __name__ == "__main__":
    main()