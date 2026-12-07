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
//!
//! `font_text` coordinates are CSS (logical) px; the Screen maps them itself.

use super::{Dom, Frag, FragKind, FragList, Image, ImageStore, Rect, Styles};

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
    let mut i = 0usize;
    while i < frags.count && i < frags.items.len() {
        let frag = frags.items[i];
        i += 1;
        let st = styles.get(frag.node);
        match frag.kind {
            FragKind::Bg => {
                if st.bg_alpha == 0 {
                    continue;
                }
                let (x0, y0, x1, y1) = bounds(&frag, ox, oy);
                if culled(x0, y0, x1, y1, &clip) {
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
                screen.font_text(x, y, run, size, st.color, font);
                if st.bold {
                    screen.font_text(x + 1, y, run, size, st.color, font);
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
                        draw_image(screen, images, img, dx, dy, dw, dh, clip);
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
        }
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