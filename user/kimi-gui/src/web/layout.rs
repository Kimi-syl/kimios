//! Box layout: DOM + computed styles -> a flat display list.
//!
//! Contract: `layout::build(&dom, &styles, &images, viewport_width, &mut frags)`
//! walks the tree, applies the CSS box model (block flow, inline text with line
//! breaking, images, list markers, `<hr>`) and emits `Frag`s in paint order
//! (parents before children, backgrounds before text). `frags.height` is the
//! full document height.
//!
//! Coordinates are document-space CSS pixels: y starts at 0 at the top of the
//! document and `paint::draw` subtracts the scroll offset. Blocks live inside
//! `0..width`.
//!
//! The algorithm is a streaming line breaker: a `Flow` walks the inline content
//! of one block, measuring characters into a `Word` buffer. A word is only
//! committed to the `Line` when it is complete, so a word that does not fit is
//! moved to the next line without any re-measuring. Committed runs keep the
//! byte range of their text node, which lets `emit_line` hand out `Str` slices
//! straight into the text arena (no allocation anywhere).
//!
//! Frag contract implemented here:
//! * `Bg`/`Border` per element box, rect = border box (height patched after the
//!   children are laid out), emitted before the children.
//! * `Text` = one frag per wrapped line per text node, `text` is exactly that
//!   run's characters (no leading/trailing whitespace, never a `\n`), rect.x =
//!   run left, rect.y = line top, rect.w = run width (text + merged spaces),
//!   rect.h = line height. Inline elements with a background get a `Bg` frag
//!   with the same rect just before their text.
//! * `Image` = the `<img>` node in `node`, `img` left 0 for the engine to fill
//!   with the image store key; rect = the reserved box (CSS width/height, the
//!   width/height attributes, the decoded bitmap's intrinsic size, or a 200x150
//!   placeholder), clamped to the line width and by max-width/max-height while
//!   keeping the ratio.
//! * `Hr` = a 1 px rule, rect is the rule's box.
//! * `Marker`: `node` is the list item, `img` encodes the marker: 0 = disc,
//!   n > 0 = decimal number n. (The painter formats it into a stack buffer.)
//! * `Field` = a form control, one frag per control element and no other frag
//!   for it (no Bg/Border: the painter draws the whole box). `img` holds the
//!   `CTL_*` kind in its low byte plus `CTL_CHECKED` when the control is on,
//!   `text` is the string to display (`value`, or the button's text content).
//! * `line_start` = true on the first fragment of a line.
//!
//! Simplifications (v1):
//! * `inline-block` is an inline-level atomic box: shrink-to-fit width from its
//!   max-content measurement (CSS `width` wins), placed in the current line,
//!   wrapped like a word and aligned on the line's baseline box.
//! * `table-row` boxes lay their cells side by side (max-content columns,
//!   proportional shrink to min-content, cells stretched to the row height).
//!   Consecutive `table-cell` siblings with no row parent form anonymous rows:
//!   cells are packed while their max-content widths fit the containing block
//!   and the overflow starts a new anonymous row.
//! * A `<table>` gets a content-based grid: one row per `<tr>`, cells side by
//!   side in columns sized from the widest cell of the column (max-content),
//!   shrinking to min-content plus a proportional share when the table does
//!   not fit. `<img>` boxes count at their reserved size and nested blocks are
//!   measured up to three levels deep. A block child counts at its own
//!   `width` plus padding/border, so a borderless sprite block still gets a
//!   column. `colspan` is inferred: a row with fewer cells than the table has
//!   columns hands the missing columns to its first empty cell (the usual
//!   `<td colspan="2"></td>` placeholder), or spreads them over the empty cells
//!   at the start of the row; `rowspan` and `<col width>` are not supported. An
//!   author `width` on a cell acts as a floor, while a percentage width is a
//!   share of the table width, not a floor: a `width: 100%` cell gives way to
//!   the min-content width of a nowrap neighbour instead of squeezing it out of
//!   its own box. A `white-space: nowrap` (or `pre`) run is one unbreakable
//!   word, so the column it lives in is never narrower than the run itself.
//!   `cellspacing` is honoured (two pixels when the attribute is missing), so
//!   cells have a gutter around them.
//! * `width="50%"` / `height="50%"` on an element are resolved against the
//!   containing block's content width (a percentage height has no reference and
//!   is read as a percentage of that width), and `width="50%"` on an `<img>`
//!   scales the image box to the line width.
//! * A text run that starts right after a different inline box gets one space
//!   advance (`<b>Hacker News</b><a>newest</a>`). Reference browsers take that
//!   gap from a stylesheet margin this engine does not load, so without the
//!   heuristic legacy pages would glue the words together.
//! * Only sibling block margins collapse (`max(prev_bottom, next_top)`);
//!   parent/child margins do not collapse.
//! * A `<table>` shrinks to the width of its columns instead of spanning the
//!   containing block; rows and columns are capped at 64 and 16, and any
//!   content beyond the caps is not laid out.
//! * `text-align: justify` is treated as left.
//! * Text is measured from 1/64 px advances accumulated over a run and rounded
//!   once (`adv_64` / `text_width_px`), matching the painter's fractional pen;
//!   rounding per character drifts a pixel or two on long words.
//! * `white-space: pre` keeps everything (including tabs and newlines) and does
//!   not wrap (`nowrap` collapses but never wraps). `pre-wrap` keeps spaces and
//!   newlines but breaks after spaces like normal text, so long code lines wrap
//!   instead of running past the border. `pre-line` collapses runs of spaces and
//!   tabs but keeps every newline as a forced break.
//! * Line boxes default to 1.33 em and are never tighter than 1.3 em
//!   (`line_h`), which matches a browser's `line-height: normal` for Latin text
//!   and still keeps ascenders, descenders and underlines apart.
//! * A float belongs to the nearest ancestor box that establishes a formatting
//!   context; a box that does not (a plain `div` whose every child is a float)
//!   collapses to its padding, and the float is adopted by the surrounding flow
//!   so following lines narrow beside it. A box that does establish one
//!   (`overflow: hidden`, a float, a table cell, a flex/grid container) grows
//!   its auto height to cover its floats (the clearfix trick).
//! * Form controls are inline-level atomic boxes (`Field`) that advance by their
//!   box width plus a 4 px gap, wrap like a word and never paint an underline.
//!   A button label is measured at the painter's 11 px label size; a hidden
//!   input keeps a zero-size fragment.
//! * `position: absolute/fixed` boxes leave the flow (no height, no margins)
//!   and are laid out after the normal flow of their container, so they paint
//!   on top of it. `relative` and `sticky` stay in flow: `sticky` keeps its
//!   static box (reserved space) and is only pinned by the painter, so pages
//!   that use sticky headers still lay out normally. On an out-of-flow box an
//!   explicit `height` is the EXACT border-box height (children are laid out
//!   inside `height - padding - border` and their fragments are clipped to the
//!   box), while in-flow boxes keep treating `height` as a minimum. `fixed`
//!   resolves against the viewport (the
//!   content rect: origin 0,0 in document coordinates, width = content width),
//!   `absolute` against the nearest positioned ancestor (approximated by the
//!   container that defers the box; when none is positioned the viewport is
//!   used). `top`/`left` place the box,
//!   `right`/`bottom` anchor it when the opposite side is `auto`, a
//!   `left`+`right` pair with `auto` width stretches, and percentages resolve
//!   against the containing block. A bottom-anchored box needs an explicit
//!   `height`, and a `top`+`bottom` pair with `auto` height is not stretched
//!   (the document height is unknown while laying out). Pinning fixed/sticky
//!   boxes against scrolling is the painter's job, not layout's.
//! * `position: relative` keeps its space and its in-flow position: it is not
//!   offset by `top`/`left` yet, and there is no scroll-driven re-layout.
//! * `max-width` accepts px and percentages (`max_width_pct` resolves against
//!   the containing block width); `max-height` clamps the content height after
//!   the children are laid out (px, or a percentage of a definite containing
//!   block height) and clips what overflows.
//! * `float: left/right` is a bounded float. A floated box is taken out of the
//!   flow, placed at the left/right edge of the next line with its
//!   shrink-to-fit width (CSS width/percent, else max-content, tables from
//!   their column widths), and it narrows the lines that follow until its
//!   bottom edge is passed; after that the full width resumes. A second float
//!   on the same side that is still overlapping the flow starts below the
//!   active one instead of at the same spot (Wikipedia's side boxes). Floats
//!   are not packed side by side in one row. `clear` moves a box below the
//!   float it names, including a float placed inside an earlier sibling block:
//!   the last float bottom on the page is kept in a register that `clear`
//!   consumes and that every formatting context root (body, float, out-of-flow
//!   box, table cell) resets. A block child keeps its full-width box even while
//!   the float is active and only its line boxes are narrowed: CSS never shrinks
//!   a block box to make room for a float, and the painter draws the float's own
//!   fragments above in-flow backgrounds, so the block background may run under
//!   the float exactly like a browser. (A previous version narrowed a block that
//!   painted a background, which squeezed Wikipedia's white article column into
//!   a 118 px strip beside a 300 px navbox float - do not bring that back.)
//!   A `max-height` clamp is what a float reserves:
//!   content that overflows the clamped box does not push the following flow
//!   down.
//! * An `<img>` with no size attribute and no CSS size is laid out at the
//!   decoded bitmap's intrinsic size (`ImageStore`, matched by the tail of the
//!   URL) instead of a 200x150 placeholder; a bitmap ratio replaces the 4:3
//!   placeholder ratio whenever one axis is known.
//! * A grid container (`display: grid`) uses the column tracks from
//!   `grid-template-columns`: `px`, `%`, `auto`, `fr`, `minmax()` and
//!   `repeat()` up to twelve tracks. Children are auto-placed in document order,
//!   one column each, row by row (`gap` on both axes). `auto` tracks size to the
//!   max-content of their items, `fr` tracks share what is left, and the row
//!   height is the tallest item plus the gap. No explicit `grid-column` /
//!   `grid-row` placement, no track lists in `grid-template-rows`, no
//!   `grid-area`, no span and no implicit-track sizing; a track list that does
//!   not parse (for example `var(...)`, which the cascade leaves unresolved)
//!   falls back to block flow.

use super::{
    css, Align, Display, Dom, Frag, FragKind, FragList, ImageStore, Rect, Str, Style, Styles, Tag,
    WhiteSpace, CTL_BUTTON, CTL_CHECKBOX, CTL_CHECKED, CTL_HIDDEN, CTL_RADIO, CTL_RESET,
    CTL_SUBMIT, CTL_TEXTAREA, MAX_FRAGS, MAX_NODES, NIL,
};

/// Inline runs kept for one line box; a line with more runs is broken early.
const MAX_RUNS: usize = 32;
/// Chunks kept for the word currently being measured.
const MAX_CHUNKS: usize = 8;
/// Nesting cap for the recursive block/inline walk (protects the stack).
const MAX_DEPTH: u8 = 32;
/// Iteration cap for one child list (malformed DOM guard).
const MAX_ITER: usize = MAX_NODES;
/// Rows tracked for one table (the rest are ignored).
const MAX_TROWS: usize = 256;
/// Columns tracked for one table (the rest are ignored).
const MAX_TCOLS: usize = 32;
/// Cells placed on one table's grid (the rest are ignored).
const MAX_PLACED: usize = 4096;
/// Sticky boxes recorded for the painter (`position: sticky` is rare, but a
/// page can have a sticky header per section).
const MAX_STICKY: usize = 32;
/// Cap for a measured width, so hostile markup cannot overflow the sums.
const SIZE_CAP: i32 = 4096;
// `FragKind::Marker` carries its kind in the high nibble of `Frag.img`; the low
// byte holds the item number for the ordered kinds. A plain disc/number marker
// keeps the old encoding (`0` = disc, `n` = decimal), so the painter reads it
// the same way it always did.
/// Mask of the marker kind bits in `Frag.img`.
pub const MARKER_SHAPE_MASK: u16 = 0x0f00;
/// Hollow circle (`list-style-type: circle`).
pub const MARKER_CIRCLE: u16 = 0x0700;
/// Filled square (`list-style-type: square`).
pub const MARKER_SQUARE: u16 = 0x0800;
/// `list-style-type: lower-roman`.
pub const MARKER_LOWER_ROMAN: u16 = 0x0100;
/// `list-style-type: upper-roman`.
pub const MARKER_UPPER_ROMAN: u16 = 0x0200;
/// `list-style-type: lower-alpha`.
pub const MARKER_LOWER_ALPHA: u16 = 0x0300;
/// `list-style-type: upper-alpha`.
pub const MARKER_UPPER_ALPHA: u16 = 0x0400;
/// `<details>` disclosure arrow pointing right (collapsed).
pub const MARKER_CHEVRON_RIGHT: u16 = 0x0500;
/// `<details>` disclosure arrow pointing down (open).
pub const MARKER_CHEVRON_DOWN: u16 = 0x0600;
/// Part of `Frag.img` that holds the marker number (low byte).
pub const MARKER_NUM_MASK: u16 = 0x00ff;
/// The same cap in the 1/64 px units `Measure` accumulates.
const MEASURE_CAP: i64 = SIZE_CAP as i64 * 64;
/// Nested blocks the column sizing looks into before falling back to a share
/// of the table width.
const MAX_SIZE_DEPTH: u8 = 3;
/// Out-of-flow (absolute/fixed) children deferred per container until
/// the normal flow has been laid out and emitted (paint order: flow first).
///
/// The deferrals live in one process-wide stack instead of a per-call array:
/// `layout_children` is recursive, and 512 entries of ~30 bytes per recursion
/// level would not fit on a small stack. The GUI is single threaded, so the
/// stack is safe to share; every container records its start index, pushes
/// its own children and truncates back to that index when it is done.
const MAX_OUT: usize = 512;

/// One deferred out-of-flow child: the node, the static position it would
/// have had in the flow, and the content box of the container it was deferred
/// from (its containing block when that container is positioned).
#[derive(Clone, Copy)]
struct OutBox {
    node: u16,
    x: i32,
    y: i32,
    w: i32,
    cx: i32,
    cy: i32,
    cw: i32,
    positioned: bool,
}

impl OutBox {
    const EMPTY: OutBox = OutBox {
        node: NIL,
        x: 0,
        y: 0,
        w: 0,
        cx: 0,
        cy: 0,
        cw: 0,
        positioned: false,
    };
}

/// Deferred boxes of the containers currently being laid out (a stack:
/// `OUT_N` is the top, `build` resets it).
static mut OUT: [OutBox; MAX_OUT] = [OutBox::EMPTY; MAX_OUT];
static mut OUT_N: usize = 0;

/// Document y of the bottom edge of the last float placed anywhere on the
/// page, so that `clear` on a box in another block can still be pushed below
/// it (a float is scoped to its containing block, but `clear` is not).
/// Reset when a new formatting context starts (body, floats, out-of-flow
/// boxes, table cells) and consumed by a cleared box.
static mut CLEAR_BOTTOM: i32 = 0;

/// Last float placed anywhere in the page: side, right/left edge, border-box
/// width, bottom and a generation counter. A float belongs to the nearest
/// ancestor that establishes a formatting context, so when a block child that
/// does NOT establish one ends above the bottom of a float it produced, the
/// parent flow adopts that float (its following lines narrow beside it) and a
/// block that DOES establish one grows its auto height to cover it.
static mut FLOAT_REG_SIDE: u8 = 0;
static mut FLOAT_REG_X: i32 = 0;
static mut FLOAT_REG_W: i32 = 0;
static mut FLOAT_REG_BOTTOM: i32 = 0;
static mut FLOAT_GEN: u32 = 0;

/// Device-pixel zoom the page is painted at, in thousandths (`1000` = no
/// scaling). Glyphs are chosen and sized in device pixels, so a page laid out
/// at CSS width `w` is drawn at `w * zoom / 1000`; measuring at the CSS size
/// alone would pick the wrong face near the 20 px title threshold. The engine
/// sets this before each layout pass.
static mut MEASURE_ZOOM: i32 = 1000;

/// Node whose border-box width was already decided by a flex row
/// (`place_box` passes it as the available width). `layout_block` then uses
/// that width verbatim instead of applying the element's own `width` or
/// `width: <pct>` again, which would resolve the percentage against the
/// item's own (already reduced) width.
static mut WIDTH_FIXED: u16 = NIL;

/// A `position: sticky` box the painter needs viewport arithmetic for: the
/// inset its top edge sticks at and the document y of its border box. The
/// painter computes the per-frame offset from the scroll position and from
/// the containing block's bottom (the nearest ancestor background it finds
/// in the fragment list), so layout stays scroll independent.
#[derive(Clone, Copy)]
pub struct StickyBox {
    pub node: u16,
    pub y: i32,
    pub top: i32,
    /// Bottom of the nearest block ancestor (the containing block), or 0 while
    /// that ancestor has not finished laying out. The painter clamps the sticky
    /// offset to `end - (y + height)`.
    pub end: i32,
}

/// Empty sticky entry (`node == NIL`).
pub const STICKY_EMPTY: StickyBox = StickyBox {
    node: NIL,
    y: 0,
    top: 0,
    end: 0,
};

/// Sticky boxes of the last layout pass (a stack sized by `MAX_STICKY`;
/// `build` resets it).
static mut STICKY: [StickyBox; MAX_STICKY] = [STICKY_EMPTY; MAX_STICKY];
static mut STICKY_N: usize = 0;

/// Number of sticky boxes recorded by the last `build` call.
pub fn sticky_count() -> usize {
    // SAFETY: single-threaded GUI; read after `build` finished.
    unsafe { STICKY_N }
}

/// Sticky box `idx` of the last layout pass.
pub fn sticky_at(idx: usize) -> StickyBox {
    // SAFETY: single-threaded GUI; the index is bounds checked here.
    unsafe {
        if idx < STICKY_N && idx < MAX_STICKY {
            STICKY[idx]
        } else {
            STICKY_EMPTY
        }
    }
}

/// Record a sticky box for the painter.
fn sticky_push(node: u16, y: i32, top: i32) {
    // SAFETY: single-threaded GUI; bounds checked here.
    unsafe {
        if STICKY_N < MAX_STICKY {
            STICKY[STICKY_N] = StickyBox {
                node,
                y,
                top,
                end: 0,
            };
            STICKY_N += 1;
        }
    }
}

/// Tell the sticky table that `node`'s box ends at `bottom`, so a sticky
/// descendant stops sticking at its containing block instead of at the page
/// end. Only the innermost block ancestor fills this in (the first call wins):
/// layout finishes children before parents, so the nearest ancestor records
/// first and outer boxes leave the entry alone.
fn sticky_close_box(dom: &Dom, node: u16, bottom: i32) {
    if bottom <= 0 {
        return;
    }
    // SAFETY: single-threaded GUI; every index is bounds checked.
    unsafe {
        let mut k = 0usize;
        while k < STICKY_N && k < MAX_STICKY {
            if STICKY[k].end == 0 && STICKY[k].node != NIL {
                let mut cur = dom.node(STICKY[k].node).parent;
                let mut guard = 0u32;
                while cur != NIL && guard < 64 {
                    if cur == node {
                        STICKY[k].end = bottom;
                        break;
                    }
                    cur = dom.node(cur).parent;
                    guard += 1;
                }
            }
            k += 1;
        }
    }
}

/// Push a deferred out-of-flow child on the shared stack.
fn out_push(
    node: u16,
    x: i32,
    y: i32,
    w: i32,
    cx: i32,
    cy: i32,
    cw: i32,
    positioned: bool,
) -> bool {
    // SAFETY: single-threaded GUI; the only writers are the sequential
    // `layout_children` frames, and the index is bounds checked here.
    unsafe {
        if OUT_N >= MAX_OUT {
            return false;
        }
        OUT[OUT_N] = OutBox {
            node,
            x,
            y,
            w,
            cx,
            cy,
            cw,
            positioned,
        };
        OUT_N += 1;
    }
    true
}

/// Read one deferred box (`idx` from the caller's start index).
fn out_at(idx: usize) -> OutBox {
    // SAFETY: callers only read indices below the current `OUT_N` top.
    unsafe {
        if idx >= OUT_N {
            return OutBox::EMPTY;
        }
        OUT[idx]
    }
}

/// Drop every deferral at or above `mark` (one container finished).
fn out_truncate(mark: usize) {
    // SAFETY: single-threaded GUI; `mark` is a previously read `OUT_N`.
    unsafe {
        if mark <= OUT_N {
            OUT_N = mark;
        }
    }
}
/// Flex items tracked per flex row (a row wider than this keeps the text-like
/// wrapping fallback for the children past the cap).
const MAX_FLEX: usize = 32;
/// "No definite containing-block height": a percentage height then behaves as
/// `auto`, exactly like a browser resolving `height: 100%` inside a box whose
/// height comes from its content. `0` (and any negative value) means "the
/// viewport height is unknown", so a `bottom`-anchored `position: fixed` box
/// keeps its static position and `height: <pct>` stays `auto`.
pub const CB_H_INDEFINITE: i32 = 0;

/// Gap kept between a float's border box and the lines that wrap beside it.
const FLOAT_GAP: i32 = 6;

/// The float currently narrowing a block's content box. Simplified: one float
/// at a time, and only for the block (and its descendants) being laid out.
#[derive(Clone, Copy)]
struct FloatBox {
    side: u8,
    /// Left edge of the float's border box.
    x: i32,
    /// Border-box width of the float.
    w: i32,
    /// Document y of the float's bottom edge.
    bottom: i32,
}

impl FloatBox {
    const NONE: FloatBox = FloatBox {
        side: 0,
        x: 0,
        w: 0,
        bottom: 0,
    };
}

// ---------------------------------------------------------------------------
// Text measurement
// ---------------------------------------------------------------------------

/// Advance width of `ch` at `size` CSS px, taken from the active UI font atlas.
///
/// This mirrors `Screen::font_text`: the space advance has a 0.25 em floor so
/// words do not run together, characters the UI font lacks fall back to the
/// bundled CJK atlas, and anything left advances by 0.4 em.
///
/// Used for single characters only; runs are measured with `adv_64` so no
/// per-character rounding error accumulates. The painter repeats the same
/// arithmetic (`paint::text_px`) for list markers.
pub fn char_px(ch: char, size: i32) -> i32 {
    let size = size.clamp(1, 512);
    match measure_units(ch, size) {
        Some((em, units)) => scale_advance(units, size, em),
        // Neither face covers the character: advance by 0.4 em, as before.
        None => ((size as i64 * 2) / 5) as i32,
    }
}

/// Advance width of `ch` at a DEVICE-pixel size, without applying the
/// measurement zoom.
///
/// The painter already works in device pixels; routing its measurements
/// through [`char_px`] would scale them by the zoom a second time whenever the
/// page zooms away from 1:1 (a 980 px desktop layout paints at 449/1000 on the
/// handheld). Face choice and rounding are otherwise identical, so layout and
/// paint agree pixel for pixel.
pub fn char_px_dev(ch: char, size: i32) -> i32 {
    let size = size.clamp(1, 512);
    match crate::draw::resolve_glyph(ch, size as i64, crate::font_store::page_font()) {
        Some((face, g)) => {
            let em = if face.em > 0 { face.em as i32 } else { 1 };
            let adv = if ch == ' ' {
                (g.advance as i32).max(em / 4)
            } else {
                g.advance as i32
            };
            scale_advance(adv, size, em)
        }
        None => ((size as i64 * 2) / 5) as i32,
    }
}

/// Face em and advance units for `ch`, mirroring the painter's per-glyph picker
/// (`draw::resolve_glyph`): from 20 em px up the 24 px title atlas is preferred
/// when it covers the character, then the page face, then the CJK fallback.
/// The painter scales the units by `size / em`, so callers must do the same or
/// measurement and paint disagree on wide titles.
fn measure_units(ch: char, size: i32) -> Option<(i32, i32)> {
    // The painter chooses the face from the DEVICE size (`size * zoom`), so
    // emulate that here while keeping `em`/`units` in the chosen face's own
    // units: callers scale them back down to CSS px with the CSS `size`.
    let zoom = measure_zoom();
    let device_size = (size as i64 * zoom as i64 + 500) / 1000;
    let (face, g) = crate::draw::resolve_glyph(ch, device_size, crate::font_store::page_font())?;
    let em = if face.em > 0 { face.em as i32 } else { 1 };
    let adv = if ch == ' ' {
        (g.advance as i32).max(em / 4)
    } else {
        g.advance as i32
    };
    Some((em, adv))
}

/// Read the measurement zoom (`1000` = 1:1). Defaults to `1000`, so the host
/// harnesses that never call `set_measure_zoom` keep their old output.
fn measure_zoom() -> i32 {
    // SAFETY: plain integer read of a single-threaded static.
    unsafe { *core::ptr::addr_of!(MEASURE_ZOOM) }
}

/// Tell measurement which device-pixel zoom the painter will use. Call before
/// every `build`; the value does not affect any other layout arithmetic.
pub fn set_measure_zoom(zoom: i32) {
    let z = zoom.clamp(100, 4000);
    // SAFETY: single-threaded GUI; the engine is the only caller.
    unsafe { *core::ptr::addr_of_mut!(MEASURE_ZOOM) = z; }
}

fn scale_advance(units: i32, size: i32, em: i32) -> i32 {
    if units <= 0 || em <= 0 {
        return 0;
    }
    let v = (units as i64 * size as i64 + em as i64 / 2) / em as i64;
    v.clamp(0, 4096) as i32
}

/// Advance of one character in 1/64 px, mirroring `Screen::font_text`.
fn adv_64(ch: char, size: i32) -> i64 {
    let size = size.clamp(1, 512);
    let size64 = size as i64;
    if let Some((em, units)) = measure_units(ch, size) {
        let em = em as i64;
        return (units as i64 * size64 * 64 + em / 2) / em;
    }
    (size64 * 2 * 64) / 5
}

/// Exact width of one run: per-character advances are summed in 1/64 px and
/// rounded once. Rounding per character instead would drift by up to half a
/// pixel per character, and since the painter advances fractionally the drift
/// shows up as a gap before the next run of a long word (a URL, for example).
fn text_width_px(dom: &Dom, node: u16, start: u32, end: u32, size: i32) -> i32 {
    let bytes = dom.bytes(dom.node(node).text);
    let mut i = start as usize;
    let stop = (end as usize).min(bytes.len());
    let mut sum: i64 = 0;
    let mut guard = 0usize;
    while i < stop && guard <= bytes.len() {
        guard += 1;
        let (ch, n) = decode_utf8(bytes, i);
        sum = sum.saturating_add(adv_64(ch, size));
        i += n.max(1);
    }
    ((sum + 32) / 64) as i32
}

/// Width of a UTF-8 byte slice in CSS px, measured with the same per-glyph
/// rounding as [`text_width_px`] but without going through the DOM arena.
fn bytes_width_px(bytes: &[u8], size: i32) -> i32 {
    let mut i = 0usize;
    let mut sum: i64 = 0;
    let mut guard = 0usize;
    while i < bytes.len() && guard <= bytes.len() {
        guard += 1;
        let (ch, n) = decode_utf8(bytes, i);
        sum = sum.saturating_add(adv_64(ch, size));
        i += n.max(1);
    }
    ((sum + 32) / 64) as i32
}

/// Width of `start..end` inside a generated-content [`Str`].
fn gen_width_px(dom: &Dom, base: Str, start: u32, end: u32, size: i32) -> i32 {
    let len = end.saturating_sub(start).min(base.len);
    let s = Str {
        off: base.off.saturating_add(start),
        len,
    };
    bytes_width_px(css::grid_text(dom, s), size)
}

/// Line box height for `st`: the default (no author `line-height`) is 1.33 em,
/// which matches the ~1.3 em a browser's `line-height: normal` resolves to for
/// a Latin font, and the box is never tighter than 1.3 em so ascenders,
/// descenders and underlines of neighbouring lines stay apart. (1.4 em was too
/// generous: it made every text page ~7% taller than Chrome, measured on
/// hn/debian/wiki_vr/cnn_lite/daringfireball.) The painter centres the em box
/// inside this height, exactly like `paint.rs` does for every `Text` fragment.
fn line_h(st: &Style) -> i32 {
    let size = if st.font_size > 0 {
        st.font_size as i32
    } else {
        16
    };
    // Both numbers round up: a fractional line-height must never shrink the
    // line box below the declared value (`line-height: 1.4` on 17 px text is
    // 23.8 px, so the box needs 24 px, not 23).
    let own = if st.line_height > 0 {
        pct_h(size, st.line_height as i32)
    } else {
        pct_h(size, 133)
    };
    let min = pct_h(size, 130);
    own.max(min).max(1)
}

/// `pct` percent of `size`, rounded up so a fractional value never truncates.
fn pct_h(size: i32, pct: i32) -> i32 {
    let num = size.saturating_mul(pct).saturating_add(99);
    (num / 100).max(1)
}

// Control metrics (CSS px). A control is one atomic box in the inline flow.
/// Gap between a control box and the content that follows it.
const CONTROL_GAP: i32 = 4;
/// Height of a single-line text field, password field and `<select>`.
const CONTROL_TEXT_H: i32 = 22;
/// Default width of a text field when no CSS width or attribute is set.
const CONTROL_TEXT_W: i32 = 160;
/// Default size of a `<textarea>`.
const CONTROL_TA_W: i32 = 200;
const CONTROL_TA_H: i32 = 48;
/// Height of a button (`submit` / `reset` / `button`).
const CONTROL_BTN_H: i32 = 24;
/// Edge length of a checkbox / radio box.
const CONTROL_BOX: i32 = 13;
/// The painter draws control labels with `Screen::text` at scale 1, which is an
/// 11 px font; labels are measured with the same size so box and text agree.
const CONTROL_LABEL_PX: i32 = 11;

/// First text node inside `node`, used as the label of a `<button>`.
fn control_label(dom: &Dom, node: u16) -> Str {
    let mut c = dom.node(node).first;
    let mut guard = 0usize;
    while c != NIL && guard < 64 {
        guard += 1;
        if (c as usize) >= dom.count {
            break;
        }
        let n = dom.node(c);
        if n.is_text {
            return n.text;
        }
        if n.first != NIL {
            c = n.first;
            continue;
        }
        c = n.next;
    }
    Str::EMPTY
}

/// Width of an arena string at the control label size.
fn label_px(dom: &Dom, text: Str) -> i32 {
    let bytes = dom.text.bytes(text);
    let mut w = 0i32;
    let mut i = 0usize;
    let mut guard = 0usize;
    while i < bytes.len() && guard < 200 {
        guard += 1;
        let (ch, step) = decode_utf8(bytes, i);
        i += step;
        w = w.saturating_add(char_px(ch, CONTROL_LABEL_PX));
    }
    w
}

/// String a control displays: its `value`, else its text content (a `<button>`
/// label). Controls with neither keep `Str::EMPTY`; the painter then draws the
/// "Submit" / "Reset" / "Button" defaults.
fn control_text(dom: &Dom, node: u16) -> Str {
    let n = dom.node(node);
    if n.value.len > 0 {
        return n.value;
    }
    control_label(dom, node)
}

/// Border-box size of the control on `node`; the width is clamped to `avail`.
fn control_size(dom: &Dom, styles: &Styles, node: u16, avail: i32) -> (i32, i32) {
    let n = dom.node(node);
    let st = styles.get(node);
    if n.ctl as u16 == CTL_HIDDEN {
        return (0, 0);
    }
    let ctl = n.ctl as u16;
    let (w, h) = match ctl {
        CTL_CHECKBOX | CTL_RADIO => (CONTROL_BOX, CONTROL_BOX),
        CTL_SUBMIT | CTL_RESET | CTL_BUTTON => {
            let label = control_text(dom, node);
            let tw = label_px(dom, label);
            (tw.saturating_add(16).max(48), CONTROL_BTN_H)
        }
        CTL_TEXTAREA => {
            let w = if st.width > 0 {
                st.width as i32
            } else if n.width > 0 {
                n.width as i32
            } else {
                CONTROL_TA_W
            };
            let h = if st.height > 0 {
                st.height as i32
            } else if n.height > 0 {
                n.height as i32
            } else {
                CONTROL_TA_H
            };
            (w, h)
        }
        _ => {
            let w = if st.width > 0 {
                st.width as i32
            } else if n.width > 0 {
                n.width as i32
            } else {
                CONTROL_TEXT_W
            };
            (w, CONTROL_TEXT_H)
        }
    };
    (w.clamp(1, avail.max(1)), h.max(1))
}

/// One `FragKind::Field` fragment for the control on `node`.
fn field_frag(dom: &Dom, node: u16, rect: Rect, line_start: bool) -> Frag {
    let n = dom.node(node);
    let mut key = n.ctl as u16;
    if n.checked {
        key |= CTL_CHECKED;
    }
    Frag {
        rect,
        kind: FragKind::Field,
        node,
        text: control_text(dom, node),
        img: key,
        line_start,
    }
}

/// True for displays the block flow stacks vertically.
///
/// `inline-block` is deliberately absent: it is an *inline-level* atomic box
/// that sits on a line (see `feed_inline`), not a block that owns a line. The
/// block box its content is laid out in is built by `layout_block` all the
/// same, only its width comes from the shrink-to-fit measurement.
fn is_block(d: Display) -> bool {
    matches!(
        d,
        Display::Block | Display::ListItem | Display::TableRow | Display::TableCell | Display::Grid
    )
}

/// True for boxes that establish a formatting context, so their auto height
/// covers the floats they contain (the `overflow: hidden` clearfix trick, a
/// floated block, a table cell, a flex/grid container, an inline-block).
fn establishes_bfc(st: &Style) -> bool {
    st.overflow_x != 0
        || st.overflow_y != 0
        || st.float != 0
        || st.flex != 0
        || st.position == 2
        || st.position == 3
        || matches!(
            st.display,
            Display::InlineBlock | Display::TableCell | Display::TableRow | Display::Grid
        )
}

/// True for boxes taken out of the normal flow. Only `absolute` and `fixed`
/// leave the flow. `relative` keeps its space and is only shifted, and
/// `sticky` also stays in flow: it reserves its space and is pinned later by
/// the painter, so a page whose *every* box is sticky still has a normal
/// static layout (treating sticky as fixed collapsed whole documents).
fn is_out_of_flow(st: &Style) -> bool {
    matches!(st.position, 2 | 3)
}

/// Resolve one `top`/`right`/`bottom`/`left` inset to px against the
/// containing block size for its axis, or `None` for `auto`. The side index is
/// the one css.rs uses: 0 = top, 1 = right, 2 = bottom, 3 = left.
fn inset_px(st: &Style, side: usize, base: i32) -> Option<i32> {
    let bit = 1u8 << side;
    if st.inset_auto & bit != 0 {
        return None;
    }
    let v = st.inset[side] as i32;
    if st.inset_pct & bit != 0 {
        // A percentage of a zero-sized base (the viewport height is unknown
        // while laying out) behaves like `auto`.
        if base <= 0 {
            return None;
        }
        Some(v.saturating_mul(base) / 100)
    } else {
        Some(v)
    }
}

/// Position an out-of-flow box: `cb_*` is the containing block's padding box,
/// `static_w` the width it would get at its static position. Only the width is
/// resolved here; the height always comes from the content.
fn out_box(st: &Style, cb_x: i32, cb_y: i32, cb_w: i32, cb_h: i32, static_w: i32) -> (i32, i32, i32) {
    let left = inset_px(st, 3, cb_w);
    let right = inset_px(st, 1, cb_w);
    let top = inset_px(st, 0, cb_h);
    let bottom = inset_px(st, 2, cb_h);
    let l = left.unwrap_or(0);
    let r = right.unwrap_or(0);
    // Width: `width` wins, then a percentage, then stretching between the two
    // insets, then the space left from the used side, then the static width.
    let w = if st.width > 0 {
        st.width as i32
    } else if st.width_pct > 0 {
        ((cb_w.max(1) as i64) * (st.width_pct.clamp(0, 100) as i64) / 100) as i32
    } else if left.is_some() && right.is_some() {
        cb_w.saturating_sub(l).saturating_sub(r).max(1)
    } else if left.is_some() {
        cb_w.saturating_sub(l).max(1)
    } else if right.is_some() {
        cb_w.saturating_sub(r).max(1)
    } else {
        static_w.max(1)
    };
    let x = if left.is_some() {
        cb_x.saturating_add(l)
    } else if right.is_some() {
        cb_x
            .saturating_add(cb_w)
            .saturating_sub(r)
            .saturating_sub(w)
    } else {
        cb_x
    };
    // Vertically only `top` places the box up front; a bottom-anchored box
    // needs a known height, so an explicit `height` is required for it.
    let y = if let Some(t) = top {
        cb_y.saturating_add(t)
    } else if let (Some(b), true) = (bottom, st.height > 0) {
        cb_y
            .saturating_add(cb_h)
            .saturating_sub(b)
            .saturating_sub(st.height as i32)
    } else {
        cb_y
    };
    (x, y, w)
}

/// Clip the fragments emitted from index `from` on to the box `(y, h)`:
/// fragments that start below the box are dropped, boxes that only cross its
/// bottom are shortened, and content fragments (text, images, markers, fields)
/// that do not fit in full are dropped, since a partially painted glyph cannot
/// be clipped by the painter. This is how an exact-height out-of-flow box
/// clips its overflowing content without a per-fragment clip rectangle.
/// Move every fragment from `from` on down by `dy` rows. Used to centre the
/// content of a flex container that has a definite height.
fn shift_frags(frags: &mut FragList, from: usize, dy: i32) {
    if dy == 0 {
        return;
    }
    let mut i = from.min(frags.count);
    while i < frags.count {
        let f = &mut frags.items[i];
        f.rect.y = f.rect.y.saturating_add(dy);
        i += 1;
    }
}

fn trim_to_box(frags: &mut FragList, styles: &Styles, from: usize, y: i32, h: i32) {
    let bottom = y.saturating_add(h);
    let mut i = from.min(frags.count);
    while i < frags.count {
        let mut drop = false;
        {
            let f = &mut frags.items[i];
            let f_bottom = f.rect.y.saturating_add(f.rect.h);
            if f.rect.y >= bottom {
                drop = true;
            } else if f_bottom > bottom {
                if f.kind == FragKind::Bg || f.kind == FragKind::Border {
                    f.rect.h = (bottom - f.rect.y).max(0);
                } else {
                    // Content: keep it while its em box fits inside the box
                    // (the painter centres the em box in the line box), drop
                    // it when only a sliver of a glyph line would remain.
                    let size = {
                        let s = styles.get(f.node).font_size;
                        if s > 0 {
                            s as i32
                        } else {
                            16
                        }
                    };
                    let em_top = f.rect.y.saturating_add((f.rect.h - size).max(0) / 2);
                    if em_top.saturating_add(size) > bottom && f.rect.h > 0 {
                        drop = true;
                    }
                }
            }
        }
        if drop {
            // Drop this fragment by shifting the tail left by one.
            let mut j = i;
            while j + 1 < frags.count {
                frags.items[j] = frags.items[j + 1];
                j += 1;
            }
            frags.count = j;
            continue;
        }
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// Line breaker
// ---------------------------------------------------------------------------

/// A byte range of one text node (or one atomic inline box) waiting to be
/// measured as part of the current word.
#[derive(Clone, Copy)]
struct Chunk {
    node: u16,
    /// Nearest inline ancestor with a background, painted behind this run.
    bg: u16,
    start: u32,
    end: u32,
    w: i32,
    lh: i32,
    img: bool,
    /// Generated text (`::before`/`::after` content) this chunk belongs to;
    /// `Str::EMPTY` for ordinary text taken from `node`.
    text: Str,
    /// Generated content box: 0 = ordinary chunk, 1 = `::before`, 2 = `::after`.
    /// Such a chunk is an empty `content:""` box (an icon square) that paints
    /// only its background and still advances the inline flow.
    gen: u8,
}

impl Chunk {
    const EMPTY: Chunk = Chunk {
        node: NIL,
        bg: NIL,
        start: 0,
        end: 0,
        w: 0,
        lh: 0,
        img: false,
        text: Str::EMPTY,
        gen: 0,
    };
}

/// A committed piece of the current line.
#[derive(Clone, Copy)]
struct Run {
    node: u16,
    bg: u16,
    start: u32,
    end: u32,
    x: i32,
    w: i32,
    lh: i32,
    img: bool,
    /// Generated text this run belongs to; `Str::EMPTY` for node text.
    text: Str,
    /// Only whitespace; trimmed when it ends up last on the line.
    space: bool,
    /// Generated content box (icon square): 0 = ordinary, 1 = `::before`,
    /// 2 = `::after`. `text.len` of the emitted `Bg` fragment repeats it.
    gen: u8,
}

impl Run {
    const EMPTY: Run = Run {
        node: NIL,
        bg: NIL,
        start: 0,
        end: 0,
        x: 0,
        w: 0,
        lh: 0,
        img: false,
        text: Str::EMPTY,
        space: false,
        gen: 0,
    };
}

struct Line {
    x: i32,
    right: i32,
    pen: i32,
    /// Pen position after the last non-space run; the line width.
    last: i32,
    h: i32,
    n: usize,
    runs: [Run; MAX_RUNS],
    any: bool,
    /// The last character fed was collapsible whitespace.
    last_space: bool,
}

impl Line {
    fn new(x: i32, right: i32) -> Line {
        Line {
            x,
            right,
            pen: x,
            last: x,
            h: 0,
            n: 0,
            runs: [Run::EMPTY; MAX_RUNS],
            any: false,
            last_space: false,
        }
    }
}

#[derive(Clone, Copy)]
struct Word {
    chunks: [Chunk; MAX_CHUNKS],
    n: usize,
    w: i32,
    lh: i32,
    /// False for `white-space: pre` / `nowrap`: the word may overflow.
    wrap: bool,
}

impl Word {
    const EMPTY: Word = Word {
        chunks: [Chunk::EMPTY; MAX_CHUNKS],
        n: 0,
        w: 0,
        lh: 0,
        wrap: true,
    };
}

/// One block's inline flow: a line under construction plus the word buffer.
struct Flow<'a> {
    dom: &'a Dom,
    styles: &'a Styles,
    /// Decoded images, used to learn an `<img>` box's intrinsic size when the
    /// author gave no `width`/`height` attribute and no CSS size.
    images: &'a ImageStore,
    frags: &'a mut FragList,
    line: Line,
    word: Word,
    y: i32,
    align: Align,
    /// Fragment count when the flow started (used for empty-block placeholders).
    started: usize,
    /// At least one line (or placeholder) was emitted.
    emitted: bool,
    /// Inline box of the run that was appended last (`NIL` for plain text).
    last_box: u16,
    /// Inline box of the word currently being measured (`NIL` for plain text).
    word_box: u16,
    /// Character pushed last; tells a box boundary apart from a break in the
    /// middle of a sentence (`<a>x</a>new` vs `(<a>y</a>`).
    last_ch: char,
    /// Width cap from the innermost inline ancestor that has a `max-width`
    /// (0 = none). A percentage width inside an inline box resolves against
    /// the box's used width, which is the line width clamped by that cap.
    cap: i32,
    /// Simplified float: 0 none, 1 left, 2 right. One float at a time (see
    /// `place_float`); it narrows the lines that sit beside it.
    float_side: u8,
    /// Horizontal edge of the active float (`float_side == 2` keeps the lines
    /// left of this x, `1` pushes them right of it).
    float_x: i32,
    /// Border-box width of the active float.
    float_w: i32,
    /// Document y below which the lines get the full width again.
    float_bottom: i32,
    /// Left and right edge of the block content box, before the float narrows
    /// it. Every new line starts from these (see `begin_line`).
    base_x: i32,
    base_right: i32,
    /// Inline-blocks on the line being built that asked for
    /// `vertical-align: middle|bottom`. Their fragments are emitted at the line
    /// top (the top case), so once the line height is known `emit_line` shifts
    /// the recorded range down by half or all of the leftover. Kept small on
    /// purpose: more than a handful of such boxes on one line falls back to
    /// the top case.
    va_n: u8,
    va_start: [u16; 8],
    va_end: [u16; 8],
    va_h: [i32; 8],
    va_kind: [u8; 8],
}

impl<'a> Flow<'a> {
    fn new(
        dom: &'a Dom,
        styles: &'a Styles,
        images: &'a ImageStore,
        frags: &'a mut FragList,
        x: i32,
        right: i32,
        y: i32,
        align: Align,
    ) -> Flow<'a> {
        let started = frags.count;
        Flow {
            dom,
            styles,
            images,
            frags,
            line: Line::new(x, right),
            word: Word::EMPTY,
            y,
            align,
            started,
            emitted: false,
            last_box: NIL,
            word_box: NIL,
            last_ch: ' ',
            cap: 0,
            float_side: 0,
            float_x: 0,
            float_w: 0,
            float_bottom: 0,
            base_x: x,
            base_right: right,
            va_n: 0,
            va_start: [0; 8],
            va_end: [0; 8],
            va_h: [0; 8],
            va_kind: [0; 8],
        }
    }

    /// Start a fresh line: resets the line to the block content box and then
    /// narrows it by whatever is left of the active float. Called from the flow
    /// start and after every line ends (and when a float is placed).
    fn begin_line(&mut self) {
        self.line.x = self.base_x;
        self.line.right = self.base_right;
        self.narrow_by_float();
        self.line.pen = self.line.x;
        self.line.last = self.line.x;
        self.line.h = 0;
        self.line.n = 0;
        self.line.any = false;
        self.line.last_space = false;
    }

    /// Apply the active float to the current line's bounds (no-op once the
    /// flow has passed the float's bottom edge).
    fn narrow_by_float(&mut self) {
        if self.float_side == 0 || self.y >= self.float_bottom {
            return;
        }
        if self.float_side == 1 {
            let lx = self
                .float_x
                .saturating_add(self.float_w)
                .saturating_add(FLOAT_GAP)
                .min(self.base_right.saturating_sub(1))
                .max(self.base_x);
            self.line.x = lx;
        } else {
            let rx = self
                .float_x
                .saturating_sub(FLOAT_GAP)
                .max(self.base_x.saturating_add(1))
                .min(self.base_right);
            self.line.right = rx;
        }
    }

    /// Place one float at the left/right edge of the next line and make it
    /// narrow the lines that follow it (one float at a time). Returns false
    /// when nothing was placed because the box did not fit or the depth limit
    /// was hit.
    fn place_float(&mut self, node: u16, depth: u8, icb_w: i32, cb_h: i32) -> bool {
        if depth > MAX_DEPTH || self.full() {
            return false;
        }
        let st = self.styles.get(node);
        let side = st.float;
        if side != 1 && side != 2 {
            return false;
        }
        // A float starts on a fresh line.
        self.commit_word();
        if self.line.any {
            self.emit_line();
        }
        let avail = (self.base_right - self.base_x).max(1);
        let edge = st.padding.l.max(0) as i32
            + st.padding.r.max(0) as i32
            + st.border.l.max(0) as i32
            + st.border.r.max(0) as i32;
        let ml = st.margin.l.max(0) as i32;
        let mr = st.margin.r.max(0) as i32;
        let mut fw = if st.width > 0 {
            st.width as i32
        } else if st.width_pct > 0 {
            avail.saturating_mul(st.width_pct.min(100) as i32) / 100
        } else {
            0
        };
        if fw <= 0 {
            if self.dom.node(node).tag == Tag::Table {
                let mut cols = [0i32; MAX_TCOLS];
                let nc = table_columns(
                    self.dom,
                    self.styles,
                    node,
                    (avail - ml - mr).max(1),
                    false,
                    &mut cols,
                );
                let mut sum = 0i32;
                for c in 0..nc {
                    sum = sum.saturating_add(cols[c]);
                }
                fw = sum.saturating_add(edge);
            } else {
                let mut m = Measure::new();
                measure_box(self.dom, self.styles, node, depth + 1, 0, &mut m);
                let (cmax, _cmin) = m.finish();
                fw = cmax.saturating_add(edge);
            }
        }
        if st.max_width > 0 {
            fw = fw.min(st.max_width as i32);
        }
        if st.max_width_pct > 0 {
            fw = fw.min(avail.saturating_mul(st.max_width_pct.min(100) as i32) / 100);
        }
        if fw <= 0 {
            fw = avail / 3;
        }
        fw = fw.clamp(1, (avail - ml - mr).max(1));
        let fx = if side == 2 {
            (self.base_right - mr - fw).max(self.base_x)
        } else {
            self.base_x.saturating_add(ml)
        };
        // Stacking: a second float on the same side starts below the one that
        // is still active instead of being placed at the same spot (Wikipedia's
        // side boxes float next to each other and would otherwise overlap).
        let fy = if self.float_side == side && self.y < self.float_bottom {
            self.float_bottom
        } else {
            self.y
        };
        // SAFETY: single-threaded GUI; a float is its own formatting context,
        // so a `clear` inside it must not see the enclosing float.
        unsafe {
            CLEAR_BOTTOM = 0;
        }
        let fh = layout_block(
            self.dom,
            self.styles,
            self.images,
            &mut *self.frags,
            node,
            fx,
            fy,
            fw,
            depth + 1,
            0,
            0,
            0,
            icb_w,
            cb_h,
            FloatBox::NONE,
        );
        self.float_side = side;
        self.float_x = fx;
        self.float_w = fw;
        self.float_bottom = fy.saturating_add(fh);
        // SAFETY: single-threaded GUI; the float's descendants were laid out
        // with their own (reset) clear register, so expose this float's bottom
        // to the rest of the page.
        unsafe {
            if self.float_bottom > CLEAR_BOTTOM {
                CLEAR_BOTTOM = self.float_bottom;
            }
            if self.float_bottom > FLOAT_REG_BOTTOM || FLOAT_REG_SIDE == 0 {
                FLOAT_REG_SIDE = side;
                FLOAT_REG_X = fx;
                FLOAT_REG_W = fw;
                FLOAT_REG_BOTTOM = self.float_bottom;
            }
            FLOAT_GEN = FLOAT_GEN.wrapping_add(1);
        }
        self.begin_line();
        true
    }

    fn full(&self) -> bool {
        self.frags.count >= MAX_FRAGS
    }

    /// Place `node` on the current line as an inline-level atomic box: the
    /// shrink-to-fit width of its content plus its padding and border, its
    /// margins, and a wrap to the next line first when it no longer fits.
    /// Used for `display: inline-block` boxes and for the children of a flex
    /// row (`display: flex` with the row direction).
    /// `forced_w` is the border-box width the caller assigned (a flex row
    /// shrinks its items to keep them on one line); 0 means shrink-to-fit.
    fn place_box(&mut self, node: u16, depth: u8, icb_w: i32, cb_h: i32, forced_w: i32) {
        if depth > MAX_DEPTH || self.full() || node == NIL {
            return;
        }
        let dom = self.dom;
        if (node as usize) >= dom.count {
            return;
        }
        let styles = self.styles;
        let st = styles.get(node);
        // The box follows the text already on the line, so only the pending
        // word is committed here (a full `flush` would start a new line).
        self.commit_word();
        let mt = st.margin.t.max(0) as i32;
        let mb = st.margin.b.max(0) as i32;
        let ml = st.margin.l.max(0) as i32;
        let mr = st.margin.r.max(0) as i32;
        let edge = st.padding.l.max(0) as i32
            + st.padding.r.max(0) as i32
            + st.border.l.max(0) as i32
            + st.border.r.max(0) as i32;
        // Shrink-to-fit: the max-content width of the content, clamped to what
        // the line can offer. `layout_block` takes the BORDER-box width, so the
        // padding and border are added around the content width here.
        let mut content_w = if forced_w > 0 {
            // A flex row already decided this item's outer width.
            (forced_w - edge).max(1)
        } else if st.width > 0 {
            (st.width as i32).saturating_sub(edge).max(1)
        } else {
            let mut m = Measure::new();
            // "max-content" is the width the content would use on one endless
            // line. `measure_box` applies its own depth guard, so no extra limit
            // is needed here (MAX_SIZE_DEPTH only bounds column sizing).
            measure_box(dom, styles, node, 0, 0, &mut m);
            let (cmax, _cmin) = m.finish();
            cmax
        };
        if st.min_width > 0 {
            content_w = content_w.max((st.min_width as i32).saturating_sub(edge).max(1));
        }
        let line_w = (self.line.right - self.line.x).max(1);
        let avail = (line_w - ml - mr - edge).max(1);
        if st.max_width > 0 {
            let mw = (st.max_width as i32).saturating_sub(edge).max(1);
            content_w = content_w.min(mw);
        }
        content_w = content_w.clamp(1, avail);
        let box_w = content_w.saturating_add(edge);
        // Wrap before the box when it no longer fits behind the current pen.
        if self.line.any
            && self.line.pen > self.line.x
            && self.line.pen.saturating_add(ml).saturating_add(box_w) > self.line.right
        {
            self.emit_line();
        }
        let bx = self.line.pen.max(self.line.x).saturating_add(ml);
        let by = self.y;
        let fbox = FloatBox {
            side: self.float_side,
            x: self.float_x,
            w: self.float_w,
            bottom: self.float_bottom,
        };
        // SAFETY: single-threaded GUI; the flag is set and cleared around one
        // synchronous call.
        if forced_w > 0 {
            unsafe {
                WIDTH_FIXED = node;
            }
        }
        let va_from = self.frags.count;
        let bh = layout_block(
            dom,
            styles,
            self.images,
            self.frags,
            node,
            bx,
            by,
            box_w,
            depth.saturating_add(1),
            0,
            0,
            0,
            icb_w,
            cb_h,
            fbox,
        );
        unsafe {
            WIDTH_FIXED = NIL;
        }
        let outer = bh.saturating_add(mt).saturating_add(mb);
        if st.valign_kw >= 2 && st.valign_kw <= 3 && self.va_n < self.va_start.len() as u8
        {
            // `vertical-align: middle|bottom` on an inline-level box: the box
            // sits at the line top for now (top case) and `emit_line` moves it
            // once the line height is final.
            let k = self.va_n as usize;
            self.va_start[k] = va_from.min(self.frags.count) as u16;
            self.va_end[k] = self.frags.count as u16;
            self.va_h[k] = outer;
            self.va_kind[k] = st.valign_kw;
            self.va_n += 1;
        }
        self.line.pen = bx.saturating_add(box_w).saturating_add(mr);
        self.line.last = self.line.pen;
        self.line.any = true;
        self.line.h = self.line.h.max(outer);
        self.wrap_reset();
        self.last_ch = ' ';
    }

    fn push(&mut self, f: Frag) {
        if self.frags.count < MAX_FRAGS {
            self.frags.push(f);
        }
    }

    fn text_frag(&mut self, rect: Rect, node: u16, text: Str, line_start: bool) {
        // A committed run never ends in layout whitespace: a raw `\n` kept by
        // the parser (or a tab) would otherwise count as a glyph in the painter
        // and in the ellipsis math. Spaces are committed as their own runs, so
        // trimming these four bytes can never join two words.
        let mut text = text;
        while text.len > 0 {
            let bytes = self.dom.bytes(text);
            if bytes.is_empty() {
                break;
            }
            let last = bytes[text.len as usize - 1];
            if last == b'\n' || last == b'\r' || last == b'\t' || last == 0x0c {
                text.len -= 1;
            } else {
                break;
            }
        }
        self.push(Frag {
            rect,
            kind: FragKind::Text,
            node,
            text,
            img: 0,
            line_start,
        });
    }

    /// Commit the pending word to the line, wrapping first when it does not fit.
    fn commit_word(&mut self) {
        if self.word.n == 0 {
            return;
        }
        // The wrap decision uses the exact width `append_word` will add, so a
        // word measured slightly too narrow by the per-character estimate is
        // not left hanging past the right edge.
        if self.word.wrap {
            self.word.w = self.measure_word();
        }
        if self.word.wrap
            && self.line.any
            && self.line.pen.saturating_add(self.word.w) > self.line.right
        {
            self.emit_line();
        }
        self.append_word();
    }

    /// Width of the pending word, measured exactly (see `text_width_px`).
    fn measure_word(&self) -> i32 {
        let mut w = 0i32;
        let mut i = 0usize;
        while i < self.word.n {
            let c = self.word.chunks[i];
            if c.img {
                w = w.saturating_add(c.w);
            } else if c.gen != 0 {
                // Empty generated box: its border box is the whole advance.
                w = w.saturating_add(c.w);
            } else if c.text.len > 0 {
                // Generated text is measured against its pseudo box when the
                // chunk is built; the element's own font size does not apply.
                w = w.saturating_add(c.w);
            } else {
                let st = self.styles.get(c.node);
                let size = if st.font_size > 0 {
                    st.font_size as i32
                } else {
                    16
                };
                w = w.saturating_add(text_width_px(self.dom, c.node, c.start, c.end, size));
            }
            i += 1;
        }
        w
    }

    fn append_word(&mut self) {
        if self.word.n == 0 {
            return;
        }
        let mut i = 0usize;
        while i < self.word.n {
            if self.line.n >= MAX_RUNS {
                // Too many inline runs for one line: keep the word together by
                // starting a new line here.
                self.emit_line();
            }
            let c = self.word.chunks[i];
            if self.line.n < MAX_RUNS {
                // Re-measure the run exactly (see `text_width_px`) so adjacent
                // runs line up with the painter's fractional advances. A
                // generated run is measured once against its pseudo box (the
                // element's own style may size it differently) and kept.
                let w = if c.img || c.gen != 0 {
                    c.w
                } else if c.text.len > 0 {
                    c.w
                } else {
                    let st = self.styles.get(c.node);
                    let size = if st.font_size > 0 {
                        st.font_size as i32
                    } else {
                        16
                    };
                    text_width_px(self.dom, c.node, c.start, c.end, size)
                };
                let x = self.line.pen;
                self.line.runs[self.line.n] = Run {
                    node: c.node,
                    bg: c.bg,
                    start: c.start,
                    end: c.end,
                    x,
                    w,
                    lh: c.lh,
                    img: c.img,
                    text: c.text,
                    space: false,
                    gen: c.gen,
                };
                self.line.n += 1;
                self.line.pen = self.line.pen.saturating_add(w);
                self.line.last = self.line.pen;
                if c.lh > self.line.h {
                    self.line.h = c.lh;
                }
                self.line.any = true;
            }
            i += 1;
        }
        self.word.n = 0;
        self.word.w = 0;
        self.word.lh = 0;
        self.word.wrap = true;
    }

    /// Append a measured word to the line without any wrap check.
    fn push_space(&mut self, node: u16, start: u32, end: u32, w: i32, lh: i32) {
        if self.line.n >= MAX_RUNS {
            self.emit_line();
        }
        if self.line.n < MAX_RUNS {
            let x = self.line.pen;
            self.line.runs[self.line.n] = Run {
                node,
                bg: NIL,
                start,
                end,
                x,
                w,
                lh,
                img: false,
                text: Str::EMPTY,
                space: true,
                gen: 0,
            };
            self.line.n += 1;
            self.line.pen = self.line.pen.saturating_add(w);
            if lh > self.line.h {
                self.line.h = lh;
            }
            self.line.any = true;
        }
        self.last_box = inline_box(self.dom, self.styles, node);
    }

    /// Paint the current line (if any) and move to the next one.
    fn emit_line(&mut self) {
        if !self.line.any {
            self.begin_line();
            return;
        }
        let mut n = self.line.n;
        while n > 0 && self.line.runs[n - 1].space {
            n -= 1;
        }
        let h = if self.line.h > 0 { self.line.h } else { 4 };
        let mut used = if n > 0 { self.line.last - self.line.x } else { 0 };
        if used < 0 {
            used = 0;
        }
        let avail = (self.line.right - self.line.x).max(0);
        let mut off = 0i32;
        if n > 0 {
            // A browser keeps the alignment edge fixed even when a line is
            // wider than its box (`white-space: nowrap` in a narrow cell): a
            // right-aligned run overflows to the LEFT, so the offset may be
            // negative. Clamping it at 0 made such a label spill to the right
            // into the neighbouring cell (Wikipedia navbox group labels).
            off = match self.align {
                Align::Center => (avail - used) / 2,
                Align::Right => avail - used,
                _ => 0,
            };
        }
        let y = self.y;
        let mut i = 0usize;
        let mut first = true;
        while i < n && !self.full() {
            let r = self.line.runs[i];
            if r.gen != 0 {
                // Empty generated box (`content:""` + width/height): a
                // background-only square centred on the line box. The painter
                // recovers the pseudo style from the marker in `text.len`.
                //
                // `r.w` is the margin box (margins advance the flow); the
                // painted fragment must be the border box, so strip the
                // horizontal/vertical margins back out using the same
                // proportions the CSS px had before scaling.
                let mut bx = r.x.saturating_add(off);
                let mut bw = r.w.max(0);
                let mut box_h = r.lh.max(1);
                let mut by = 0i32;
                if let Some(g) = super::css::gen_box(self.dom, self.styles, r.node, r.gen) {
                    let ml = g.margin.l.max(0) as i32;
                    let mr = g.margin.r.max(0) as i32;
                    let mt = g.margin.t.max(0) as i32;
                    let mb = g.margin.b.max(0) as i32;
                    let bl = g.border.l.max(0) as i32 + g.border.r.max(0) as i32;
                    let bp = g.padding.l.max(0) as i32 + g.padding.r.max(0) as i32;
                    let bt = g.border.t.max(0) as i32 + g.border.b.max(0) as i32;
                    let bpt = g.padding.t.max(0) as i32 + g.padding.b.max(0) as i32;
                    let css_w = (g.width as i32)
                        .saturating_add(bl)
                        .saturating_add(bp)
                        .max(0);
                    let css_h = (g.height as i32)
                        .saturating_add(bt)
                        .saturating_add(bpt)
                        .max(0);
                    let full_w = css_w.saturating_add(ml).saturating_add(mr).max(1);
                    let full_h = css_h.saturating_add(mt).saturating_add(mb).max(1);
                    bx = bx.saturating_add(
                        (ml as i64).saturating_mul(bw as i64).saturating_div(full_w as i64)
                            as i32,
                    );
                    let scaled_w = (css_w as i64)
                        .saturating_mul(bw as i64)
                        .saturating_div(full_w as i64) as i32;
                    bw = scaled_w.max(0);
                    if box_h > 0 {
                        box_h = ((css_h as i64).saturating_mul(box_h as i64)
                            .saturating_div(full_h as i64)) as i32;
                        box_h = box_h.max(1);
                    }
                    by = (mt as i64).saturating_mul(r.lh as i64).saturating_div(full_h as i64)
                        as i32;
                }
                self.push(Frag {
                    rect: Rect {
                        x: bx,
                        y: y.saturating_add((h - box_h).max(0) / 2).saturating_add(by),
                        w: bw,
                        h: box_h,
                    },
                    kind: FragKind::Bg,
                    node: r.node,
                    text: Str {
                        off: 0,
                        len: r.gen as u32,
                    },
                    img: 0,
                    line_start: first,
                });
                first = false;
                i += 1;
                continue;
            }
            if r.img {
                if self.dom.node(r.node).ctl != 0 {
                    // Form control: one Field frag, box width without the gap.
                    let kind = self.dom.node(r.node).ctl as u16;
                    let rect_w = if kind == CTL_HIDDEN {
                        0
                    } else {
                        r.w.saturating_sub(CONTROL_GAP).max(0)
                    };
                    let rect_h = r.lh.max(0);
                    // Checkboxes and radios sit centred on the line; the larger
                    // boxes sit on its baseline (bottom edge).
                    let top = if kind == CTL_CHECKBOX || kind == CTL_RADIO {
                        y.saturating_add((h - rect_h).max(0) / 2)
                    } else {
                        y.saturating_add((h - rect_h).max(0))
                    };
                    let frag = field_frag(
                        self.dom,
                        r.node,
                        Rect {
                            x: r.x.saturating_add(off),
                            y: top,
                            w: rect_w,
                            h: rect_h,
                        },
                        first,
                    );
                    self.push(frag);
                    first = false;
                    i += 1;
                    continue;
                }
                self.push(Frag {
                    rect: Rect {
                        x: r.x.saturating_add(off),
                        y: y.saturating_add(h - r.lh),
                        w: r.w,
                        h: r.lh.max(1),
                    },
                    kind: FragKind::Image,
                    node: r.node,
                    text: Str::EMPTY,
                    img: 0,
                    line_start: first,
                });
                first = false;
                i += 1;
                continue;
            }
            // Rejoin contiguous pieces of the same text node into one slice.
            let mut end_off = r.end;
            let mut w = r.w;
            let mut j = i + 1;
            while j < n {
                let q = self.line.runs[j];
                if q.img
                    || q.gen != 0
                    || q.node != r.node
                    || q.bg != r.bg
                    || q.text.off != r.text.off
                    || q.text.len != r.text.len
                    || q.start != end_off
                {
                    break;
                }
                end_off = q.end;
                w = w.saturating_add(q.w);
                j += 1;
            }
            // `vertical-align` (`Style::valign`, hundredths of the run's own
            // font size, positive = baseline down; `<sup>`/`<sub>` use -35/+35
            // with an 83% font) shifts this run's glyphs inside the line box.
            // The painter centres the em box in `rect.h`, so moving `rect.y`
            // is enough; the shift is clamped so the em box stays inside the
            // line and the next line can never be hit.
            let vst = self.styles.get(r.node);
            let mut dy = 0i32;
            if vst.valign != 0 {
                let size = if vst.font_size > 0 {
                    vst.font_size as i32
                } else {
                    16
                };
                let room = (h - size).max(0);
                let base = room / 2;
                let want = base.saturating_add((vst.valign as i32).saturating_mul(size) / 100);
                dy = want.clamp(0, room) - base;
            }
            let rect = Rect {
                x: r.x.saturating_add(off),
                y: y.saturating_add(dy),
                w,
                h,
            };
            if r.bg != NIL {
                self.push(Frag {
                    rect,
                    kind: FragKind::Bg,
                    node: r.bg,
                    text: Str::EMPTY,
                    img: 0,
                    line_start: false,
                });
            }
            // Generated content (`::before`/`::after`) keeps its own text; ordinary
            // runs slice the node's text at the recorded offsets.
            let base = if r.text.len > 0 {
                r.text
            } else {
                self.dom.node(r.node).text
            };
            let text = Str {
                off: base.off.saturating_add(r.start),
                len: end_off.saturating_sub(r.start),
            };
            self.text_frag(rect, r.node, text, first);
            first = false;
            i = j;
        }
        self.emitted = true;
        // `vertical-align: middle|bottom` on inline-level boxes: the fragments
        // were emitted at the line top, so move each recorded range down by the
        // leftover inside the finished line box (middle = half, bottom = all).
        let mut k = 0usize;
        while k < self.va_n as usize && k < self.va_start.len() {
            let top = self.va_start[k] as usize;
            let end = (self.va_end[k] as usize).min(self.frags.count);
            let dy = if self.va_kind[k] == 2 {
                (h - self.va_h[k]) / 2
            } else {
                h - self.va_h[k]
            };
            if dy > 0 {
                let mut j = top;
                while j < end {
                    let f = &mut self.frags.items[j];
                    f.rect.y = f.rect.y.saturating_add(dy);
                    j += 1;
                }
            }
            k += 1;
        }
        self.va_n = 0;
        self.y = self.y.saturating_add(h);
        self.begin_line();
        self.last_ch = ' ';
    }

    /// End the current line, keeping a line box even when it is empty (`<br>`).
    fn hard_break(&mut self, lh: i32, node: u16) {
        self.commit_word();
        if self.line.any {
            self.emit_line();
        } else {
            let h = lh.max(1);
            let rect = Rect {
                x: self.line.x,
                y: self.y,
                w: 0,
                h,
            };
            self.text_frag(rect, node, Str::EMPTY, true);
            self.emitted = true;
            self.y = self.y.saturating_add(h);
            self.begin_line();
            self.last_ch = ' ';
        }
    }

    /// Flush the pending word and line (used at block boundaries).
    fn flush(&mut self) {
        self.commit_word();
        if self.line.any {
            self.emit_line();
        }
    }

    /// End the flow: flush, and leave one placeholder frag for an empty block.
    fn finish(&mut self, lh: i32, node: u16) {
        self.commit_word();
        if self.line.any {
            self.emit_line();
        } else {
            self.begin_line();
        }
        if !self.emitted && self.frags.count == self.started {
            let rect = Rect {
                x: self.line.x,
                y: self.y,
                w: 0,
                h: 0,
            };
            self.text_frag(rect, node, Str::EMPTY, true);
            let _ = lh;
        }
    }

    /// Feed one character of `node`.
    fn add_char(&mut self, ch: char, node: u16, start: u32, end: u32, st: &Style, bg: u16) {
        if self.full() {
            return;
        }
        let size = if st.font_size > 0 {
            st.font_size as i32
        } else {
            16
        };
        let lh = line_h(&st);
        let adv = if ch == '\t' {
            char_px(' ', size).saturating_mul(4)
        } else {
            char_px(ch, size)
        };
        if st.white == WhiteSpace::Pre {
            if ch == '\n' {
                self.hard_break(lh, node);
                return;
            }
            if ch == '\r' {
                return;
            }
            // A space is a soft break in `pre-wrap` too: keep every space as a
            // real advance, but let the line break after it, otherwise a
            // paragraph of code turns into one unbreakable word that wraps in
            // the middle of a word and runs past the right border.
            if ch == ' ' || ch == '\t' {
                self.commit_word();
                let at = self.line.pen.saturating_add(adv);
                self.line.pen = at;
                self.line.last = at;
                self.line.any = true;
                self.line.last_space = true;
                self.last_ch = ' ';
                self.push_space(node, start, end, adv, lh);
                return;
            }
            self.last_ch = ch;
            self.push_text(node, start, end, adv, lh, st, bg);
            // `white-space: pre-wrap` must still wrap at its spaces; a single
            // word that is wider than the line is left to overflow, which is
            // what a browser does too.
            self.word.wrap = true;
            if self.line.any
                && self.line.pen.saturating_add(self.word.w) > self.line.right
            {
                self.commit_word();
            }
            return;
        }
        if st.white == WhiteSpace::PreLine {
            // `white-space: pre-line`: runs of spaces and tabs collapse like
            // normal text, but every newline in the source forces a break.
            if ch == '\n' {
                self.hard_break(lh, node);
                return;
            }
            if ch == '\r' {
                return;
            }
            if ch == '\t' {
                let empty = !self.line.any && self.word.n == 0;
                if empty || self.line.last_space {
                    return;
                }
                self.commit_word();
                self.push_space(node, start, end, adv, lh);
                self.line.last_space = true;
                self.last_ch = ' ';
                return;
            }
            // Other characters take the normal inline path below.
        }
        if super::is_space(ch) {
            // Collapse runs of whitespace and drop it at the start of a line.
            // "Start of line" means nothing was committed AND no word is
            // pending: the pending word is what the space would follow.
            let empty = !self.line.any && self.word.n == 0;
            if empty || self.line.last_space {
                return;
            }
            self.commit_word();
            // A collapsed newline advances like a space, not like a missing
            // glyph (`char_px('\n')` would give size/2).
            self.push_space(node, start, end, char_px(' ', size), lh);
            self.line.last_space = true;
            self.last_ch = ' ';
            return;
        }
        self.line.last_space = false;
        // A word that starts right after a different inline box gets one space
        // advance: legacy pages separate their inline boxes with a stylesheet
        // margin we cannot load (`<b>Hacker News</b><a>newest</a>`), so gluing
        // the words would read wrong. Text punctuation after a box
        // (`<b>bold</b>,`) keeps its position because only alphanumerics count.
        let here = inline_box(self.dom, self.styles, node);
        let space = char_px(' ', size);
        let glue = ch.is_ascii_alphanumeric() && self.last_ch.is_ascii_alphanumeric();
        // Exactly one gap between two boxes that touch without whitespace: the
        // pending word (if any) is closed first, then the gap is added once.
        // Adding it in both branches below used to give a double gap whenever
        // the previous word was still pending at the boundary.
        let mut gap = false;
        if glue && self.word_box != here && (self.word.n > 0 || here != self.last_box) {
            if self.word.n > 0 {
                self.commit_word();
            }
            gap = true;
        }
        if self.word.n == 0 {
            self.last_box = here;
        }
        self.word_box = here;
        // A real space already on the line (`last_ch == ' '`) keeps the two
        // boxes apart, so only a whitespace-free boundary gets the extra gap.
        if gap && self.line.any && self.line.pen > self.line.x {
            let at = self.line.pen.saturating_add(space);
            self.line.pen = at;
            self.line.last = at;
        }
        self.last_ch = ch;
        self.push_text(node, start, end, adv, lh, st, bg);
        // Break opportunities: after a hyphen and between CJK characters.
        let cp = ch as u32;
        if cp >= 0x2E80 || ch == '-' {
            self.commit_word();
        }
        // `word-break` / `overflow-wrap`: `break-all` may break after any
        // character; `break-word` only when the pending word alone is wider
        // than a whole line, so ordinary words still move to the next line
        // intact. Both are off for `white-space: nowrap` text.
        if st.white != WhiteSpace::NoWrap {
            match st.word_break {
                1 => self.commit_word(),
                2 => {
                    let line_w = self.line.right.saturating_sub(self.line.x);
                    if self.word.w > line_w
                        && self.line.pen.saturating_add(self.word.w) > self.line.right
                    {
                        self.commit_word();
                    }
                }
                _ => {}
            }
        }
    }

    fn push_text(&mut self, node: u16, start: u32, end: u32, adv: i32, lh: i32, st: &Style, bg: u16) {
        if self.word.n >= MAX_CHUNKS {
            self.commit_word();
        }
        if self.word.n == 0 {
            self.word.wrap = st.white != WhiteSpace::NoWrap;
            self.word.w = 0;
            self.word.lh = 0;
        }
        if self.word.n > 0 {
            let i = self.word.n - 1;
            let c = &mut self.word.chunks[i];
            if !c.img
                && c.text.len == 0
                && c.node == node
                && c.bg == bg
                && c.end == start
            {
                c.end = end;
                c.w = c.w.saturating_add(adv);
                if lh > c.lh {
                    c.lh = lh;
                }
                self.word.w = self.word.w.saturating_add(adv);
                if lh > self.word.lh {
                    self.word.lh = lh;
                }
                return;
            }
        }
        if self.word.n < MAX_CHUNKS {
            self.word.chunks[self.word.n] = Chunk {
                node,
                bg,
                start,
                end,
                w: adv,
                lh,
                img: false,
                text: Str::EMPTY,
                gen: 0,
            };
            self.word.n += 1;
        }
        self.word.w = self.word.w.saturating_add(adv);
        if lh > self.word.lh {
            self.word.lh = lh;
        }
    }

    /// Place an atomic `<img>` box in the inline flow.
    fn push_image(&mut self, node: u16) {
        if self.full() {
            return;
        }
        self.commit_word();
        let st = self.styles.get(node);
        let mut avail = (self.line.right - self.line.x).max(1);
        if self.cap > 0 {
            // An inline ancestor with a `max-width` (the classic floated logo
            // container) bounds the box; `width:100%` then means this width.
            avail = avail.min(self.cap);
        }
        let (iw, ih) = image_size(self.dom, self.styles, self.images, node, avail);
        self.line.last_space = false;
        self.word.n = 0;
        self.word.w = iw;
        self.word.lh = ih.max(1);
        self.word.wrap = st.white != WhiteSpace::NoWrap;
        self.word.chunks[0] = Chunk {
            node,
            bg: NIL,
            start: 0,
            end: 0,
            w: iw,
            lh: ih.max(1),
            img: true,
            text: Str::EMPTY,
            gen: 0,
        };
        self.word.n = 1;
        self.commit_word();
    }

    /// Place a form control in the inline flow: one atomic box that wraps like a
    /// word and advances by its box width plus the standard gap.
    fn push_control(&mut self, node: u16) {
        if self.full() {
            return;
        }
        self.commit_word();
        let avail = (self.line.right - self.line.x).max(1);
        let (w, h) = control_size(self.dom, self.styles, node, avail);
        let ctl = self.dom.node(node).ctl as u16;
        // A hidden input is a zero-size fragment and does not move the pen.
        let gap = if ctl == CTL_HIDDEN { 0 } else { CONTROL_GAP };
        let run_w = w.saturating_add(gap);
        self.line.last_space = false;
        self.word.n = 0;
        self.word.w = run_w;
        self.word.lh = h;
        self.word.wrap = true;
        self.word.chunks[0] = Chunk {
            node,
            bg: NIL,
            start: 0,
            end: 0,
            w: run_w,
            lh: h,
            img: true,
            text: Str::EMPTY,
            gen: 0,
        };
        self.word.n = 1;
        self.commit_word();
        self.last_ch = ' ';
        self.last_box = NIL;
        self.word_box = NIL;
    }
}

// ---------------------------------------------------------------------------
// Inline traversal
// ---------------------------------------------------------------------------

/// Nearest inline ancestor of `node` that paints a background, or `NIL`.
/// Intrinsic size of a decoded image, in CSS px: the `<img>` node's `src`
/// matched against an `ImageStore` entry. The engine stores the resolved URL,
/// the DOM keeps the raw one, so the match compares the tail of both strings
/// (they share the file name and usually the whole tail). `None` when the
/// image was not decoded (the box then falls back to the 4:3 placeholder).
fn intrinsic_size(dom: &Dom, images: &ImageStore, node: u16) -> Option<(i32, i32)> {
    let src = dom.text.bytes(dom.node(node).src);
    if src.is_empty() || images.count == 0 {
        return None;
    }
    let mut i = 0usize;
    while i < images.count && i < images.items.len() {
        let img = &images.items[i];
        if img.w > 0 && img.h > 0 {
            let key = dom.text.bytes(img.key);
            if url_tail_eq(src, key) {
                return Some((img.w, img.h));
            }
        }
        i += 1;
    }
    None
}

/// True when the two URL byte strings share a non-trivial tail (`src` and the
/// resolved key may differ in the scheme/host part only).
fn url_tail_eq(a: &[u8], b: &[u8]) -> bool {
    let n = a.len().min(b.len());
    if n < 4 {
        return a == b;
    }
    let mut i = 0usize;
    while i < n {
        if a[a.len() - 1 - i] != b[b.len() - 1 - i] {
            return false;
        }
        i += 1;
    }
    true
}

fn inline_bg(dom: &Dom, styles: &Styles, node: u16) -> u16 {
    let mut n = dom.node(node).parent;
    let mut guard = 0u8;
    while n != NIL && guard < 64 {
        guard += 1;
        let st = styles.get(n);
        if st.bg_alpha != 0 && st.display == Display::Inline {
            return n;
        }
        if is_block(st.display) || st.display == Display::None {
            break;
        }
        n = dom.node(n).parent;
    }
    NIL
}

/// Nearest inline box (inline or inline-block element) around `node`, or `NIL`
/// when the text sits directly in a block.
///
/// Reference browsers often take the gap between an inline box and the text
/// that follows it (`<a>Hacker News</a>new`) from a loaded stylesheet margin.
/// This engine cannot fetch stylesheets, so `Flow::add_char` uses this to keep
/// such neighbours apart.
fn inline_box(dom: &Dom, styles: &Styles, node: u16) -> u16 {
    let mut n = dom.node(node).parent;
    let mut guard = 0u8;
    while n != NIL && guard < 64 {
        guard += 1;
        let st = styles.get(n);
        if st.display == Display::Inline || st.display == Display::InlineBlock {
            return n;
        }
        if is_block(st.display) || st.display == Display::None {
            break;
        }
        n = dom.node(n).parent;
    }
    NIL
}

/// Decode one UTF-8 scalar at `i`, tolerating (and stepping over) bad bytes.
fn decode_utf8(bytes: &[u8], i: usize) -> (char, usize) {
    if i >= bytes.len() {
        return ('\u{FFFD}', 1);
    }
    let b0 = bytes[i];
    if b0 < 0x80 {
        return (b0 as char, 1);
    }
    let n = if b0 & 0xE0 == 0xC0 {
        2
    } else if b0 & 0xF0 == 0xE0 {
        3
    } else if b0 & 0xF8 == 0xF0 {
        4
    } else {
        1
    };
    if n > 1 && i + n <= bytes.len() {
        if let Ok(s) = core::str::from_utf8(&bytes[i..i + n]) {
            if let Some(c) = s.chars().next() {
                return (c, n);
            }
        }
    }
    ('\u{FFFD}', 1)
}

/// Feed one text node into the flow, one character at a time.
fn feed_text(flow: &mut Flow, node: u16, depth: u8) {
    if depth > MAX_DEPTH || flow.full() {
        return;
    }
    let dom = flow.dom;
    let styles = flow.styles;
    let raw = dom.node(node).text;
    let bytes = dom.text.bytes(raw);
    let st = styles.get(node);
    let bg = inline_bg(dom, styles, node);
    let mut i = 0usize;
    let mut guard = 0usize;
    while i < bytes.len() && !flow.full() {
        guard += 1;
        if guard > MAX_NODES {
            break;
        }
        let (ch, step) = decode_utf8(bytes, i);
        let start = i as u32;
        i += step;
        let cp = ch as u32;
        // Drop stray control characters (keep the whitespace ones).
        if cp < 0x20 && ch != '\n' && ch != '\t' && ch != '\r' && ch != '\x0c' {
            continue;
        }
        flow.add_char(ch, node, start, i as u32, &st, bg);
    }
}

/// Feed one inline subtree into the flow. Block boxes met inside an inline
/// run are stacked as blocks after flushing the current line.
fn feed_inline(flow: &mut Flow, node: u16, depth: u8, icb_w: i32, cb_h: i32) {
    if depth > MAX_DEPTH || flow.full() || node == NIL {
        return;
    }
    let dom = flow.dom;
    if (node as usize) >= dom.count {
        return;
    }
    let n = dom.node(node);
    if n.is_text {
        feed_text(flow, node, depth);
        return;
    }
    let styles = flow.styles;
    let st = styles.get(node);
    if st.display == Display::None {
        return;
    }
    if n.ctl != 0 {
        // One painted box: the label is the value / text content, so the
        // children are not laid out as text as well.
        flow.push_control(node);
        return;
    }
    if n.tag == Tag::Br {
        let lh = line_h(&st);
        flow.hard_break(lh, node);
        return;
    }
    // A floated element leaves the inline flow and narrows the lines after it
    // (covers `<img style="float:right">` and floated spans alike).
    if st.float != 0 {
        flow.place_float(node, depth.saturating_add(1), icb_w, cb_h);
        return;
    }
    if n.tag == Tag::Img {
        flow.push_image(node);
        return;
    }
    if st.display == Display::InlineBlock {
        // An inline-block is an inline-level atomic box: `Flow::place_box`
        // lays it out on the current line at its shrink-to-fit width, and the
        // content inside becomes an ordinary block of that width.
        flow.place_box(node, depth.saturating_add(1), icb_w, cb_h, 0);
        return;
    }
    if is_block(st.display) {
        // Block inside an inline run: flush the text, then stack the box.
        flow.flush();
        let mt = st.margin.t.max(0) as i32;
        let mb = st.margin.b.max(0) as i32;
        let ml = st.margin.l.max(0) as i32;
        let mr = st.margin.r.max(0) as i32;
        let avail = (flow.line.right - flow.line.x).max(1);
        let bw = (avail - ml - mr).max(1);
        let bx = flow.line.x.saturating_add(ml);
        let by = flow.y.saturating_add(mt);
        flow.y = by;
        let fbox = FloatBox {
            side: flow.float_side,
            x: flow.float_x,
            w: flow.float_w,
            bottom: flow.float_bottom,
        };
        let bh = layout_block(
            flow.dom,
            flow.styles,
            flow.images,
            flow.frags,
            node,
            bx,
            by,
            bw,
            depth + 1,
            0,
            0,
            0,
            icb_w,
            cb_h,
            fbox,
        );
        flow.y = by.saturating_add(bh).saturating_add(mb);
        flow.wrap_reset();
        return;
    }
    // An inline box with a `max-width` bounds the percentage widths of what it
    // contains (a floated logo container with `img{width:100%}` resolves the
    // image against the cap, not against the whole line).
    let cap = if st.max_width > 0 && !is_block(st.display) {
        let bl = st.border.l.max(0) as i32 + st.border.r.max(0) as i32;
        let bp = st.padding.l.max(0) as i32 + st.padding.r.max(0) as i32;
        (st.max_width as i32).saturating_sub(bl + bp).max(1)
    } else {
        0
    };
    let outer_cap = flow.cap;
    if cap > 0 && (outer_cap <= 0 || cap < outer_cap) {
        flow.cap = cap;
    }
    // Generated content opens the element's inline content.
    feed_gen(flow, node, 1);
    let mut c = n.first;
    let mut guard = 0usize;
    while c != NIL && guard < MAX_ITER && !flow.full() {
        guard += 1;
        if (c as usize) >= dom.count {
            break;
        }
        let next = dom.node(c).next;
        feed_inline(flow, c, depth + 1, icb_w, cb_h);
        c = next;
    }
    flow.cap = outer_cap;
    // The element's `::after` box closes its inline content.
    feed_gen(flow, node, 2);
}

/// Feed the generated content of `node`'s `::before` (`which == 1`) or
/// `::after` (`which == 2`) box into the inline flow.
///
/// The content is laid out as inline text of the element: each whitespace-free
/// token is one unbreakable word and the gaps between tokens advance like a
/// collapsed space, which is what the painter's line frags expect. Block-level
/// pseudo boxes (`display: block`, icon boxes with an empty `content`) are not
/// modelled yet; see the module notes.
fn feed_gen(flow: &mut Flow, node: u16, which: u8) {
    if flow.full() || node == NIL || (node as usize) >= flow.dom.count {
        return;
    }
    let gs = match css::gen_box(flow.dom, flow.styles, node, which) {
        Some(s) => s,
        None => return,
    };
    if gs.content.len == 0 {
        // `content:""` still creates a box. When it has a size the box advances
        // the inline flow and paints its background (icon squares, decorative
        // bullets drawn as boxes); with no size it collapses to nothing.
        let (bw, bh) = gen_box_size(&gs);
        if bw > 0 && bh > 0 {
            let here = inline_box(flow.dom, flow.styles, node);
            if flow.word.n < MAX_CHUNKS {
                flow.word.chunks[flow.word.n] = Chunk {
                    node,
                    bg: NIL,
                    start: 0,
                    end: 0,
                    w: bw,
                    lh: bh,
                    img: false,
                    text: Str::EMPTY,
                    gen: which,
                };
                flow.word.n += 1;
            }
            flow.word.w = flow.word.w.saturating_add(bw);
            if bh > flow.word.lh {
                flow.word.lh = bh;
            }
            // One box is one word: it never breaks internally.
            flow.commit_word();
            flow.last_box = here;
            flow.word_box = here;
        }
        return;
    }
    let content = gs.content;
    let size = if gs.font_size > 0 {
        gs.font_size as i32
    } else {
        16
    };
    let lh = line_h(&gs);
    let st = flow.styles.get(node);
    let bytes = css::grid_text(flow.dom, content);
    let here = inline_box(flow.dom, flow.styles, node);
    let mut i = 0usize;
    let mut guard = 0usize;
    while i < bytes.len() && guard < MAX_ITER && !flow.full() {
        guard += 1;
        if is_gen_space(bytes[i]) {
            // Collapse a run of generated spaces to one advance; leading
            // space stays invisible.
            i += 1;
            while i < bytes.len() && is_gen_space(bytes[i]) {
                i += 1;
            }
            if flow.line.any || flow.word.n > 0 {
                flow.commit_word();
                if !flow.line.last_space {
                    flow.push_space(node, 0, 0, char_px(' ', size), lh);
                    flow.line.last_space = true;
                    flow.last_ch = ' ';
                }
            }
            continue;
        }
        let s = i;
        while i < bytes.len() && !is_gen_space(bytes[i]) {
            i += 1;
        }
        let w = gen_width_px(flow.dom, content, s as u32, i as u32, size);
        if flow.word.n == 0 {
            flow.word.wrap = st.white != WhiteSpace::NoWrap;
            flow.word.w = 0;
            flow.word.lh = 0;
        }
        if flow.word.n < MAX_CHUNKS {
            flow.word.chunks[flow.word.n] = Chunk {
                node,
                bg: NIL,
                start: s as u32,
                end: i as u32,
                w,
                lh,
                img: false,
                text: content,
                gen: 0,
            };
            flow.word.n += 1;
        }
        flow.word.w = flow.word.w.saturating_add(w);
        if lh > flow.word.lh {
            flow.word.lh = lh;
        }
        // One generated token never breaks internally: commit it as a word.
        flow.commit_word();
        let (last, _) = decode_utf8(&bytes[s..i], 0);
        flow.last_ch = last;
        flow.last_box = here;
        flow.word_box = here;
    }
}

/// Whitespace inside generated content: ASCII space, tab, newline and CR.
fn is_gen_space(b: u8) -> bool {
    b == b' ' || b == b'\t' || b == b'\n' || b == b'\r'
}

/// Margin box of an empty-content generated box: the declared width/height plus
/// padding, border and margin. Percentages are ignored (v1), like block widths.
fn gen_box_size(gs: &Style) -> (i32, i32) {
    let bw = (gs.width as i32)
        .saturating_add(gs.padding.l as i32)
        .saturating_add(gs.padding.r as i32)
        .saturating_add(gs.border.l as i32)
        .saturating_add(gs.border.r as i32)
        .saturating_add(gs.margin.l as i32)
        .saturating_add(gs.margin.r as i32);
    let bh = (gs.height as i32)
        .saturating_add(gs.padding.t as i32)
        .saturating_add(gs.padding.b as i32)
        .saturating_add(gs.border.t as i32)
        .saturating_add(gs.border.b as i32)
        .saturating_add(gs.margin.t as i32)
        .saturating_add(gs.margin.b as i32);
    (bw.max(0), bh.max(0))
}

impl<'a> Flow<'a> {
    fn wrap_reset(&mut self) {
        self.line.last_space = false;
        self.word.n = 0;
        self.word.w = 0;
        self.word.lh = 0;
        self.word.wrap = true;
    }
}

// ---------------------------------------------------------------------------
// Block layout
// ---------------------------------------------------------------------------

/// Lay out the children of `parent` inside `(x, y, width)` and return the
/// content bottom (the last box bottom, plus the last bottom margin).
/// Align the items of one wrapped flex line vertically.
///
/// `items` holds `(node, first, end)` fragment ranges, `line_top`/`line_h` the
/// line box. `align` is `Style.align_items`: 0 stretch (the item's own
/// background/border grows to the line height), 1 start / 4 baseline (no
/// movement), 2 centre, 3 end. A wrapped row's items are laid out as inline
/// boxes, so moving them means shifting their fragments inside the line.
fn flex_align_line(
    frags: &mut FragList,
    items: &[(u16, usize, usize)],
    n: usize,
    line_top: i32,
    line_h: i32,
    align: u8,
) {
    if line_h <= 0 {
        return;
    }
    let mut k = 0usize;
    while k < n {
        let (node, first, end) = items[k];
        let mut top = i32::MAX;
        let mut bottom = i32::MIN;
        let mut j = first;
        while j < end && j < frags.count {
            let r = frags.items[j].rect;
            if r.h > 0 {
                top = top.min(r.y);
                bottom = bottom.max(r.y.saturating_add(r.h));
            }
            j += 1;
        }
        if top != i32::MAX {
            let item_h = (bottom - top).max(0);
            if align == 0 {
                // stretch: the box background/border reaches the line bottom.
                if item_h < line_h {
                    let mut j2 = first;
                    while j2 < end && j2 < frags.count {
                        let f = &mut frags.items[j2];
                        if (f.kind == FragKind::Bg || f.kind == FragKind::Border) && f.node == node {
                            let want = line_top
                                .saturating_add(line_h)
                                .saturating_sub(f.rect.y)
                                .max(f.rect.h);
                            f.rect.h = want;
                        }
                        j2 += 1;
                    }
                }
            } else if align == 2 || align == 3 {
                let want_top = if align == 2 {
                    line_top.saturating_add((line_h - item_h) / 2)
                } else {
                    line_top.saturating_add(line_h - item_h)
                };
                let dy = want_top.saturating_sub(top);
                if dy != 0 {
                    shift_frags(frags, first, dy);
                    // `shift_frags` shifts up to the end of the list; put the
                    // following fragments back where they were.
                    let mut j2 = end;
                    while j2 < frags.count {
                        frags.items[j2].rect.y = frags.items[j2].rect.y.saturating_sub(dy);
                        j2 += 1;
                    }
                }
            }
        }
        k += 1;
    }
}

/// Lay out a `<details>` element: the disclosure triangle plus the first
/// `<summary>`, and the rest of the content only when the element is open.
///
/// The state comes from `Node.open` (filled by html.rs from the attribute), so
/// this does not depend on the UA display of the tags. A closed element lays
/// out nothing after its first summary. Returns the content height.
fn layout_details(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    frags: &mut FragList,
    parent: u16,
    x: i32,
    y: i32,
    width: i32,
    depth: u8,
    icb_w: i32,
) -> i32 {
    const INDENT: i32 = 14;
    if depth > MAX_DEPTH {
        return 0;
    }
    let open = dom.node(parent).open;
    let mut cy = y;
    let mut last_mb = 0i32;
    let mut saw_block = false;
    let mut seen = false;
    let mut c = dom.node(parent).first;
    let mut g = 0usize;
    while c != NIL && g < 64 && (c as usize) < dom.count {
        g += 1;
        let cn = dom.node(c);
        let next = cn.next;
        let cst = styles.get(c);
        if !cn.is_text && cst.display != Display::None {
            let is_summary = cn.tag == Tag::Summary && !seen;
            if !open && seen {
                // Collapsed: everything after the first summary is hidden.
                c = next;
                continue;
            }
            if cn.tag == Tag::Summary && seen {
                // A second summary behaves like ordinary content.
            }
            if is_summary {
                seen = true;
            }
            let mt = cst.margin.t.max(0) as i32;
            let mb = cst.margin.b.max(0) as i32;
            let gap = if saw_block { last_mb.max(mt) } else { mt };
            cy = cy.saturating_add(gap);
            let ind = if is_summary { INDENT } else { 0 };
            let cw = (width - ind).max(1);
            let h = layout_block(
                dom,
                styles,
                images,
                frags,
                c,
                x.saturating_add(ind),
                cy,
                cw,
                depth.saturating_add(1),
                0,
                0,
                0,
                icb_w,
                CB_H_INDEFINITE,
                FloatBox::NONE,
            );
            if is_summary {
                // The triangle paints over the summary's left edge.
                let lh = line_h(&cst);
                let ty = cy.saturating_add((lh.saturating_sub(10) / 2).max(0));
                frags.push(Frag {
                    rect: Rect {
                        x,
                        y: ty,
                        w: 6,
                        h: 10,
                    },
                    kind: FragKind::Marker,
                    node: c,
                    text: Str::EMPTY,
                    img: if open {
                        MARKER_CHEVRON_DOWN
                    } else {
                        MARKER_CHEVRON_RIGHT
                    },
                    line_start: true,
                });
            }
            cy = cy.saturating_add(h);
            last_mb = mb;
            saw_block = true;
        }
        c = next;
    }
    if saw_block {
        cy = cy.saturating_add(last_mb);
    }
    cy.saturating_sub(y).max(0)
}

fn layout_children(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    frags: &mut FragList,
    parent: u16,
    x: i32,
    y: i32,
    width: i32,
    depth: u8,
    icb_w: i32,
    cb_h: i32,
    flt: FloatBox,
) -> i32 {
    if depth > MAX_DEPTH || parent == NIL || (parent as usize) >= dom.count {
        return y;
    }
    let pst = styles.get(parent);
    let width = width.max(1);
    // `<details>` has its own child order rules (triangle + collapsed body), so
    // it does not go through the normal block/inline walk.
    if dom.node(parent).tag == Tag::Details {
        return y.saturating_add(layout_details(
            dom, styles, images, frags, parent, x, y, width, depth, icb_w,
        ));
    }
    let right = x.saturating_add(width);
    let mut flow = Flow::new(dom, styles, images, frags, x, right, y, pst.align);
    // A float from the enclosing block narrows this block's lines.
    flow.float_side = flt.side;
    flow.float_x = flt.x;
    flow.float_w = flt.w;
    flow.float_bottom = flt.bottom;
    flow.begin_line();
    // Generated content opens the box, before any child box is placed.
    feed_gen(&mut flow, parent, 1);
    // A flex row (`display: flex` with the row direction) packs its direct
    // children as inline-level boxes on one line. When they all fit,
    // `justify-content` shifts the packed row: 1 centres it, 2 pushes it to the
    // end. Wrapped rows are not shifted.
    let flex_row = pst.flex == 1;
    // `flex-wrap: wrap` (1) and `wrap-reverse` (2) keep every item at its base
    // size and start a new line when the row is full. `nowrap` shrinks the
    // items instead (see the sizing block below). `wrap-reverse` is laid out
    // like `wrap`: the line order is not reversed (documented gap).
    let flex_wrap = flex_row && pst.flex_wrap != 0;
    if flex_row && pst.justify != 0 {
        let mut row_w = 0i32;
        let mut c = dom.node(parent).first;
        let mut g = 0usize;
        while c != NIL && g < MAX_ITER && (c as usize) < dom.count {
            g += 1;
            let cn = dom.node(c);
            let cst = styles.get(c);
            if cn.is_text || cst.display != Display::None {
                let mut m = Measure::new();
                if cn.is_text {
                    measure_leaf(dom, styles, c, &mut m);
                } else {
                    measure_box(dom, styles, c, 0, 0, &mut m);
                }
                let (mx, _mn) = m.finish();
                // The packed width is what `place_box` will consume: the
                // shrink-to-fit content, the box's own padding and border, and
                // the horizontal margins.
                let cedge = cst.padding.l.max(0) as i32
                    + cst.padding.r.max(0) as i32
                    + cst.border.l.max(0) as i32
                    + cst.border.r.max(0) as i32;
                row_w = row_w
                    .saturating_add(mx)
                    .saturating_add(cedge)
                    .saturating_add(cst.margin.l.max(0) as i32)
                    .saturating_add(cst.margin.r.max(0) as i32);
            }
            c = cn.next;
        }
        if row_w > 0 && row_w < width {
            let off = match pst.justify {
                2 => width - row_w,
                1 => (width - row_w) / 2,
                _ => 0,
            };
            flow.base_x = x.saturating_add(off);
            flow.begin_line();
        }
    }
    // Flex row sizing. A CSS flex container does not wrap by default
    // (`flex-wrap: nowrap`), so its items share the row: when their
    // max-content widths do not fit, they are scaled down until the row fits
    // and stay on one line. `flex_box` holds each item's border-box width and
    // `flex_idx` walks it in the child loop below.
    let mut flex_box = [0i32; MAX_FLEX];
    let mut flex_grow = [0i32; MAX_FLEX];
    let mut flex_n = 0usize;
    // Extra space injected by `justify-content: space-between/around/evenly`
    // (justify 3/4/5): `flex_lead` pads the row start and `flex_gap` goes
    // between items.
    let mut flex_gap = 0i32;
    let mut flex_lead = 0i32;
    if flex_row {
        let mut c = dom.node(parent).first;
        let mut g = 0usize;
        let mut total = 0i32;
        while c != NIL && g < MAX_ITER && flex_n < MAX_FLEX && (c as usize) < dom.count {
            g += 1;
            let cn = dom.node(c);
            let cst = styles.get(c);
            if !cn.is_text
                && cst.display != Display::None
                && (cst.float == 0 || flex_row)
                && !is_out_of_flow(&cst)
            {
                let cedge = cst.padding.l.max(0) as i32
                    + cst.padding.r.max(0) as i32
                    + cst.border.l.max(0) as i32
                    + cst.border.r.max(0) as i32;
                let mut m = Measure::new();
                measure_box(dom, styles, c, 0, 0, &mut m);
                let (cmax, cmin) = m.finish();
                // The item's own explicit width counts too: a flex child with
                // `width:20px` and no content (a mask glyph span) is 20 px wide,
                // not 1. `measure_box` only walks its children.
                let mut own = if cst.flex_basis > 0 {
                    cst.flex_basis as i32
                } else if cst.flex_basis < 0 {
                    // css.rs stores a percentage basis as `-percent` because
                    // only layout knows the container's content width.
                    (width.saturating_mul(-(cst.flex_basis as i32)) / 100).max(0)
                } else if cst.width > 0 {
                    cst.width as i32
                } else if cst.width_pct > 0 {
                    (width.saturating_mul(cst.width_pct.min(100) as i32)) / 100
                } else {
                    0
                };
                own = own.max(0);
                // An explicit width (px or percentage) fixes the base size:
                // the item is laid out at that width even when its content is
                // wider. Only an auto item uses its max-content pref width.
                // Without this a `width:50%` column whose content holds a
                // 1024 px image became 1075 px wide and the row shrank both
                // columns to their min-content widths (debian.org's hero).
                let box_w = if own > 0 {
                    own.saturating_add(cedge).max(1)
                } else {
                    cmax.max(cmin).saturating_add(cedge).max(1)
                };
                flex_box[flex_n] = box_w;
                flex_grow[flex_n] = cst.flex_grow.max(0) as i32;
                total = total
                    .saturating_add(box_w)
                    .saturating_add(cst.margin.l.max(0) as i32)
                    .saturating_add(cst.margin.r.max(0) as i32);
                flex_n += 1;
            }
            c = cn.next;
        }
        if flex_n > 1 && total > width && !flex_wrap {
            // `nowrap` cannot wrap, so shrink the items in proportion to their
            // max-content widths until the row fits. A wrapping row keeps the
            // base sizes and breaks instead.
            let mut budget = width.max(1);
            let mut left = total;
            for k in 0..flex_n {
                if k + 1 == flex_n {
                    flex_box[k] = budget.max(1);
                } else {
                    let share =
                        ((budget as i64 * flex_box[k] as i64) / left.max(1) as i64) as i32;
                    flex_box[k] = share.clamp(1, flex_box[k]);
                    budget = budget.saturating_sub(flex_box[k]);
                    left = left.saturating_sub(flex_box[k]);
                }
            }
        }
        // `flex-grow`: a row that its items do not fill hands the free space to
        // the items that ask for it, in proportion to their grow factors (CSS
        // `flex: 1`, `flex: 2`). Without this a single `flex: 1` column stayed
        // at its declared `width: 50%` and left the rest of the row empty
        // (debian.org's news column squeezed its text into a ~60 px strip).
        let mut grow_total = 0i32;
        for k in 0..flex_n {
            grow_total = grow_total.saturating_add(flex_grow[k]);
        }
        if grow_total > 0 && total < width {
            let free = width.saturating_sub(total);
            let mut given = 0i32;
            let mut last = 0usize;
            for k in 0..flex_n {
                if flex_grow[k] > 0 {
                    let share =
                        ((free as i64 * flex_grow[k] as i64) / grow_total as i64) as i32;
                    flex_box[k] = flex_box[k].saturating_add(share.max(0));
                    given = given.saturating_add(share.max(0));
                    last = k;
                }
            }
            if given < free {
                flex_box[last] = flex_box[last].saturating_add(free - given);
            }
            total = width;
        }
        // `justify-content: space-between/around/evenly` spreads the free
        // space across the row instead of shifting the packed line.
        if flex_n > 0 && total < width {
            let free = width.saturating_sub(total);
            let n = flex_n as i32;
            match pst.justify {
                3 if flex_n > 1 => flex_gap = free / (n - 1),
                4 => {
                    flex_gap = free / n;
                    flex_lead = flex_gap / 2;
                }
                5 => {
                    flex_gap = free / (n + 1);
                    flex_lead = flex_gap;
                }
                _ => {}
            }
        }
    }
    let mut flex_idx = 0usize;
    // Per-line bookkeeping for a wrapping flex row: each line's items are
    // recorded as fragment ranges so `flex_align_line` can align them once the
    // line height is known (which is when the next line starts or the row
    // ends).
    let mut fitems = [(NIL, 0usize, 0usize); MAX_FLEX];
    let mut fitems_n = 0usize;
    let mut fitems_top = flow.y;
    // Markers follow the list's own style (`list == 0` means none).
    let parent_pad_l = pst.padding.l.max(0) as i32;
    let mut li_index = 0i32;
    let mut child = dom.node(parent).first;
    let mut guard = 0usize;
    let mut last_mb = 0i32;
    let mut saw_block = false;
    // Out-of-flow children are remembered with their static position and laid
    // out after the normal flow so they paint on top of it. Besides the static
    // position we keep this container's content box: it is the containing
    // block of `position: absolute` children when the container is positioned.
    // SAFETY: single-threaded GUI; this is the stack top for this container.
    let out_start = unsafe { OUT_N };
    // The float that currently narrows this block's boxes and lines.
    let mut float_side = flt.side;
    let mut float_x = flt.x;
    let mut float_w = flt.w;
    let mut float_bottom = flt.bottom;
    let container_y = y;
    while child != NIL && guard < MAX_ITER {
        guard += 1;
        if (child as usize) >= dom.count {
            break;
        }
        let next = dom.node(child).next;
        let node = dom.node(child);
        let is_text = node.is_text;
        let tag = node.tag;
        let st = styles.get(child);
        let disp = if is_text { Display::Inline } else { st.display };
        if disp != Display::None {
            // Out-of-flow boxes (absolute/fixed) leave the normal
            // sequence whatever their display is: they add no height, no
            // margins and no margin gap, so siblings below them move up. They
            // are blockified, laid out at their static position and emitted
            // after the normal flow of this container.
            if !is_text && is_out_of_flow(&st) {
                let ml = st.margin.l.max(0) as i32;
                let _ = out_push(
                    child,
                    x.saturating_add(ml),
                    flow.y,
                    (width - ml).max(1),
                    x,
                    container_y,
                    width,
                    pst.position != 0,
                );
                child = next;
                continue;
            }
            // Floats also leave the normal flow, but they narrow the lines and
            // block boxes that follow them. Placing one ends the current line,
            // because a float starts at the top of the next line box.
            if !is_text && st.float != 0 && !flex_row {
                if flow.place_float(child, depth + 1, icb_w, cb_h) {
                    float_side = flow.float_side;
                    float_x = flow.float_x;
                    float_w = flow.float_w;
                    float_bottom = flow.float_bottom;
                }
                child = next;
                continue;
            }
            // Consecutive `display: table-cell` siblings with no row wrapper
            // form an implicit row, exactly like the cells of a `<tr>`.
            if !is_text && disp == Display::TableCell {
                let mut list = [NIL; MAX_TCOLS];
                let mut n_cells = 0usize;
                let mut c = child;
                let mut g = 0usize;
                while c != NIL && n_cells < MAX_TCOLS && g < MAX_ITER {
                    g += 1;
                    let cn = dom.node(c);
                    if cn.is_text || styles.get(c).display != Display::TableCell {
                        break;
                    }
                    list[n_cells] = c;
                    n_cells += 1;
                    c = cn.next;
                }
                if n_cells > 0 {
                    flow.flush();
                    let mt = st.margin.t.max(0) as i32;
                    let gap = if saw_block { last_mb.max(mt) } else { mt };
                    flow.y = flow.y.saturating_add(gap);
                    let h = layout_anon_rows(
                        dom,
                        styles,
                        images,
                        flow.frags,
                        &list[..n_cells],
                        x,
                        flow.y,
                        width,
                        depth + 1,
                        icb_w,
                    );
                    flow.y = flow.y.saturating_add(h);
                    last_mb = 0;
                    saw_block = true;
                    child = c;
                    continue;
                }
            }
            // A flex row places its direct children as inline-level boxes on
            // the current line, so the row wraps like text when it is full.
            // Images and controls keep their own fragment kinds instead of
            // becoming empty block boxes.
            if flex_row && !is_text {
                let cn = dom.node(child);
                // Spread the free space of `space-between/around/evenly`
                // between items (a lead-in pad before the first one).
                if flex_idx == 0 {
                    if flex_lead > 0 {
                        flow.line.pen = flow.line.pen.saturating_add(flex_lead);
                    }
                } else if flex_gap > 0 {
                    flow.line.pen = flow.line.pen.saturating_add(flex_gap);
                }
                let mut fw = 0i32;
                if flex_idx < flex_n {
                    fw = flex_box[flex_idx];
                }
                flex_idx += 1;
                let line_before = flow.y;
                let item_first = flow.frags.count;
                if cn.tag == Tag::Img {
                    flow.push_image(child);
                } else if cn.tag == Tag::Br {
                    flow.flush();
                } else if cn.ctl != 0 {
                    flow.push_control(child);
                } else {
                    flow.place_box(child, depth + 1, icb_w, cb_h, fw);
                }
                if flex_wrap {
                    // A box that no longer fits behind the pen started a new
                    // line, so the previous line is complete: align it before
                    // this item joins the new one.
                    if flow.y > line_before && fitems_n > 0 {
                        // `flow.y` is now the top of the new line, so the
                        // finished line's height is the difference.
                        flex_align_line(
                            flow.frags,
                            &fitems,
                            fitems_n,
                            fitems_top,
                            flow.y.saturating_sub(fitems_top),
                            pst.align_items,
                        );
                        fitems_n = 0;
                    }
                    if fitems_n == 0 {
                        fitems_top = flow.y;
                    }
                    if fitems_n < MAX_FLEX {
                        fitems[fitems_n] = (child, item_first, flow.frags.count.min(MAX_FRAGS));
                        fitems_n += 1;
                    }
                }
                child = next;
                continue;
            }
            if is_block(disp) {
                flow.flush();
                if flow.full() {
                    break;
                }
                let mt = st.margin.t.max(0) as i32;
                let mb = st.margin.b.max(0) as i32;
                let ml = st.margin.l.max(0) as i32;
                let mr = st.margin.r.max(0) as i32;
                // A block that starts while a float is still in force. A plain
                // (unpainted) block keeps its full-width box and the float is
                // passed down so its own lines wrap beside it and regain the
                // full width once the float's bottom edge is passed. A block
                // that paints has to sit beside the float instead, because its
                // background would otherwise be drawn over the floated box.
                if float_side != 0 && flow.y >= float_bottom {
                    float_side = 0;
                }
                // `clear` drops the box below the float it names (`clear: both`
                // clears either side), including a float that was placed inside
                // an earlier block: the page-wide register holds the bottom of
                // the last float anywhere on the page.
                if st.clear != 0 {
                    let mut target = flow.y;
                    if float_side != 0 && flow.y < float_bottom {
                        let local = match st.clear {
                            1 => float_side == 1,
                            2 => float_side == 2,
                            _ => true,
                        };
                        if local {
                            target = target.max(float_bottom);
                            float_side = 0;
                        }
                    }
                    // SAFETY: single-threaded GUI; the register is consumed.
                    let page = unsafe { CLEAR_BOTTOM };
                    target = target.max(page);
                    if target > flow.y {
                        flow.y = target;
                    }
                    unsafe {
                        CLEAR_BOTTOM = 0;
                    }
                }
                let paints = st.bg != 0
                    || st.bg_alpha != 0
                    || st.border.t > 0
                    || st.border.r > 0
                    || st.border.b > 0
                    || st.border.l > 0;
                // A block box keeps the full width of its containing block even
                // when it starts next to a float: CSS only shortens the line
                // boxes, and the float's own fragments paint above the block's
                // background (the painter emits floats after in-flow content).
                // Shrinking the box here used to keep a background from running
                // under a float, but it also narrowed every descendant box, so a
                // 300 px float could squeeze an article into a 118 px column.
                let _ = (paints, float_side, flow.y, float_bottom, float_x, float_w);
                let (bx0, bw0) = (x, width);
                // Collapse adjacent vertical margins (simple max form).
                let gap = if saw_block { last_mb.max(mt) } else { mt };
                flow.y = flow.y.saturating_add(gap);
                let bw = (bw0 - ml - mr).max(1);
                let bx = bx0.saturating_add(ml);
                if tag == Tag::Hr {
                    let rect = Rect {
                        x: bx,
                        y: flow.y,
                        w: bw,
                        h: 1,
                    };
                    flow.push(Frag {
                        rect,
                        kind: FragKind::Hr,
                        node: child,
                        text: Str::EMPTY,
                        img: 0,
                        line_start: true,
                    });
                    flow.y = flow.y.saturating_add(1);
                } else {
                    let mut marker = 0u8;
                    let mut marker_index = 0i32;
                    // `list-style-type: none` arrives as `list == 0` on the
                    // item (css.rs copies the container's value down), and a
                    // browser draws no marker at all in that case. The other
                    // codes follow css.rs: 1 disc, 2 decimal, 3 circle,
                    // 4 square, 5 low-roman, 6 up-roman, 7 low-alpha, 8
                    // up-alpha; anything else falls back to a disc.
                    if disp == Display::ListItem && st.list != 0 {
                        marker = st.list.clamp(1, 8);
                        li_index = li_index.saturating_add(1);
                        if marker == 2 || marker >= 5 {
                            marker_index = li_index;
                        }
                    }
                    // The parent list's own padding already opens the gutter,
                    // so only the surplus of `indent` is added.
                    let indent_extra = if marker != 0 {
                        (st.indent.max(0) as i32 - parent_pad_l).max(0)
                    } else {
                        0
                    };
                    let by = flow.y;
                    let float_gen1 = unsafe { FLOAT_GEN };
                    let bh = if disp == Display::TableRow {
                        // A row written with table display outside a real
                        // `<table>` (flex/grid headers): cells side by side.
                        layout_row(
                            dom,
                            styles,
                            images,
                            flow.frags,
                            child,
                            bx,
                            by,
                            bw,
                            depth + 1,
                            icb_w,
                        )
                    } else {
                        // A block whose box was already narrowed to sit beside
                        // the float must not narrow its lines a second time,
                        // so it gets no float context of its own.
                        let child_flt = if paints && flow.y < float_bottom {
                            FloatBox::NONE
                        } else {
                            FloatBox {
                                side: float_side,
                                x: float_x,
                                w: float_w,
                                bottom: float_bottom,
                            }
                        };
                        layout_block(
                        dom,
                        styles,
                        images,
                        flow.frags,
                        child,
                        bx,
                        by,
                        bw,
                        depth + 1,
                        marker,
                        marker_index,
                        indent_extra,
                        icb_w,
                        cb_h,
                        child_flt,
                    )
                    };
                    flow.y = by.saturating_add(bh);
                    // A float produced inside a child block that does not
                    // establish its own formatting context belongs to this
                    // flow: the following lines narrow beside it instead of
                    // painting over it (a browser scopes a float to the
                    // nearest block that establishes a formatting context,
                    // which is usually this one). A child that does establish
                    // one already covered the float with its auto height.
                    unsafe {
                        if FLOAT_GEN != float_gen1
                            && !establishes_bfc(&st)
                            && FLOAT_REG_SIDE != 0
                            && FLOAT_REG_BOTTOM > flow.y
                        {
                            flow.float_side = FLOAT_REG_SIDE;
                            flow.float_x = FLOAT_REG_X;
                            flow.float_w = FLOAT_REG_W;
                            flow.float_bottom = FLOAT_REG_BOTTOM;
                            flow.begin_line();
                            float_side = FLOAT_REG_SIDE;
                            float_x = FLOAT_REG_X;
                            float_w = FLOAT_REG_W;
                            float_bottom = FLOAT_REG_BOTTOM;
                        }
                    }
                }
                last_mb = mb;
                saw_block = true;
            } else {
                // Inline content after a block starts below its bottom margin.
                if saw_block {
                    flow.y = flow.y.saturating_add(last_mb);
                    last_mb = 0;
                    saw_block = false;
                }
                feed_inline(&mut flow, child, depth + 1, icb_w, cb_h);
            }
        }
        child = next;
    }
    // Align the last line of a wrapping flex row: it may still be open (its
    // height is `flow.line.h`) or already flushed.
    if flex_wrap && fitems_n > 0 {
        let last_h = if flow.line.any {
            flow.line.h
        } else {
            flow.y.saturating_sub(fitems_top)
        };
        flex_align_line(
            flow.frags,
            &fitems,
            fitems_n,
            fitems_top,
            last_h,
            pst.align_items,
        );
    }
    // Generated content closes the box, after the last child fragment.
    feed_gen(&mut flow, parent, 2);
    flow.finish(line_h(&pst), parent);
    let flow_y = flow.y;
    drop(flow);
    // Second pass: out-of-flow boxes of this container are emitted after its
    // normal flow (so they paint above it) and are still trimmed by the
    // fragment capacity.
    // SAFETY: single-threaded GUI; this container's deferrals end here.
    let out_end = unsafe { OUT_N };
    for k in out_start..out_end {
        let ob = out_at(k);
        if ob.node == NIL {
            continue;
        }
        let ost = styles.get(ob.node);
        // The containing block: the viewport (the initial containing block,
        // whose origin is the content rect's top-left and whose width is the
        // content width) for `fixed`, the nearest positioned ancestor for
        // `absolute` (approximated by this container when it is positioned) and
        // the viewport again when no ancestor is positioned.
        let (cbx, cby, cbw) = if ost.position == 3 || !ob.positioned {
            (0, 0, icb_w.max(1))
        } else {
            (ob.cx, ob.cy, ob.cw.max(1))
        };
        let (mut ox, mut oy, ow) = out_box(&ost, cbx, cby, cbw, 0, ob.w);
        // A `bottom`-anchored fixed box needs the viewport height, which the
        // entry point does not receive yet; keep such a box at its static
        // position instead of letting it resolve to a negative row (which
        // would put it off the top of the screen).
        if ost.position == 3 && ost.height > 0 && (ost.inset_auto & 0b0101) == 0b0001 {
            oy = ob.y;
        }
        // Without horizontal insets the box keeps its static position; the
        // same goes vertically (inset bits: 0 top, 1 right, 2 bottom,
        // 3 left).
        if ost.inset_auto & 0b1010 == 0b1010 {
            ox = ob.x;
        }
        if ost.inset_auto & 0b0101 == 0b0101 {
            oy = ob.y;
        }
        // SAFETY: single-threaded GUI; an out-of-flow box is its own
        // formatting context for `clear` purposes.
        unsafe {
            CLEAR_BOTTOM = 0;
        }
        let _ = layout_block(
            dom,
            styles,
            images,
            frags,
            ob.node,
            ox,
            oy,
            ow,
            depth + 1,
            0,
            0,
            0,
            icb_w,
            CB_H_INDEFINITE,
            FloatBox::NONE,
        );
    }
    out_truncate(out_start);
    let bottom = flow_y;
    if saw_block {
        bottom.saturating_add(last_mb)
    } else {
        bottom
    }
}

/// Lay out one block box whose border box is `(x, y, width)` and return the
/// border-box height (margins are handled by the caller).
#[allow(clippy::too_many_arguments)]
fn layout_block(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    frags: &mut FragList,
    node: u16,
    x: i32,
    y: i32,
    width: i32,
    depth: u8,
    marker: u8,
    marker_index: i32,
    indent_extra: i32,
    icb_w: i32,
    cb_h: i32,
    flt: FloatBox,
) -> i32 {
    if depth > MAX_DEPTH || (node as usize) >= dom.count {
        return 0;
    }
    if dom.node(node).ctl != 0 {
        // A control is one painted box even when author CSS makes it a block:
        // no background/border fragments of its own, no children.
        let (w, h) = control_size(dom, styles, node, width.max(1));
        if frags.count < MAX_FRAGS {
            frags.push(field_frag(dom, node, Rect { x, y, w, h }, true));
        }
        return h.max(1);
    }
    let st = styles.get(node);
    let bt = st.border.t.max(0) as i32;
    let brw = st.border.r.max(0) as i32;
    let bb = st.border.b.max(0) as i32;
    let bl = st.border.l.max(0) as i32;
    let mut pt = st.padding.t.max(0) as i32;
    let mut pr = st.padding.r.max(0) as i32;
    let mut pb = st.padding.b.max(0) as i32;
    let mut pl = st.padding.l.max(0) as i32;
    let avail = width.max(1);
    // Percentage padding resolves against the CONTAINING BLOCK WIDTH for all
    // four sides (CSS 2.1 8.4), which is what makes `height: 0; padding-top:
    // 56.25%` an aspect box. Values arrive in hundredths of that width and are
    // added to this box's padding only (never written back into `Style`).
    if st.padding_pct[0] > 0 {
        pt = pt.saturating_add(((avail as i64) * (st.padding_pct[0] as i64) / 10000) as i32);
    }
    if st.padding_pct[1] > 0 {
        pr = pr.saturating_add(((avail as i64) * (st.padding_pct[1] as i64) / 10000) as i32);
    }
    if st.padding_pct[2] > 0 {
        pb = pb.saturating_add(((avail as i64) * (st.padding_pct[2] as i64) / 10000) as i32);
    }
    if st.padding_pct[3] > 0 {
        pl = pl.saturating_add(((avail as i64) * (st.padding_pct[3] as i64) / 10000) as i32);
    }
    let shift = indent_extra.max(0);
    // Used width: an explicit `width`, else a percentage of the containing
    // block (`width="85%"`), else the containing block itself; then clamped by
    // `min-width` / `max-width` (all already in px).
    //
    // Widths are always the BORDER box here (so `box-sizing: border-box` is
    // what the engine does everywhere and the flag is a no-op); author CSS that
    // asks for `content-box` therefore gets a slightly narrower box than a
    // browser rather than every page growing by its own padding.
    // A table cell's border-box width was already resolved by the column
    // solver (`table_columns`), which also consumed the declared `width` and
    // `width: <pct>`; applying them again would shrink the cell inside its own
    // column (a `width: 30%` cell came out at 30% of 30%).
    // A flex item's outer width was already resolved by the row (the
    // pre-pass in `layout_children`); `place_box` passes it as `avail` and
    // records the node in `WIDTH_FIXED` so the percentage declared on the
    // item is not applied a second time (debian.org's `width:50%`
    // columns came out at 25% before this).
    // SAFETY: single-threaded GUI, read only while that one call is running.
    let width_fixed = unsafe { WIDTH_FIXED } == node;
    let cell_box = dom.node(node).tag == Tag::Td
        || dom.node(node).tag == Tag::Th
        || st.display == Display::TableCell;
    let mut used_w = if cell_box || width_fixed {
        avail
    } else if st.width > 0 {
        st.width as i32
    } else if st.width_pct > 0 {
        (((avail as i64) * (st.width_pct.clamp(0, 100) as i64)) / 100) as i32
    } else {
        avail
    };
    if st.min_width > 0 {
        used_w = used_w.max(st.min_width as i32);
    }
    if st.max_width > 0 {
        used_w = used_w.min(st.max_width as i32);
    }
    if st.max_width_pct > 0 {
        // `max-width: <pct>` resolves against the containing block width.
        used_w = used_w.min((avail.saturating_mul(st.max_width_pct.min(100) as i32)) / 100);
    }
    // A table without an explicit width shrinks to the width of its columns
    // (`display: table`), so its border box lines up with the cells instead of
    // spanning the container. A percentage width is kept as it is.
    let auto_w = st.width <= 0 && st.width_pct <= 0;
    if auto_w && dom.node(node).tag == Tag::Table {
        let sp = table_spacing(dom, styles, node);
        let inner = (used_w - bl - brw - pl - pr - shift).max(1);
        let mut cols = [0i32; MAX_TCOLS];
        let n = table_columns(dom, styles, node, inner, false, &mut cols);
        if n > 0 {
            let mut sum = 0i32;
            let mut i = 0usize;
            while i < n {
                sum = sum.saturating_add(cols[i]);
                i += 1;
            }
            // Spacing sits around and between the columns.
            sum = sum.saturating_add(sp.saturating_mul(n as i32 + 1));
            used_w = sum
                .saturating_add(bl)
                .saturating_add(brw)
                .saturating_add(pl)
                .saturating_add(pr)
                .saturating_add(shift);
        }
    }
    let box_w = used_w.clamp(1, avail);
    // Auto margins distribute the leftover width of the containing block to
    // the auto sides (both bits set = the usual `margin: 0 auto` centring).
    let ml = st.margin.l.max(0) as i32;
    let mr = st.margin.r.max(0) as i32;
    let mut ox = 0i32;
    if st.margin_auto != 0 {
        let edge = box_w.saturating_add(ml).saturating_add(mr);
        if edge < avail {
            let leftover = avail - edge;
            if st.margin_auto & 3 == 3 {
                ox = leftover / 2;
            } else if st.margin_auto & 1 != 0 {
                ox = leftover;
            }
        }
    }
    let x = x.saturating_add(ox);
    // A marker with `list-style-position: inside` sits on the item's own line
    // and the item's text starts after it, so reserve its width in the content
    // box; the css.rs cascade signals `inside` with a negative `indent`.
    let inside_marker = marker != 0 && st.indent < 0;
    let mut marker_w = 0i32;
    if inside_marker {
        let size = if st.font_size > 0 {
            st.font_size as i32
        } else {
            16
        };
        let want = if marker == 2 {
            let mut digits = 1;
            let mut n = marker_index;
            while n >= 10 {
                n /= 10;
                digits += 1;
            }
            (char_px('0', size) * digits).saturating_add(char_px('.', size))
        } else if marker >= 5 {
            // Roman/alpha markers are up to four letters ("xxiv.", "AA.").
            (char_px('i', size).saturating_mul(3)).saturating_add(char_px('.', size))
        } else {
            char_px('*', size).saturating_add(char_px(' ', size))
        }
        .max(8);
        marker_w = want.saturating_add((want / 4).clamp(3, 6));
    }
    let content_x = x
        .saturating_add(bl)
        .saturating_add(pl)
        .saturating_add(shift)
        .saturating_add(marker_w);
    let content_w = (box_w - bl - brw - pl - pr - shift - marker_w).max(1);
    let content_y = y.saturating_add(bt).saturating_add(pt);
    // A sticky box keeps its flow position here; the painter shifts it with
    // the scroll position (the sticky inset is `top`, in px).
    if st.position == 4 {
        // `inset_auto` bit 0 set means `top: auto`, i.e. no sticking offset.
        let top = if st.inset_auto & 0b0001 != 0 {
            0
        } else {
            st.inset[0].max(0) as i32
        };
        sticky_push(node, y, top);
    }
    // A percentage height resolves against the containing block's content
    // height ONLY when that height is definite (the parent has an explicit
    // height, or is itself resolved from one); otherwise it is `auto`. Using
    // the line width here (the old code did) made `<div height:100%>` as tall
    // as the page is wide.
    let pct_h = if st.height > 0 || st.height_pct <= 0 || cb_h <= CB_H_INDEFINITE {
        0
    } else {
        (((cb_h as i64) * (st.height_pct.clamp(0, 100) as i64)) / 100) as i32
    };
    // The definite content height this box offers to its children, or
    // `CB_H_INDEFINITE` when its height comes from its content.
    let def_h = if st.height > 0 {
        (st.height as i32)
            .saturating_sub(bt + bb + pt + pb)
            .max(0)
    } else if pct_h > 0 {
        pct_h.saturating_sub(bt + bb + pt + pb).max(0)
    } else {
        CB_H_INDEFINITE
    };

    // Background and border boxes go first (children paint on top); their
    // height is patched once the content height is known.
    let mut bg_at = usize::MAX;
    // A clipping box needs a rect even without a background: the painter uses
    // the `Bg` fragment of every `overflow: hidden/auto/scroll` box to scissor
    // its subtree. A box with only a `background-image` / `background-size`
    // declaration needs one too, otherwise the engine has no fragment to hang
    // the decoded picture on (`background-image` leaves `bg_alpha` at 0).
    if st.bg_alpha != 0
        || st.radius > 0
        || st.overflow_x != 0
        || st.overflow_y != 0
        || st.bg_img.len > 0
        || st.bg_spec.len > 0
    {
        let idx = frags.count;
        frags.push(Frag {
            rect: Rect {
                x,
                y,
                w: box_w,
                h: 0,
            },
            kind: FragKind::Bg,
            node,
            text: Str::EMPTY,
            img: 0,
            line_start: false,
        });
        if frags.count > idx {
            bg_at = idx;
        }
    }
    let mut border_at = usize::MAX;
    if bt > 0 || brw > 0 || bb > 0 || bl > 0 {
        let idx = frags.count;
        frags.push(Frag {
            rect: Rect {
                x,
                y,
                w: box_w,
                h: 0,
            },
            kind: FragKind::Border,
            node,
            text: Str::EMPTY,
            img: 0,
            line_start: false,
        });
        if frags.count > idx {
            border_at = idx;
        }
    }

    // List marker, in the gutter left of the content box.
    if marker != 0 {
        let size = if st.font_size > 0 {
            st.font_size as i32
        } else {
            16
        };
        let want = if marker == 2 {
            let mut digits = 1;
            let mut n = marker_index;
            while n >= 10 {
                n /= 10;
                digits += 1;
            }
            (char_px('0', size) * digits).saturating_add(char_px('.', size))
        } else if marker >= 5 {
            // Roman/alpha markers are up to four letters ("xxiv.", "AA.").
            (char_px('i', size).saturating_mul(3)).saturating_add(char_px('.', size))
        } else {
            char_px('*', size).saturating_add(char_px(' ', size))
        }
        .max(8);
        // Markers hang in the list's padding gutter, just left of the item text
        // (`list-style-position: outside`) with a small gap before the text.
        // With `inside` the marker shares the item's first line instead.
        let gap = (want / 4).clamp(3, 6);
        let mw = want;
        let mx = if inside_marker {
            content_x.saturating_sub(marker_w)
        } else {
            (content_x - gap - mw).max(0)
        };
        let lh = line_h(&st);
        let rect = Rect {
            x: mx,
            y: content_y,
            w: mw,
            h: lh,
        };
        // The painter turns `shape` plus the number into a dot, square, chevron
        // or a roman/alpha label; a plain decimal keeps the old encoding.
        let (shape, num) = match marker {
            2 => (0u16, marker_index.clamp(1, 65535) as u16),
            3 => (MARKER_CIRCLE, 0u16),
            4 => (MARKER_SQUARE, 0u16),
            5 => (
                MARKER_LOWER_ROMAN,
                marker_index.clamp(1, MARKER_NUM_MASK as i32) as u16,
            ),
            6 => (
                MARKER_UPPER_ROMAN,
                marker_index.clamp(1, MARKER_NUM_MASK as i32) as u16,
            ),
            7 => (
                MARKER_LOWER_ALPHA,
                marker_index.clamp(1, MARKER_NUM_MASK as i32) as u16,
            ),
            8 => (
                MARKER_UPPER_ALPHA,
                marker_index.clamp(1, MARKER_NUM_MASK as i32) as u16,
            ),
            _ => (0u16, 0u16),
        };
        frags.push(Frag {
            rect,
            kind: FragKind::Marker,
            node,
            text: Str::EMPTY,
            img: shape | num,
            line_start: true,
        });
    }

    let first_child = frags.count;
    let float_gen0 = unsafe { FLOAT_GEN };
    let body = if dom.node(node).tag == Tag::Img {
        // An image laid out as a block (or as a flex/grid item, or as a float)
        // has no inline flow to carry its fragment, so it is emitted here. The
        // painter scales the decoded bitmap into this rect; `img: 0` still
        // means "the engine fills in the store key".
        let (iw, ih) = image_size(dom, styles, images, node, content_w);
        let w = iw.clamp(1, content_w);
        let h = if iw > 0 && w < iw {
            (((ih as i64) * (w as i64)) / (iw as i64)).max(1) as i32
        } else {
            ih.max(1)
        };
        frags.push(Frag {
            rect: Rect {
                x: content_x,
                y: content_y,
                w,
                h,
            },
            kind: FragKind::Image,
            node,
            text: Str::EMPTY,
            img: 0,
            line_start: true,
        });
        content_y.saturating_add(h)
    } else if dom.node(node).tag == Tag::Table {
        content_y.saturating_add(layout_table(
            dom,
            styles,
            images,
            frags,
            node,
            content_x,
            content_y,
            content_w,
            depth + 1,
            icb_w,
        ))
    } else if st.display == Display::Grid {
        // A grid container is its own layout path; when its
        // `grid-template-columns` is empty or unreadable it degrades to block
        // flow (what the engine did before grid existed).
        match layout_grid(
            dom,
            styles,
            images,
            frags,
            node,
            content_x,
            content_y,
            content_w,
            depth + 1,
            icb_w,
        ) {
            Some(h) => content_y.saturating_add(h),
            None => layout_children(
                dom,
                styles,
                images,
                frags,
                node,
                content_x,
                content_y,
                content_w,
                depth + 1,
                icb_w,
                def_h,
                flt,
            ),
        }
    } else {
        layout_children(
            dom,
            styles,
            images,
            frags,
            node,
            content_x,
            content_y,
            content_w,
            depth + 1,
            icb_w,
            def_h,
            flt,
        )
    };
    let mut content_h = (body - content_y).max(0);
    // A box that establishes a formatting context grows its auto height to
    // cover the floats it contains (the `overflow: hidden` clearfix trick: the
    // background and border must reach below the tallest float).
    if establishes_bfc(&st) && st.height <= 0 && pct_h <= 0 {
        let fl = unsafe { FLOAT_REG_BOTTOM };
        if unsafe { FLOAT_GEN } != float_gen0 && fl > body {
            content_h = (fl - content_y).max(0);
        }
    }
    // `vertical-align: middle|bottom` inside a table cell: the cell box keeps
    // its height and the content moves down inside it. `top` and the default
    // baseline leave the content where the flow put it.
    if cell_box && st.valign_kw >= 2 && st.height > 0 {
        let natural = (body - content_y).max(0);
        let inner = (st.height as i32).max(natural);
        let slack = inner - natural;
        if slack > 0 {
            let dy = if st.valign_kw == 3 { slack } else { slack / 2 };
            shift_frags(frags, first_child, dy);
        }
    }
    // A flex container with a definite height places its content on the cross
    // axis according to `align-items` (start/stretch/baseline = top today,
    // centre and end shift the whole row).
    if st.flex != 0 && (st.height > 0 || pct_h > 0) && !is_out_of_flow(&st) {
        let box_h = if st.height > 0 { st.height as i32 } else { pct_h }.max(1);
        let inner = box_h.saturating_sub(bt + bb + pt + pb).max(0);
        if inner > content_h {
            let slack = inner - content_h;
            // `stretch` (0) has no real analogue in this engine (items keep
            // their own height), so it keeps the centred look pages expect;
            // explicit start/baseline pin the row to the top.
            let dy = match st.align_items {
                1 | 4 => 0,
                3 => slack,
                _ => slack / 2,
            };
            if dy > 0 {
                shift_frags(frags, first_child, dy);
            }
            content_h = inner;
        }
    }
    // `max-height` clamps the content height (a definite cap, unlike the
    // minimum semantics of `height`); a percentage resolves only when the
    // containing block's height is definite.
    let mut max_h = 0i32;
    if st.max_height > 0 {
        max_h = st.max_height as i32;
    } else if st.max_height_pct > 0 && cb_h > CB_H_INDEFINITE {
        max_h = ((cb_h as i64) * (st.max_height_pct.clamp(0, 100) as i64) / 100) as i32;
    }
    if max_h > 0 {
        let inner = max_h.saturating_sub(bt + bb + pt + pb).max(0);
        if content_h > inner {
            content_h = inner;
            trim_to_box(frags, styles, first_child, y, max_h);
        }
    }
    // Out-of-flow boxes, flex containers and clipping boxes take an explicit
    // `height` as the EXACT border-box height (a browser clips their content to
    // the box, and `height` includes padding and border); other in-flow boxes
    // keep treating it as a minimum so the flow maths of existing pages does
    // not move.
    let clips_v = st.overflow_y != 0 || st.overflow_x != 0;
    let h = if (is_out_of_flow(&st) || st.flex != 0 || clips_v) && (st.height > 0 || pct_h > 0) {
        let box_h = if st.height > 0 { st.height as i32 } else { pct_h }.max(1);
        // Clip what the children emitted to the box, so an overflowing line
        // cannot paint outside it.
        trim_to_box(frags, styles, first_child, y, box_h);
        box_h
    } else {
        // `height` / `height="50%"` act as a minimum content height.
        let min_h = if st.height > 0 {
            st.height as i32
        } else {
            pct_h
        };
        if min_h > content_h {
            content_h = min_h;
        }
        (content_h + bt + bb + pt + pb).max(1)
    };
    if bg_at != usize::MAX && bg_at < frags.count {
        frags.items[bg_at].rect.h = h;
    }
    if border_at != usize::MAX && border_at < frags.count {
        frags.items[border_at].rect.h = h;
    }
    // A sticky descendant must stop sticking when this box (its containing
    // block) scrolls past: record the bottom while it is known here.
    sticky_close_box(dom, node, y.saturating_add(h));
    h
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

/// Cells are only recognised by tag; their `display` value does not have to be
/// `table-cell`, which keeps the layout independent of the CSS engine's table
/// support.
fn is_cell_tag(tag: Tag) -> bool {
    matches!(tag, Tag::Td | Tag::Th)
}

/// Collect the rows of a table: `<tr>` children, plus the rows inside
/// `<thead>`/`<tbody>`/`<tfoot>` wrappers. Returns how many were stored.
fn table_rows(dom: &Dom, node: u16, rows: &mut [u16; MAX_TROWS]) -> usize {
    let mut n = 0usize;
    let mut child = dom.node(node).first;
    let mut guard = 0usize;
    while child != NIL && n < MAX_TROWS && guard < MAX_ITER {
        guard += 1;
        let cn = dom.node(child);
        let next = cn.next;
        if cn.tag == Tag::Tr {
            rows[n] = child;
            n += 1;
        } else if matches!(cn.tag, Tag::Thead | Tag::Tbody | Tag::Tfoot) {
            let mut r = cn.first;
            let mut g = 0usize;
            while r != NIL && n < MAX_TROWS && g < MAX_ITER {
                g += 1;
                let rn = dom.node(r);
                if rn.tag == Tag::Tr {
                    rows[n] = r;
                    n += 1;
                }
                r = rn.next;
            }
        }
        child = next;
    }
    n
}

/// Running widths gathered while sizing a table column.
///
/// `line` is the width of the inline line being measured, `max_w` the widest
/// finished line (the cell's max-content width), `word` the current
/// unbreakable run and `min_w` the widest finished run (the cell's min-content
/// width). Every width is capped at `SIZE_CAP`.
/// Width accumulator for max-content/min-content measurement, in 1/64 px.
///
/// The line breaker compares a word against the remaining room using
/// `text_width_px`, which sums the exact `adv_64` advances and rounds once per
/// word. Measuring here with the already-rounded per-character advance
/// (`char_px`) could come out a pixel short, and a shrink-to-fit box then
/// wrapped text it had just been sized to hold (`Filled pill` in a chip). The
/// 1/64 units keep both paths on the same numbers; `finish` rounds up, so a
/// measured box is never narrower than what the breaker puts in it.
struct Measure {
    line: i64,
    max_w: i64,
    min_w: i64,
    word: i64,
}

impl Measure {
    fn new() -> Measure {
        Measure {
            line: 0,
            max_w: 0,
            min_w: 0,
            word: 0,
        }
    }

    /// Close the unbreakable run being measured.
    fn break_word(&mut self) {
        if self.word > self.min_w {
            self.min_w = self.word;
        }
        self.word = 0;
    }

    /// Close the line being measured.
    fn break_line(&mut self) {
        if self.line > self.max_w {
            self.max_w = self.line;
        }
        self.line = 0;
    }

    /// Close the pending run and line, returning (max-content, min-content).
    fn finish(mut self) -> (i32, i32) {
        self.break_word();
        self.break_line();
        (px_from_64(self.max_w), px_from_64(self.min_w))
    }

    /// Add `px` whole pixels to the current line and word.
    fn add_px(&mut self, px: i32) {
        let v = (px.max(0) as i64).saturating_mul(64);
        self.line = self.line.saturating_add(v).min(MEASURE_CAP);
        self.word = self.word.saturating_add(v).min(MEASURE_CAP);
    }
}

/// Rounded-up whole pixels for a 1/64 px width.
fn px_from_64(v: i64) -> i32 {
    if v <= 0 {
        return 0;
    }
    let px = (v.saturating_add(63)) / 64;
    px.min(SIZE_CAP as i64) as i32
}

/// Size reserved for an `<img>` box, mirroring `Flow::push_image` before the
/// containing block clamps it to the available width.
/// Size an `<img>` box.
///
/// A CSS `width`/`height` wins over the `width`/`height` attributes, which win
/// over the intrinsic bitmap size, which wins over the 200x150 placeholder. A
/// single known axis is completed from the ratio (attributes, then intrinsic
/// bitmap, then 4:3), so an image can never collapse to a hairline box.
/// `max-width`/`max-height` shrink the box keeping the aspect, and `avail` is
/// the hard limit for every image. Shared by images in the inline flow and by
/// images laid out as blocks (`layout_block`), so a block image cannot end up
/// unsized. Returns CSS px.
fn image_size(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    node: u16,
    avail: i32,
) -> (i32, i32) {
    let n = *dom.node(node);
    let st = styles.get(node);
    let avail = avail.max(1);
    let aw = if n.width > 0 { n.width as i32 } else { 0 };
    let ah = if n.height > 0 { n.height as i32 } else { 0 };
    // A `width="0"`/`height="0"` next to a 1-2 px counter axis is a
    // deliberate sizing spacer (HN uses `<img width="0" height="1">`).
    // html.rs stores "0" as `width == 0`, which looks like a missing
    // attribute, so the small counter axis is what identifies the case.
    let zero_w = n.width <= 0 && n.hint_w_pct == 0 && ah > 0 && ah <= 2;
    let zero_h = n.height <= 0 && n.hint_h_pct == 0 && aw > 0 && aw <= 2;
    // height/width ratio in 1/1000 units.
    let ratio = if aw > 0 && ah > 0 {
        (((ah as i64) * 1000) / (aw as i64)) as i32
    } else {
        750
    };
    // The decoded bitmap's own size, when there is one: it is the intrinsic
    // size an unsized image is laid out at (an avatar stays small instead of
    // becoming a 200x150 placeholder) and its aspect is used whenever only one
    // axis is specified.
    let intrinsic = intrinsic_size(dom, images, node);
    let mut iw = if st.width > 0 {
        st.width as i32
    } else if st.width_pct > 0 {
        // `width="50%"` on the image box: a share of the containing width.
        (((avail as i64) * (st.width_pct.clamp(0, 100) as i64)) / 100).max(1) as i32
    } else if aw > 0 {
        aw
    } else if zero_w {
        0
    } else if let Some((nw, _nh)) = intrinsic {
        nw
    } else {
        200
    };
    let mut ih = if st.height > 0 {
        st.height as i32
    } else if ah > 0 {
        ah
    } else if zero_h {
        0
    } else if st.width > 0 || st.width_pct > 0 || aw > 0 {
        if let Some((nw, nh)) = intrinsic {
            if nw > 0 {
                (((iw as i64) * (nh as i64)) / (nw as i64)).max(1) as i32
            } else {
                (((iw as i64) * (ratio as i64)) / 1000).max(1) as i32
            }
        } else {
            (((iw as i64) * (ratio as i64)) / 1000).max(1) as i32
        }
    } else if let Some((_nw, nh)) = intrinsic {
        nh
    } else {
        (((iw as i64) * (ratio as i64)) / 1000) as i32
    };
    if iw <= 0 && !zero_w {
        iw = 200;
    }
    if ih <= 0 && !zero_h {
        ih = (((iw as i64) * (ratio as i64)) / 1000).max(1) as i32;
    }
    if (st.height > 0 || ah > 0) && st.width <= 0 && st.width_pct <= 0 && aw <= 0 {
        if let Some((nw, nh)) = intrinsic {
            if nh > 0 {
                iw = (((ih as i64) * (nw as i64)) / (nh as i64)).max(1) as i32;
            }
        } else {
            iw = (((ih as i64) * 1000) / (ratio.max(1) as i64)).max(1) as i32;
        }
    }
    if st.max_width > 0 && iw > st.max_width as i32 {
        ih = (((ih as i64) * (st.max_width as i64)) / (iw.max(1) as i64)).max(1) as i32;
        iw = st.max_width as i32;
    }
    if st.max_height > 0 && ih > st.max_height as i32 {
        iw = (((iw as i64) * (st.max_height as i64)) / (ih.max(1) as i64)).max(1) as i32;
        ih = st.max_height as i32;
    }
    if st.max_width_pct > 0 {
        let cap = ((avail.saturating_mul(st.max_width_pct.min(100) as i32)) / 100).max(1);
        if iw > cap {
            ih = (((ih as i64) * (cap as i64)) / (iw.max(1) as i64)).max(1) as i32;
            iw = cap;
        }
    }
    if iw > avail {
        ih = ((ih as i64 * avail as i64) / iw as i64).max(1) as i32;
        iw = avail;
    }
    (iw.clamp(0, SIZE_CAP), ih.clamp(0, SIZE_CAP))
}

fn image_box_size(dom: &Dom, styles: &Styles, node: u16) -> (i32, i32) {
    let n = *dom.node(node);
    let st = styles.get(node);
    let aw = if n.width > 0 { n.width as i32 } else { 0 };
    let ah = if n.height > 0 { n.height as i32 } else { 0 };
    let mut iw = if st.width > 0 {
        st.width as i32
    } else if aw > 0 {
        aw
    } else {
        200
    };
    let mut ih = if st.height > 0 {
        st.height as i32
    } else if ah > 0 {
        ah
    } else {
        150
    };
    if iw <= 0 {
        iw = 200;
    }
    if ih <= 0 {
        ih = 150;
    }
    if st.width > 0 && st.height <= 0 && aw > 0 && ah > 0 {
        ih = (((iw as i64) * (ah as i64)) / (aw as i64)).max(1) as i32;
    } else if st.height > 0 && st.width <= 0 && aw > 0 && ah > 0 {
        iw = (((ih as i64) * (aw as i64)) / (ah as i64)).max(1) as i32;
    }
    (iw.clamp(1, SIZE_CAP), ih.clamp(1, SIZE_CAP))
}

/// Measure one text run, `<br>` or `<img>` into `m`.
fn measure_leaf(dom: &Dom, styles: &Styles, node: u16, m: &mut Measure) {
    let n = *dom.node(node);
    if n.is_text {
        let st = styles.get(node);
        let size = if st.font_size > 0 {
            st.font_size as i32
        } else {
            16
        };
        let bytes = dom.bytes(n.text);
        let mut i = 0usize;
        let mut guard = 0usize;
        while i < bytes.len() && guard < 8192 {
            guard += 1;
            let (ch, adv) = decode_utf8(bytes, i);
            if adv == 0 {
                break;
            }
            i += adv;
            if matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c') {
                // Break opportunities follow `white-space`: `nowrap` has none at
                // all (the whole run is one word for min-content sizing), `pre`
                // breaks only at newlines (the run to the newline is one word),
                // and normal/pre-wrap break at every whitespace character.
                let adv_space = adv_64(' ', size);
                let nowrap = st.white == WhiteSpace::NoWrap;
                let pre = st.white == WhiteSpace::Pre;
                if pre && ch == '\n' {
                    m.break_word();
                    m.break_line();
                    continue;
                }
                if !nowrap && !pre {
                    m.break_word();
                }
                m.line = m.line.saturating_add(adv_space).min(MEASURE_CAP);
                if nowrap || pre {
                    m.word = m.word.saturating_add(adv_space).min(MEASURE_CAP);
                }
            } else {
                let w = adv_64(ch, size);
                m.line = m.line.saturating_add(w).min(MEASURE_CAP);
                m.word = m.word.saturating_add(w).min(MEASURE_CAP);
            }
        }
        return;
    }
    if n.tag == Tag::Br {
        m.break_word();
        m.break_line();
        return;
    }
    if n.tag == Tag::Img {
        let (iw, _ih) = image_box_size(dom, styles, node);
        m.add_px(iw);
        return;
    }
    if n.ctl != 0 {
        // A control is atomic like an image (plus its gap).
        let (cw, _ch) = control_size(dom, styles, node, SIZE_CAP);
        m.add_px(cw.saturating_add(CONTROL_GAP));
    }
}

/// Max-content and min-content width of a cell: the widest unwrapped content
/// and the widest unbreakable run, both including the cell's padding and
/// border. Nested blocks are measured recursively (see `measure_box`).
fn cell_widths(dom: &Dom, styles: &Styles, cell: u16) -> (i32, i32) {
    let st = styles.get(cell);
    let edge = st.padding.l.max(0) as i32
        + st.padding.r.max(0) as i32
        + st.border.l.max(0) as i32
        + st.border.r.max(0) as i32;
    let mut m = Measure::new();
    measure_box(dom, styles, cell, 1, 0, &mut m);
    let (max_w, min_w) = m.finish();
    let hi = max_w.saturating_add(edge).clamp(8, SIZE_CAP);
    let lo = min_w.saturating_add(edge).clamp(8, hi);
    (hi, lo)
}

/// Width an author asked for on the cell (`style.width`), padding and border
/// included, or 0 when the cell has no explicit width.
fn cell_explicit_w(styles: &Styles, cell: u16) -> i32 {
    let st = styles.get(cell);
    if st.width <= 0 {
        return 0;
    }
    let edge = st.padding.l.max(0) as i32
        + st.padding.r.max(0) as i32
        + st.border.l.max(0) as i32
        + st.border.r.max(0) as i32;
    (st.width as i32).saturating_add(edge).clamp(8, SIZE_CAP)
}

/// Measure the children of `parent` into `m` for table column sizing.
///
/// Inline boxes join the line being measured, block boxes start and end a line
/// of their own, and each block is measured recursively - no deeper than
/// `MAX_SIZE_DEPTH` nested blocks, below which the column falls back to a
/// proportional share of the table width.
fn measure_box(
    dom: &Dom,
    styles: &Styles,
    parent: u16,
    depth: u8,
    block_depth: u8,
    m: &mut Measure,
) {
    if depth > MAX_DEPTH || (parent as usize) >= dom.count {
        return;
    }
    let mut child = dom.node(parent).first;
    let mut guard = 0usize;
    while child != NIL && guard < MAX_ITER {
        guard += 1;
        let next = dom.node(child).next;
        let cn = *dom.node(child);
        // Hidden and out-of-flow children add nothing to the parent's
        // intrinsic width (a `display:none` menu must not inflate a header).
        // Floats are counted: a floated wordmark is still what gives its box
        // its width.
        if !cn.is_text {
            let cst0 = styles.get(child);
            if cst0.display == Display::None || is_out_of_flow(&cst0) {
                child = next;
                continue;
            }
        }
        if cn.is_text || cn.tag == Tag::Br || cn.tag == Tag::Img || cn.ctl != 0 {
            measure_leaf(dom, styles, child, m);
        } else if is_block(styles.get(child).display) {
            // A block child occupies its own line inside the cell, so its
            // content never adds to the width of the surrounding text. Its own
            // padding and border belong to the box, and an explicit `width` is a
            // floor: a sprite such as `.votearrow { width: 10px }` is a block
            // with no content at all, yet it still needs its column.
            m.break_word();
            m.break_line();
            let cst = styles.get(child);
            let cedge = (cst.padding.l.max(0) as i64
                + cst.padding.r.max(0) as i64
                + cst.border.l.max(0) as i64
                + cst.border.r.max(0) as i64)
                * 64;
            let mut nmax = if cst.width > 0 {
                cst.width as i64 * 64
            } else {
                0
            };
            let mut nmin = nmax;
            if block_depth < MAX_SIZE_DEPTH {
                let mut nm = Measure::new();
                measure_box(
                    dom,
                    styles,
                    child,
                    depth.saturating_add(1),
                    block_depth.saturating_add(1),
                    &mut nm,
                );
                let (content_max, content_min) = nm.finish();
                let cmax64 = (content_max.max(0) as i64).saturating_mul(64);
                let cmin64 = (content_min.max(0) as i64).saturating_mul(64);
                if cmax64 > nmax {
                    nmax = cmax64;
                }
                if cmin64 > nmin {
                    nmin = cmin64;
                }
            }
            let nmax = nmax.saturating_add(cedge).min(MEASURE_CAP);
            let nmin = nmin.saturating_add(cedge).min(MEASURE_CAP);
            if nmax > m.max_w {
                m.max_w = nmax;
            }
            if nmin > m.min_w {
                m.min_w = nmin;
            }
            m.break_word();
            m.break_line();
        } else if styles.get(child).display == Display::InlineBlock {
            // An inline-level atomic box is a word on the line: its own
            // explicit width and edge count even when it has no content at all,
            // which is exactly how a 20x20 mask glyph or an icon span looks.
            let cst = styles.get(child);
            let cedge = cst.padding.l.max(0) as i32
                + cst.padding.r.max(0) as i32
                + cst.border.l.max(0) as i32
                + cst.border.r.max(0) as i32;
            let mut nm = Measure::new();
            if depth < MAX_DEPTH {
                measure_box(
                    dom,
                    styles,
                    child,
                    depth.saturating_add(1),
                    block_depth,
                    &mut nm,
                );
            }
            let (content_max, _content_min) = nm.finish();
            let w = (cst.width as i32)
                .max(content_max)
                .max(0)
                .saturating_add(cedge);
            m.add_px(w);
            m.break_word();
        } else {
            measure_box(
                dom,
                styles,
                child,
                depth.saturating_add(1),
                block_depth,
                m,
            );
        }
        child = next;
    }
}

/// One cell placed on the table's row/column grid.
#[derive(Clone, Copy)]
struct Place {
    node: u16,
    row: u16,
    col: u8,
    /// Columns claimed (`colspan`, 1 when absent).
    span: u8,
    /// Rows claimed (`rowspan`, 1 when absent).
    rspan: u8,
}

const PLACE_EMPTY: Place = Place {
    node: NIL,
    row: 0,
    col: 0,
    span: 1,
    rspan: 1,
};

/// Placed cells of the table currently being laid out. Like the out-of-flow
/// stack this is process-wide (the GUI is single threaded): a nested table
/// starts its own region above the outer table's and truncates back to it, so
/// the outer placement survives.
static mut PLACE: [Place; MAX_PLACED] = [PLACE_EMPTY; MAX_PLACED];
static mut PLACE_N: usize = 0;

/// Columns a cell claims: `colspan`, clamped to the table's column cap.
fn cell_span(dom: &Dom, cell: u16) -> usize {
    (dom.node(cell).colspan.max(1) as usize).min(MAX_TCOLS)
}

/// Rows a cell claims: `rowspan`, clamped to the table's row cap.
fn cell_rspan(dom: &Dom, cell: u16) -> usize {
    (dom.node(cell).rowspan.max(1) as usize).min(MAX_TROWS)
}

/// Place every cell of the table on the grid, honouring `colspan` and
/// `rowspan`, and return the column count.
///
/// Cells are placed in document order (row by row, then left to right) into the
/// first free slot of their row: slots taken by a `rowspan` from an earlier row
/// are skipped, exactly like the fixed table layout algorithm. A cell whose
/// span does not fit the remaining columns is degraded to span 1 instead of
/// being dropped, so no content ever disappears.
///
/// The result lands in the shared `PLACE` stack from `mark`; callers restore
/// `PLACE_N` to `mark` when they are done with it.
fn place_cells(dom: &Dom, rows: &[u16; MAX_TROWS], nrows: usize, mark: usize) -> usize {
    // Column count: the widest row after expanding `colspan`s (a `rowspan`
    // never adds a column).
    let mut ncols = 1usize;
    let mut r = 0usize;
    while r < nrows {
        let mut n = 0usize;
        let mut cell = dom.node(rows[r]).first;
        let mut guard = 0usize;
        while cell != NIL && guard < MAX_ITER {
            guard += 1;
            let cn = dom.node(cell);
            let next = cn.next;
            if !cn.is_text && is_cell_tag(cn.tag) {
                n = n.saturating_add(cell_span(dom, cell));
                if n >= MAX_TCOLS {
                    n = MAX_TCOLS;
                    break;
                }
            }
            cell = next;
        }
        if n > ncols {
            ncols = n;
        }
        r += 1;
    }
    let ncols = ncols.min(MAX_TCOLS);
    // Occupancy of every slot: bit `c` of `occ[r]` is taken.
    let mut occ = [0u32; MAX_TROWS];
    let mut pn = mark;
    let mut r = 0usize;
    while r < nrows && pn < MAX_PLACED {
        let row = rows[r];
        let mut col = 0usize;
        let mut cell = dom.node(row).first;
        let mut guard = 0usize;
        while cell != NIL && pn < MAX_PLACED && guard < MAX_ITER {
            guard += 1;
            let cn = dom.node(cell);
            let next = cn.next;
            if !cn.is_text && is_cell_tag(cn.tag) {
                // Skip slots a rowspan from an earlier row already owns.
                while col < ncols && occ[r] & (1u32 << col) != 0 {
                    col += 1;
                }
                if col >= ncols {
                    break;
                }
                let mut span = cell_span(dom, cell);
                if col + span > ncols {
                    span = 1;
                }
                let mut rspan = cell_rspan(dom, cell);
                if r + rspan > MAX_TROWS {
                    rspan = MAX_TROWS - r;
                }
                let mut i = 0usize;
                while i < span {
                    let mut rr = r;
                    while rr < r + rspan && rr < MAX_TROWS {
                        occ[rr] |= 1u32 << (col + i);
                        rr += 1;
                    }
                    i += 1;
                }
                unsafe {
                    PLACE[pn] = Place {
                        node: cell,
                        row: r as u16,
                        col: col as u8,
                        span: span as u8,
                        rspan: rspan as u8,
                    };
                    PLACE_N = pn + 1;
                }
                pn += 1;
                col += span;
            }
            cell = next;
        }
        r += 1;
    }
    ncols
}

/// Read one placed cell from the shared placement stack.
fn place_at(idx: usize) -> Place {
    if idx >= MAX_PLACED {
        return PLACE_EMPTY;
    }
    unsafe { PLACE[idx] }
}

/// Space between table cells.
///
/// `border-collapse: collapse` (the user agent default, carried as
/// [`super::css::BORDER_COLLAPSE_BIT`] in `Style.inset_pct`) leaves no gap at
/// all; `separate` uses the author `border-spacing` (px, the two values were
/// collapsed to the larger one by the cascade), then the legacy `cellspacing`
/// attribute, then the two pixel browser default.
fn table_spacing(dom: &Dom, styles: &Styles, node: u16) -> i32 {
    let st = styles.get(node);
    if st.inset_pct & super::css::BORDER_COLLAPSE_BIT != 0 {
        return 0;
    }
    if st.border_spacing > 0 {
        return (st.border_spacing as i32).clamp(0, 32);
    }
    let n = dom.node(node);
    if n.flags & crate::web::HINT_SPACE != 0 {
        return (n.hint_space as i32).clamp(0, 32);
    }
    2
}

/// Column widths for a table: per column the max-content width (widest
/// unwrapped cell) and the min-content width (widest unbreakable run).
///
/// When the max-content widths fit, the columns keep them and the table is
/// narrower than the container. Otherwise the columns start at their
/// min-content width and the leftover is shared in proportion to how much each
/// column still wants. When even the min-content widths do not fit, all
/// columns shrink proportionally (never below 1 px). An author width on a cell
/// is honoured as a floor for its column. Returns the column count (0 when
/// there are no cells).
/// Resolve column widths from the per-column max-content (`desired`),
/// min-content (`min_w`), author px (`explicit`) and author percentage (`pct`)
/// demands against `avail` pixels.
///
/// Percentage columns take their share of the table width up front, an author
/// px width is a floor, min-content widths are the hard floor, and the total
/// never exceeds `avail` unless one column's floor alone is wider. Shared by
/// the real `<table>` path and by the anonymous `table-cell` row path so
/// `table-layout: fixed` behaves the same in both shapes.
#[allow(clippy::too_many_arguments)]
fn solve_columns(
    ncols: usize,
    avail: i32,
    desired: &[i32; MAX_TCOLS],
    min_w: &[i32; MAX_TCOLS],
    explicit: &[i32; MAX_TCOLS],
    pct: &[i16; MAX_TCOLS],
    col_w: &mut [i32; MAX_TCOLS],
) {
    let avail = avail.max(1);
    let mut des = [0i32; MAX_TCOLS];
    let mut mins = [0i32; MAX_TCOLS];
    let mut total = 0i32;
    let mut total_min = 0i32;
    let mut c = 0usize;
    while c < ncols {
        let mut d = desired[c].max(8);
        let mut mn = min_w[c].clamp(8, d);
        if explicit[c] > 0 {
            // An author width is a floor: the column keeps it even when the
            // content would fit in less, and never shrinks below it.
            if explicit[c] > d {
                d = explicit[c];
            }
            if explicit[c] > mn {
                mn = explicit[c].min(d);
            }
        }
        if pct[c] > 0 {
            let w = (((avail as i64) * (pct[c].clamp(1, 100) as i64)) / 100) as i32;
            let w = w.clamp(8, avail);
            if w > d {
                d = w;
            }
            // A percentage is a share of the table width, not a hard floor:
            // a 100% cell next to a nowrap label must give way to the label's
            // min-content width instead of squeezing it out of its own box.
        }
        des[c] = d;
        mins[c] = mn.min(d);
        col_w[c] = d;
        total = total.saturating_add(d);
        total_min = total_min.saturating_add(mins[c]);
        c += 1;
    }
    if total <= avail {
        return;
    }
    if total_min >= avail {
        // Not even the longest words fit: proportional shrink of the minima,
        // never below one pixel.
        let mut used = 0i32;
        let mut c = 0usize;
        while c < ncols {
            let w = ((mins[c] as i64 * avail as i64) / total_min.max(1) as i64) as i32;
            let left = (avail - used).max(1);
            col_w[c] = w.clamp(1, left);
            used = used.saturating_add(col_w[c]);
            c += 1;
        }
        return;
    }
    // Give every column its min-content width, then share what is left in
    // proportion to how much that column still wants.
    let mut wanted = 0i32;
    let mut c = 0usize;
    while c < ncols {
        wanted = wanted.saturating_add((des[c] - mins[c]).max(0));
        c += 1;
    }
    let room = (avail - total_min).max(0);
    let mut used = 0i32;
    let mut c = 0usize;
    while c < ncols {
        let want = (des[c] - mins[c]).max(0);
        let share = if wanted > 0 {
            ((want as i64 * room as i64) / wanted as i64) as i32
        } else {
            0
        };
        col_w[c] = mins[c].saturating_add(share);
        used = used.saturating_add(col_w[c]);
        c += 1;
    }
    // Rounding leaves a few pixels: hand them to the widest wants, one each.
    let mut round = 0usize;
    let mut c = 0usize;
    while used < avail && round < MAX_TCOLS {
        if c >= ncols {
            c = 0;
        }
        if col_w[c] < des[c] {
            col_w[c] = col_w[c].saturating_add(1);
            used = used.saturating_add(1);
        }
        c += 1;
        round += 1;
    }
}

/// Give the leftover space to the last column when the table has an explicit
/// width. Without this a `width: 400px` table whose columns only want 278 px
/// would leave a gap on the right instead of filling its box.
fn fill_columns(
    col_w: &mut [i32; MAX_TCOLS],
    ncols: usize,
    avail: i32,
    fill: bool,
    desired: &[i32; MAX_TCOLS],
    explicit: &[i32; MAX_TCOLS],
) {
    if !fill || ncols == 0 {
        return;
    }
    let mut sum = 0i32;
    let mut c = 0usize;
    while c < ncols {
        sum = sum.saturating_add(col_w[c]);
        c += 1;
    }
    if sum >= avail {
        return;
    }
    // Browsers hand the leftover to the columns that have no declared width.
    // Dumping it all into the last column would leave a flexible text column
    // at its max-content width while a short trailing cell (a login link, a
    // number) grows, which wraps the text for no reason.
    let extra = avail - sum;
    let mut weight = 0i32;
    c = 0;
    while c < ncols {
        if explicit[c] == 0 {
            weight = weight.saturating_add(desired[c].max(1));
        }
        c += 1;
    }
    if weight <= 0 {
        col_w[ncols - 1] = col_w[ncols - 1].saturating_add(extra);
        return;
    }
    let mut given = 0i32;
    c = 0;
    while c < ncols {
        if explicit[c] == 0 {
            let add = (extra as i64 * desired[c].max(1) as i64 / weight as i64) as i32;
            col_w[c] = col_w[c].saturating_add(add);
            given = given.saturating_add(add);
        }
        c += 1;
    }
    // The rounding remainder goes to the last flexible column so the widths
    // add up to the table width exactly.
    if given < extra {
        let mut last = ncols - 1;
        c = ncols;
        while c > 0 {
            c -= 1;
            if explicit[c] == 0 {
                last = c;
                break;
            }
        }
        col_w[last] = col_w[last].saturating_add(extra - given);
    }
}

/// Column widths for a table, using the `colspan`/`rowspan` grid.
///
/// In `table-layout: auto` the columns are sized from the cells' max-content
/// widths with their min-content widths as floors, shrunk proportionally when
/// the table would overflow. `table-layout: fixed` uses only the first row's
/// declared widths and gives every undeclared column an equal share of what is
/// left. A table with an explicit width also fills that width (`fill`), which
/// a browser does by handing the leftover to the flexible columns. Returns the
/// column count (0 when the table has no cells).
fn table_columns(
    dom: &Dom,
    styles: &Styles,
    node: u16,
    avail: i32,
    fill: bool,
    col_w: &mut [i32; MAX_TCOLS],
) -> usize {
    let mut rows = [NIL; MAX_TROWS];
    let nrows = table_rows(dom, node, &mut rows);
    if nrows == 0 {
        return 0;
    }
    let mark = unsafe { PLACE_N };
    let ncols = place_cells(dom, &rows, nrows, mark);
    let end = unsafe { PLACE_N };
    if ncols == 0 {
        unsafe {
            PLACE_N = mark;
        }
        return 0;
    }
    let sp = table_spacing(dom, styles, node);
    // Cell spacing costs room around and between the columns, so the columns
    // have to fit into what is left of the table content width.
    let inner = (avail - sp.saturating_mul(ncols as i32 + 1)).max(1);
    let mut desired = [0i32; MAX_TCOLS];
    let mut min_w = [0i32; MAX_TCOLS];
    let mut explicit = [0i32; MAX_TCOLS];
    // `width: <n>%` on a cell sizes the whole column (percent of the table's
    // content width), so the percentages are gathered per column.
    let mut pct = [0i16; MAX_TCOLS];
    let fixed = styles.get(node).table_layout == 1;
    let mut i = mark;
    while i < end {
        let p = place_at(i);
        i += 1;
        if (p.node as usize) >= dom.count {
            continue;
        }
        let span = (p.span.max(1) as usize).min(MAX_TCOLS);
        let col = (p.col as usize).min(MAX_TCOLS - 1);
        let cst = styles.get(p.node);
        if fixed && p.row != 0 {
            // Fixed layout: later rows do not influence the columns.
            continue;
        }
        let ex = cell_explicit_w(styles, p.node);
        let pc = cst.width_pct;
        if fixed {
            let mut k = 0usize;
            while k < span && col + k < MAX_TCOLS {
                if pc > 0 {
                    let w = (((inner as i64) * (pc.clamp(1, 100) as i64)) / 100) as i32;
                    let w = w.clamp(8, inner);
                    if w > explicit[col + k] {
                        explicit[col + k] = w;
                    }
                } else if ex > explicit[col + k] {
                    explicit[col + k] = ex;
                }
                k += 1;
            }
            continue;
        }
        let (w, mw) = cell_widths(dom, styles, p.node);
        if span <= 1 {
            if w > desired[col] {
                desired[col] = w;
            }
            if mw > min_w[col] {
                min_w[col] = mw;
            }
        } else {
            // A spanning cell shares its width over the columns it covers, so a
            // wide line cannot inflate a single column.
            let ds = (w + span as i32 - 1) / span as i32;
            let ms = (mw + span as i32 - 1) / span as i32;
            let mut k = 0usize;
            while k < span && col + k < MAX_TCOLS {
                if ds > desired[col + k] {
                    desired[col + k] = ds;
                }
                if ms > min_w[col + k] {
                    min_w[col + k] = ms;
                }
                k += 1;
            }
        }
        if ex > explicit[col] {
            explicit[col] = ex;
        }
        if pc > 0 && span == 1 && pc > pct[col] {
            pct[col] = pc;
        }
    }
    if fixed {
        let mut sum = 0i32;
        let mut undeclared = 0usize;
        let mut c = 0usize;
        while c < ncols {
            if explicit[c] > 0 {
                sum = sum.saturating_add(explicit[c]);
            } else {
                undeclared += 1;
            }
            c += 1;
        }
        let each = if undeclared > 0 {
            ((inner - sum).max(0) / undeclared as i32).max(8)
        } else {
            0
        };
        let zero = [0i16; MAX_TCOLS];
        let mut c = 0usize;
        while c < ncols {
            let w = if explicit[c] > 0 {
                explicit[c]
            } else {
                each.max(8)
            };
            desired[c] = w;
            min_w[c] = w;
            c += 1;
        }
        solve_columns(ncols, inner, &desired, &min_w, &explicit, &zero, col_w);
        fill_columns(col_w, ncols, inner, fill, &desired, &explicit);
        unsafe {
            PLACE_N = mark;
        }
        return ncols;
    }
    solve_columns(ncols, inner, &desired, &min_w, &explicit, &pct, col_w);
    fill_columns(col_w, ncols, inner, fill, &desired, &explicit);
    unsafe {
        PLACE_N = mark;
    }
    ncols
}

/// Table layout: one box per `<tr>`, cells side by side on the column grid.
///
/// Cells are placed by `place_cells` (colspan/rowspan aware), laid out at their
/// own origin, and then their background/border boxes are stretched to the row
/// height: a `rowspan` cell stretches over all the rows it covers and grows
/// the last of them when its content needs more room than they provide. Cell
/// content stays top-aligned, which is what every real page expects from a
/// table without an explicit `vertical-align`. Returns the content height.
#[allow(clippy::too_many_arguments)]
fn layout_table(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    frags: &mut FragList,
    node: u16,
    x: i32,
    y: i32,
    width: i32,
    depth: u8,
    icb_w: i32,
) -> i32 {
    if depth > MAX_DEPTH || (node as usize) >= dom.count {
        return 0;
    }
    let avail = width.max(1);
    let mut rows = [NIL; MAX_TROWS];
    let nrows = table_rows(dom, node, &mut rows);
    if nrows == 0 {
        return 0;
    }
    let mut col_w = [0i32; MAX_TCOLS];
    let tst = styles.get(node);
    let ncols = table_columns(dom, styles, node, avail, tst.width > 0 || tst.width_pct > 0, &mut col_w);
    if ncols == 0 {
        return 0;
    }

    let sp = table_spacing(dom, styles, node);
    // A `<caption>` is a block above the rows (caption-side: bottom is not
    // supported, matching how rare it is). It shares the table's content box so
    // its text wraps to the table width.
    let mut cy = y;
    let mut cap = dom.node(node).first;
    let mut cap_guard = 0usize;
    while cap != NIL && cap_guard < MAX_ITER {
        cap_guard += 1;
        let ccn = dom.node(cap);
        let next = ccn.next;
        if !ccn.is_text
            && ccn.tag == Tag::Caption
            && styles.get(cap).display != Display::None
            && depth < MAX_DEPTH
        {
            let h = layout_block(
                dom,
                styles,
                images,
                frags,
                cap,
                x.saturating_add(sp),
                cy,
                (avail - sp.saturating_mul(2)).max(1),
                depth.saturating_add(1),
                0,
                0,
                0,
                icb_w,
                CB_H_INDEFINITE,
                FloatBox::NONE,
            );
            cy = cy.saturating_add(h);
        }
        cap = next;
    }
    cy = cy.saturating_add(sp);

    // Column x offsets for the interior of the table.
    let mut col_x = [0i32; MAX_TCOLS];
    let mut cx0 = x.saturating_add(sp);
    let mut c = 0usize;
    while c < ncols {
        col_x[c] = cx0;
        cx0 = cx0.saturating_add(col_w[c].max(1)).saturating_add(sp);
        c += 1;
    }

    // Place the cells on the grid once and walk the placements row by row.
    let mark = unsafe { PLACE_N };
    let _ = place_cells(dom, &rows, nrows, mark);
    let placed = unsafe { PLACE_N.saturating_sub(mark) };
    if placed == 0 {
        unsafe {
            PLACE_N = mark;
        }
        return 0;
    }
    let place_end = mark.saturating_add(placed);
    // Cells that span rows and still need a final height, one per column.
    let mut spans = [SpanCell::EMPTY; MAX_TCOLS];
    let mut next = mark;
    let mut ri = 0i32;
    let mut row_bottom = cy;
    while ri < nrows as i32 {
        let row_y = row_bottom;
        let mut row_h = 0i32;
        // Cells that start in this row and end in it (stretched to `row_h`).
        let mut own = [SpanCell::EMPTY; MAX_TCOLS];
        let mut nown = 0usize;
        while next < place_end {
            let p = place_at(next);
            if p.row as i32 != ri {
                break;
            }
            next += 1;
            if (p.node as usize) >= dom.count {
                continue;
            }
            let span = (p.span.max(1) as usize).min(MAX_TCOLS);
            let col = (p.col as usize).min(MAX_TCOLS - 1);
            let rs = (p.rspan.max(1) as i32).min(nrows as i32 - ri);
            let mut cw = 0i32;
            let mut i = col;
            while i < col + span && i < ncols {
                cw = cw.saturating_add(col_w[i].max(1));
                i += 1;
            }
            if cw < 1 {
                cw = 1;
            }
            let start = frags.count;
            let h = layout_block(
                dom,
                styles,
                images,
                frags,
                p.node,
                col_x[col],
                row_y,
                cw,
                depth.saturating_add(1),
                0,
                0,
                0,
                icb_w,
                CB_H_INDEFINITE,
                FloatBox::NONE,
            );
            let end = frags.count;
            let cell = SpanCell {
                active: true,
                node: p.node,
                r0: ri,
                rs,
                y0: row_y,
                h,
                start,
                end,
            };
            if rs <= 1 {
                if h > row_h {
                    row_h = h;
                }
                if nown < MAX_TCOLS {
                    own[nown] = cell;
                    nown += 1;
                }
            } else {
                let mut s = 0usize;
                while s < MAX_TCOLS && spans[s].active {
                    s += 1;
                }
                if s < MAX_TCOLS {
                    spans[s] = cell;
                }
            }
        }
        // Grow this row so every span that ends here fits, then patch the
        // boxes of all the cells of the row.
        let mut changed = true;
        while changed {
            changed = false;
            let mut s = 0usize;
            while s < MAX_TCOLS {
                if spans[s].active && ri >= spans[s].ends_row() {
                    let extent = row_bottom.saturating_add(row_h).saturating_sub(spans[s].y0);
                    if spans[s].h > extent {
                        row_h = row_h.saturating_add(spans[s].h - extent);
                        changed = true;
                    }
                }
                s += 1;
            }
        }
        // With row_h final, stretch the boxes.
        let mut k = 0usize;
        while k < nown {
            stretch_cell(frags, own[k].node, own[k].start, own[k].end, row_h);
            k += 1;
        }
        let mut s = 0usize;
        while s < MAX_TCOLS {
            if spans[s].active && ri >= spans[s].ends_row() {
                let extent = row_bottom.saturating_add(row_h).saturating_sub(spans[s].y0);
                stretch_cell(frags, spans[s].node, spans[s].start, spans[s].end, extent);
                align_cell(
                    frags,
                    styles,
                    spans[s].node,
                    spans[s].start,
                    spans[s].end,
                    extent.saturating_sub(spans[s].h),
                );
                spans[s].active = false;
            }
            s += 1;
        }
        row_bottom = row_bottom.saturating_add(row_h.max(1)).saturating_add(sp);
        ri += 1;
    }
    unsafe {
        PLACE_N = mark;
    }
    (row_bottom - y).max(0)
}

/// One laid-out table cell, used while the rows are being sized.
#[derive(Clone, Copy)]
struct SpanCell {
    active: bool,
    node: u16,
    r0: i32,
    rs: i32,
    y0: i32,
    h: i32,
    start: usize,
    end: usize,
}

impl SpanCell {
    const EMPTY: SpanCell = SpanCell {
        active: false,
        node: NIL,
        r0: 0,
        rs: 0,
        y0: 0,
        h: 0,
        start: 0,
        end: 0,
    };

    /// Last row (0-based) covered by this span.
    fn ends_row(&self) -> i32 {
        self.r0.saturating_add(self.rs.max(1)).saturating_sub(1)
    }
}

/// Stretch the background and border boxes of `node` inside the fragment range
/// `[start, end)` to `height`, leaving its content where it is.
fn stretch_cell(frags: &mut FragList, node: u16, start: usize, end: usize, height: i32) {
    let end = end.min(frags.count);
    let mut i = start;
    while i < end {
        let f = &mut frags.items[i];
        if f.node == node && (f.kind == FragKind::Bg || f.kind == FragKind::Border) {
            f.rect.h = height.max(1);
        }
        i += 1;
    }
}

/// `vertical-align: middle|bottom` on a table cell: shift the cell's content
/// fragments down inside the row. The cell's own background and border boxes
/// keep the full row height, so only the content moves. `extra` is the free
/// space below the content (row height minus the cell's laid-out height).
fn align_cell(frags: &mut FragList, styles: &Styles, node: u16, start: usize, end: usize, extra: i32) {
    if extra <= 0 {
        return;
    }
    let dy = match styles.get(node).valign_kw {
        2 => extra / 2,
        3 => extra,
        _ => return,
    };
    let end = end.min(frags.count);
    let mut i = start;
    // Skip the cell's own Bg/Border: those are already stretched to the row.
    while i < end {
        let f = frags.items[i];
        if f.node == node && (f.kind == FragKind::Bg || f.kind == FragKind::Border) {
            i += 1;
            continue;
        }
        break;
    }
    while i < end {
        frags.items[i].rect.y = frags.items[i].rect.y.saturating_add(dy);
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// Table rows outside a `<table>`
// ---------------------------------------------------------------------------

/// Lay out one `display: table-row` box: its cells side by side, each
/// stretched to the tallest cell. Rows written with table display outside a
/// real `<table>` (flex/grid headers) end up here instead of stacking.
fn layout_row(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    frags: &mut FragList,
    row: u16,
    x: i32,
    y: i32,
    width: i32,
    depth: u8,
    icb_w: i32,
) -> i32 {
    if depth > MAX_DEPTH || (row as usize) >= dom.count {
        return 0;
    }
    let mut cells = [NIL; MAX_TCOLS];
    let mut ncells = 0usize;
    let mut child = dom.node(row).first;
    let mut guard = 0usize;
    while child != NIL && ncells < MAX_TCOLS && guard < MAX_ITER {
        guard += 1;
        let cn = dom.node(child);
        if !cn.is_text
            && (is_cell_tag(cn.tag) || styles.get(child).display == Display::TableCell)
        {
            cells[ncells] = child;
            ncells += 1;
        }
        child = cn.next;
    }
    if ncells == 0 {
        return 0;
    }
    layout_cells(dom, styles, images, frags, &cells[..ncells], x, y, width, depth, icb_w)
}

/// Lay out a run of table cells side by side, stretching every cell box to the
/// row height. Shared by `layout_row` and by the implicit rows that
/// consecutive `display: table-cell` siblings form without a row wrapper.
fn layout_cells(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    frags: &mut FragList,
    cells: &[u16],
    x: i32,
    y: i32,
    width: i32,
    depth: u8,
    icb_w: i32,
) -> i32 {
    let ncells = cells.len().min(MAX_TCOLS);
    if ncells == 0 {
        return 0;
    }
    let avail = width.max(1);
    // Column widths through the same solver the real `<table>` path uses, so
    // `table-layout: fixed` and min/max-content behave identically in both
    // shapes (anonymous `table-cell` rows and real `<tr>`s).
    let mut want = [0i32; MAX_TCOLS];
    let mut floor = [0i32; MAX_TCOLS];
    let mut explicit = [0i32; MAX_TCOLS];
    let mut k = 0usize;
    while k < ncells {
        let (hi, lo) = cell_widths(dom, styles, cells[k]);
        want[k] = hi.clamp(8, 4096);
        floor[k] = lo.clamp(8, want[k]);
        explicit[k] = cell_explicit_w(styles, cells[k]);
        k += 1;
    }
    let mut col_w = [0i32; MAX_TCOLS];
    let zero = [0i16; MAX_TCOLS];
    solve_columns(ncells, avail, &want, &floor, &explicit, &zero, &mut col_w);
    // Lay the cells out, then stretch every cell box to the row height.
    let mut starts = [0usize; MAX_TCOLS];
    let mut ends = [0usize; MAX_TCOLS];
    let mut row_h = 0i32;
    let mut cx = x;
    k = 0;
    while k < ncells {
        let cw = col_w[k].max(1);
        let start = frags.count;
        // SAFETY: single-threaded GUI; a cell is a new formatting context for
        // `clear` purposes (a float in one cell must not clear the next one).
        unsafe {
            CLEAR_BOTTOM = 0;
        }
        let h = layout_block(
            dom,
            styles,
            images,
            frags,
            cells[k],
            cx,
            y,
            cw,
            depth + 1,
            0,
            0,
            0,
            icb_w,
            CB_H_INDEFINITE,
            FloatBox::NONE,
        );
        if h > row_h {
            row_h = h;
        }
        starts[k] = start;
        ends[k] = frags.count;
        cx = cx.saturating_add(cw);
        k += 1;
    }
    k = 0;
    while k < ncells {
        let target = cells[k];
        let end = ends[k].min(frags.count);
        let mut i = starts[k];
        while i < end {
            let f = &mut frags.items[i];
            if f.node == target && (f.kind == FragKind::Bg || f.kind == FragKind::Border) {
                f.rect.h = row_h;
            }
            i += 1;
        }
        k += 1;
    }
    row_h
}

/// Lay out a run of consecutive `display: table-cell` siblings as anonymous
/// rows: cells are packed into a row while their max-content widths fit the
/// containing block, and the overflow starts a new anonymous row (the same
/// wrapping a browser's anonymous table boxes produce).
fn layout_anon_rows(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    frags: &mut FragList,
    cells: &[u16],
    x: i32,
    y: i32,
    width: i32,
    depth: u8,
    icb_w: i32,
) -> i32 {
    let avail = width.max(1);
    let mut cy = y;
    let mut i = 0usize;
    while i < cells.len() {
        let mut chosen = 0usize;
        let mut sum = 0i32;
        while i + chosen < cells.len() && chosen < MAX_TCOLS {
            let (hi, lo) = cell_widths(dom, styles, cells[i + chosen]);
            let explicit = cell_explicit_w(styles, cells[i + chosen]);
            let cw = if explicit > 0 { explicit } else { hi }
                .max(lo)
                .clamp(8, 4096);
            if chosen > 0 && sum.saturating_add(cw) > avail {
                break;
            }
            sum = sum.saturating_add(cw);
            chosen += 1;
        }
        if chosen == 0 {
            chosen = 1;
        }
        let h = layout_cells(
            dom,
            styles,
            images,
            frags,
            &cells[i..i + chosen],
            x,
            cy,
            width,
            depth,
            icb_w,
        );
        cy = cy.saturating_add(h);
        i += chosen;
    }
    (cy - y).max(0)
}

// ---------------------------------------------------------------------------
// Grid
// ---------------------------------------------------------------------------
//
// `display: grid` keeps a deliberately small subset: `grid-template-columns`
// with px / percent / `auto` / `fr` tracks (plus `repeat()` and `minmax()`),
// auto placement in document order, one column per item and a `gap` on both
// axes. Anything the parser cannot read makes the container fall back to block
// flow, so an unsupported grid degrades to what the engine did before grid
// existed instead of vanishing. Explicit `grid-column` / `grid-row` placement,
// spanning and `grid-template-areas` are not implemented.

/// Track cap for `grid-template-columns`; keeps the sizing arrays on the stack.
const MAX_GRID_TRACKS: usize = 12;
/// Auto-placed item cap (same contract as the other capped lists here).
const MAX_GRID_ITEMS: usize = 256;

/// One parsed `grid-template-columns` track. `kind`: 0 = px (`val` in px),
/// 1 = percent (`val` in hundredths of a percent), 2 = `fr` (`val` in
/// hundredths of a fraction), 3 = `auto` (sized from the widest item of the
/// column). `min` is the lower bound of `minmax(<min>, ...)` in px (0 when the
/// track has none) and floors the track when it is sized as `fr`.
#[derive(Clone, Copy)]
struct GTrack {
    val: i32,
    kind: u8,
    min: i32,
}

const GTRACK_AUTO: GTrack = GTrack {
    val: 0,
    kind: 3,
    min: 0,
};

/// Skip separators between tracks (whitespace, list commas and named-line
/// groups such as `[sidebar-start]`, which carry no size).
fn gskip(b: &[u8], i: &mut usize) {
    let mut guard = 0usize;
    while *i < b.len() && guard < b.len().saturating_add(8) {
        guard += 1;
        let c = b[*i];
        if c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' || c == b',' {
            *i += 1;
        } else if c == b'[' {
            let mut j = *i + 1;
            while j < b.len() && b[j] != b']' {
                j += 1;
            }
            *i = if j < b.len() { j + 1 } else { b.len() };
        } else {
            break;
        }
    }
}

/// Case-insensitive prefix test at `i`.
fn gstarts(b: &[u8], i: usize, word: &[u8]) -> bool {
    if i + word.len() > b.len() {
        return false;
    }
    let mut k = 0usize;
    while k < word.len() {
        if b[i + k].to_ascii_lowercase() != word[k] {
            return false;
        }
        k += 1;
    }
    true
}

/// Parse a non-negative number scaled by 100 (so `1.5` is 150). Returns
/// `None` when there are no digits.
fn gnum(b: &[u8], i: &mut usize) -> Option<i32> {
    let mut n: i32 = 0;
    let mut got = false;
    while *i < b.len() && b[*i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((b[*i] - b'0') as i32);
        got = true;
        *i += 1;
    }
    let mut frac = 0i32;
    if *i < b.len() && b[*i] == b'.' {
        *i += 1;
        let mut scale = 10i32;
        while *i < b.len() && b[*i].is_ascii_digit() {
            if scale > 0 {
                frac = frac.saturating_add(((b[*i] - b'0') as i32).saturating_mul(scale));
                scale /= 10;
            }
            got = true;
            *i += 1;
        }
    }
    if got {
        Some(n.saturating_mul(100).saturating_add(frac))
    } else {
        None
    }
}

/// Index just past the `)` matching the `(` that was already consumed before
/// `from` (clamped to the end of the slice).
fn gafter_paren(b: &[u8], from: usize) -> usize {
    let mut depth = 1i32;
    let mut j = from;
    while j < b.len() {
        if b[j] == b'(' {
            depth += 1;
        } else if b[j] == b')' {
            depth -= 1;
            if depth <= 0 {
                return j + 1;
            }
        }
        j += 1;
    }
    b.len()
}

/// Parse one track atom: a length (`px`/`rem`/`em`/`%`), an `fr` unit or an
/// intrinsic keyword (`auto`, `min-content`, `max-content`, `fit-content`).
fn gatom(b: &[u8], i: &mut usize, fs: i32) -> Option<GTrack> {
    gskip(b, i);
    if *i >= b.len() {
        return None;
    }
    if gstarts(b, *i, b"auto") {
        *i += 4;
        return Some(GTRACK_AUTO);
    }
    if gstarts(b, *i, b"min-content") {
        *i += 11;
        return Some(GTRACK_AUTO);
    }
    if gstarts(b, *i, b"max-content") {
        *i += 11;
        return Some(GTRACK_AUTO);
    }
    if gstarts(b, *i, b"fit-content") {
        *i += 11;
        if *i < b.len() && b[*i] == b'(' {
            *i += 1;
            *i = gafter_paren(b, *i);
        }
        return Some(GTRACK_AUTO);
    }
    let n = gnum(b, i)?;
    let px = n / 100;
    if *i < b.len() && b[*i] == b'%' {
        *i += 1;
        return Some(GTrack {
            val: n.clamp(0, 100000),
            kind: 1,
            min: 0,
        });
    }
    let mut unit = [0u8; 4];
    let mut ul = 0usize;
    while *i < b.len() && b[*i].is_ascii_alphabetic() {
        if ul < unit.len() {
            unit[ul] = b[*i].to_ascii_lowercase();
            ul += 1;
        }
        *i += 1;
    }
    if ul == 0 {
        // Unitless lengths are only valid as `0`; treat them as px.
        return Some(GTrack {
            val: px.max(0),
            kind: 0,
            min: 0,
        });
    }
    if ul == 2 && unit[0] == b'p' && unit[1] == b'x' {
        return Some(GTrack {
            val: px.max(0),
            kind: 0,
            min: 0,
        });
    }
    if ul == 3 && unit[0] == b'r' && unit[1] == b'e' && unit[2] == b'm' {
        return Some(GTrack {
            val: px.saturating_mul(16).max(0),
            kind: 0,
            min: 0,
        });
    }
    if ul == 2 && unit[0] == b'e' && unit[1] == b'm' {
        return Some(GTrack {
            val: px.saturating_mul(fs.max(1)).max(0),
            kind: 0,
            min: 0,
        });
    }
    if ul == 2 && unit[0] == b'f' && unit[1] == b'r' {
        return Some(GTrack {
            val: n.clamp(0, 1000000),
            kind: 2,
            min: 0,
        });
    }
    if ul == 2 && (unit[0] == b'v' && (unit[1] == b'w' || unit[1] == b'h')) {
        // No viewport size reaches layout, so a viewport unit is approximated
        // as a percentage of the grid container (close enough for headers).
        return Some(GTrack {
            val: n.clamp(0, 100000),
            kind: 1,
            min: 0,
        });
    }
    None
}

/// `minmax(<min>, <max>)`: the max bound wins, but an `auto` / `min-content` /
/// `max-content` max bound falls back to the min bound.
fn gminmax(b: &[u8], i: &mut usize, fs: i32) -> Option<GTrack> {
    *i += 7; // past "minmax("
    let lower = gatom(b, i, fs)?;
    gskip(b, i);
    if *i < b.len() && b[*i] == b',' {
        *i += 1;
    }
    let upper = gatom(b, i, fs)?;
    gskip(b, i);
    if *i < b.len() && b[*i] == b')' {
        *i += 1;
    }
    // A `minmax()` floor also applies to a `1fr` track: browsers overflow the
    // container rather than collapse the track to nothing.
    let mut min = 0i32;
    if lower.kind == 0 || lower.kind == 1 {
        min = lower.val.max(0);
    }
    let t = if upper.kind == 3 { lower } else { upper };
    Some(GTrack {
        val: t.val,
        kind: t.kind,
        min: min,
    })
}

/// `repeat(<count>, <track-list>)`: expand up to the track cap. Returns false
/// when the form is not understood (the caller then falls back to block flow).
fn grepeat(
    b: &[u8],
    i: &mut usize,
    out: &mut [GTrack; MAX_GRID_TRACKS],
    n: &mut usize,
    fs: i32,
) -> bool {
    *i += 7; // past "repeat("
    gskip(b, i);
    let count = match gnum(b, i) {
        Some(v) => (v / 100).clamp(1, MAX_GRID_TRACKS as i32) as usize,
        None => return false,
    };
    gskip(b, i);
    if *i < b.len() && b[*i] == b',' {
        *i += 1;
    }
    gskip(b, i);
    let inner_start = *i;
    let inner_end = gafter_paren(b, inner_start);
    // Parse the inner list (one level deep: atoms and `minmax()`).
    let mut inner = [GTRACK_AUTO; MAX_GRID_TRACKS];
    let mut n_inner = 0usize;
    let mut k = inner_start;
    let limit = inner_end.saturating_sub(1).min(b.len());
    let mut guard = 0usize;
    while k < limit && n_inner < MAX_GRID_TRACKS && guard < MAX_GRID_TRACKS * 2 {
        guard += 1;
        gskip(b, &mut k);
        if k >= limit {
            break;
        }
        let t = if gstarts(b, k, b"minmax(") {
            gminmax(b, &mut k, fs)
        } else {
            gatom(b, &mut k, fs)
        };
        match t {
            Some(t) => {
                inner[n_inner] = t;
                n_inner += 1;
            }
            // An unreadable inner track makes the whole declaration unusable.
            None => return false,
        }
    }
    if n_inner == 0 {
        return false;
    }
    let mut rep = 0usize;
    while rep < count && *n + n_inner <= MAX_GRID_TRACKS {
        let mut q = 0usize;
        while q < n_inner {
            out[*n] = inner[q];
            *n += 1;
            q += 1;
        }
        rep += 1;
    }
    *i = inner_end;
    true
}

/// Parse a `grid-template-columns` value into tracks. Returns 0 when the value
/// is empty or not understood at all (the caller then uses block flow).
fn parse_grid_tracks(bytes: &[u8], fs: i32, out: &mut [GTrack; MAX_GRID_TRACKS]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    let mut guard = 0usize;
    while i < bytes.len() && n < MAX_GRID_TRACKS && guard < MAX_GRID_TRACKS * 4 {
        guard += 1;
        gskip(bytes, &mut i);
        if i >= bytes.len() {
            break;
        }
        if gstarts(bytes, i, b"repeat(") {
            if !grepeat(bytes, &mut i, out, &mut n, fs) {
                return 0;
            }
            continue;
        }
        let before = i;
        let t = if gstarts(bytes, i, b"minmax(") {
            gminmax(bytes, &mut i, fs)
        } else {
            gatom(bytes, &mut i, fs)
        };
        match t {
            Some(t) => {
                out[n] = t;
                n += 1;
            }
            None => return 0,
        }
        // Never spin: an unread token means the declaration is not plain CSS
        // grid syntax, so the container degrades instead of looping on it.
        if i == before {
            return 0;
        }
    }
    n
}

/// Max-content border-box width of one grid item, including its own edges and
/// horizontal margins (the `auto` track sizing input).
fn grid_item_max_w(dom: &Dom, styles: &Styles, node: u16, depth: u8) -> i32 {
    let st = styles.get(node);
    let edge = (st.padding.l.max(0) as i32)
        .saturating_add(st.padding.r.max(0) as i32)
        .saturating_add(st.border.l.max(0) as i32)
        .saturating_add(st.border.r.max(0) as i32)
        .saturating_add(st.margin.l.max(0) as i32)
        .saturating_add(st.margin.r.max(0) as i32);
    let w = if st.width > 0 {
        st.width as i32
    } else {
        // `measure_box` stops on its own recursion cap, so a deep subtree
        // cannot run away here.
        let mut m = Measure::new();
        measure_box(dom, styles, node, depth, 0, &mut m);
        let (max_w, _min_w) = m.finish();
        max_w
    };
    w.saturating_add(edge).max(0)
}

/// Min-content border-box width of one grid item (the shrink floor of an
/// `auto` track). An item with an explicit width cannot shrink below it, and a
/// leaf's min-content is its widest word, which is what `Measure` reports.
fn grid_item_min_w(dom: &Dom, styles: &Styles, node: u16, depth: u8) -> i32 {
    let st = styles.get(node);
    let edge = (st.padding.l.max(0) as i32)
        .saturating_add(st.padding.r.max(0) as i32)
        .saturating_add(st.border.l.max(0) as i32)
        .saturating_add(st.border.r.max(0) as i32)
        .saturating_add(st.margin.l.max(0) as i32)
        .saturating_add(st.margin.r.max(0) as i32);
    let w = if st.width > 0 {
        st.width as i32
    } else {
        let mut m = Measure::new();
        measure_box(dom, styles, node, depth, 0, &mut m);
        let (_max_w, min_w) = m.finish();
        min_w
    };
    w.saturating_add(edge).max(0)
}
///
/// `Style.grid_col_span` (user/kimi-gui/src/web/mod.rs) is filled by the
/// cascade for `grid-column: span N`, `grid-column: A / span B` and the
/// `locator` attribute, and 0 means "auto" (one track). The rest of
/// `layout_grid` handles wider items: the cursor advances by the span and the
/// item box covers the spanned tracks plus the gaps between them.
fn grid_item_span(styles: &Styles, node: u16) -> usize {
    (styles.get(node).grid_col_span.max(1) as usize).min(MAX_GRID_TRACKS)
}

/// Hash of a `grid-template-areas` name, FNV-1a over the raw bytes (the same
/// scheme the SVG code uses for element ids, so no allocation is needed).
fn grid_word_hash(bytes: &[u8]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    let mut i = 0usize;
    while i < bytes.len() && i < 64 {
        h ^= bytes[i] as u32;
        h = h.wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}

/// Width/height caps for the `grid-template-areas` map (16 columns x 24 rows,
/// the same order of magnitude as a real page layout skeleton).
const MAX_AREA_COLS: usize = 16;
const MAX_AREA_ROWS: usize = 24;

/// The name map of `grid-template-areas`: one hash per cell, 0 for the `.`
/// placeholder. Row/column counts come from the widest/longest quoted string.
#[derive(Clone, Copy)]
struct AreaMap {
    names: [[u32; MAX_AREA_COLS]; MAX_AREA_ROWS],
    rows: usize,
    cols: usize,
}

impl AreaMap {
    const EMPTY: AreaMap = AreaMap {
        names: [[0; MAX_AREA_COLS]; MAX_AREA_ROWS],
        rows: 0,
        cols: 0,
    };

    /// Parse the raw declaration text. Anything outside the quoted rows is
    /// skipped, extra columns/rows beyond the caps are dropped, and a broken
    /// quote simply ends the map (never an index).
    fn parse(bytes: &[u8]) -> AreaMap {
        let mut map = AreaMap::EMPTY;
        let mut i = 0usize;
        while i < bytes.len() && map.rows < MAX_AREA_ROWS {
            let quote = bytes[i];
            if quote != b'"' && quote != b'\'' {
                i += 1;
                continue;
            }
            i += 1;
            let mut col = 0usize;
            while i < bytes.len() && bytes[i] != quote && col < MAX_AREA_COLS {
                let c = bytes[i];
                if matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < bytes.len() && bytes[i] != quote && i - start < 64 {
                    let b = bytes[i];
                    if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
                        break;
                    }
                    i += 1;
                }
                let word = &bytes[start..i];
                map.names[map.rows][col] = if word.len() == 1 && word[0] == b'.' {
                    0
                } else {
                    grid_word_hash(word)
                };
                col += 1;
            }
            if col > map.cols {
                map.cols = col;
            }
            map.rows += 1;
            // Skip the rest of this quoted row (a long name or trailing space).
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
        }
        map
    }

    /// Bounding box of one name: first row/column and exclusive end row/column.
    fn find(&self, hash: u32) -> Option<(usize, usize, usize, usize)> {
        if hash == 0 {
            return None;
        }
        let mut r0 = usize::MAX;
        let mut c0 = usize::MAX;
        let mut r1 = 0usize;
        let mut c1 = 0usize;
        let mut r = 0usize;
        while r < self.rows {
            let mut c = 0usize;
            while c < self.cols {
                if self.names[r][c] == hash {
                    if r < r0 {
                        r0 = r;
                    }
                    if c < c0 {
                        c0 = c;
                    }
                    if r + 1 > r1 {
                        r1 = r + 1;
                    }
                    if c + 1 > c1 {
                        c1 = c + 1;
                    }
                }
                c += 1;
            }
            r += 1;
        }
        if r0 == usize::MAX {
            None
        } else {
            Some((r0, c0, r1, c1))
        }
    }
}

/// Track index a CSS grid line addresses. `1` is the first line, `-1` is the
/// last line (the one after the final track), so a positive line is
/// `line - 1` and a negative line is `ncols + 1 + line`. The result is not
/// clamped here; callers clamp to the track count.
fn grid_line_index(line: i16, tracks: usize) -> usize {
    if line > 0 {
        (line as usize).saturating_sub(1)
    } else if line < 0 {
        let n = tracks as i32;
        let v = n.saturating_add(1).saturating_add(line as i32);
        if v <= 0 {
            0
        } else {
            (v as usize).min(tracks)
        }
    } else {
        0
    }
}

/// Whether `span` consecutive columns starting at `col` in `row` are free.
fn grid_cells_free(occ: &[u16; MAX_AREA_ROWS], row: i32, col: usize, span: usize) -> bool {
    if row < 0 || row as usize >= MAX_AREA_ROWS {
        return true;
    }
    let mut s = 0usize;
    let bits = occ[row as usize];
    while s < span {
        let c = col + s;
        if c < 16 && bits & (1u16 << c) != 0 {
            return false;
        }
        s += 1;
    }
    true
}

/// Mark `span` columns of `row` as occupied (rows past the map are not tracked,
/// which only means the cursor cannot avoid them).
fn grid_mark(occ: &mut [u16; MAX_AREA_ROWS], row: i32, col: usize, span: usize) {
    if row < 0 || row as usize >= MAX_AREA_ROWS {
        return;
    }
    let mut s = 0usize;
    while s < span {
        let c = col + s;
        if c < 16 {
            occ[row as usize] |= 1u16 << c;
        }
        s += 1;
    }
}

/// Lay out a grid container's children and return the used content height
/// (relative to `y`). Returns `None` when the track list cannot be parsed, so
/// the caller falls back to block flow for the whole container.
fn layout_grid(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    frags: &mut FragList,
    node: u16,
    x: i32,
    y: i32,
    width: i32,
    depth: u8,
    icb_w: i32,
) -> Option<i32> {
    if depth > MAX_DEPTH || (node as usize) >= dom.count {
        return Some(0);
    }
    let st = styles.get(node);
    let fs = if st.font_size > 0 {
        st.font_size as i32
    } else {
        16
    };
    let mut tracks = [GTRACK_AUTO; MAX_GRID_TRACKS];
    // `grid_cols` is normally a slice of the document text arena, but the
    // cascade may assemble it at compute time (`var()` expansion); `grid_text`
    // resolves both forms to bytes.
    // The out-of-flow stack must be left exactly as it was if this container
    // turns out not to be a usable grid: the block-flow fallback records the
    // same children, and a leftover entry would lay them out twice.
    let out_mark = unsafe { OUT_N };
    let mut ncols = parse_grid_tracks(
        crate::web::css::grid_text(dom, st.grid_cols),
        fs,
        &mut tracks,
    );
    // Named areas can define the column count on their own. That is how a page
    // survives `grid-template-columns: var(--undefined)`: the declaration is
    // invalid at computed-value time, but the area map still describes the
    // columns, so the container keeps its items instead of dropping them.
    let areas = AreaMap::parse(crate::web::css::grid_text(dom, st.grid_areas));
    if ncols == 0 {
        if areas.cols == 0 {
            return None;
        }
        ncols = areas.cols.min(MAX_GRID_TRACKS);
    } else if areas.cols > ncols {
        let mut c = ncols;
        while c < areas.cols && c < MAX_GRID_TRACKS {
            tracks[c] = GTRACK_AUTO;
            c += 1;
        }
        if c > ncols {
            ncols = c;
        }
    }
    if ncols == 0 {
        return None;
    }
    // Row tracks: `grid-template-rows` shares the column parser (px, percent,
    // `auto`, `fr`, `repeat()`, `minmax()`). Only px and `auto` rows are
    // honoured: a percent or `fr` row behaves like `auto` (it grows to the
    // tallest item) because the grid container rarely has a definite height to
    // share between rows.
    let mut row_tracks = [GTRACK_AUTO; MAX_GRID_TRACKS];
    let mut n_rows_tracks = 0usize;
    // The row template handle is the low byte; the high byte carries the row
    // gap (see `Style::grid_rows`), so mask before indexing the table.
    let row_handle = (st.grid_rows & 0x00FF) as usize;
    if row_handle > 0 {
        if let Some(rt) = crate::web::css::grid_str_at(row_handle - 1) {
            n_rows_tracks = parse_grid_tracks(
                crate::web::css::grid_text(dom, rt),
                fs,
                &mut row_tracks,
            );
        }
    }
    // Auto placement: the direct element children in document order, one
    // column each unless the item declares a span (phase B). Out-of-flow
    // children keep their painter phase and are measured against the grid
    // container's content box.
    let mut items = [NIL; MAX_GRID_ITEMS];
    let mut item_col = [0usize; MAX_GRID_ITEMS];
    let mut item_span = [1usize; MAX_GRID_ITEMS];
    let mut item_row = [0i32; MAX_GRID_ITEMS];
    let mut n_items = 0usize;
    let mut child = dom.node(node).first;
    let mut guard = 0usize;
    while child != NIL && n_items < MAX_GRID_ITEMS && guard < MAX_ITER {
        guard += 1;
        let cn = *dom.node(child);
        let next = cn.next;
        if !cn.is_text {
            let cst = styles.get(child);
            if cst.display != Display::None {
                if is_out_of_flow(&cst) {
                    out_push(child, 0, 0, width.max(1), x, y, width, true);
                } else {
                    items[n_items] = child;
                    n_items += 1;
                }
            }
        }
        child = next;
    }
    // Placement. An item is placed by, in order of precedence: a name from
    // `grid-template-areas`, explicit grid lines (`grid-column: 2 / 4`,
    // `grid-row: 2`, the four-line `grid-area` shorthand), the older
    // `grid-column-start`/`locator` skip, or the row-major auto cursor.
    // Explicitly placed cells are tracked so the cursor never lands on top of
    // them.
    let mut occ = [0u16; MAX_AREA_ROWS];
    let mut cur_row = 0i32;
    let mut cur_col = 0usize;
    let mut kk = 0usize;
    while kk < n_items {
        let cst = styles.get(items[kk]);
        let mut row = 0i32;
        let mut col = 0usize;
        let mut span = grid_item_span(styles, items[kk]).max(1).min(ncols);
        let mut placed = false;
        let name = crate::web::css::grid_text(dom, cst.grid_area);
        if !name.is_empty() {
            if let Some((r0, c0, _r1, c1)) = areas.find(grid_word_hash(name)) {
                row = r0 as i32;
                col = c0.min(ncols - 1);
                span = (c1 - c0).max(1).min(ncols - col);
                placed = true;
            }
        }
        if !placed && (cst.grid_col_line != 0 || cst.grid_col_line_end != 0) {
            // Lines are 1-based and counted from the end when negative; the
            // end line is exclusive, so `2 / 4` covers tracks 1 and 2.
            let start = if cst.grid_col_line != 0 {
                grid_line_index(cst.grid_col_line, ncols)
            } else {
                grid_line_index(cst.grid_col_line_end, ncols).saturating_sub(1)
            };
            let start = start.min(ncols - 1);
            let end = if cst.grid_col_line_end != 0 {
                grid_line_index(cst.grid_col_line_end, ncols)
            } else {
                start + 1
            };
            let end = end.max(start + 1).min(ncols);
            col = start;
            span = end - start;
            placed = true;
        }
        if !placed && cst.grid_row_line > 0 {
            // A positive row line pins the row; rows are implicit, so the
            // value is used as-is (1 = first row).
            row = (cst.grid_row_line as i32).saturating_sub(1).max(0);
            placed = true;
        }
        if !placed {
            let skip = cst.grid_col_start as usize;
            if skip > 0 && skip < ncols && skip > cur_col {
                cur_col = skip;
            }
            // Advance the cursor until the item's cells are free, wrapping to
            // the next row. The guard keeps a malformed page from spinning.
            let mut guard = 0usize;
            while !grid_cells_free(&occ, cur_row, cur_col, span) && guard < MAX_GRID_ITEMS {
                guard += 1;
                cur_col += 1;
                if cur_col + span > ncols {
                    cur_col = 0;
                    cur_row = cur_row.saturating_add(1);
                }
            }
            row = cur_row;
            col = cur_col;
            cur_col += span;
            if cur_col >= ncols {
                cur_col = 0;
                cur_row = cur_row.saturating_add(1);
            }
        }
        item_row[kk] = row.min((MAX_GRID_ITEMS as i32) - 1);
        item_col[kk] = col;
        item_span[kk] = span;
        grid_mark(&mut occ, row, col, span);
        kk += 1;
    }
    let col_gap = st.gap.max(0) as i32;
    // `row-gap` (or the first value of a two-value `gap`) separates rows only;
    // it travels packed into the high byte of `grid_rows` (0 = unset, so the
    // row spacing falls back to the column gap).
    let row_code = (st.grid_rows >> 8) as i32;
    let row_gap = if row_code > 0 {
        row_code - 1
    } else {
        col_gap
    };
    let inner = (width - col_gap.saturating_mul((ncols as i32) - 1)).max(1);
    // `auto` tracks take the widest max-content width of the items placed in
    // that column (clamped to the container).
    let mut item_w = [0i32; MAX_GRID_ITEMS];
    let mut item_min_w = [0i32; MAX_GRID_ITEMS];
    let mut k = 0usize;
    while k < n_items {
        item_w[k] = grid_item_max_w(dom, styles, items[k], depth);
        item_min_w[k] = grid_item_min_w(dom, styles, items[k], depth);
        k += 1;
    }
    let mut auto_w = [0i32; MAX_GRID_TRACKS];
    let mut auto_min = [0i32; MAX_GRID_TRACKS];
    k = 0;
    while k < n_items {
        // An item spanning several tracks only needs its share of the width
        // from each of them (the gaps between the tracks are free space).
        let span = item_span[k].max(1);
        let share = (item_w[k] + (span as i32) - 1) / (span as i32);
        let min_share = (item_min_w[k] + (span as i32) - 1) / (span as i32);
        let mut s = 0usize;
        while s < span && item_col[k] + s < ncols {
            let c = item_col[k] + s;
            if share > auto_w[c] {
                auto_w[c] = share;
            }
            if min_share > auto_min[c] {
                auto_min[c] = min_share;
            }
            s += 1;
        }
        k += 1;
    }
    let mut col_w = [0i32; MAX_GRID_TRACKS];
    let mut fixed = 0i32;
    let mut pct_sum = 0i32;
    let mut auto_sum = 0i32;
    let mut fr_total = 0i32;
    let mut c = 0usize;
    while c < ncols {
        match tracks[c].kind {
            0 => {
                col_w[c] = tracks[c].val.max(0);
                fixed = fixed.saturating_add(col_w[c]);
            }
            1 => {
                col_w[c] = ((inner as i64) * (tracks[c].val.clamp(0, 100000) as i64) / 10000) as i32;
                pct_sum = pct_sum.saturating_add(col_w[c]);
            }
            2 => {
                fr_total = fr_total.saturating_add(tracks[c].val.max(0));
            }
            _ => {
                col_w[c] = auto_w[c].max(0).min(inner);
                auto_sum = auto_sum.saturating_add(col_w[c]);
            }
        }
        c += 1;
    }
    // `fr` tracks divide the space left over after the fixed, percent and auto
    // tracks (rounding remainder goes to the last `fr` track).
    let leftover = (inner - fixed - pct_sum - auto_sum).max(0);
    if fr_total > 0 {
        let mut used = 0i32;
        c = 0;
        while c < ncols {
            if tracks[c].kind == 2 {
                col_w[c] = ((leftover as i64) * (tracks[c].val.max(0) as i64) / (fr_total as i64)) as i32;
                if tracks[c].min > 0 && col_w[c] < tracks[c].min {
                    // `minmax(<px>, <fr>)`: the floor wins, the grid overflows.
                    col_w[c] = tracks[c].min;
                }
                if col_w[c] < 1 && leftover > 0 {
                    col_w[c] = 1;
                }
                used = used.saturating_add(col_w[c]);
            }
            c += 1;
        }
        c = ncols;
        while c > 0 {
            c -= 1;
            if tracks[c].kind == 2 {
                let extra = leftover.saturating_sub(used);
                if extra > 0 {
                    col_w[c] = col_w[c].saturating_add(extra);
                }
                break;
            }
        }
    }
    // Auto tracks start at their max-content share, then are sized like a
    // table's `auto` columns: give every column its min-content and hand the
    // remaining room out in proportion to how much more it wanted. When even
    // the min-content widths do not fit, shrink them proportionally. This is
    // what keeps a long link list beside an article from taking the page over.
    auto_sum = 0i32;
    c = 0;
    while c < ncols {
        if tracks[c].kind == 3 {
            auto_sum = auto_sum.saturating_add(col_w[c]);
        }
        c += 1;
    }
    let room = (inner - fixed - pct_sum).max(0);
    if auto_sum > room && auto_sum > 0 {
        let mut total_min = 0i32;
        c = 0;
        while c < ncols {
            if tracks[c].kind == 3 {
                total_min = total_min.saturating_add(auto_min[c].clamp(8, col_w[c].max(8)));
            }
            c += 1;
        }
        let total_min = total_min.max(1);
        if total_min >= room {
            let mut used = 0i32;
            let mut last = 0usize;
            c = 0;
            while c < ncols {
                if tracks[c].kind == 3 {
                    let mn = auto_min[c].clamp(8, col_w[c].max(8));
                    col_w[c] = ((mn as i64) * (room as i64) / (total_min as i64)) as i32;
                    if col_w[c] < 8 && room >= 8 {
                        col_w[c] = 8;
                    }
                    used = used.saturating_add(col_w[c]);
                    last = c;
                }
                c += 1;
            }
            let extra = room.saturating_sub(used);
            if extra > 0 {
                col_w[last] = col_w[last].saturating_add(extra);
            }
        } else {
            let mut want = 0i32;
            c = 0;
            while c < ncols {
                if tracks[c].kind == 3 {
                    let mn = auto_min[c].clamp(8, col_w[c].max(8));
                    want = want.saturating_add((col_w[c] - mn).max(0));
                }
                c += 1;
            }
            let free = room - total_min;
            let mut used = 0i32;
            let mut widest = 0usize;
            let mut widest_w = 0i32;
            c = 0;
            while c < ncols {
                if tracks[c].kind == 3 {
                    let mn = auto_min[c].clamp(8, col_w[c].max(8));
                    let extra = if want > 0 {
                        ((col_w[c] - mn).max(0) as i64 * free as i64 / want as i64) as i32
                    } else {
                        0
                    };
                    col_w[c] = mn.saturating_add(extra);
                    if col_w[c] > widest_w {
                        widest_w = col_w[c];
                        widest = c;
                    }
                    used = used.saturating_add(col_w[c]);
                }
                c += 1;
            }
            let rest = room.saturating_sub(used);
            if rest > 0 {
                col_w[widest] = col_w[widest].saturating_add(rest);
            }
        }
    }
    // No usable width in any track means this container cannot be a grid (a
    // template of `0 0 ...`, or an area map that produced nothing): fall back
    // to block flow and drop the out-of-flow entries recorded for the grid
    // path so the fallback does not place those children twice.
    let mut usable = 0i32;
    c = 0;
    while c < ncols {
        usable = usable.saturating_add(col_w[c]);
        c += 1;
    }
    if usable <= 0 {
        out_truncate(out_mark);
        return None;
    }
    let mut col_x = [0i32; MAX_GRID_TRACKS];
    let mut cx = x;
    c = 0;
    while c < ncols {
        col_x[c] = cx;
        cx = cx.saturating_add(col_w[c]).saturating_add(col_gap);
        c += 1;
    }
    // Rows: an explicit `grid-template-rows` px track keeps its height; `auto`,
    // percent and `fr` tracks grow to the tallest item, since the container
    // has no definite height to share between rows. Rows without a declared
    // track are `auto`. Vertical margins do not collapse inside a grid, then
    // `row-gap` separates consecutive rows. Explicit placement can put items
    // in any row, so every row index up to the largest used one is walked.
    let mut n_rows = n_rows_tracks.min(MAX_GRID_ITEMS);
    k = 0;
    while k < n_items {
        let r = item_row[k];
        if r >= 0 {
            let used = (r as usize).saturating_add(1);
            if used > n_rows {
                n_rows = used.min(MAX_GRID_ITEMS);
            }
        }
        k += 1;
    }
    let mut row_y = y;
    // Frag range and used height of every item, kept so a row can stretch the
    // boxes of items with `height: auto` to the row height once the row is
    // known (CSS Grid's default `align-self: stretch`). Text inside a
    // stretched item keeps its start alignment.
    let mut item_frag0 = [0usize; MAX_GRID_ITEMS];
    let mut item_h = [0i32; MAX_GRID_ITEMS];
    let mut ri = 0usize;
    while ri < n_rows {
        // An explicit px track sets the row's minimum height; items can make
        // it taller (`grid-template-rows: 40px` with a 60 px card keeps 60).
        let mut row_h = 0i32;
        if ri < n_rows_tracks && row_tracks[ri].kind == 0 {
            row_h = row_tracks[ri].val.max(0);
        }
        k = 0;
        while k < n_items {
            if item_row[k] == ri as i32 {
                let item = items[k];
                let cst = styles.get(item);
                let ml = cst.margin.l.max(0) as i32;
                let mr = cst.margin.r.max(0) as i32;
                let mt = cst.margin.t.max(0) as i32;
                let mb = cst.margin.b.max(0) as i32;
                // Content width of the item box: the spanned tracks plus the
                // gaps they enclose, minus the item's own side margins.
                let mut tracks_w = 0i32;
                let mut s = 0usize;
                while s < item_span[k] && item_col[k] + s < ncols {
                    tracks_w = tracks_w.saturating_add(col_w[item_col[k] + s]);
                    if s + 1 < item_span[k] && item_col[k] + s + 1 < ncols {
                        tracks_w = tracks_w.saturating_add(col_gap);
                    }
                    s += 1;
                }
                let iw = (tracks_w - ml - mr).max(1);
                let iy = row_y.saturating_add(mt);
                item_frag0[k] = frags.count;
                let h = layout_block(
                    dom,
                    styles,
                    images,
                    frags,
                    item,
                    col_x[item_col[k]].saturating_add(ml),
                    iy,
                    iw,
                    depth,
                    0,
                    0,
                    0,
                    icb_w,
                    CB_H_INDEFINITE,
                    FloatBox::NONE,
                );
                let total = mt.saturating_add(h).saturating_add(mb);
                item_h[k] = total;
                if total > row_h {
                    row_h = total;
                }
            }
            k += 1;
        }
        // Default grid alignment is `stretch`: an item with `height: auto`
        // fills its row. Only the item's own background/border boxes grow;
        // its content keeps start alignment.
        k = 0;
        while k < n_items {
            if item_row[k] == ri as i32 {
                let cst = styles.get(items[k]);
                let delta = row_h - item_h[k];
                if delta > 0 && cst.height <= 0 {
                    let mut f = item_frag0[k];
                    while f < frags.count {
                        let fr = &mut frags.items[f];
                        if fr.node == items[k]
                            && (fr.kind == FragKind::Bg || fr.kind == FragKind::Border)
                        {
                            fr.rect.h = fr.rect.h.saturating_add(delta);
                        }
                        f += 1;
                    }
                }
            }
            k += 1;
        }
        row_y = row_y.saturating_add(row_h.max(1));
        if ri + 1 < n_rows {
            row_y = row_y.saturating_add(row_gap);
        }
        ri += 1;
    }
    Some((row_y - y).max(0))
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// First element that looks like page content, used when there is no `<body>`.
fn first_content(dom: &Dom) -> u16 {
    let mut i = 0usize;
    while i < dom.count {
        let id = i as u16;
        let n = dom.node(id);
        if n.is_element()
            && matches!(
                n.tag,
                Tag::Div
                    | Tag::Main
                    | Tag::Section
                    | Tag::Article
                    | Tag::P
                    | Tag::Ul
                    | Tag::Ol
                    | Tag::Table
                    | Tag::Center
                    | Tag::Pre
                    | Tag::H1
                    | Tag::H2
                    | Tag::H3
                    | Tag::Body
            )
        {
            return id;
        }
        i += 1;
    }
    NIL
}

/// Lay out `dom` into `frags` for a viewport `width` x `height` CSS px.
///
/// `images` is used only to learn the intrinsic size of an `<img>` that has no
/// size attribute and no CSS size; pass an empty store and such images fall
/// back to the 4:3 placeholder box.
///
/// `height` is the content rect height the painter will use. It is needed by
/// `position: fixed` boxes anchored with `bottom` (tab bars, menus): those are
/// placed `bottom` px above the viewport's bottom edge. Pass
/// [`CB_H_INDEFINITE`] (0) when the viewport height is unknown, and such a box
/// keeps its static position instead.
pub fn build(
    dom: &Dom,
    styles: &Styles,
    images: &ImageStore,
    width: i32,
    height: i32,
    frags: &mut FragList,
) {
    frags.clear();
    // A fresh document starts with an empty deferral stack (a previous pass
    // that bailed out early may have left entries behind).
    out_truncate(0);
    // The painter gets the sticky boxes of this pass only.
    // SAFETY: single-threaded GUI; reset before any box is recorded.
    unsafe {
        STICKY_N = 0;
        // The body starts a fresh formatting context, so `clear` must not be
        // pushed down by a float of the previous pass.
        CLEAR_BOTTOM = 0;
        // The float register is page state: a float of the previous document
        // must not make boxes of this one grow to cover it. Leaving it set made
        // every load of a float-heavy page (Minerva) grow the document by one
        // full page height, because the box that establishes a formatting
        // context read a stale bottom.
        FLOAT_REG_SIDE = 0;
        FLOAT_REG_X = 0;
        FLOAT_REG_W = 0;
        FLOAT_REG_BOTTOM = 0;
        FLOAT_GEN = 0;
        // Table placement and the pinned fixed-width box are per-document too.
        PLACE_N = 0;
        WIDTH_FIXED = NIL;
    }
    if dom.count == 0 || dom.root == NIL || (dom.root as usize) >= dom.count {
        frags.height = 0;
        return;
    }
    let w = if width > 0 { width } else { 480 };
    let mut start = dom.find(dom.root, Tag::Body);
    if start != NIL && (start as usize) >= dom.count {
        start = NIL;
    }
    if start == NIL {
        start = first_content(dom);
    }
    if start == NIL {
        frags.height = 0;
        return;
    }
    let st = styles.get(start);
    // The outermost box keeps its own margins (the browser body margin).
    let ml = st.margin.l.max(0) as i32;
    let mr = st.margin.r.max(0) as i32;
    let mt = st.margin.t.max(0) as i32;
    let mb = st.margin.b.max(0) as i32;
    // The initial containing block is the content rect: its width is the layout
    // width, its origin is the document origin (paint translates by the
    // scroll offset, so document coordinates double as viewport coordinates at
    // scroll 0). Its height is not known while laying out, so vertical
    // percentages against it fall back to auto.
    let icb_w = w;
    let bottom = if dom.node(start).is_text {
        layout_children(
            dom,
            styles,
            images,
            frags,
            start,
            0,
            0,
            w,
            0,
            icb_w,
            CB_H_INDEFINITE,
            FloatBox::NONE,
        )
    } else if is_block(st.display) {
        let sw = (w - ml - mr).max(1);
        let h = layout_block(
            dom,
            styles,
            images,
            frags,
            start,
            ml,
            mt,
            sw,
            0,
            0,
            0,
            0,
            icb_w,
            CB_H_INDEFINITE,
            FloatBox::NONE,
        );
        mt.saturating_add(h).saturating_add(mb)
    } else if st.display == Display::None {
        0
    } else {
        layout_children(
            dom,
            styles,
            images,
            frags,
            start,
            0,
            0,
            w,
            0,
            icb_w,
            CB_H_INDEFINITE,
            FloatBox::NONE,
        )
    };
    frags.height = bottom.max(0);
    // A `bottom`-anchored fixed box needs the viewport height, which only
    // `build_viewport` receives; anchor it once the document is laid out, then
    // move every fixed box to the end of the list so it paints above the page.
    if height > 0 {
        anchor_fixed(dom, styles, frags, height);
    }
    if frags.count > 1 && pinned_any(dom, styles, frags) {
        raise_pinned(dom, styles, frags);
    }
}

/// Shift `position: fixed` boxes that are anchored with `bottom` (and have a
/// definite `height`) down to `bottom` px above the viewport's bottom edge.
/// Their whole subtree moves with them.
fn anchor_fixed(dom: &Dom, styles: &Styles, frags: &mut FragList, vp_h: i32) {
    if vp_h <= 0 || frags.count == 0 {
        return;
    }
    /// At most this many fixed boxes are anchored per page.
    const MAX_FIXED: usize = 32;
    let mut nodes = [NIL; MAX_FIXED];
    let mut delta = [0i32; MAX_FIXED];
    let mut n = 0usize;
    let mut id = 0u16;
    while (id as usize) < dom.count && n < MAX_FIXED {
        let st = styles.get(id);
        // `top: auto; bottom: <v>` with a definite height.
        if st.position == 3
            && st.height > 0
            && (st.inset_auto & 0b0001) != 0
            && (st.inset_auto & 0b0100) == 0
        {
            let mut bottom = st.inset[2].max(0) as i32;
            if st.inset_pct & 0b0100 != 0 {
                bottom = ((vp_h as i64) * (bottom as i64) / 100) as i32;
            }
            let target = vp_h.saturating_sub(bottom).saturating_sub(st.height as i32);
            // The box's own top comes from its background/border fragment.
            let mut cur = i32::MIN;
            let mut i = 0usize;
            while i < frags.count {
                let f = &frags.items[i];
                if f.node == id && (f.kind == FragKind::Bg || f.kind == FragKind::Border) {
                    cur = f.rect.y;
                    break;
                }
                i += 1;
            }
            if cur != i32::MIN && cur != target {
                nodes[n] = id;
                delta[n] = target.saturating_sub(cur);
                n += 1;
            }
        }
        id = id.saturating_add(1);
    }
    if n == 0 {
        return;
    }
    let mut i = 0usize;
    while i < frags.count {
        let mut par = frags.items[i].node;
        let mut steps = 0u32;
        let mut hit = false;
        while !hit && par != NIL && (par as usize) < dom.count && steps < 32 {
            let mut k = 0usize;
            while k < n {
                if nodes[k] == par {
                    let f = &mut frags.items[i];
                    f.rect.y = f.rect.y.saturating_add(delta[k]);
                    hit = true;
                    break;
                }
                k += 1;
            }
            par = dom.node(par).parent;
            steps += 1;
        }
        i += 1;
    }
}

/// True when at least one fragment belongs to a `position: fixed` subtree.
fn pinned_any(dom: &Dom, styles: &Styles, frags: &FragList) -> bool {
    let mut i = 0usize;
    while i < frags.count {
        if is_fixed_subtree(dom, styles, frags.items[i].node) {
            return true;
        }
        i += 1;
    }
    false
}

/// Stable partition: keep the normal-flow fragments where they are and append
/// the `position: fixed` ones (in document order) so they paint last.
fn raise_pinned(dom: &Dom, styles: &Styles, frags: &mut FragList) {
    /// Fixed boxes are small in practice; this caps the temporary copy.
    const MAX_PINNED: usize = 256;
    let mut tmp = [Frag::EMPTY; MAX_PINNED];
    let mut n = 0usize;
    let mut w = 0usize;
    let mut i = 0usize;
    while i < frags.count {
        let f = frags.items[i];
        if n < MAX_PINNED && is_fixed_subtree(dom, styles, f.node) {
            tmp[n] = f;
            n += 1;
        } else {
            frags.items[w] = f;
            w += 1;
        }
        i += 1;
    }
    let mut k = 0usize;
    while k < n {
        frags.items[w + k] = tmp[k];
        k += 1;
    }
}

/// True when `node` or one of its ancestors (bounded walk) is `position: fixed`.
fn is_fixed_subtree(dom: &Dom, styles: &Styles, node: u16) -> bool {
    let mut cur = node;
    let mut steps = 0u32;
    while cur != NIL && (cur as usize) < dom.count && steps < 32 {
        if styles.get(cur).position == 3 {
            return true;
        }
        cur = dom.node(cur).parent;
        steps += 1;
    }
    false
}