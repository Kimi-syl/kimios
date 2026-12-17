"""Refresh the browser-engine docs for the latest round of features."""
import io
import sys

P = "docs/web-engine.md"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

# 1. Floats are supported now; the limitation list must say so.
old_lim = """* No CSS floats, flexbox or grid (they degrade to block), no pseudo-elements,
  no `calc()` beyond simple `+`/`-`, no `position: sticky` stickiness (it is
  treated as `fixed`), no `z-index` ordering beyond "out-of-flow paints above
  the flow"."""
new_lim = """* Floats are supported in the common direction (`left`/`right` place a box at
  the edge of the current line box and the following inline content wraps beside
  it for its height); there is no float stacking side by side and no
  `clear` interaction across nested blocks. Flexbox and grid degrade to block,
  there are no pseudo-elements, no `calc()` beyond simple `+`/`-`, no
  `position: sticky` stickiness (it is treated as `fixed`), and no `z-index`
  ordering beyond "out-of-flow paints above the flow"."""
if old_lim not in src:
    sys.exit("limitations anchor not found")
src = src.replace(old_lim, new_lim, 1)

# 2. A section on in-page navigation and image reflow, before Known limitations.
anchor = "## Known limitations"
extra = """## In-page anchors

A link whose `href` is just `#name` names a place in the current document.
`Engine::resolve` therefore returns the page URL unchanged for a fragment-only
href (resolving it against the base URL used to produce a second fetch of the
same page), and `Browser::browser_touch_up` asks `Engine::scroll_to_anchor` to
move the viewport instead of navigating. `Engine::anchor_y` finds the element by
`id` (or `<a name>`), then takes the topmost fragment inside that subtree,
because a block element usually owns no fragment of its own. Unknown fragments
report `None` and the tap does nothing, exactly like a browser that cannot find
the anchor.

## Images and the second layout pass

Layout can only size an `<img>` intrinsically once the decoder has seen the
picture, and pictures are decoded after the first layout (remote ones arrive
from the background queue). So `layout::build` takes the `ImageStore` and the
engine re-runs layout once the picture queue is quiet: `Engine::settle` does one
boxes-only pass (`relayout_boxes`, no cascade) and `imap_apply` restores the
image keys that the rebuilt fragments lost. One reflow for the whole page, not
one per picture — a Wikipedia article carries a dozen images and each pass walks
the entire box tree.

`<img>` sizing follows the browser rules: an explicit `width`/`height`
attribute, or a CSS `width`, establishes the box and the other axis keeps the
intrinsic aspect ratio; `max-width`/`max-height` clamp it and an image never
overflows its containing block.

## Known limitations"""
src = src.replace(anchor, extra, 1)

# 3. Cascade details: add the box-prop additions.
old_c = """  button rows — no flexbox required."""
new_c = """  button rows — no flexbox required.
* **Box props beyond the basics.** Length units (`px`, `em`, `rem`, `%`, `pt`,
  `pc`, `in`, `cm`, `mm`, `vw`, `vh`, `vmin`, `vmax`, `ch`), `max-width` in px
  and percent (the percent keeps its own `max_width_pct` channel so it can be
  resolved per containing block), `max-height` in px and percent, `float:
  left|right`, and `margin: auto` centring. `white-space: pre` and `pre-wrap`
  work; `pre-line` still collapses newlines."""
if old_c not in src:
    sys.exit("cascade anchor not found")
src = src.replace(old_c, new_c, 1)

with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("docs updated")