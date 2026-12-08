//! Content painter: display list -> framebuffer.
//!
//! `layout::build` produces a flat, document-ordered `FragList`; this module
//! translates it by the scroll offset, clips it to the content rect and calls
//! the `Screen` primitives. Everything here is allocation free and written so
//! that a malformed display list or image store can never panic.
//!
//! Fragment handling (must stay in sync with `layout.rs`):
//! * `Bg`     - filled (or rounded-filled) with `Style.bg` at `Style.bg_alpha`.
//! * `Border` - four edge strips in `Style.border_color`; when the box has a
//!   radius, an opaque background and a uniform border width, it is drawn as a
//!   rounded outer rect plus a rounded inner rect of the background colour.
//! * `Text`   - `rect` is the line box; the em box is centred in it, so the
//!   text baseline sits at `rect.y + (rect.h - font_size)/2 + ascent`. Text is
//!   horizontally clipped to the content rect by trimming trailing characters,
//!   and vertically culled unless the em box fits, because `font_text` writes
//!   glyph pixels without a clip argument.
//! * `Image`  - `frag.img` is an `ImageStore` key stored as `store id + 1`
//!   (0 = nothing decoded yet); the image is centred in the reserved box
//!   keeping its aspect ratio and clipped exactly through `image_scaled`.
//! * `Hr`     - a thin rule in the middle of the box.
//! * `Marker` - `frag.img` carries the marker: 0 = disc (drawn as a filled
//!   circle), n > 0 = decimal number `n.` right aligned in the marker box.
//! * `Field`  - a form control. `frag.img` low byte is the `CTL_*` kind plus
//!   `CTL_CHECKED`; `frag.text` is the value or the button label. The whole
//!   control (box, border, label, tick) is drawn here, clipped to the control
//!   box and to the content rect.
//!
//! `font_text` coordinates are CSS (logical) px; the Screen maps them itself.

use super::{Dom, Frag, FragKind, FragList, Image, ImageStore, Rect, Styles};

/// Fragments whose paint order is classified into the bitmask (2 bits each).
/// A longer document falls back to the direct ancestor walk per fragment.
const MAX_PAINT_FRAGS: usize = 8192;
/// 64-bit words needed for `MAX_PAINT_FRAGS` (2 bits per fragment).
const PAINT_WORDS: usize = MAX_PAINT_FRAGS / 32;

/// Paint class of a fragment, from the nearest out-of-flow ancestor.
///
/// * `0` - normal flow: painted in document order above the flow.
/// * `1` - inside a `position: fixed` / `sticky` box: laid out in viewport
///   coordinates (no scroll offset) and painted last.
/// * `2` - inside a `position: absolute` box: painted after the flow of its
///   containing block, like a browser without z-index.
///
/// This is the painter's version of a stacking order: two passes over the
/// fragment list (phase 0 = flow, phase 1 = out-of-flow) need no per-fragment
/// bitmap and no allocation, and frag order inside a phase is document order,
/// so nested positioned boxes keep their tree order.
fn out_of_flow_class(dom: &Dom, styles: &Styles, node: u16) -> u8 {
    let mut cur = node;
    let mut guard = 0u32;
    while cur != crate::web::NIL && guard < 256 {
        let s = styles.get(cur);
        if s.position == 3 || s.position == 4 {
            return 1;
        }
        if s.position == 2 {
            return 2;
        }
        if cur == dom.root {
            break;
        }
        cur = dom.node(cur).parent;
        guard += 1;
    }
    0
}

pub fn draw(
    screen: &crate::draw::Screen,
    dom: &Dom,
    styles: &Styles,
    frags: &FragList,
    images: &ImageStore,
    content: Rect,
    scroll_y: i32,
) {
    if content.w <= 0 || content.h <= 0 {
        return;
    }
    let clip = [
        content.x as i64,
        content.y as i64,
        content.right() as i64,
        content.bottom() as i64,
    ];
    if clip[0] >= clip[2] || clip[1] >= clip[3] {
        return;
    }
    let ox = content.x as i64;
    let oy = content.y as i64 - scroll_y as i64;
    let font = crate::theme::ui_font();
    // Paint order without re-layout: one bitmask pass classifies every
    // fragment (2 bits per fragment - "positioned" and "inside a fixed/sticky
    // subtree"), then the two paint passes walk it again. Phase 0 is the
    // normal flow, phase 1 the out-of-flow boxes (position: absolute / fixed /
    // sticky), so the latter land above the flow they belong to. Frag order
    // inside a phase stays document order, so nested positioned boxes keep
    // their tree order.
    let n_frags = frags.count.min(frags.items.len()).min(MAX_PAINT_FRAGS);
    let mut paint_bits = [0u64; PAINT_WORDS];
    let mut k = 0usize;
    while k < n_frags {
        let c = out_of_flow_class(dom, styles, frags.items[k].node);
        if c != 0 {
            paint_bits[k / 32] |= 1u64 << ((k % 32) * 2);
        }
        if c == 1 {
            paint_bits[k / 32] |= 1u64 << ((k % 32) * 2 + 1);
        }
        k += 1;
    }
    let mut phase = 0u8;
    while phase < 2 {
        let mut i = 0usize;
        while i < frags.count && i < frags.items.len() {
            let frag = frags.items[i];
            let idx = i;
            i += 1;
            // Beyond the bitmap (a document with more fragments than the
            // mask) fall back to the direct ancestor walk.
            let (positioned, pinned) = if idx < n_frags {
                let bits = paint_bits[idx / 32] >> ((idx % 32) * 2);
                (bits & 1 != 0, bits & 2 != 0)
            } else {
                let c = out_of_flow_class(dom, styles, frag.node);
                (c != 0, c == 1)
            };
            if positioned != (phase == 1) {
                continue;
            }
            let st = styles.get(frag.node);
            // `fixed` and `sticky` boxes are laid out in viewport coordinates,
            // so they must ignore the scroll offset - and so must everything
            // inside them, because the whole subtree moves with the box.
            let oy = if pinned { content.y as i64 } else { oy };
        match frag.kind {
            FragKind::Bg => {
                let (x0, y0, x1, y1) = bounds(&frag, ox, oy);
                if culled(x0, y0, x1, y1, &clip) {
                    continue;
                }
                let bg_key = frag.img & super::engine::BMAP_KEY_MASK;
                if bg_key != 0 {
                    // CSS background-image / mask-image: the engine decoded
                    // the picture (SVG masks already carry the element's
                    // background colour) and recorded it on this fragment.
                    let is_mask = frag.img & super::engine::BMAP_MASK_BIT != 0;
                    if !is_mask {
                        let radius = st.radius.max(0) as i64;
                        let inside =
                            x0 >= clip[0] && y0 >= clip[1] && x1 <= clip[2] && y1 <= clip[3];
                        if radius > 0 && inside && st.bg_alpha >= 255 {
                            screen.round_rect(x0, y0, x1 - x0, y1 - y0, radius, st.bg);
                        } else if st.bg_alpha > 0 {
                            fill_rect(
                                screen,
                                x0,
                                y0,
                                x1 - x0,
                                y1 - y0,
                                clip,
                                st.bg,
                                st.bg_alpha as u32,
                            );
                        }
                    }
                    if let Some(img) = resolve_image(images, bg_key) {
                        let dw_box = x1 - x0;
                        let dh_box = y1 - y0;
                        let (dx, dy, dw, dh) =
                            fit_rect(img.w as i64, img.h as i64, x0, y0, dw_box, dh_box);
                        draw_image(screen, images, img, dx, dy, dw, dh, clip);
                    }
                    continue;
                }
                if st.bg_alpha == 0 {
                    continue;
                }
                let radius = st.radius.max(0) as i64;
                let inside = x0 >= clip[0] && y0 >= clip[1] && x1 <= clip[2] && y1 <= clip[3];
                if radius > 0 && inside {
                    if st.bg_alpha >= 255 {
                        screen.round_rect(x0, y0, x1 - x0, y1 - y0, radius, st.bg);
                    } else {
                        screen.round_rect_blend(
                            x0,
                            y0,
                            x1 - x0,
                            y1 - y0,
                            radius,
                            st.bg,
                            st.bg_alpha as u32,
                        );
                    }
                } else {
                    fill_rect(screen, x0, y0, x1 - x0, y1 - y0, clip, st.bg, st.bg_alpha as u32);
                }
            }
            FragKind::Border => {
                let bt = st.border.t.max(0) as i64;
                let br = st.border.r.max(0) as i64;
                let bb = st.border.b.max(0) as i64;
                let bl = st.border.l.max(0) as i64;
                if bt + br + bb + bl == 0 {
                    continue;
                }
                let (x0, y0, x1, y1) = bounds(&frag, ox, oy);
                if culled(x0, y0, x1, y1, &clip) {
                    continue;
                }
                let color = if st.border_color == 0 {
                    0x0045_4850
                } else {
                    st.border_color
                };
                let radius = st.radius.max(0) as i64;
                let inside = x0 >= clip[0] && y0 >= clip[1] && x1 <= clip[2] && y1 <= clip[3];
                let uniform = bt == br && br == bb && bb == bl;
                if radius > 0 && inside && uniform && bt > 0 && st.bg_alpha >= 255 {
                    // Rounded outline: outer ring in the border colour, then
                    // repaint the inner box with the opaque background.
                    screen.round_rect(x0, y0, x1 - x0, y1 - y0, radius, color);
                    screen.round_rect(
                        x0 + bl,
                        y0 + bt,
                        x1 - x0 - bl - br,
                        y1 - y0 - bt - bb,
                        (radius - bt).max(0),
                        st.bg,
                    );
                } else {
                    if bt > 0 {
                        fill_rect(screen, x0, y0, x1 - x0, bt, clip, color, 255);
                    }
                    if bb > 0 {
                        fill_rect(screen, x0, y1 - bb, x1 - x0, bb, clip, color, 255);
                    }
                    if bl > 0 {
                        fill_rect(screen, x0, y0, bl, y1 - y0, clip, color, 255);
                    }
                    if br > 0 {
                        fill_rect(screen, x1 - br, y0, br, y1 - y0, clip, color, 255);
                    }
                }
            }
            FragKind::Text => {
                let text = dom.text.str(frag.text);
                if text.is_empty() || frag.rect.w <= 0 {
                    continue;
                }
                let size = if st.font_size > 0 {
                    st.font_size as i64
                } else {
                    16
                };
                // Centre the em box in the line box, then keep it inside the
                // line box: a run whose font size differs from the size that
                // set the line height must not spill into the neighbouring
                // line (mixed <small>/<a> runs).
                let line_top = oy + frag.rect.y as i64;
                let line_span = frag.rect.h as i64;
                let mid = line_top + (line_span - size) / 2;
                let y = if size <= line_span {
                    mid.clamp(line_top, line_top + line_span - size)
                } else {
                    line_top
                };
                // Glyph ink stays inside the em box, so culling on it is exact
                // without pixel clipping.
                if y < clip[1] || y + size > clip[3] {
                    continue;
                }
                let x = ox + frag.rect.x as i64;
                if x >= clip[2] {
                    continue;
                }
                let run = if x + frag.rect.w as i64 > clip[2] {
                    clip_text(text, x, size, clip[2])
                } else {
                    text
                };
                if run.is_empty() {
                    continue;
                }
                draw_run(screen, x, y, run, size, st.color, font);
                if st.bold {
                    draw_run(screen, x + 1, y, run, size, st.color, font);
                }
                if st.underline {
                    let em = if font.em > 0 { font.em as i64 } else { 1 };
                    let want = y + font.ascent.max(0) as i64 * size / em + 2;
                    // Stay inside the line box as well: the underline of a
                    // large run in a short line must not reach the next line.
                    let bot = (line_top + line_span - 1).max(y);
                    let uy = want.min(bot).max(y);
                    let uw = (frag.rect.w as i64).min(clip[2] - x).max(1);
                    fill_rect(screen, x, uy, uw, 1, clip, st.color, 255);
                }
            }
            FragKind::Image => {
                if frag.img == super::IMG_HIDDEN {
                    // An SVG (or another format the engine cannot decode) that
                    // was deliberately left blank: draw nothing at all rather
                    // than a "no image" box where a site logo belongs.
                    continue;
                }
                let (x0, y0, x1, y1) = bounds(&frag, ox, oy);
                if culled(x0, y0, x1, y1, &clip) {
                    continue;
                }
                match resolve_image(images, frag.img) {
                    Some(img) => {
                        let (dx, dy, dw, dh) = fit_rect(
                            img.w as i64,
                            img.h as i64,
                            x0,
                            y0,
                            x1 - x0,
                            y1 - y0,
                        );
                        // A circular wrapper (an avatar) clips its image; a
                        // quiet 8 px card corner must not, so only inherit the
                        // radius when it rounds at least half the image box.
                        let radius = image_clip_radius(dom, styles, frag.node) as i64;
                        if radius > 0 && radius * 2 >= dw.min(dh) {
                            draw_image_clipped(
                                screen, images, img, dx, dy, dw, dh, radius, clip,
                            );
                        } else {
                            draw_image(screen, images, img, dx, dy, dw, dh, clip);
                        }
                    }
                    None => placeholder(screen, x0, y0, x1 - x0, y1 - y0, clip),
                }
            }
            FragKind::Hr => {
                let (x0, y0, x1, y1) = bounds(&frag, ox, oy);
                if culled(x0, y0, x1, y1, &clip) {
                    continue;
                }
                let color = super::hr_color(&st);
                let thickness = (y1 - y0).clamp(1, 3);
                let y = y0 + ((y1 - y0) - thickness).max(0) / 2;
                fill_rect(screen, x0, y, x1 - x0, thickness, clip, color, 255);
            }
            FragKind::Marker => {
                draw_marker(screen, &st, &frag, ox, oy, &clip, font);
            }
            FragKind::Field => {
                let mut text = dom.text.str(frag.text);
                if frag.img & 0xff == super::CTL_SELECT && frag.node != super::NIL {
                    // A select shows the selected option's label, which the DOM
                    // keeps in the element's text (its value stays the value
                    // that is submitted). Fall back to the value when the
                    // parser has no label for it.
                    let label = dom.str(dom.node(frag.node).text);
                    if !label.is_empty() {
                        text = label;
                    }
                }
                let (x0, y0, x1, y1) = bounds(&frag, ox, oy);
                draw_field(screen, text, frag.img, x0, y0, x1, y1, clip);
            }
        }
        }
        phase += 1;
    }
}

/// Screen-space bounds of a fragment.
fn bounds(frag: &Frag, ox: i64, oy: i64) -> (i64, i64, i64, i64) {
    let x0 = ox + frag.rect.x as i64;
    let y0 = oy + frag.rect.y as i64;
    (x0, y0, x0 + frag.rect.w as i64, y0 + frag.rect.h as i64)
}

/// True when the rect has no overlap with the clip rect.
fn culled(x0: i64, y0: i64, x1: i64, y1: i64, clip: &[i64; 4]) -> bool {
    x1 <= clip[0] || y1 <= clip[1] || x0 >= clip[2] || y0 >= clip[3]
}

/// Fill a rect, clipped to the content rect (alpha 255 = opaque fast path).
fn fill_rect(
    screen: &crate::draw::Screen,
    x: i64,
    y: i64,
    width: i64,
    height: i64,
    clip: [i64; 4],
    color: u32,
    alpha: u32,
) {
    if width <= 0 || height <= 0 || alpha == 0 {
        return;
    }
    let x0 = x.max(clip[0]);
    let y0 = y.max(clip[1]);
    let x1 = (x + width).min(clip[2]);
    let y1 = (y + height).min(clip[3]);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    if alpha >= 255 {
        screen.fill(x0, y0, x1 - x0, y1 - y0, color);
    } else {
        screen.fill_alpha(x0, y0, x1 - x0, y1 - y0, color, alpha);
    }
}

/// Trim `text` so it does not start a glyph at or beyond `max_x`.
///
/// `font_text` has no clip argument, so horizontal clipping is done by handing
/// it a prefix of the run. Advances come from `layout::char_px` so the trim
/// point matches the width the layout used.
fn clip_text<'t>(text: &'t str, x: i64, size: i64, max_x: i64) -> &'t str {
    if x >= max_x {
        return "";
    }
    let mut pen = x;
    for (idx, ch) in text.char_indices() {
        let adv = super::layout::char_px(ch, size as i32) as i64;
        if pen + adv > max_x {
            return &text[..idx];
        }
        pen += adv;
    }
    text
}

/// Width of a run in CSS px, matching layout's per-glyph rounding.
fn run_width(text: &str, size: i64) -> i64 {
    let mut w = 0i64;
    for ch in text.chars() {
        w = w.saturating_add(super::layout::char_px(ch, size as i32) as i64);
    }
    w
}

/// Draw one text run, painting a newline byte as a space advance.
///
/// The parser keeps newlines in text nodes so `white-space: pre-line` can
/// break on them; a line's frag text can still contain one where the
/// collapsing path left it, and it must advance like a space instead of
/// drawing a missing glyph.
fn draw_run(
    screen: &crate::draw::Screen,
    mut x: i64,
    y: i64,
    text: &str,
    size: i64,
    color: u32,
    font: &crate::font_data::Font,
) {
    if !text.as_bytes().contains(&b'\n') {
        screen.font_text(x, y, text, size, color, font);
        return;
    }
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i <= bytes.len() {
        let at_end = i == bytes.len();
        if at_end || bytes[i] == b'\n' {
            if i > start {
                if let Some(seg) = text.get(start..i) {
                    screen.font_text(x, y, seg, size, color, font);
                    x = x.saturating_add(run_width(seg, size));
                }
            }
            if !at_end {
                x = x.saturating_add(super::layout::char_px(' ', size as i32) as i64);
            }
            i = i.saturating_add(1);
            start = i;
            continue;
        }
        i = i.saturating_add(1);
    }
}

/// Draw the bullet / number of a list item.
fn draw_marker(
    screen: &crate::draw::Screen,
    st: &super::Style,
    frag: &Frag,
    ox: i64,
    oy: i64,
    clip: &[i64; 4],
    font: &crate::font_data::Font,
) {
    let size = if st.font_size > 0 {
        st.font_size as i64
    } else {
        16
    };
    let x0 = ox + frag.rect.x as i64;
    let y0 = oy + frag.rect.y as i64;
    let w = frag.rect.w as i64;
    let h = frag.rect.h as i64;
    if culled(x0, y0, x0 + w, y0 + h, clip) {
        return;
    }
    let color = st.color;
    if frag.img == 0 {
        // Disc bullet: a bullet glyph may be missing from the UI font, so draw
        // the dot itself.
        let radius = (size / 6).max(2);
        let cx = x0 + w - radius - 1;
        let cy = y0 + h / 2;
        if cy + radius < clip[1] || cy - radius >= clip[3] {
            return;
        }
        screen.circle(cx, cy, radius, color);
        return;
    }
    let mut buf = [0u8; 16];
    let len = format_number(frag.img as u32, &mut buf);
    if len == 0 {
        return;
    }
    let mut text = "";
    if let Ok(s) = core::str::from_utf8(&buf[..len]) {
        text = s;
    }
    if text.is_empty() {
        return;
    }
    let y = y0 + (h - size) / 2;
    if y < clip[1] || y + size > clip[3] {
        return;
    }
    let width = text_px(text, size);
    let x = (x0 + w - width).max(x0);
    if x < clip[2] {
        screen.font_text(x, y, text, size, color, font);
    }
}

/// Width of `text` at `size`, using the layout's measurement.
fn text_px(text: &str, size: i64) -> i64 {
    let mut w = 0i64;
    for ch in text.chars() {
        w += super::layout::char_px(ch, size as i32) as i64;
    }
    w
}

// Control look (fixed theme colours: form controls have no author hooks).
const FIELD_BG: u32 = 0x00f7_f7f4;
const FIELD_BORDER: u32 = 0x0080_838a;
const FIELD_TEXT: u32 = 0x0016_181c;
const BTN_BG: u32 = 0x00d8_d9dd;
const BTN_BORDER: u32 = 0x0088_8b92;
const FIELD_MARK: u32 = 0x0014_3b_8f;
/// Control labels are drawn at `Screen::text` scale 1 (an 11 px font).
const FIELD_SCALE: i64 = 1;
const FIELD_PX: i64 = 11;
/// Line advance inside a `<textarea>`.
const FIELD_LINE_H: i64 = 14;

/// Draw a form control: the painter owns the whole box.
///
/// `kind` is the `CTL_*` value in the low byte of `frag.img`; the
/// `CTL_CHECKED` bit marks a checked box / radio. An unknown or zero kind is
/// drawn as a plain text field.
fn draw_field(
    screen: &crate::draw::Screen,
    text: &str,
    key: u16,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    clip: [i64; 4],
) {
    let kind = key & 0xff;
    let checked = key & super::CTL_CHECKED != 0;
    if culled(x0, y0, x1, y1, &clip) {
        return;
    }
    let w = (x1 - x0).max(0);
    let h = (y1 - y0).max(0);
    match kind {
        super::CTL_CHECKBOX | super::CTL_RADIO => {
            // Square box, one edge long, at the top left of the fragment.
            let side = w.min(h).max(0);
            if side <= 0 {
                return;
            }
            let bx1 = x0 + side;
            let by1 = y0 + side;
            fill_rect(screen, x0, y0, side, side, clip, FIELD_BG, 255);
            field_border(screen, x0, y0, bx1, by1, clip, FIELD_BORDER);
            if !checked {
                return;
            }
            // Marks use `Screen::line`, which has no clip argument, so they are
            // only drawn when the whole box is inside the content rect.
            if x0 < clip[0] || y0 < clip[1] || bx1 > clip[2] || by1 > clip[3] {
                return;
            }
            if kind == super::CTL_CHECKBOX {
                let cx = x0 + side / 2;
                let cy = y0 + side / 2;
                screen.line(cx - 3, cy, cx - 1, cy + 2, 2, FIELD_MARK);
                screen.line(cx - 1, cy + 2, cx + 3, cy - 3, 2, FIELD_MARK);
            } else {
                let d = (side.min(13) - 6).max(3);
                fill_rect(
                    screen,
                    x0 + (side - d) / 2,
                    y0 + (side - d) / 2,
                    d,
                    d,
                    clip,
                    FIELD_MARK,
                    255,
                );
            }
        }
        super::CTL_SUBMIT | super::CTL_RESET | super::CTL_BUTTON => {
            if w <= 0 || h <= 0 {
                return;
            }
            fill_rect(screen, x0, y0, w, h, clip, BTN_BG, 255);
            field_border(screen, x0, y0, x1, y1, clip, BTN_BORDER);
            let label = if text.is_empty() {
                match kind {
                    super::CTL_SUBMIT => "Submit",
                    super::CTL_RESET => "Reset",
                    _ => "Button",
                }
            } else {
                text
            };
            let ty = y0 + (h - FIELD_PX) / 2;
            if ty < clip[1] || ty + FIELD_PX > clip[3] {
                return;
            }
            let shown = trim_to_width(label, (w - 6).max(0), FIELD_PX);
            if shown.is_empty() {
                return;
            }
            let cx = x0 + w / 2;
            let half = text_px(shown, FIELD_PX) / 2;
            if cx - half >= clip[0] && cx + half <= clip[2] {
                screen.text_centered(cx, ty, shown, FIELD_SCALE, FIELD_TEXT);
            }
        }
        _ => {
            // Text field, password, select, textarea and anything unknown: a
            // sunken input box with its value clipped to the box.
            if w <= 0 || h <= 0 {
                return;
            }
            fill_rect(screen, x0, y0, w, h, clip, FIELD_BG, 255);
            field_border(screen, x0, y0, x1, y1, clip, FIELD_BORDER);
            // Inset the value like a browser does: a few px from the border,
            // optically centred vertically (the em box sits a little below the
            // middle so ascenders and descenders have the same room).
            let ty = y0 + ((h - FIELD_PX + 1) / 2).max(0);
            let tx = x0 + 5;
            let max_x = (x1 - 5).min(clip[2]);
            if tx >= max_x || ty < clip[1] || ty + FIELD_PX > clip[3] {
                return;
            }
            if kind == super::CTL_TEXTAREA {
                let room = (h - 6).max(0);
                let lines = (room / FIELD_LINE_H).max(1) as usize;
                draw_wrapped(
                    screen,
                    text,
                    tx,
                    y0 + 3,
                    (x1 - 5 - tx).max(1),
                    lines.min(3),
                    FIELD_LINE_H,
                    FIELD_TEXT,
                    clip,
                );
                return;
            }
            if kind == super::CTL_PASSWORD {
                // One asterisk per character: never show the value itself.
                let buf = [b'*'; 64];
                let mut n = 0usize;
                for _ in text.chars() {
                    if n >= buf.len() {
                        break;
                    }
                    n += 1;
                }
                if let Ok(s) = core::str::from_utf8(&buf[..n]) {
                    let run = clip_text(s, tx, FIELD_PX, max_x);
                    if !run.is_empty() {
                        screen.text(tx, ty, run, FIELD_SCALE, FIELD_TEXT);
                    }
                }
            } else {
                let run = clip_text(text, tx, FIELD_PX, max_x);
                if !run.is_empty() {
                    screen.text(tx, ty, run, FIELD_SCALE, FIELD_TEXT);
                }
            }
            if kind == super::CTL_SELECT {
                // Small down caret at the right edge of the box.
                let cx = x1 - 10;
                let cy = y0 + h / 2;
                if cx - 1 >= clip[0] && cx + 7 <= clip[2] && cy - 2 >= clip[1] && cy + 3 <= clip[3]
                {
                    screen.line(cx, cy - 1, cx + 3, cy + 2, 1, FIELD_TEXT);
                    screen.line(cx + 3, cy + 2, cx + 6, cy - 1, 1, FIELD_TEXT);
                }
            }
        }
    }
}

/// One pixel border around `(x0, y0)-(x1, y1)`, clipped to the content rect.
fn field_border(
    screen: &crate::draw::Screen,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    clip: [i64; 4],
    color: u32,
) {
    let w = x1 - x0;
    let h = y1 - y0;
    if w <= 0 || h <= 0 {
        return;
    }
    fill_rect(screen, x0, y0, w, 1, clip, color, 255);
    fill_rect(screen, x0, y1 - 1, w, 1, clip, color, 255);
    fill_rect(screen, x0, y0, 1, h, clip, color, 255);
    fill_rect(screen, x1 - 1, y0, 1, h, clip, color, 255);
}

/// Longest prefix of `text` whose measured width fits in `max_w`.
fn trim_to_width<'t>(text: &'t str, max_w: i64, size: i64) -> &'t str {
    if max_w <= 0 {
        return "";
    }
    let mut pen = 0i64;
    for (idx, ch) in text.char_indices() {
        let adv = super::layout::char_px(ch, size as i32) as i64;
        if pen + adv > max_w {
            return &text[..idx];
        }
        pen += adv;
    }
    text
}

/// Draw at most `max_lines` wrapped lines of `text`, breaking on spaces.
fn draw_wrapped(
    screen: &crate::draw::Screen,
    text: &str,
    x: i64,
    y: i64,
    max_w: i64,
    max_lines: usize,
    line_h: i64,
    color: u32,
    clip: [i64; 4],
) {
    if max_w <= 0 || max_lines == 0 {
        return;
    }
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut line = 0usize;
    while start < text.len() && line < max_lines {
        let mut pen = 0i64;
        let mut end = text.len();
        let mut last_break = usize::MAX;
        // A newline in the value is a hard break (a `<textarea>` keeps them).
        let mut hard = false;
        for (idx, ch) in text[start..].char_indices() {
            if ch == '\n' {
                end = start + idx;
                hard = true;
                break;
            }
            let adv = super::layout::char_px(ch, FIELD_PX as i32) as i64;
            if pen + adv > max_w {
                end = start + idx;
                break;
            }
            pen += adv;
            if ch == ' ' {
                last_break = start + idx + 1;
            }
        }
        if !hard && end < text.len() && last_break != usize::MAX && last_break > start {
            end = last_break;
        }
        if end <= start && !hard {
            break;
        }
        let ly = y + (line as i64) * line_h;
        if ly >= clip[1] && ly + FIELD_PX <= clip[3] && end > start {
            let piece = &text[start..end];
            let run = clip_text(piece, x, FIELD_PX, clip[2]);
            if !run.is_empty() {
                screen.text(x, ly, run, FIELD_SCALE, color);
            }
        }
        line += 1;
        start = end;
        if hard && start < text.len() {
            start += 1;
        }
        while start < bytes.len() && bytes[start] == b' ' {
            start += 1;
        }
    }
}

/// Format `value` as a decimal list marker: digits followed by a dot.
fn format_number(value: u32, out: &mut [u8; 16]) -> usize {
    let mut digits = [0u8; 10];
    let mut count = 0usize;
    let mut n = value.min(999_999_999);
    loop {
        digits[count] = b'0' + (n % 10) as u8;
        count += 1;
        n /= 10;
        if n == 0 || count == digits.len() {
            break;
        }
    }
    let mut len = 0usize;
    let mut i = count;
    while i > 0 && len + 2 < out.len() {
        i -= 1;
        out[len] = digits[i];
        len += 1;
    }
    out[len] = b'.';
    len + 1
}

/// Pick the image store entry for a fragment.
///
/// The engine stores a fragment key as `store id + 1` (0 = none), so the
/// primary candidate is `key - 1`. When `Image.key` holds the node's source URL
/// (or a cache key that equals it) that match wins, which also tolerates an
/// engine build that stores the raw id.
fn resolve_image(images: &ImageStore, frag_key: u16) -> Option<&Image> {
    // The engine stores the image store key as `key + 1` so that 0 can mean
    // "no decoded image" (see engine::load_images). A missing key draws the
    // placeholder box.
    if frag_key == 0 {
        return None;
    }
    images.get(frag_key.saturating_sub(1))
}

/// Fit `sw x sh` into `w x h`, preserving the aspect ratio, centred.
fn fit_rect(sw: i64, sh: i64, x: i64, y: i64, w: i64, h: i64) -> (i64, i64, i64, i64) {
    if sw <= 0 || sh <= 0 || w <= 0 || h <= 0 {
        return (x, y, w.max(1), h.max(1));
    }
    let mut dw = w;
    let mut dh = (sh * w + sw / 2) / sw;
    if dh > h {
        dh = h;
        dw = (sw * h + sh / 2) / sh;
    }
    let dw = dw.clamp(1, w);
    let dh = dh.clamp(1, h);
    (x + (w - dw) / 2, y + (h - dh) / 2, dw, dh)
}

/// Blit a decoded image, guarding the pixel buffer bounds.
fn draw_image(
    screen: &crate::draw::Screen,
    images: &ImageStore,
    img: &Image,
    dx: i64,
    dy: i64,
    dw: i64,
    dh: i64,
    clip: [i64; 4],
) {
    if img.w <= 0 || img.h <= 0 || dw <= 0 || dh <= 0 {
        return;
    }
    let pixels = img.w as i64 * img.h as i64;
    let off = img.off as usize;
    if pixels <= 0 || off >= images.px.len() || pixels as usize > images.px.len() - off {
        return;
    }
    let src = &images.px[off..];
    screen.image_scaled(
        dx,
        dy,
        dw,
        dh,
        src,
        img.w as i64,
        img.h as i64,
        clip,
    );
}

/// Draw a decoded image clipped to a rounded box, which is what a browser
/// does for `border-radius` plus `overflow: hidden` (an avatar, a rounded
/// thumbnail). `Screen::image_rounded` paints the corners with a one pixel
/// alpha ramp; the radius is clamped to half the box, so a radius of half the
/// box - what `border-radius: 50%` means - is a circle.
fn draw_image_clipped(
    screen: &crate::draw::Screen,
    images: &ImageStore,
    img: &Image,
    dx: i64,
    dy: i64,
    dw: i64,
    dh: i64,
    radius: i64,
    clip: [i64; 4],
) {
    if img.w <= 0 || img.h <= 0 || dw <= 0 || dh <= 0 {
        return;
    }
    let pixels = img.w as i64 * img.h as i64;
    let off = img.off as usize;
    if pixels <= 0 || off >= images.px.len() || pixels as usize > images.px.len() - off {
        return;
    }
    let src = &images.px[off..];
    screen.image_rounded(
        dx,
        dy,
        dw,
        dh,
        src,
        img.w as i64,
        img.h as i64,
        radius,
        clip,
    );
}

/// Corner radius an image inherits from its own box or from the nearest
/// ancestor that clips it (`border-radius` + `overflow: hidden` wrappers).
fn image_clip_radius(dom: &Dom, styles: &Styles, node: u16) -> i32 {
    let mut id = node;
    let mut guard = 0usize;
    while id != super::NIL && guard < 32 {
        guard += 1;
        let st = styles.get(id);
        if st.radius > 0 {
            return st.radius as i32;
        }
        id = dom.node(id).parent;
    }
    0
}

/// Empty image box: a flat panel with a one pixel outline.
fn placeholder(
    screen: &crate::draw::Screen,
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    clip: [i64; 4],
) {
    // Reserved but undecoded (or broken) image: a quiet framed box with a
    // label, so a page full of lazy images does not look like a wall of slabs.
    fill_rect(screen, x, y, w, h, clip, 0x00d8_d8d2, 255);
    fill_rect(screen, x, y, w, 1, clip, 0x0088_8a8e, 255);
    fill_rect(screen, x, y + h - 1, w, 1, clip, 0x0088_8a8e, 255);
    fill_rect(screen, x, y, 1, h, clip, 0x0088_8a8e, 255);
    fill_rect(screen, x + w - 1, y, 1, h, clip, 0x0088_8a8e, 255);
    let cx0 = x.max(clip[0]);
    let cx1 = (x + w).min(clip[2]);
    let cy0 = y.max(clip[1]);
    let cy1 = (y + h).min(clip[3]);
    if cx1 - cx0 >= 72 && cy1 - cy0 >= 24 {
        let bx = cx0 + (cx1 - cx0) / 2 - 28;
        let by = cy0 + (cy1 - cy0) / 2 - 6;
        screen.text(bx, by, "no image", 1, 0x0060_6266);
    }
}