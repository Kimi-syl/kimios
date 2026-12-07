//! Box layout: DOM + computed styles -> a flat display list.
//!
//! Contract: `layout::build(&dom, &styles, viewport_width, &mut frags)` walks
//! the tree, applies the CSS box model (block flow, inline text with line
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
//!   with the image store key; rect = the reserved box (width/height attrs, or
//!   200x150, clamped to the line width keeping the ratio).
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
//! * `inline-block` and `table-cell` are laid out as full-width blocks; a
//!   `<table>` gets a content-based grid: one row per `<tr>`, cells side by
//!   side in columns sized from the widest cell of the column (max-content),
//!   shrinking to min-content plus a proportional share when the table does
//!   not fit. `<img>` boxes count at their reserved size and nested blocks are
//!   measured up to three levels deep. A block child counts at its own
//!   `width` plus padding/border, so a borderless sprite block still gets a
//!   column. `colspan` is inferred: a row with fewer cells than the table has
//!   columns hands the missing columns to its first empty cell (the usual
//!   `<td colspan="2"></td>` placeholder), or spreads them over the empty cells
//!   at the start of the row; `rowspan` and `<col width>` are not supported. An
//!   author `width` on a cell acts as a floor. `cellspacing` is honoured (two
//!   pixels when the attribute is missing), so cells have a gutter around them.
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
//!   not wrap; `nowrap` collapses but never wraps.
//! * Line boxes are at least 1.4 em tall (`line_h`) so ascenders, descenders and
//!   underlines of neighbouring lines never touch.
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

use super::{
    Align, Display, Dom, Frag, FragKind, FragList, Rect, Str, Style, Styles, Tag, WhiteSpace,
    CTL_BUTTON, CTL_CHECKBOX, CTL_CHECKED, CTL_HIDDEN, CTL_RADIO, CTL_RESET, CTL_SUBMIT,
    CTL_TEXTAREA, MAX_FRAGS, MAX_NODES, NIL,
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
const MAX_TROWS: usize = 64;
/// Columns tracked for one table (the rest are ignored).
const MAX_TCOLS: usize = 16;
/// Cap for a measured width, so hostile markup cannot overflow the sums.
const SIZE_CAP: i32 = 4096;
/// Nested blocks the column sizing looks into before falling back to a share
/// of the table width.
const MAX_SIZE_DEPTH: u8 = 3;
/// Out-of-flow (absolute/fixed) children deferred per container until
/// the normal flow has been laid out and emitted (paint order: flow first).
const MAX_OUT: usize = 16;
/// "No definite containing-block height": a percentage height then behaves as
/// `auto`, exactly like a browser resolving `height: 100%` inside a box whose
/// height comes from its content.
const CB_H_INDEFINITE: i32 = -1;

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
    let font = crate::theme::ui_font();
    let em = if font.em > 0 { font.em as i32 } else { 1 };
    if let Some(g) = font.glyph_for(ch as u32) {
        let adv = if ch == ' ' {
            (g.advance as i32).max(em / 4)
        } else {
            g.advance as i32
        };
        return scale_advance(adv, size, em);
    }
    if let Some(fb) = crate::font_store::cjk() {
        let fem = if fb.em > 0 { fb.em as i32 } else { 1 };
        if let Some(g) = fb.glyph_for(ch as u32) {
            let adv = if ch == ' ' {
                (g.advance as i32).max(fem / 4)
            } else {
                g.advance as i32
            };
            return scale_advance(adv, size, fem);
        }
    }
    ((size as i64 * 2) / 5) as i32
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
    let size = size.clamp(1, 512) as i64;
    let font = crate::theme::ui_font();
    let em = if font.em > 0 { font.em as i64 } else { 1 };
    if let Some(g) = font.glyph_for(ch as u32) {
        let adv = if ch == ' ' {
            (g.advance as i64).max(em / 4)
        } else {
            g.advance as i64
        };
        return (adv * size * 64 + em / 2) / em;
    }
    if let Some(fb) = crate::font_store::cjk() {
        let fem = if fb.em > 0 { fb.em as i64 } else { 1 };
        if let Some(g) = fb.glyph_for(ch as u32) {
            let adv = if ch == ' ' {
                (g.advance as i64).max(fem / 4)
            } else {
                g.advance as i64
            };
            return (adv * size * 64 + fem / 2) / fem;
        }
    }
    (size * 2 * 64) / 5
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

/// Line box height for `st`: never tighter than 1.4 em, so ascenders,
/// descenders and underlines of neighbouring lines stay apart. The painter
/// centres the em box inside this height, exactly like `paint.rs` does for
/// every `Text` fragment.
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
        pct_h(size, 150)
    };
    let min = pct_h(size, 140);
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
        Display::Block | Display::ListItem | Display::TableRow | Display::TableCell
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
    /// Only whitespace; trimmed when it ends up last on the line.
    space: bool,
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
        space: false,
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

    fn reset(&mut self) {
        self.pen = self.x;
        self.last = self.x;
        self.h = 0;
        self.n = 0;
        self.any = false;
        self.last_space = false;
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

    fn full(&self) -> bool {
        self.frags.count >= MAX_FRAGS
    }

    fn push(&mut self, f: Frag) {
        if self.frags.count < MAX_FRAGS {
            self.frags.push(f);
        }
    }

    fn text_frag(&mut self, rect: Rect, node: u16, text: Str, line_start: bool) {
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
                // runs line up with the painter's fractional advances.
                let w = if c.img {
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
                    space: false,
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
                space: true,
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
            self.line.reset();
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
        if n > 0 && used < avail {
            off = match self.align {
                Align::Center => (avail - used) / 2,
                Align::Right => avail - used,
                _ => 0,
            }
            .max(0);
        }
        let y = self.y;
        let mut i = 0usize;
        let mut first = true;
        while i < n && !self.full() {
            let r = self.line.runs[i];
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
                if q.img || q.node != r.node || q.bg != r.bg || q.start != end_off {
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
            let base = self.dom.node(r.node).text;
            let text = Str {
                off: base.off.saturating_add(r.start),
                len: end_off.saturating_sub(r.start),
            };
            self.text_frag(rect, r.node, text, first);
            first = false;
            i = j;
        }
        self.emitted = true;
        self.y = self.y.saturating_add(h);
        self.line.reset();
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
            self.line.reset();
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
            self.line.reset();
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
            self.last_ch = ch;
            self.push_text(node, start, end, adv, lh, st, bg);
            // `white-space: pre-wrap` and `pre-line` must still wrap; css.rs
            // maps all three pre variants to WhiteSpace::Pre, and without this
            // a container that asks for pre-wrap (common on wiki and code
            // pages) paints one endless line clipped at the content edge.
            self.word.wrap = true;
            if self.line.pen.saturating_add(self.word.w) > self.line.right {
                self.commit_word();
            }
            return;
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
            self.push_space(node, start, end, adv, lh);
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
    }

    fn push_text(&mut self, node: u16, start: u32, end: u32, adv: i32, lh: i32, st: &Style, bg: u16) {
        if self.word.n >= MAX_CHUNKS {
            self.commit_word();
        }
        if self.word.n == 0 {
            self.word.wrap = st.white == WhiteSpace::Normal;
            self.word.w = 0;
            self.word.lh = 0;
        }
        if self.word.n > 0 {
            let i = self.word.n - 1;
            let c = &mut self.word.chunks[i];
            if !c.img && c.node == node && c.bg == bg && c.end == start {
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
        let n = self.dom.node(node);
        let st = self.styles.get(node);
        let mut avail = (self.line.right - self.line.x).max(1);
        if self.cap > 0 {
            // An inline ancestor with a `max-width` (the classic floated logo
            // container) bounds the box; `width:100%` then means this width.
            avail = avail.min(self.cap);
        }
        // A CSS width/height wins over the width/height attributes, which win
        // over the 200x150 placeholder. A single known axis is completed from
        // the attribute ratio (or the 4:3 placeholder ratio when the author
        // gave no attributes at all), so an image can never collapse to a
        // hairline box. `max-width` then shrinks the box keeping the aspect,
        // and the containing block is the hard limit for every image.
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
        let mut iw = if st.width > 0 {
            st.width as i32
        } else if st.width_pct > 0 {
            // `width="50%"` on the image box: a share of the line width.
            (((avail as i64) * (st.width_pct.clamp(0, 100) as i64)) / 100).max(1) as i32
        } else if aw > 0 {
            aw
        } else if zero_w {
            0
        } else {
            200
        };
        let mut ih = if st.height > 0 {
            st.height as i32
        } else if ah > 0 {
            ah
        } else if zero_h {
            0
        } else {
            (((iw as i64) * (ratio as i64)) / 1000) as i32
        };
        if iw <= 0 && !zero_w {
            iw = 200;
        }
        if ih <= 0 && !zero_h {
            ih = (((iw as i64) * (ratio as i64)) / 1000).max(1) as i32;
        }
        if (st.width > 0 || st.width_pct > 0) && st.height <= 0 {
            ih = (((iw as i64) * (ratio as i64)) / 1000).max(1) as i32;
        } else if st.height > 0 && st.width <= 0 && st.width_pct <= 0 {
            iw = (((ih as i64) * 1000) / (ratio.max(1) as i64)).max(1) as i32;
        }
        if st.max_width > 0 && iw > st.max_width as i32 {
            ih = (((ih as i64) * (st.max_width as i64)) / (iw.max(1) as i64)).max(1) as i32;
            iw = st.max_width as i32;
        }
        if iw > avail {
            ih = ((ih as i64 * avail as i64) / iw as i64).max(1) as i32;
            iw = avail;
        }
        self.line.last_space = false;
        self.word.n = 0;
        self.word.w = iw;
        self.word.lh = ih.max(1);
        self.word.wrap = st.white == WhiteSpace::Normal;
        self.word.chunks[0] = Chunk {
            node,
            bg: NIL,
            start: 0,
            end: 0,
            w: iw,
            lh: ih.max(1),
            img: true,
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
    if n.tag == Tag::Img {
        flow.push_image(node);
        return;
    }
    if st.display == Display::InlineBlock {
        // An inline-block is an inline-level atomic box: it sits on the current
        // line, shrinks to fit its content, and wraps like a word when the line
        // is already full. The content inside is laid out as an ordinary block
        // of the shrink-to-fit width, so nested blocks, padding and borders all
        // work, and the box contributes its height to the line box.
        // The box follows the text already on the line, so only the pending
        // word is committed here (a full `flush` would start a new line).
        flow.commit_word();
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
        let mut content_w = if st.width > 0 {
            (st.width as i32).saturating_sub(edge).max(1)
        } else {
            let mut m = Measure::new();
            // "max-content" is the width the content would use on one endless
            // line. `measure_box` applies its own depth guard, so no extra limit
            // is needed here (MAX_SIZE_DEPTH only bounds column sizing).
            measure_box(dom, styles, node, depth.saturating_add(1), 0, &mut m);
            let (cmax, _cmin) = m.finish();
            cmax
        };
        if st.min_width > 0 {
            content_w = content_w.max((st.min_width as i32).saturating_sub(edge).max(1));
        }
        let line_w = (flow.line.right - flow.line.x).max(1);
        let avail = (line_w - ml - mr - edge).max(1);
        if st.max_width > 0 {
            let mw = (st.max_width as i32).saturating_sub(edge).max(1);
            content_w = content_w.min(mw);
        }
        content_w = content_w.clamp(1, avail);
        let box_w = content_w.saturating_add(edge);
        // Wrap before the box when it no longer fits behind the current pen.
        if flow.line.any
            && flow.line.pen > flow.line.x
            && flow.line.pen.saturating_add(ml).saturating_add(box_w) > flow.line.right
        {
            flow.emit_line();
        }
        let bx = flow.line.pen.max(flow.line.x).saturating_add(ml);
        let by = flow.y;
        let bh = layout_block(
            dom,
            styles,
            flow.frags,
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
        );
        flow.line.pen = bx.saturating_add(box_w).saturating_add(mr);
        flow.line.last = flow.line.pen;
        flow.line.any = true;
        flow.line.h = flow.line.h.max(bh.saturating_add(mt).saturating_add(mb));
        flow.wrap_reset();
        flow.last_ch = ' ';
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
        let bh = layout_block(
            dom, styles, flow.frags, node, bx, by, bw, depth + 1, 0, 0, 0, icb_w, cb_h,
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
fn layout_children(
    dom: &Dom,
    styles: &Styles,
    frags: &mut FragList,
    parent: u16,
    x: i32,
    y: i32,
    width: i32,
    depth: u8,
    icb_w: i32,
    cb_h: i32,
) -> i32 {
    if depth > MAX_DEPTH || parent == NIL || (parent as usize) >= dom.count {
        return y;
    }
    let pst = styles.get(parent);
    let width = width.max(1);
    let right = x.saturating_add(width);
    let mut flow = Flow::new(dom, styles, frags, x, right, y, pst.align);
    let numbered = pst.list == 2;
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
    let mut out_nodes = [NIL; MAX_OUT];
    let mut out_x = [0i32; MAX_OUT];
    let mut out_y = [0i32; MAX_OUT];
    let mut out_w = [0i32; MAX_OUT];
    let mut out_cx = [0i32; MAX_OUT];
    let mut out_cy = [0i32; MAX_OUT];
    let mut out_cw = [0i32; MAX_OUT];
    let mut out_pos = [false; MAX_OUT];
    let mut out_n = 0usize;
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
                if out_n < MAX_OUT {
                    let ml = st.margin.l.max(0) as i32;
                    out_nodes[out_n] = child;
                    out_x[out_n] = x.saturating_add(ml);
                    out_y[out_n] = flow.y;
                    out_w[out_n] = (width - ml).max(1);
                    out_cx[out_n] = x;
                    out_cy[out_n] = container_y;
                    out_cw[out_n] = width;
                    out_pos[out_n] = pst.position != 0;
                    out_n += 1;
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
                // Collapse adjacent vertical margins (simple max form).
                let gap = if saw_block { last_mb.max(mt) } else { mt };
                flow.y = flow.y.saturating_add(gap);
                let bw = (width - ml - mr).max(1);
                let bx = x.saturating_add(ml);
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
                    if disp == Display::ListItem {
                        if numbered {
                            li_index = li_index.saturating_add(1);
                            marker = 2;
                            marker_index = li_index;
                        } else {
                            marker = 1;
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
                    let bh = layout_block(
                        dom,
                        styles,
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
                    );
                    flow.y = by.saturating_add(bh);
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
    flow.finish(line_h(&pst), parent);
    let flow_y = flow.y;
    drop(flow);
    // Second pass: out-of-flow boxes of this container are emitted after its
    // normal flow (so they paint above it) and are still trimmed by the
    // fragment capacity.
    for k in 0..out_n {
        let ost = styles.get(out_nodes[k]);
        // The containing block: the viewport (the initial containing block,
        // whose origin is the content rect's top-left and whose width is the
        // content width) for `fixed`, the nearest positioned ancestor for
        // `absolute` (approximated by this container when it is positioned) and
        // the viewport again when no ancestor is positioned.
        let (cbx, cby, cbw) = if ost.position == 3 || !out_pos[k] {
            (0, 0, icb_w.max(1))
        } else {
            (out_cx[k], out_cy[k], out_cw[k].max(1))
        };
        let (mut ox, mut oy, ow) = out_box(&ost, cbx, cby, cbw, 0, out_w[k]);
        // Without horizontal insets the box keeps its static position; the
        // same goes vertically (inset bits: 0 top, 1 right, 2 bottom,
        // 3 left).
        if ost.inset_auto & 0b1010 == 0b1010 {
            ox = out_x[k];
        }
        if ost.inset_auto & 0b0101 == 0b0101 {
            oy = out_y[k];
        }
        let _ = layout_block(
            dom,
            styles,
            frags,
            out_nodes[k],
            ox,
            oy,
            ow,
            depth + 1,
            0,
            0,
            0,
            icb_w,
            CB_H_INDEFINITE,
        );
    }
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
    let pt = st.padding.t.max(0) as i32;
    let pr = st.padding.r.max(0) as i32;
    let pb = st.padding.b.max(0) as i32;
    let pl = st.padding.l.max(0) as i32;
    let avail = width.max(1);
    let shift = indent_extra.max(0);
    // Used width: an explicit `width`, else a percentage of the containing
    // block (`width="85%"`), else the containing block itself; then clamped by
    // `min-width` / `max-width` (all already in px).
    let mut used_w = if st.width > 0 {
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
    // A table without an explicit width shrinks to the width of its columns
    // (`display: table`), so its border box lines up with the cells instead of
    // spanning the container. A percentage width is kept as it is.
    let auto_w = st.width <= 0 && st.width_pct <= 0;
    if auto_w && dom.node(node).tag == Tag::Table {
        let sp = table_spacing(dom, node);
        let inner = (used_w - bl - brw - pl - pr - shift).max(1);
        let mut cols = [0i32; MAX_TCOLS];
        let n = table_columns(dom, styles, node, inner, &mut cols);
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
    let content_x = x
        .saturating_add(bl)
        .saturating_add(pl)
        .saturating_add(shift);
    let content_w = (box_w - bl - brw - pl - pr - shift).max(1);
    let content_y = y.saturating_add(bt).saturating_add(pt);
    // A percentage height resolves against the containing block's content
    // height ONLY when that height is definite (the parent has an explicit
    // height, or is itself resolved from one); otherwise it is `auto`. Using
    // the line width here (the old code did) made `<div height:100%>` as tall
    // as the page is wide.
    let pct_h = if st.height > 0 || st.height_pct <= 0 || cb_h < 0 {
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
    if st.bg_alpha != 0 || st.radius > 0 {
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
        } else {
            char_px('*', size).saturating_add(char_px(' ', size))
        }
        .max(8);
        // Markers hang in the list's padding gutter, just left of the item text
        // (`list-style-position: outside`) with a small gap before the text.
        let gap = (want / 4).clamp(3, 6);
        let mw = want;
        let mx = (content_x - gap - mw).max(0);
        let lh = line_h(&st);
        let rect = Rect {
            x: mx,
            y: content_y,
            w: mw,
            h: lh,
        };
        let num = if marker == 2 {
            marker_index.clamp(1, 65535) as u16
        } else {
            0
        };
        frags.push(Frag {
            rect,
            kind: FragKind::Marker,
            node,
            text: Str::EMPTY,
            img: num,
            line_start: true,
        });
    }

    let first_child = frags.count;
    let body = if dom.node(node).tag == Tag::Table {
        content_y.saturating_add(layout_table(
            dom,
            styles,
            frags,
            node,
            content_x,
            content_y,
            content_w,
            depth + 1,
            icb_w,
        ))
    } else {
        layout_children(
            dom,
            styles,
            frags,
            node,
            content_x,
            content_y,
            content_w,
            depth + 1,
            icb_w,
            def_h,
        )
    };
    let mut content_h = (body - content_y).max(0);
    // Out-of-flow boxes take an explicit `height` as the EXACT border-box
    // height (a browser clips their content to the box, and `height` includes
    // padding and border); in-flow boxes keep treating it as a minimum so the
    // flow maths of existing pages does not move.
    let h = if is_out_of_flow(&st) && (st.height > 0 || pct_h > 0) {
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
struct Measure {
    line: i32,
    max_w: i32,
    min_w: i32,
    word: i32,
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
        (self.max_w, self.min_w)
    }
}

/// Size reserved for an `<img>` box, mirroring `Flow::push_image` before the
/// containing block clamps it to the available width.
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
                m.break_word();
                m.line = m.line.saturating_add(char_px(' ', size)).min(SIZE_CAP);
            } else {
                let w = char_px(ch, size);
                m.line = m.line.saturating_add(w).min(SIZE_CAP);
                m.word = m.word.saturating_add(w).min(SIZE_CAP);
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
        m.line = m.line.saturating_add(iw).min(SIZE_CAP);
        m.word = m.word.saturating_add(iw).min(SIZE_CAP);
        return;
    }
    if n.ctl != 0 {
        // A control is atomic like an image (plus its gap).
        let (cw, _ch) = control_size(dom, styles, node, SIZE_CAP);
        m.line = m.line.saturating_add(cw.saturating_add(CONTROL_GAP)).min(SIZE_CAP);
        m.word = m.word.saturating_add(cw).min(SIZE_CAP);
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
            let cedge = cst.padding.l.max(0) as i32
                + cst.padding.r.max(0) as i32
                + cst.border.l.max(0) as i32
                + cst.border.r.max(0) as i32;
            let mut nmax = if cst.width > 0 { cst.width as i32 } else { 0 };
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
                if content_max > nmax {
                    nmax = content_max;
                }
                if content_min > nmin {
                    nmin = content_min;
                }
            }
            let nmax = nmax.saturating_add(cedge);
            let nmin = nmin.saturating_add(cedge);
            if nmax > m.max_w {
                m.max_w = nmax;
            }
            if nmin > m.min_w {
                m.min_w = nmin;
            }
            m.break_word();
            m.break_line();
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

/// True when a cell has no content at all (only whitespace and `<br>`), which
/// is how `<td colspan="2"></td>` placeholders look in the tree.
fn cell_is_empty(dom: &Dom, cell: u16) -> bool {
    let mut child = dom.node(cell).first;
    let mut guard = 0usize;
    while child != NIL && guard < MAX_ITER {
        guard += 1;
        let c = dom.node(child);
        let next = c.next;
        if c.is_text {
            let bytes = dom.bytes(c.text);
            let mut i = 0usize;
            while i < bytes.len() {
                let b = bytes[i];
                if !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0c) {
                    return false;
                }
                i += 1;
            }
        } else if c.is_element() && c.tag != Tag::Br {
            return false;
        }
        child = next;
    }
    true
}

/// Number of cells in a row (bounded by the column cap).
fn row_cell_count(dom: &Dom, row: u16) -> usize {
    let mut n = 0usize;
    let mut cell = dom.node(row).first;
    let mut guard = 0usize;
    while cell != NIL && n < MAX_TCOLS && guard < MAX_ITER {
        guard += 1;
        let cn = dom.node(cell);
        let next = cn.next;
        if !cn.is_text && is_cell_tag(cn.tag) {
            n += 1;
        }
        cell = next;
    }
    n
}

/// Index (0 based, counting cells only) of the cell that absorbs the columns a
/// short row is missing.
///
/// The DOM does not keep the `colspan` attribute, so a row with fewer cells
/// than the table has columns hands the missing columns to one cell: the first
/// empty cell when there is one (the usual `<td colspan="2"></td>` placeholder
/// of real pages), otherwise the first cell.
fn span_owner(dom: &Dom, row: u16, ncells: usize) -> usize {
    if ncells == 0 {
        return 0;
    }
    let mut idx = 0usize;
    let mut cell = dom.node(row).first;
    let mut guard = 0usize;
    while cell != NIL && idx < ncells && guard < MAX_ITER {
        guard += 1;
        let cn = dom.node(cell);
        let next = cn.next;
        if !cn.is_text && is_cell_tag(cn.tag) {
            if cell_is_empty(dom, cell) {
                return idx;
            }
            idx += 1;
        }
        cell = next;
    }
    0
}

/// Columns a cell occupies, shared by the measuring and the placing passes: a
/// short row gives its missing columns to the cell picked by `span_owner`.
fn row_span(dom: &Dom, row: u16, cell_index: usize, ncols: usize, slot: usize) -> usize {
    let ncells = row_cell_count(dom, row);
    if ncells >= ncols || ncols == 0 {
        return 1;
    }
    let deficit = ncols - ncells;
    if cell_index != span_owner(dom, row, ncells) {
        return 1;
    }
    (1 + deficit).min(MAX_TCOLS.saturating_sub(slot)).max(1)
}

/// Space between table cells: the `cellspacing` attribute when the parser kept
/// it, otherwise the browser default of two pixels.
fn table_spacing(dom: &Dom, node: u16) -> i32 {
    let n = dom.node(node);
    if n.flags & crate::web::HINT_SPACE != 0 {
        (n.hint_space as i32).clamp(0, 32)
    } else {
        2
    }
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
fn table_columns(
    dom: &Dom,
    styles: &Styles,
    node: u16,
    avail: i32,
    col_w: &mut [i32; MAX_TCOLS],
) -> usize {
    let mut rows = [NIL; MAX_TROWS];
    let nrows = table_rows(dom, node, &mut rows);
    if nrows == 0 {
        return 0;
    }
    let mut ncols = 0usize;
    let mut r = 0usize;
    while r < nrows {
        let n = row_cell_count(dom, rows[r]);
        if n > ncols {
            ncols = n;
        }
        r += 1;
    }
    // Cell spacing costs room around and between the columns, so the columns
    // have to fit into what is left of the table content width.
    let sp = table_spacing(dom, node);
    let avail = (avail - sp.saturating_mul(ncols as i32 + 1)).max(1);
    let mut desired = [0i32; MAX_TCOLS];
    let mut min_w = [0i32; MAX_TCOLS];
    let mut explicit = [0i32; MAX_TCOLS];
    let mut r = 0usize;
    while r < nrows {
        let row = rows[r];
        let mut slot = 0usize;
        let mut idx = 0usize;
        let mut cell = dom.node(row).first;
        let mut guard = 0usize;
        while cell != NIL && slot < MAX_TCOLS && guard < MAX_ITER {
            guard += 1;
            let cn = dom.node(cell);
            let next = cn.next;
            if !cn.is_text && is_cell_tag(cn.tag) {
                let span = row_span(dom, row, idx, ncols, slot);
                let (w, mw) = cell_widths(dom, styles, cell);
                if span <= 1 {
                    if w > desired[slot] {
                        desired[slot] = w;
                    }
                    if mw > min_w[slot] {
                        min_w[slot] = mw;
                    }
                } else {
                    // A spanning cell shares its width over the columns it
                    // covers, so a wide line cannot inflate a single column.
                    let ds = (w + span as i32 - 1) / span as i32;
                    let ms = (mw + span as i32 - 1) / span as i32;
                    let mut i = 0usize;
                    while i < span {
                        if ds > desired[slot + i] {
                            desired[slot + i] = ds;
                        }
                        if ms > min_w[slot + i] {
                            min_w[slot + i] = ms;
                        }
                        i += 1;
                    }
                }
                let ex = cell_explicit_w(styles, cell);
                if ex > explicit[slot] {
                    explicit[slot] = ex;
                }
                slot += span;
                idx += 1;
            }
            cell = next;
        }
        r += 1;
    }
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
        col_w[c] = d;
        min_w[c] = mn;
        total = total.saturating_add(d);
        total_min = total_min.saturating_add(mn);
        c += 1;
    }
    if total <= avail {
        return ncols;
    }
    if total_min >= avail {
        // Not even the longest words fit: proportional shrink of the minima,
        // never below one pixel.
        let mut used = 0i32;
        let mut c = 0usize;
        while c < ncols {
            let w = ((min_w[c] as i64 * avail as i64) / total_min.max(1) as i64) as i32;
            let left = (avail - used).max(1);
            let w = w.clamp(1, left);
            col_w[c] = w;
            used = used.saturating_add(w);
            c += 1;
        }
        return ncols;
    }
    // Give every column its min-content width, then share what is left in
    // proportion to how much that column still wants.
    let mut wanted = 0i32;
    let mut c = 0usize;
    while c < ncols {
        wanted = wanted.saturating_add((col_w[c] - min_w[c]).max(0));
        c += 1;
    }
    let room = (avail - total_min).max(0);
    let mut used = 0i32;
    let mut c = 0usize;
    while c < ncols {
        let want = (col_w[c] - min_w[c]).max(0);
        let share = if wanted > 0 {
            ((want as i64 * room as i64) / wanted as i64) as i32
        } else {
            0
        };
        col_w[c] = min_w[c].saturating_add(share);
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
        if col_w[c] < desired[c] {
            col_w[c] = col_w[c].saturating_add(1);
            used = used.saturating_add(1);
        }
        c += 1;
        round += 1;
    }
    ncols
}

/// Table layout: one box per `<tr>`, cells side by side in columns sized by
/// content (max-content when it fits, otherwise min-content plus a share of
/// the leftover), every cell box stretched to the row height. Returns the
/// content height.
#[allow(clippy::too_many_arguments)]
fn layout_table(
    dom: &Dom,
    styles: &Styles,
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
    let ncols = table_columns(dom, styles, node, avail, &mut col_w);
    if ncols == 0 {
        return 0;
    }

    // Lay the cells out row by row, then stretch each cell's background and
    // border boxes to the final row height.
    let sp = table_spacing(dom, node);
    let mut cy = y.saturating_add(sp);
    let mut r = 0usize;
    while r < nrows {
        let row = rows[r];
        if (row as usize) >= dom.count {
            r += 1;
            continue;
        }
        let mut cells = [NIL; MAX_TCOLS];
        let mut starts = [0usize; MAX_TCOLS];
        let mut ends = [0usize; MAX_TCOLS];
        let mut ncells = 0usize;
        let mut slot = 0usize;
        let mut row_h = 0i32;
        let mut cx = x.saturating_add(sp);
        let mut cell = dom.node(row).first;
        let mut guard = 0usize;
        while cell != NIL && ncells < MAX_TCOLS && slot < ncols && guard < MAX_ITER {
            guard += 1;
            let cn = dom.node(cell);
            let next = cn.next;
            if !cn.is_text && is_cell_tag(cn.tag) {
                let span = row_span(dom, row, ncells, ncols, slot);
                // A spanning cell owns the summed width of its columns.
                let mut cw = 0i32;
                let mut i = 0usize;
                while i < span && slot + i < ncols {
                    cw = cw.saturating_add(col_w[slot + i].max(1));
                    i += 1;
                }
                if cw < 1 {
                    cw = 1;
                }
                let start = frags.count;
                let h = layout_block(
                    dom,
                    styles,
                    frags,
                    cell,
                    cx,
                    cy,
                    cw,
                    depth + 1,
                    0,
                    0,
                    0,
                    icb_w,
                    CB_H_INDEFINITE,
                );
                if h > row_h {
                    row_h = h;
                }
                cells[ncells] = cell;
                starts[ncells] = start;
                ends[ncells] = frags.count;
                ncells += 1;
                slot += span;
                cx = cx.saturating_add(cw).saturating_add(sp);
            }
            cell = next;
        }
        // Stretch the cell boxes to the row height (shorter cells first).
        let mut k = 0usize;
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
        cy = cy.saturating_add(row_h).saturating_add(sp);
        r += 1;
    }
    (cy - y).max(0)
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

/// Lay out `dom` into `frags` for a viewport `width` CSS px wide.
pub fn build(dom: &Dom, styles: &Styles, width: i32, frags: &mut FragList) {
    frags.clear();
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
        layout_children(dom, styles, frags, start, 0, 0, w, 0, icb_w, CB_H_INDEFINITE)
    } else if is_block(st.display) {
        let sw = (w - ml - mr).max(1);
        let h = layout_block(
            dom,
            styles,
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
        );
        mt.saturating_add(h).saturating_add(mb)
    } else if st.display == Display::None {
        0
    } else {
        layout_children(dom, styles, frags, start, 0, 0, w, 0, icb_w, CB_H_INDEFINITE)
    };
    frags.height = bottom.max(0);
}