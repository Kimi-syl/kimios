"""Refresh the known-limitations list to match what the engine does now."""
import io

P = "docs/web-engine.md"

OLD = """* No CSS floats, flexbox or grid (they degrade to block), no pseudo-elements,
  no `%`-based box widths, no `calc()`, no custom properties.
* No CSS animations/transitions, no web fonts; `@media` conditions are ignored
  (the rules inside are applied unconditionally).
* Images: no progressive JPEG, no WebP/AVIF/SVG, no animated GIF (first frame
  only), no lazy loading of more than 24 images, no HTTP caching."""

NEW = """* No CSS floats, flexbox or grid (they degrade to block), no pseudo-elements,
  no `calc()` beyond simple `+`/`-`, no `position: sticky` stickiness (it is
  treated as `fixed`), no `z-index` ordering beyond "out-of-flow paints above
  the flow".
* Selectors: descendant and child combinators, class/id/tag/attribute and
  `:not(simple)`; no sibling combinators (`+`, `~`), no `:is`/`:where`/`:has`,
  no pseudo-elements, no `:hover`/`:focus` live state.
* Custom properties work only through `var(--token, fallback)` expansion at parse
  time; a variable set by a script can never change. `@media` is evaluated
  against the real viewport for `min-width`/`max-width`; other media features are
  treated as matching.
* No CSS animations/transitions, no web fonts.
* Images: no progressive JPEG, no WebP/AVIF/SVG, no animated GIF (first frame
  only), no HTTP caching."""

OLD2 = "* No JavaScript and no DOM APIs."
NEW2 = """* No JavaScript and no DOM APIs, so nothing that needs it (menus driven by
  `:checked` siblings, infinite scroll, most single-page apps) behaves."""


def main():
    with io.open(P, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    crlf = "\r\n" in text
    norm = text.replace("\r\n", "\n")
    assert OLD in norm, "limitations anchor missing"
    norm = norm.replace(OLD, NEW, 1).replace(OLD2, NEW2, 1)
    out = norm.replace("\n", "\r\n") if crlf else norm
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(out)
    print("limitations updated")


if __name__ == "__main__":
    main()