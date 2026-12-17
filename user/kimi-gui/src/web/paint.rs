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

use super::{Dom, Frag, FragKind, FragList, Image, ImageStore, Rect, Str, Style, Styles};
use libkimi as k;

/// Fragments whose paint order is classified into the bitmask (2 bits each).
/// A longer document falls back to the direct ancestor walk per fragment.
const MAX_PAINT_FRAGS: usize = 8192;
/// 64-bit words needed for `MAX_PAINT_FRAGS` (2 bits per fragment).
const PAINT_WORDS: usize = MAX_PAINT_FRAGS / 32;
/// Nested clipping boxes (`overflow: hidden/auto/scroll`) tracked per paint.
const MAX_CLIP_BOXES: usize = 64;
/// Distinct `z-index` levels the positioned phase can paint through.
const MAX_Z_LEVELS: usize = 32;
/// Shadows painted per `box-shadow` value.
const MAX_SHADOWS: usize = 8;
/// Alpha layers used to approximate a shadow blur.
const MAX_SHADOW_LAYERS: i64 = 6;
/// `position: sticky` boxes handled per frame (matches `layout::MAX_STICKY`).
const MAX_STICKY_BOXES: usize = 32;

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

/// `position` value of the nearest positioned ancestor (`3` = fixed, `4` =
/// sticky, `2` = absolute, `0` = none). Used to tell a pinned subtree from a
/// sticky one: sticky boxes follow the scroll until their inset catches.
fn nearest_position(dom: &Dom, styles: &Styles, node: u16) -> u8 {
    let mut cur = node;
    let mut guard = 0u32;
    while cur != crate::web::NIL && guard < 256 {
        let s = styles.get(cur);
        if s.position != 0 {
            return s.position;
        }
        if cur == dom.root {
            break;
        }
        cur = dom.node(cur).parent;
        guard += 1;
    }
    0
}

/// Bottom (document y) of the nearest ancestor that has a `Bg` fragment, i.e.
/// the containing block a sticky box must stop sticking at once it scrolls
/// past it. `i32::MAX` when no ancestor has a fragment (stick to the end).
fn ancestor_bg_bottom(dom: &Dom, frags: &FragList, node: u16) -> i32 {
    let mut cur = dom.node(node).parent;
    let mut guard = 0u32;
    let n = frags.count.min(frags.items.len());
    while cur != crate::web::NIL && guard < 64 {
        let mut idx = 0usize;
        while idx < n {
            let f = frags.items[idx];
            if f.kind == FragKind::Bg && f.node == cur {
                return f.rect.bottom();
            }
            idx += 1;
        }
        cur = dom.node(cur).parent;
        guard += 1;
    }
    i32::MAX
}

/// Per-frame offset of every sticky box in the fragment list (`0` = the box
/// sits at its flow position). The offset is the scroll distance the inset
/// has already eaten, capped by the containing block's bottom so a sticky
/// header leaves the page with its section.
fn sticky_offsets(
    dom: &Dom,
    frags: &FragList,
    scroll_y: i32,
    zoom: i64,
    out: &mut [i64; MAX_STICKY_BOXES],
) -> usize {
    // Layout records the sticky box in layout px; fragments are already scaled
    // to screen px, so the box's flow position and inset need the same scale.
    let z = zoom.max(1) as i64;
    let n = crate::web::layout::sticky_count().min(MAX_STICKY_BOXES);
    let mut k = 0usize;
    while k < n {
        out[k] = 0;
        k += 1;
    }
    let mut j = 0usize;
    while j < n {
        let sb = crate::web::layout::sticky_at(j);
        if sb.node != crate::web::NIL {
            // Height of the sticky box itself: the painter only knows it from
            // the box's own background fragment (0 when it has none).
            let mut h = 0i32;
            let count = frags.count.min(frags.items.len());
            let mut idx = 0usize;
            while idx < count {
                let f = frags.items[idx];
                if f.kind == FragKind::Bg && f.node == sb.node {
                    h = f.rect.h.max(0);
                    break;
                }
                idx += 1;
            }
            let end = if sb.end > 0 {
                (sb.end as i64 * z) / 1000
            } else {
                let a = ancestor_bg_bottom(dom, frags, sb.node);
                if a == i32::MAX { i32::MAX as i64 } else { (a as i64 * z) / 1000 }
            };
            let y = (sb.y as i64 * z) / 1000;
            let top = (sb.top as i64 * z + 500) / 1000;
            let limit = if end == i32::MAX as i64 {
                i64::MAX
            } else {
                (end - (y + h as i64)).max(0)
            };
            let want = scroll_y as i64 + top - y;
            out[j] = want.clamp(0, limit);
        }
        j += 1;
    }
    n
}

/// Sticky offset that applies to a fragment (`0` when it is in no sticky
/// subtree or nothing is stuck).
fn sticky_delta_for(
    dom: &Dom,
    node: u16,
    n: usize,
    dy: &[i64; MAX_STICKY_BOXES],
) -> i64 {
    if n == 0 {
        return 0;
    }
    let mut cur = node;
    let mut guard = 0u32;
    while cur != crate::web::NIL && guard < 64 {
        let mut k = 0usize;
        while k < n {
            if crate::web::layout::sticky_at(k).node == cur {
                return dy[k];
            }
            k += 1;
        }
        cur = dom.node(cur).parent;
        guard += 1;
    }
    0
}

/// `focus` is the control node that owns the keyboard (`super::NIL` when none),
/// `caret` the caret's byte offset inside that control's value, and `ph` the
/// node -> placeholder pairs the engine paired out of the raw HTML (a stopgap
/// until the DOM stores `placeholder`; see `Engine::capture_placeholders`).
pub fn draw(
    screen: &crate::draw::Screen,
    dom: &Dom,
    styles: &Styles,
    frags: &FragList,
    images: &ImageStore,
    content: Rect,
    scroll_y: i32,
    focus: u16,
    caret: u16,
    ph: &[(u16, Str)],
    zoom: i64,
) {
    if content.w <= 0 || content.h <= 0 {
        return;
    }
    // Per-mille paint scale. Fragment rects are already scaled by the engine,
    // so only glyph sizes (and the form-control insets, which are not
    // fragments) are scaled here. Read once for the whole frame.
    let z = zoom.clamp(1, 4000);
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
    let font = crate::font_store::page_font();
    // Paint order without re-layout: one bitmask pass classifies every
    // fragment (2 bits per fragment - "positioned" and "inside a fixed/sticky
    // subtree"), then the two paint passes walk it again. Phase 0 is the
    // normal flow, phase 1 the out-of-flow boxes (position: absolute / fixed /
    // sticky), so the latter land above the flow they belong to. Frag order
    // inside a phase stays document order, so nested positioned boxes keep
    // their tree order.
    let n_frags = frags.count.min(frags.items.len()).min(MAX_PAINT_FRAGS);
    // `position: sticky` boxes: one offset per box for this frame (constant
    // while the scroll position is), applied to the box's whole subtree.
    let mut sticky_dy = [0i64; MAX_STICKY_BOXES];
    let sticky_n = sticky_offsets(dom, frags, scroll_y, zoom, &mut sticky_dy);
    let mut paint_bits = [0u64; PAINT_WORDS];
    let mut k = 0usize;
    while k < n_frags {
        let node = frags.items[k].node;
        let mut c = out_of_flow_class(dom, styles, node);
        let mut pinned = false;
        if c != 0 {
            let pos = nearest_position(dom, styles, node);
            if pos == 4 {
                // A sticky box paints like normal flow until its inset
                // catches the scroll, then as a positioned box.
                if sticky_delta_for(dom, node, sticky_n, &sticky_dy) == 0 {
                    c = 0;
                }
            } else if pos == 3 {
                pinned = true;
            }
        }
        if c != 0 {
            paint_bits[k / 32] |= 1u64 << ((k % 32) * 2);
        }
        if pinned {
            paint_bits[k / 32] |= 1u64 << ((k % 32) * 2 + 1);
        }
        k += 1;
    }
    // Clipping boxes: a box with `overflow: hidden/auto/scroll` scissors the
    // fragments of its subtree. Layout emits the box's `Bg` fragment even when
    // it has no background, so the rect is always known; the border widths
    // reduce it to the padding box, which is the edge CSS clips at.
    let mut clip_nodes = [super::NIL; MAX_CLIP_BOXES];
    let mut clip_rects = [[0i32; 4]; MAX_CLIP_BOXES];
    let mut clip_radii = [0i32; MAX_CLIP_BOXES];
    let mut clip_n = 0usize;
    // `z-index` levels present among the positioned fragments. `auto` and
    // `z-index: 0` share level 0, negatives paint before it and positives
    // after; the list is sorted ascending so the positioned phase paints one
    // level per pass (stable inside a level: fragments stay in document order).
    let mut levels = [0i16; MAX_Z_LEVELS];
    let mut level_n = 1usize;
    let mut k2 = 0usize;
    while k2 < n_frags {
        let frag = frags.items[k2];
        let st = styles.get(frag.node);
        if frag.kind == FragKind::Bg && (st.overflow_x != 0 || st.overflow_y != 0) {
            if clip_n < MAX_CLIP_BOXES {
                clip_nodes[clip_n] = frag.node;
                clip_rects[clip_n] = [
                    frag.rect.x.saturating_add(st.border.l.max(0) as i32),
                    frag.rect.y.saturating_add(st.border.t.max(0) as i32),
                    frag.rect.right().saturating_sub(st.border.r.max(0) as i32),
                    frag.rect.bottom().saturating_sub(st.border.b.max(0) as i32),
                ];
                clip_radii[clip_n] = st.radius.max(0) as i32;
                clip_n += 1;
            }
        }
        let bits = paint_bits[k2 / 32] >> ((k2 % 32) * 2);
        if bits & 1 != 0 {
            let z = frag_z(dom, styles, frag.node);
            let mut seen = false;
            let mut j = 0usize;
            while j < level_n {
                if levels[j] == z {
                    seen = true;
                    break;
                }
                j += 1;
            }
            if !seen && level_n < MAX_Z_LEVELS {
                levels[level_n] = z;
                level_n += 1;
            }
        }
        k2 += 1;
    }
    // Insertion sort of the (at most `MAX_Z_LEVELS`) distinct levels.
    let mut a = 1usize;
    while a < level_n {
        let v = levels[a];
        let mut b = a;
        while b > 0 && levels[b - 1] > v {
            levels[b] = levels[b - 1];
            b -= 1;
        }
        levels[b] = v;
        a += 1;
    }
    let mut phase = 0u8;
    let mut zi = 0usize;
    while phase < 2 {
        let zlevel = levels[zi];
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
                (
                    c != 0,
                    c == 1 && nearest_position(dom, styles, frag.node) == 3,
                )
            };
            if positioned != (phase == 1) {
                continue;
            }
            // Positioned fragments paint level by level: negative z-index
            // first, then ascending (item 4).
            if phase == 1 && level_n > 1 && frag_z(dom, styles, frag.node) != zlevel {
                continue;
            }
            let st = if frag.kind == FragKind::Bg && frag.text.len > 0 && frag.text.off == 0 {
                // Empty generated box (an icon square): paint the pseudo
                // element's background, not the element's own style. layout.rs
                // encodes 1 = `::before` / 2 = `::after` in `text.len`.
                match super::css::gen_box(dom, styles, frag.node, frag.text.len.min(2) as u8) {
                    Some(s) => s,
                    None => continue,
                }
            } else {
                styles.get(frag.node)
            };
            // `fixed` boxes are laid out in viewport coordinates, so they must
            // ignore the scroll offset - and so must everything inside them,
            // because the whole subtree moves with the box. `sticky` boxes
            // keep the scroll offset plus their sticky delta (item 3).
            let oy = if pinned {
                content.y as i64
            } else if phase == 1 && sticky_n > 0 {
                oy + sticky_delta_for(dom, frag.node, sticky_n, &sticky_dy)
            } else {
                oy
            };
            // Intersect the content rect with every clipping ancestor, so the
            // fragment is scissored to the innermost `overflow` box it lives in
            // (item 1). With no clipping boxes this is the content rect.
            let (fx0, fy0, fx1, fy1) = bounds(&frag, ox, oy);
            let clip = frag_clip(
                dom,
                &clip_nodes,
                &clip_rects,
                &clip_radii,
                clip_n,
                frag.node,
                ox,
                oy,
                fx0,
                fy0,
                fx1,
                fy1,
                &clip,
            );
            if clip[0] >= clip[2] || clip[1] >= clip[3] {
                continue;
            }
        match frag.kind {
            FragKind::Bg => {
                let (x0, y0, x1, y1) = bounds(&frag, ox, oy);
                if culled(x0, y0, x1, y1, &clip) {
                    continue;
                }
                // `opacity` multiplies into the background alpha; a
                // shadow keeps its own soft alpha untouched.
                let bg_a = ((st.bg_alpha as u32 * st.opacity as u32 + 127) / 255) as u32;
                // A static transform repaints the whole box quad instead of
                // the layout rect; layout itself is untouched. A transform
                // timeline (if the cascade declared one) rides on top.
                if let Some(m) = tf_animated(frag.node, dom, &st, x0, y0, x1, y1) {
                    paint_tf_bg(screen, images, &st, frag.img, &m, x0, y0, x1, y1, bg_a, clip);
                    continue;
                }
                // Outer `box-shadow` paints behind the box (item 3).
                if st.box_shadow.len > 0 {
                    paint_shadows(screen, dom, &st, x0, y0, x1, y1, &clip, false);
                }
                let bg_key = frag.img & super::engine::BMAP_KEY_MASK;
                if bg_key != 0 {
                    // CSS background-image / mask-image: the engine decoded
                    // the picture (SVG masks already carry the element's
                    // background colour) and recorded it on this fragment.
                    let is_mask = frag.img & super::engine::BMAP_MASK_BIT != 0;
                    let radius = st.radius.max(0) as i64;
                    let inside =
                        x0 >= clip[0] && y0 >= clip[1] && x1 <= clip[2] && y1 <= clip[3];
                    let spec_text = crate::web::css::grid_text(dom, st.bg_spec);
                    // Gradients have no intrinsic size: CSS paints them across
                    // the whole background positioning area, ignoring
                    // background-size / -repeat.
                    let grad = is_gradient_text(crate::web::css::grid_text(dom, st.bg_img));
                    if !is_mask {
                        if radius > 0 && inside && bg_a >= 255 {
                            screen.round_rect(x0, y0, x1 - x0, y1 - y0, radius, st.bg);
                        } else if bg_a > 0 {
                            fill_rect(
                                screen,
                                x0,
                                y0,
                                x1 - x0,
                                y1 - y0,
                                clip,
                                st.bg,
                                bg_a,
                            );
                        }
                    }
                    if let Some(img) = resolve_image(images, bg_key) {
                        if is_mask {
                            // A mask is an alpha stencil for the box itself.
                            let (dx, dy, dw, dh) =
                                fit_rect(img.w as i64, img.h as i64, x0, y0, x1 - x0, y1 - y0);
                            draw_image(screen, images, img, dx, dy, dw, dh, clip);
                        } else {
                            // Rasterised gradients and background pictures use
                            // background-size / -position / -repeat. A rounded
                            // box clips its background the same way the solid
                            // colour above is clipped (`border-radius`), which
                            // a plain rectangle blit cannot express.
                            let (sw, sh) = bitmap_size(img);
                            let n = sw.saturating_mul(sh);
                            let off = img.off as usize;
                            let fits =
                                n > 0 && (n as usize) <= images.px.len().saturating_sub(off);
                            if radius > 0 && inside && (grad || spec_text.is_empty()) && fits {
                                screen.image_rounded(
                                    x0,
                                    y0,
                                    x1 - x0,
                                    y1 - y0,
                                    &images.px[off..off + n as usize],
                                    sw,
                                    sh,
                                    radius,
                                    clip,
                                );
                            } else if grad && fits {
                                screen.image_scaled(
                                    x0,
                                    y0,
                                    x1 - x0,
                                    y1 - y0,
                                    &images.px[off..off + n as usize],
                                    sw,
                                    sh,
                                    clip,
                                );
                            } else {
                                let spec = parse_bg_spec(spec_text);
                                draw_bg_image(screen, images, img, x0, y0, x1, y1, clip, &spec);
                            }
                        }
                    }
                    continue;
                }
                if bg_a == 0 {
                    continue;
                }
                let radius = st.radius.max(0) as i64;
                let inside = x0 >= clip[0] && y0 >= clip[1] && x1 <= clip[2] && y1 <= clip[3];
                if radius > 0 && inside {
                    if bg_a >= 255 {
                        screen.round_rect(x0, y0, x1 - x0, y1 - y0, radius, st.bg);
                    } else {
                        screen.round_rect_blend(
                            x0,
                            y0,
                            x1 - x0,
                            y1 - y0,
                            radius,
                            st.bg,
                            bg_a,
                        );
                    }
                } else {
                    fill_rect(screen, x0, y0, x1 - x0, y1 - y0, clip, st.bg, bg_a);
                }
                // Inset shadows paint on top of the background.
                if st.box_shadow.len > 0 {
                    paint_shadows(screen, dom, &st, x0, y0, x1, y1, &clip, true);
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
                // Transformed borders follow the same visual-only rule as
                // backgrounds; rotated borders are skipped (documented).
                if let Some(m) = tf_animated(frag.node, dom, &st, x0, y0, x1, y1) {
                    paint_tf_border(screen, &m, x0, y0, x1, y1, bt, br, bb, bl, color, clip);
                    continue;
                }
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
                // Generated content (`::before`/`::after`) may carry a
                // pool-backed `Str`; `str_str` reads both kinds.
                let text = super::css::str_str(dom, frag.text);
                if text.is_empty() || frag.rect.w <= 0 {
                    continue;
                }
                let size = scale_px(
                    if st.font_size > 0 {
                        st.font_size as i64
                    } else {
                        16
                    },
                    z,
                );
                // At the 250 per-mille floor a 12 px run is 3 px; below that
                // the atlas cannot draw a glyph and would smear 1 px blocks.
                if size < 2 {
                    continue;
                }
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
                let over = x + frag.rect.w as i64 > clip[2];
                let mut ell = "";
                let run = if over {
                    // `text-overflow: ellipsis` applies to a line that overflows
                    // its container. `nowrap` and `pre` never wrap, so they
                    // always qualify; a line clipped by an ancestor with
                    // `overflow: hidden` does too, which covers a long
                    // unbreakable word in a narrow block (item 2). A line that
                    // merely reaches the page edge keeps the plain clip.
                    let container_clip = clip[2] < content.right() as i64;
                    if st.text_overflow != 0
                        && (st.white == super::WhiteSpace::NoWrap
                            || st.white == super::WhiteSpace::Pre
                            || container_clip)
                    {
                        // `text-overflow: ellipsis` - reserve the width of "..."
                        // and end the visible text with it (item 2). A run that
                        // is clipped vertically is handled by the cull above,
                        // so only horizontal overflow reaches here.
                        let ew = run_width("...", size);
                        let limit = clip[2] - ew;
                        if limit <= x {
                            continue;
                        }
                        ell = "...";
                        clip_text(text, x, size, limit)
                    } else {
                        clip_text(text, x, size, clip[2])
                    }
                } else {
                    text
                };
                if run.is_empty() && ell.is_empty() {
                    continue;
                }
                // A style that asks for monospace gets the monospace atlas;
                // everything else shares the page face, so a run wraps at the
                // column layout measured it at.
                let font = family_font(st.font_kind);
                // `opacity` on a run: the glyph atlas has no per-pixel alpha,
                // so blend the ink towards the pixel behind the run. A run sits
                // on one flat background in virtually every real page, which
                // makes this exact there and only approximate over a picture.
                let op = st.opacity.clamp(0, 255) as u32;
                let ink = if op < 255 {
                    let backdrop = screen.pixel(x, y + size / 2);
                    blend_rgb(backdrop, st.color, op)
                } else {
                    st.color
                };
                draw_run(screen, x, y, run, size, ink, font);
                let mut vis_w = run_width(run, size);
                if !ell.is_empty() {
                    draw_run(screen, x + vis_w, y, ell, size, ink, font);
                    vis_w += run_width(ell, size);
                }
                if st.bold {
                    draw_run(screen, x + 1, y, run, size, ink, font);
                    if !ell.is_empty() {
                        draw_run(screen, x + 1 + run_width(run, size), y, ell, size, ink, font);
                    }
                }
                let em = if font.em > 0 { font.em as i64 } else { 1 };
                let uw = vis_w.min(clip[2] - x).max(1);
                if st.underline {
                    let want = y + font.ascent.max(0) as i64 * size / em + 2;
                    // Stay inside the line box as well: the underline of a
                    // large run in a short line must not reach the next line.
                    let bot = (line_top + line_span - 1).max(y);
                    let uy = want.min(bot).max(y);
                    fill_rect(screen, x, uy, uw, 1, clip, ink, op);
                }
                // `Style.deco` holds the extra decorations in the cascade's
                // own packing: bit 1 overline, bit 2 line-through (see
                // `css.rs` `Prop::TextDecoration`, which shifts the CSS mask
                // right by one). The underline still comes from
                // `Style.underline`, so nothing here paints it twice.
                if st.deco & 3 != 0 {
                    let dc = if st.deco_color != 0 { st.deco_color } else { ink };
                    let top = line_top;
                    let bot = (line_top + line_span - 1).max(y);
                    if st.deco & 1 != 0 {
                        let oy = (y + scale_px(1, z)).min(bot + 1).max(top);
                        fill_rect(screen, x, oy, uw, 1, clip, dc, op);
                    }
                    if st.deco & 2 != 0 {
                        // Half-way up the x-height, which is roughly a quarter
                        // of the em box above the baseline start of the glyphs.
                        let mid = y + (font.ascent.max(0) as i64 * size / em) / 2;
                        let ly = mid.clamp(top, bot.max(top));
                        fill_rect(screen, x, ly, uw, 1, clip, dc, op);
                    }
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
                // The engine allocates the box before the bytes arrive, so an
                // image-less fragment is a picture still in flight. Paint a
                // quiet placeholder instead of a hole, which also stops the
                // text from jumping when the bitmap lands.
                if frag.img == 0 {
                    fill_rect(screen, x0, y0, x1 - x0, y1 - y0, clip, 0xFFE9EBEF, 255);
                    let mut e = 0i64;
                    while e < (x1 - x0).min(y1 - y0) {
                        screen.fill_alpha(x0 + e, y0 + e, 1, 1, 0xFFC9CED8, 255);
                        screen.fill_alpha(x0 + e, y1 - 1 - e, 1, 1, 0xFFC9CED8, 255);
                        e += 1;
                    }
                    continue;
                }
                match resolve_image(images, frag.img) {
                    Some(img) => {
                        // `object-fit` / `object-position`: the cascade keeps
                        // the fit code (0 fill, 1 contain, 2 cover, 3 none,
                        // 4 scale-down) and the raw position text, which the
                        // painter splits on ';' (same trick as `bg_spec`).
                        let bw = (x1 - x0).max(1);
                        let bh = (y1 - y0).max(1);
                        let fit = st.object_fit.min(4);
                        let (dw, dh) = object_size(img.w as i64, img.h as i64, bw, bh, fit);
                        // `object-position` rides the raw-text channel, so read
                        // it through the arena/pool aware accessor.
                        let pos = crate::web::css::grid_text(dom, st.object_pos);
                        let (px, py) = object_offset(pos, bw - dw, bh - dh);
                        let (dx, dy) = (x0 + px, y0 + py);
                        // `cover`/`none` can overflow the content box; clip to
                        // it so they never spill over neighbours.
                        let overflow = dw > bw || dh > bh;
                        let ictx = if overflow {
                            [clip[0].max(x0), clip[1].max(y0), clip[2].min(x1), clip[3].min(y1)]
                        } else {
                            clip
                        };
                        // A circular wrapper (an avatar) clips its image; a
                        // quiet 8 px card corner must not, so only inherit the
                        // radius when it rounds at least half the image box.
                        let radius = image_clip_radius(dom, styles, frag.node) as i64;
                        if radius > 0 && !overflow && radius * 2 >= dw.min(dh) {
                            draw_image_clipped(
                                screen, images, img, dx, dy, dw, dh, radius, ictx,
                            );
                        } else {
                            draw_image(screen, images, img, dx, dy, dw, dh, ictx);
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
                draw_marker(screen, &st, &frag, ox, oy, &clip, font, z);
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
                let focused = frag.node == focus && frag.node != super::NIL;
                let caret_at = if focused { caret } else { 0 };
                let ph_str = placeholder_of(ph, frag.node);
                let ph_text = dom.str(ph_str);
                let (x0, y0, x1, y1) = bounds(&frag, ox, oy);
                draw_field(
                    screen, text, frag.img, x0, y0, x1, y1, clip, focused, caret_at, ph_text, z,
                );
            }
        }
        }
        // Next z-index level of the positioned phase, if the page has more
        // than the shared level 0.
        if phase == 1 {
            zi += 1;
            if zi < level_n {
                continue;
            }
        }
        phase += 1;
    }
}

/// `z-index` level a fragment paints at.
///
/// A fragment belongs to the nearest positioned ancestor it lives in (the
/// whole subtree moves with that box), and `auto`/`z-index: 0` share level 0.
/// Values are clamped to +-8 so a page cannot create unbounded paint passes.
fn frag_z(dom: &Dom, styles: &Styles, node: u16) -> i16 {
    let mut cur = node;
    let mut guard = 0u32;
    while cur != crate::web::NIL && guard < 256 {
        let s = styles.get(cur);
        if s.position != 0 {
            return s.z_index.clamp(-8, 8);
        }
        if cur == dom.root {
            break;
        }
        cur = dom.node(cur).parent;
        guard += 1;
    }
    0
}

/// True when a rectangle falls entirely inside the cut-away part of a rounded
/// corner: the rectangle sits inside the corner square (`in_x`/`in_y` say so)
/// and its point farthest from the arc centre is outside the arc of radius
/// `r`. Rectangles that only partly overlap a corner are kept, so this only
/// removes content a browser would not show either.
fn corner_away(cx: i64, cy: i64, r: i64, px: i64, py: i64, in_x: bool, in_y: bool) -> bool {
    if !in_x || !in_y || r <= 0 {
        return false;
    }
    let dx = (cx - px).abs();
    let dy = (cy - py).abs();
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)) > r.saturating_mul(r)
}

/// Intersect the content clip with every clipping ancestor's padding box.
///
/// `clip_nodes`/`clip_rects` hold the boxes that declared `overflow:
/// hidden/auto/scroll`. A box is not clipped by its own overflow, so the walk
/// starts at the fragment's parent. With no clipping boxes the content clip is
/// returned unchanged, which keeps the common page as cheap as before. A
/// clipping box with a `border-radius` also culls a fragment that lies wholly
/// in the cut-away corner (`[0, 0, 0, 0]` is returned, which the caller treats
/// as "nothing to paint").
#[allow(clippy::too_many_arguments)]
fn frag_clip(
    dom: &Dom,
    clip_nodes: &[u16; MAX_CLIP_BOXES],
    clip_rects: &[[i32; 4]; MAX_CLIP_BOXES],
    clip_radii: &[i32; MAX_CLIP_BOXES],
    clip_n: usize,
    node: u16,
    ox: i64,
    oy: i64,
    fx0: i64,
    fy0: i64,
    fx1: i64,
    fy1: i64,
    base: &[i64; 4],
) -> [i64; 4] {
    let mut clip = *base;
    if clip_n == 0 || node == crate::web::NIL {
        return clip;
    }
    let mut cur = dom.node(node).parent;
    let mut guard = 0u32;
    while cur != crate::web::NIL && guard < 256 {
        let mut j = 0usize;
        while j < clip_n {
            if clip_nodes[j] == cur {
                let r = clip_rects[j];
                let x0 = ox.saturating_add(r[0] as i64);
                let y0 = oy.saturating_add(r[1] as i64);
                let x1 = ox.saturating_add(r[2] as i64);
                let y1 = oy.saturating_add(r[3] as i64);
                let rad = clip_radii[j].max(0) as i64;
                if rad > 0 {
                    let cx = x0 + rad;
                    let cy = y0 + rad;
                    let ex1 = x1 - rad;
                    let ey1 = y1 - rad;
                    if corner_away(cx, cy, rad, fx0, fy0, fx1 <= cx, fy1 <= cy)
                        || corner_away(ex1, cy, rad, fx1, fy0, fx0 >= ex1, fy1 <= cy)
                        || corner_away(cx, ey1, rad, fx0, fy1, fx1 <= cx, fy0 >= ey1)
                        || corner_away(ex1, ey1, rad, fx1, fy1, fx0 >= ex1, fy0 >= ey1)
                    {
                        return [0, 0, 0, 0];
                    }
                }
                if x0 > clip[0] {
                    clip[0] = x0;
                }
                if y0 > clip[1] {
                    clip[1] = y0;
                }
                if x1 < clip[2] {
                    clip[2] = x1;
                }
                if y1 < clip[3] {
                    clip[3] = y1;
                }
                break;
            }
            j += 1;
        }
        if cur == dom.root {
            break;
        }
        cur = dom.node(cur).parent;
        guard += 1;
    }
    clip
}

/// Paint the `box-shadow` of a box: outer shadows behind it (the caller draws
/// them before the background), inset ones on top of the background.
fn paint_shadows(
    screen: &crate::draw::Screen,
    dom: &Dom,
    st: &super::Style,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    clip: &[i64; 4],
    inset: bool,
) {
    // The cascade may store a compute-time pool slice for values assembled
    // during `var()` / inline expansion, so read through `css::grid_text`
    // (the arena/pool aware accessor) instead of `dom.bytes`.
    let bytes = crate::web::css::grid_text(dom, st.box_shadow);
    if bytes.is_empty() {
        return;
    }
    let mut i = 0usize;
    let mut n = 0usize;
    while i < bytes.len() && n < MAX_SHADOWS {
        let end = shadow_end(bytes, i);
        if let Some(part) = bytes.get(i..end) {
            paint_shadow(screen, part, x0, y0, x1, y1, clip, inset);
        }
        i = end.saturating_add(1);
        n += 1;
    }
}

/// End of one comma-separated shadow value (commas inside `rgb()` are kept).
fn shadow_end(b: &[u8], from: usize) -> usize {
    let mut j = from;
    let mut depth = 0i32;
    while j < b.len() {
        match b[j] {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = (depth - 1).max(0),
            b',' if depth == 0 => return j,
            _ => {}
        }
        j += 1;
    }
    b.len()
}

/// End of the next whitespace-delimited token, keeping parenthesised parts.
fn token_end(b: &[u8], from: usize) -> usize {
    let mut j = from;
    let mut depth = 0i32;
    while j < b.len() {
        let c = b[j];
        if c == b'(' {
            depth = depth.saturating_add(1);
        } else if c == b')' {
            depth = (depth - 1).max(0);
        } else if depth == 0 && (c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' || c == b',') {
            break;
        }
        j += 1;
    }
    j
}

fn starts_ci(b: &[u8], want: &[u8]) -> bool {
    if b.len() < want.len() {
        return false;
    }
    let mut i = 0usize;
    while i < want.len() {
        if !b[i].eq_ignore_ascii_case(&want[i]) {
            return false;
        }
        i += 1;
    }
    true
}

fn eq_ci(b: &[u8], want: &[u8]) -> bool {
    b.len() == want.len() && starts_ci(b, want)
}

/// Parse a shadow length in px (`12`, `-4`, `0.5em` approximated as px).
fn shadow_len(tok: &[u8]) -> i32 {
    let mut i = 0usize;
    let mut neg = false;
    if let Some(&c) = tok.first() {
        if c == b'-' || c == b'+' {
            neg = c == b'-';
            i = 1;
        }
    }
    let mut v: i64 = 0;
    let mut any = false;
    while i < tok.len() && tok[i].is_ascii_digit() {
        v = v * 10 + (tok[i] - b'0') as i64;
        i += 1;
        any = true;
    }
    if !any {
        return 0;
    }
    let v = v.min(4096) as i32;
    if neg {
        -v
    } else {
        v
    }
}

/// Parse a shadow colour token; returns `(0xRRGGBB, alpha)`.
fn shadow_color(tok: &[u8]) -> Option<(u32, u32)> {
    let text = core::str::from_utf8(tok).ok()?;
    let t = text.trim();
    let b = t.as_bytes();
    if starts_ci(b, b"rgba(") || starts_ci(b, b"rgb(") {
        let close = b.len().checked_sub(1)?;
        if b.get(close) != Some(&b')') {
            return None;
        }
        let inner = t.get(if starts_ci(b, b"rgba(") { 5 } else { 4 }..close)?;
        let mut it = inner.split(',');
        let r = it.next()?.trim().parse::<u32>().ok()?.min(255);
        let g = it.next()?.trim().parse::<u32>().ok()?.min(255);
        let bl = it.next()?.trim().parse::<u32>().ok()?.min(255);
        let alpha = match it.next() {
            Some(a) => {
                let a = a.trim();
                let v = if a.contains('.') {
                    (a.parse::<f32>().ok()? * 255.0) as u32
                } else {
                    a.parse::<u32>().ok()?
                };
                v.min(255)
            }
            None => 255,
        };
        return Some(((r << 16) | (g << 8) | bl, alpha));
    }
    if let Some(c) = super::parse_color(t) {
        return Some((c, 255));
    }
    super::named_color(t).map(|c| (c, 255))
}

/// Draw one shadow: `dx dy blur [spread] color`, `2`/`3` lengths also accepted
/// (`dx dy color` = offset shadow without blur).
fn paint_shadow(
    screen: &crate::draw::Screen,
    text: &[u8],
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    clip: &[i64; 4],
    want_inset: bool,
) {
    let mut i = 0usize;
    let mut is_inset = false;
    let mut lens = [0i32; 4];
    let mut nlen = 0usize;
    let mut color = 0x0000_0000u32;
    let mut alpha = 51u32;
    let mut none = false;
    while i < text.len() {
        while i < text.len() {
            let c = text[i];
            if c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' || c == b',' {
                i += 1;
            } else {
                break;
            }
        }
        if i >= text.len() {
            break;
        }
        let end = token_end(text, i);
        if let Some(tok) = text.get(i..end) {
            if eq_ci(tok, b"none") {
                none = true;
            } else if eq_ci(tok, b"inset") {
                is_inset = true;
            } else if let Some((c, a)) = shadow_color(tok) {
                color = c;
                alpha = a;
            } else if nlen < 4 {
                lens[nlen] = shadow_len(tok);
                nlen += 1;
            }
        }
        i = end.max(i + 1);
    }
    if none || nlen == 0 || is_inset != want_inset || alpha == 0 {
        return;
    }
    let dx = lens[0] as i64;
    let dy = if nlen > 1 { lens[1] as i64 } else { 0 };
    let blur = if nlen > 2 { (lens[2] as i64).max(0) } else { 0 };
    let spread = if nlen > 3 { lens[3] as i64 } else { 0 };
    if want_inset {
        // Four fading strips just inside the box edges.
        let t = ((blur + spread.abs() + 2) / 2).clamp(1, 16);
        let bx0 = x0.max(clip[0]);
        let by0 = y0.max(clip[1]);
        let bx1 = x1.min(clip[2]);
        let by1 = y1.min(clip[3]);
        if bx1 <= bx0 || by1 <= by0 {
            return;
        }
        let a = alpha.max(24);
        fill_rect(screen, bx0, by0, bx1 - bx0, t, *clip, color, a);
        fill_rect(screen, bx0, (by1 - t).max(by0), bx1 - bx0, t, *clip, color, a);
        fill_rect(screen, bx0, by0, t, by1 - by0, *clip, color, a);
        fill_rect(screen, (bx1 - t).max(bx0), by0, t, by1 - by0, *clip, color, a);
        return;
    }
    // Outer shadow: a few expanding layers, largest first, so the area next to
    // the box accumulates the most alpha and the blur fades outwards. With no
    // blur there is a single opaque layer (a `0 0 0 3px` ring must not be
    // translucent), so the layer alpha is the declared alpha there.
    let layers = ((blur / 3) + 1).clamp(1, MAX_SHADOW_LAYERS);
    let solid = blur == 0;
    let mut step = layers;
    while step > 0 {
        step -= 1;
        let grow = spread + blur * step / layers;
        let a = if solid {
            alpha
        } else {
            (alpha as i64 / (layers + 1)).max(1) as u32
        };
        fill_rect(
            screen,
            x0 - grow + dx,
            y0 - grow + dy,
            (x1 - x0) + 2 * grow,
            (y1 - y0) + 2 * grow,
            *clip,
            color,
            a,
        );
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

/// The face for a style's `font-family` class.
///
/// Measurement stays on one face (`layout::char_px_dev`, device px), so a
/// monospace run is painted in monospace but wrapped at the sans advance; the two differ by a
/// fraction of a pixel per glyph at body sizes, which is cheaper than threading
/// a face through the layout cache.
fn family_font(kind: u8) -> &'static crate::font_data::Font {
    match kind {
        2 => crate::font_store::mono().unwrap_or_else(crate::font_store::page_font),
        _ => crate::font_store::page_font(),
    }
}

/// Trim `text` so it does not start a glyph at or beyond `max_x`.
///
/// `font_text` has no clip argument, so horizontal clipping is done by handing
/// it a prefix of the run. Advances come from `layout::char_px_dev` so the trim
/// point matches the width the layout used (this is device space; layout's own
/// CSS-px measurement applies the zoom separately).
fn clip_text<'t>(text: &'t str, x: i64, size: i64, max_x: i64) -> &'t str {
    if x >= max_x {
        return "";
    }
    let mut pen = x;
    for (idx, ch) in text.char_indices() {
        let adv = super::layout::char_px_dev(ch, size as i32) as i64;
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
        w = w.saturating_add(super::layout::char_px_dev(ch, size as i32) as i64);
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
                x = x.saturating_add(super::layout::char_px_dev(' ', size as i32) as i64);
            }
            i = i.saturating_add(1);
            start = i;
            continue;
        }
        i = i.saturating_add(1);
    }
}

/// Draw the bullet / number of a list item.
/// `<details>` disclosure arrow: a small chevron centred in the marker box,
/// pointing right while collapsed and down while open.
fn draw_chevron(
    screen: &crate::draw::Screen,
    x0: i64,
    y0: i64,
    w: i64,
    h: i64,
    color: u32,
    down: bool,
    clip: &[i64; 4],
) {
    let cx = x0 + w / 2;
    let cy = y0 + h / 2;
    if cy + 4 < clip[1] || cy - 4 >= clip[3] || cx < clip[0] || cx >= clip[2] {
        return;
    }
    if down {
        screen.line(x0 + 2, cy - 2, cx, cy + 2, 2, color);
        screen.line(cx, cy + 2, x0 + w - 2, cy - 2, 2, color);
    } else {
        screen.line(x0 + 2, cy - 4, x0 + 7, cy, 2, color);
        screen.line(x0 + 7, cy, x0 + 2, cy + 4, 2, color);
    }
}

/// Roman/alpha marker label (`iv.`, `AA.`) into `out`, returning its length.
///
/// The number is the low byte of `Frag.img` (1..=255) so the caller must have
/// clamped it; values past 3999 fall back to the decimal digits the painter
/// already knows how to draw.
fn format_marker_letters(value: u32, shape: u16, out: &mut [u8; 16]) -> usize {
    let mut n = value;
    let mut len = 0usize;
    if shape == super::layout::MARKER_LOWER_ALPHA || shape == super::layout::MARKER_UPPER_ALPHA {
        let upper = shape == super::layout::MARKER_UPPER_ALPHA;
        let n = n.max(1);
        let (c0, c1, count) = if n <= 26 {
            (b'a' + ((n - 1) as u8), 0u8, 1usize)
        } else {
            // 27 -> "aa"; two letters cover 27..=702.
            let m = (n - 27).min(675);
            (b'a' + ((m / 26) as u8), b'a' + ((m % 26) as u8), 2usize)
        };
        out[0] = if upper { c0.saturating_sub(32) } else { c0 };
        if count > 1 {
            out[1] = if upper { c1.saturating_sub(32) } else { c1 };
        }
        len = count;
    } else {
        const VALS: [u32; 13] = [1000, 900, 500, 400, 100, 90, 50, 40, 10, 9, 5, 4, 1];
        const SYMS: [&str; 13] = [
            "m", "cm", "d", "cd", "c", "xc", "l", "xl", "x", "ix", "v", "iv", "i",
        ];
        if n > 3999 {
            return format_number(n, out);
        }
        let upper = shape == super::layout::MARKER_UPPER_ROMAN;
        let mut k = 0usize;
        while k < VALS.len() && len < 12 {
            while n >= VALS[k] && len < 12 {
                let sym = SYMS[k].as_bytes();
                let mut j = 0usize;
                while j < sym.len() && len < 12 {
                    let c = sym[j];
                    out[len] = if upper { c.saturating_sub(32) } else { c };
                    len += 1;
                    j += 1;
                }
                n -= VALS[k];
            }
            k += 1;
        }
    }
    if len < 15 {
        out[len] = b'.';
        len += 1;
    }
    len
}

fn draw_marker(
    screen: &crate::draw::Screen,
    st: &super::Style,
    frag: &Frag,
    ox: i64,
    oy: i64,
    clip: &[i64; 4],
    font: &crate::font_data::Font,
    z: i64,
) {
    let size = scale_px(
        if st.font_size > 0 {
            st.font_size as i64
        } else {
            16
        },
        z,
    )
    .max(2);
    let x0 = ox + frag.rect.x as i64;
    let y0 = oy + frag.rect.y as i64;
    let w = frag.rect.w as i64;
    let h = frag.rect.h as i64;
    if culled(x0, y0, x0 + w, y0 + h, clip) {
        return;
    }
    let color = st.color;
    let shape = frag.img & super::layout::MARKER_SHAPE_MASK;
    // A plain marker keeps the old encoding: `0` is a disc, `n` the decimal
    // number. The shapes below set `MARKER_*` bits and carry the number in the
    // low byte.
    let num = if shape == 0 {
        frag.img as u32
    } else {
        (frag.img & super::layout::MARKER_NUM_MASK) as u32
    };
    if shape == super::layout::MARKER_CHEVRON_RIGHT || shape == super::layout::MARKER_CHEVRON_DOWN {
        draw_chevron(
            screen,
            x0,
            y0,
            w,
            h,
            color,
            shape == super::layout::MARKER_CHEVRON_DOWN,
            clip,
        );
        return;
    }
    if shape == super::layout::MARKER_SQUARE {
        // `list-style-type: square`: a filled block where the bullet would be.
        let side = (size / 3).max(3);
        let sx = x0 + w - side - 1;
        let sy = y0 + h / 2 - side / 2;
        fill_rect(screen, sx, sy, side, side, *clip, color, 255);
        return;
    }
    if shape == super::layout::MARKER_CIRCLE {
        // `list-style-type: circle`: the hollow version of the disc.
        let radius = (size / 6).max(3);
        let cx = x0 + w - radius - 1;
        let cy = y0 + h / 2;
        if cy + radius < clip[1] || cy - radius >= clip[3] {
            return;
        }
        screen.ring(cx, cy, radius, 1, color);
        return;
    }
    if num == 0 {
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
    let len = if shape == 0 {
        format_number(num, &mut buf)
    } else {
        format_marker_letters(num, shape, &mut buf)
    };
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

/// Scale a layout-space length by the per-mille paint `zoom` (`1000` = 1:1),
/// rounding half up so a 1 px edge on a half-pixel boundary does not vanish.
fn scale_px(v: i64, zoom: i64) -> i64 {
    if zoom == 1000 {
        return v;
    }
    let z = zoom.clamp(1, 4000);
    let n = (v * z + 500) / 1000;
    if v > 0 && n <= 0 {
        1
    } else {
        n
    }
}

/// Width of `text` at `size`, using the layout's measurement.
fn text_px(text: &str, size: i64) -> i64 {
    let mut w = 0i64;
    for ch in text.chars() {
        w += super::layout::char_px_dev(ch, size as i32) as i64;
    }
    w
}

// Control look (fixed theme colours: form controls have no author hooks).
const FIELD_BG: u32 = 0x00f7_f7f4;
const FIELD_BORDER: u32 = 0x0080_838a;
const FIELD_FOCUS: u32 = 0x0033_6f_d6;
const FIELD_TEXT: u32 = 0x0016_181c;
const FIELD_PH: u32 = 0x0077_7a82;
const FIELD_SEL_BG: u32 = 0x00e2_ec_fb;
const BTN_BG: u32 = 0x00d8_d9dd;
const BTN_BORDER: u32 = 0x0088_8b92;
const FIELD_MARK: u32 = 0x0014_3b_8f;
const FIELD_PX: i64 = 11;
/// Line advance inside a `<textarea>`.
const FIELD_LINE_H: i64 = 14;

/// Draw a form control: the painter owns the whole box.
///
/// `kind` is the `CTL_*` value in the low byte of `frag.img`; the
/// `CTL_CHECKED` bit marks a checked box / radio. An unknown or zero kind is
/// drawn as a plain text field.


/// Draw control text at an explicit pixel size (form controls scale with the
/// page zoom, so `Screen::text`'s fixed 11 px step is not usable there).
fn field_text(screen: &crate::draw::Screen, x: i64, y: i64, text: &str, px: i64, color: u32) {
    if text.is_empty() || px < 2 {
        return;
    }
    screen.font_text(x, y, text, px, color, crate::font_store::page_font());
}


fn draw_field(
    screen: &crate::draw::Screen,
    text: &str,
    key: u16,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    clip: [i64; 4],
    focused: bool,
    caret: u16,
    placeholder: &str,
    z: i64,
) {
    let kind = key & 0xff;
    let checked = key & super::CTL_CHECKED != 0;
    if culled(x0, y0, x1, y1, &clip) {
        return;
    }
    let w = (x1 - x0).max(0);
    let h = (y1 - y0).max(0);
    // Controls use an 11 px type size at 1:1. The box rect arrives already
    // scaled by the engine, so only the glyphs and the internal insets are
    // scaled here, never below a pixel.
    let px = scale_px(FIELD_PX, z).max(1);
    let lh = scale_px(FIELD_LINE_H, z).max(1);
    let pad = scale_px(5, z).max(1);
    let inset = scale_px(3, z).max(1);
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
                let t = scale_px(3, z).max(1);
                screen.line(cx - t, cy, cx - t / 2, cy + t * 2 / 3, 2, FIELD_MARK);
                screen.line(cx - t / 2, cy + t * 2 / 3, cx + t, cy - t, 2, FIELD_MARK);
            } else {
                let d = (side.min(scale_px(13, z).max(3)) - scale_px(6, z).max(2)).max(1);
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
            let ty = y0 + (h - px) / 2;
            if ty < clip[1] || ty + px > clip[3] {
                return;
            }
            let shown = trim_to_width(label, (w - scale_px(6, z)).max(0), px);
            if shown.is_empty() {
                return;
            }
            let half = crate::draw::Screen::font_width(shown, px, crate::font_store::page_font()) / 2;
            let cx = x0 + w / 2;
            if cx - half >= clip[0] && cx + half <= clip[2] {
                field_text(screen, cx - half, ty, shown, px, FIELD_TEXT);
            }
        }
        _ => {
            // Text field, password, select, textarea and anything unknown: a
            // sunken input box with its value clipped to the box.
            if w <= 0 || h <= 0 {
                return;
            }
            fill_rect(screen, x0, y0, w, h, clip, FIELD_BG, 255);
            let border = if focused { FIELD_FOCUS } else { FIELD_BORDER };
            field_border(screen, x0, y0, x1, y1, clip, border);
            let ty = y0 + ((h - px + 1) / 2).max(0);
            let tx = x0 + pad;
            let max_x = (x1 - pad).min(clip[2]);
            let max_w = (x1 - pad - tx).max(1);
            if tx >= max_x || ty < clip[1] || ty + px > clip[3] {
                return;
            }
            if kind == super::CTL_TEXTAREA {
                draw_textarea(screen, text, tx, y0 + inset, max_w, h, clip, focused, caret, px, lh, inset);
                if text.is_empty() && !placeholder.is_empty() {
                    draw_wrapped(
                        screen,
                        placeholder,
                        tx,
                        y0 + inset,
                        max_w,
                        ((h - inset * 2) / lh).max(1) as usize,
                        lh,
                        FIELD_PH,
                        clip,
                        px,
                    );
                }
                return;
            }
            // The characters the box shows: a password masks its value, so the
            // caret has to be measured against the masked text.
            let mut mask = [b'*'; 64];
            let shown: &str = if kind == super::CTL_PASSWORD {
                let mut n = 0usize;
                for _ in text.chars() {
                    if n >= mask.len() {
                        break;
                    }
                    n += 1;
                }
                for slot in mask[..n].iter_mut() {
                    *slot = b'*';
                }
                core::str::from_utf8(&mask[..n]).unwrap_or("")
            } else {
                text
            };
            // Caret offset in `shown` (clamped onto a character boundary).
            let mut caret_at = (caret as usize).min(text.len());
            while caret_at > 0 && !text.is_char_boundary(caret_at) {
                caret_at -= 1;
            }
            let caret_at = if kind == super::CTL_PASSWORD {
                text[..caret_at].chars().count().min(shown.len())
            } else {
                caret_at.min(shown.len())
            };
            // Horizontal scroll: drop characters off the left until the caret
            // has room, so typing at the end of a long value stays visible.
            let (start, caret_x) = if focused {
                window_start(shown, caret_at, max_w, px)
            } else {
                (0, 0)
            };
            if shown.is_empty() {
                if !placeholder.is_empty() {
                    let run = clip_text(placeholder, tx, px, max_x);
                    if !run.is_empty() {
                        field_text(screen, tx, ty, run, px, FIELD_PH);
                    }
                }
            } else {
                let from = start.min(shown.len());
                let run = clip_text(&shown[from..], tx, px, max_x);
                if !run.is_empty() {
                    field_text(screen, tx, ty, run, px, FIELD_TEXT);
                }
            }
            if focused && kind != super::CTL_SELECT {
                let cx = tx + caret_x;
                if cx >= tx && cx < max_x {
                    fill_rect(screen, cx, ty, 1, px, clip, FIELD_TEXT, 255);
                }
            }
            if kind == super::CTL_SELECT {
                // Small down caret at the right edge of the box.  At 1000
                // per mille this is the pre-zoom shape: a 6x3 chevron whose
                // left edge sits 10 px in from the border.
                let cw = scale_px(6, z).max(3);
                let lift = scale_px(1, z).max(1);
                let drop = scale_px(2, z).max(1);
                let margin = scale_px(1, z).max(1);
                let cx = x1 - scale_px(10, z);
                let mid = cx + cw / 2;
                let cy = y0 + h / 2;
                if cx - margin >= clip[0]
                    && cx + cw + margin <= clip[2]
                    && cy - lift - margin >= clip[1]
                    && cy + drop + margin <= clip[3]
                {
                    screen.line(cx, cy - lift, mid, cy + drop, 1, FIELD_TEXT);
                    screen.line(mid, cy + drop, cx + cw, cy - lift, 1, FIELD_TEXT);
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
        let adv = super::layout::char_px_dev(ch, size as i32) as i64;
        if pen + adv > max_w {
            return &text[..idx];
        }
        pen += adv;
    }
    text
}

/// One wrapped line: byte range `start..end` (the line break itself excluded),
/// where the next line starts, and whether the break was a hard `\n`.

fn wrap_next(text: &str, start: usize, max_w: i64, px: i64) -> (usize, usize, bool) {
    let bytes = text.as_bytes();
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
        let adv = super::layout::char_px_dev(ch, px as i32) as i64;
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
    let mut next = if hard && end < text.len() { end + 1 } else { end };
    if next <= start {
        // One character wider than the box: consume it so callers progress.
        next = start + text[start..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        end = next.min(text.len());
    }
    while next < bytes.len() && bytes[next] == b' ' {
        next += 1;
    }
    (end.min(text.len()), next.min(text.len()), hard)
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
    px: i64,
) {
    if max_w <= 0 || max_lines == 0 {
        return;
    }
    let mut start = 0usize;
    let mut line = 0usize;
    while start < text.len() && line < max_lines {
        let (end, next, _hard) = wrap_next(text, start, max_w, px);
        let ly = y + (line as i64) * line_h;
        if ly >= clip[1] && ly + px <= clip[3] && end > start {
            let run = clip_text(&text[start..end], x, px, clip[2]);
            if !run.is_empty() {
                field_text(screen, x, ly, run, px, color);
            }
        }
        line += 1;
        if next >= text.len() {
            break;
        }
        start = next;
    }
}

/// `(start, caret_x)`: byte where the visible window of a one-line value
/// begins, and the caret's distance from the box's left inset.

fn window_start(text: &str, caret: usize, max_w: i64, px: i64) -> (usize, i64) {
    let at = caret.min(text.len());
    let mut start = 0usize;
    let mut w = text_px(&text[..at], px);
    while start < at && w + 1 > max_w {
        let ch = text[start..].chars().next().unwrap_or(' ');
        w -= super::layout::char_px_dev(ch, px as i32) as i64;
        start += ch.len_utf8();
    }
    (start, text_px(&text[start..at], px))
}

/// Which wrapped line the caret sits on, and its x offset inside the field.

fn caret_line_of(text: &str, caret: usize, max_w: i64, px: i64) -> (usize, i64) {
    let at = caret.min(text.len());
    if text.is_empty() {
        return (0, 0);
    }
    let mut start = 0usize;
    let mut line = 0usize;
    let mut last = (0usize, 0i64);
    while start < text.len() {
        let (end, next, _hard) = wrap_next(text, start, max_w, px);
        if at >= start && at <= end {
            return (line, text_px(&text[start..at], px));
        }
        last = (line, text_px(&text[start..end], px));
        if next >= text.len() {
            break;
        }
        start = next;
        line += 1;
    }
    last
}

/// A `<textarea>`: wrapped lines, scrolled so the caret's line is visible.

fn draw_textarea(
    screen: &crate::draw::Screen,
    text: &str,
    x: i64,
    y: i64,
    max_w: i64,
    h: i64,
    clip: [i64; 4],
    focused: bool,
    caret: u16,
    px: i64,
    lh: i64,
    inset: i64,
) {
    let lines = ((h - inset * 2) / lh).max(1) as usize;
    let (caret_line, caret_x) = if focused {
        caret_line_of(text, caret as usize, max_w, px)
    } else {
        (0, 0)
    };
    // Vertical scroll: keep the caret's line as the last visible one.
    let scroll = caret_line.saturating_sub(lines.saturating_sub(1));
    let mut start = 0usize;
    let mut line = 0usize;
    while start < text.len() {
        let (end, next, _hard) = wrap_next(text, start, max_w, px);
        let vis = line.saturating_sub(scroll);
        if line >= scroll && vis < lines {
            let ly = y + (vis as i64) * lh;
            if ly + px <= clip[3] {
                let run = clip_text(&text[start..end], x, px, clip[2]);
                if !run.is_empty() {
                    field_text(screen, x, ly, run, px, FIELD_TEXT);
                }
                if focused && line == caret_line {
                    let cx = x + caret_x;
                    if cx < clip[2] {
                        fill_rect(screen, cx, ly, 1, px, clip, FIELD_TEXT, 255);
                    }
                }
            }
        }
        line += 1;
        if next >= text.len() {
            break;
        }
        start = next;
    }
    // An empty textarea still shows a caret.
    if focused && text.is_empty() && y + px <= clip[3] {
        fill_rect(screen, x, y, 1, px, clip, FIELD_TEXT, 255);
    }
}

/// Placeholder text paired with `node` (see `Engine::capture_placeholders`).
fn placeholder_of(ph: &[(u16, Str)], node: u16) -> Str {
    let mut i = 0usize;
    while i < ph.len() {
        if ph[i].0 == node {
            return ph[i].1;
        }
        i += 1;
    }
    Str::EMPTY
}

/// Draw the open `<select>` menu. `rect` is in document coordinates; `opts`
/// holds the option node ids in display order and `selected` the highlighted
/// row.

pub fn draw_select_menu(
    screen: &crate::draw::Screen,
    dom: &Dom,
    content: Rect,
    scroll_y: i32,
    rect: Rect,
    row_h: i32,
    opts: &[u16],
    selected: u8,
    zoom: i64,
) {
    if opts.is_empty() || rect.w <= 0 || rect.h <= 0 || row_h <= 0 {
        return;
    }
    let z = zoom.clamp(1, 4000);
    let px = scale_px(FIELD_PX, z).max(1);
    let pad = scale_px(6, z).max(1);
    let inset = scale_px(3, z).max(1);
    let clip = [
        content.x as i64,
        content.y as i64,
        content.right() as i64,
        content.bottom() as i64,
    ];
    let x0 = content.x as i64 + rect.x as i64;
    let y0 = content.y as i64 + rect.y as i64 - scroll_y as i64;
    let x1 = x0 + rect.w as i64;
    let y1 = y0 + rect.h as i64;
    if x0 >= clip[2] || y0 >= clip[3] || x1 <= clip[0] || y1 <= clip[1] {
        return;
    }
    fill_rect(screen, x0, y0, x1 - x0, y1 - y0, clip, FIELD_BG, 255);
    field_border(screen, x0, y0, x1, y1, clip, FIELD_BORDER);
    let mut i = 0usize;
    while i < opts.len() {
        let ly = y0 + inset + (i as i64) * row_h as i64;
        if ly + px > clip[3] {
            break;
        }
        if i as u8 == selected {
            fill_rect(
                screen,
                x0 + 1,
                ly - 1,
                x1 - x0 - 2,
                row_h as i64,
                clip,
                FIELD_SEL_BG,
                255,
            );
        }
        let label = dom.str(dom.node(opts[i]).text);
        if label.is_empty() {
            let v = dom.str(dom.node(opts[i]).value);
            let run = clip_text(v, x0 + pad, px, x1 - 4);
            if !run.is_empty() {
                field_text(screen, x0 + pad, ly, run, px, FIELD_TEXT);
            }
        } else {
            let run = clip_text(label, x0 + pad, px, x1 - 4);
            if !run.is_empty() {
                field_text(screen, x0 + pad, ly, run, px, FIELD_TEXT);
            }
        }
        i += 1;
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

/// Painted size of a replaced element for `object-fit`:
/// 0 fill, 1 contain, 2 cover, 3 none, 4 scale-down.
fn object_size(sw: i64, sh: i64, w: i64, h: i64, fit: u8) -> (i64, i64) {
    if sw <= 0 || sh <= 0 || w <= 0 || h <= 0 {
        return (w.max(1), h.max(1));
    }
    match fit {
        0 => (w, h),
        3 => (sw, sh),
        4 => {
            if sw <= w && sh <= h {
                (sw, sh)
            } else {
                let mut dw = w;
                let mut dh = (sh * w + sw / 2) / sw;
                if dh > h {
                    dh = h;
                    dw = (sw * h + sh / 2) / sh;
                }
                (dw.clamp(1, w), dh.clamp(1, h))
            }
        }
        2 => {
            // cover: the smaller scale that still covers both axes.
            if w * sh >= h * sw {
                let dh = (sh * w + sw / 2) / sw;
                (w, dh.max(1))
            } else {
                let dw = (sw * h + sh / 2) / sh;
                (dw.max(1), h)
            }
        }
        _ => {
            let mut dw = w;
            let mut dh = (sh * w + sw / 2) / sw;
            if dh > h {
                dh = h;
                dw = (sw * h + sh / 2) / sh;
            }
            (dw.clamp(1, w), dh.clamp(1, h))
        }
    }
}

/// One axis of `object-position` as a fraction over `span` px of leftover
/// space. Accepts `l|r|c|t|b` keywords, percentages and hundredths
/// (`5000` = 50 %, the cascade's format); empty or unparsable means centre.
fn obj_frac(part: &[u8], span: i64) -> i64 {
    let p = bg_trim(part);
    if p.is_empty() || span <= 0 {
        return span / 2;
    }
    if p.len() == 1 {
        match p[0] | 32 {
            b'l' | b't' => return 0,
            b'r' | b'b' => return span,
            b'c' => return span / 2,
            _ => {}
        }
    }
    if let Some((v, pct)) = bg_len(p) {
        return if pct { span * v / 100 } else { v.min(span) };
    }
    span / 2
}

/// Split `Style.object_pos` ("<x> <y>", whitespace separated, `;` also
/// accepted) into a paint offset inside the leftover space of the content box.
fn object_offset(pos: &[u8], span_x: i64, span_y: i64) -> (i64, i64) {
    let mut parts = [&[][..]; 2];
    let mut n = 0usize;
    let mut i = 0usize;
    while i < pos.len() && n < 2 {
        while i < pos.len()
            && matches!(pos[i], b' ' | b'\t' | b'\r' | b'\n' | b';' | b',')
        {
            i += 1;
        }
        let start = i;
        while i < pos.len() && !matches!(pos[i], b' ' | b'\t' | b'\r' | b'\n' | b';' | b',') {
            i += 1;
        }
        if i > start {
            parts[n] = &pos[start..i];
            n += 1;
        }
    }
    let x = if n >= 1 { obj_frac(parts[0], span_x) } else { span_x / 2 };
    let y = if n >= 2 { obj_frac(parts[1], span_y) } else { span_y / 2 };
    (x, y)
}

/// Blend `color` over `backdrop` at `alpha` (0..=255), for the places where
/// the painter has a colour but no alpha channel (glyph runs).
fn blend_rgb(backdrop: u32, color: u32, alpha: u32) -> u32 {
    let br = (backdrop >> 16) & 0xff;
    let bg = (backdrop >> 8) & 0xff;
    let bb = backdrop & 0xff;
    let r = (br * (255 - alpha) + ((color >> 16) & 0xff) * alpha + 127) / 255;
    let g = (bg * (255 - alpha) + ((color >> 8) & 0xff) * alpha + 127) / 255;
    let b = (bb * (255 - alpha) + (color & 0xff) * alpha + 127) / 255;
    (r << 16) | (g << 8) | b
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
    // `w`/`h` are the intrinsic size layout used; `src_w`/`src_h` are the
    // decoded bitmap, which the decoder may have reduced (a 1024x576 photo is
    // stored at 512x288 to fit the arena). Sampling must use the bitmap size.
    let (sw, sh) = bitmap_size(img);
    let pixels = sw * sh;
    let off = img.off as usize;
    if pixels <= 0 || off >= images.px.len() || pixels as usize > images.px.len() - off {
        return;
    }
    let src = &images.px[off..];
    screen.image_scaled(dx, dy, dw, dh, src, sw, sh, clip);
}

/// Decoded-bitmap size of an image: the reduced size when the decoder stored
/// one, else the intrinsic size.
fn bitmap_size(img: &Image) -> (i64, i64) {
    let w = if img.src_w > 0 { img.src_w as i64 } else { img.w as i64 };
    let h = if img.src_h > 0 { img.src_h as i64 } else { img.h as i64 };
    (w, h)
}

// ---------------------------------------------------------------------------
// Static CSS transforms (`transform` / `transform-origin`)
//
// A transform is visual only: layout boxes and flow are untouched. The painter
// composes the translate/scale/rotate families into one 2x3 matrix, maps the
// box quad through it and rasterises the result. Axis-aligned results reuse
// the rounded-rect / image paths; arbitrary rotations are scanline-filled with
// the background colour. Rotated text and transformed child content are out of
// this round's scope.
// ---------------------------------------------------------------------------

/// A 2x3 affine matrix: x' = a*x + c*y + e, y' = b*x + d*y + f.
#[derive(Clone, Copy)]
struct Mat2 {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Mat2 {
    const IDENTITY: Mat2 = Mat2 {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };
}

/// Compose two matrices: the returned matrix applies `m` first, then `n`.
fn tf_mul(m: Mat2, n: Mat2) -> Mat2 {
    Mat2 {
        a: n.a * m.a + n.c * m.b,
        b: n.b * m.a + n.d * m.b,
        c: n.a * m.c + n.c * m.d,
        d: n.b * m.c + n.d * m.d,
        e: n.a * m.e + n.c * m.f + n.e,
        f: n.b * m.e + n.d * m.f + n.f,
    }
}

fn tf_apply(m: &Mat2, x: f32, y: f32) -> (f32, f32) {
    (m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f)
}

fn tf_abs(v: f32) -> f32 {
    if v < 0.0 {
        -v
    } else {
        v
    }
}

fn tf_floor(v: f32) -> i64 {
    let t = v as i64;
    if (t as f32) > v {
        t - 1
    } else {
        t
    }
}

fn tf_ceil(v: f32) -> i64 {
    let t = v as i64;
    if (t as f32) < v {
        t + 1
    } else {
        t
    }
}

/// Skip whitespace and argument separators.
fn tf_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() {
        let c = b[i];
        if c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' || c == b',' {
            i += 1;
        } else {
            break;
        }
    }
    i
}

/// Read an identifier ([A-Za-z-]*) starting at `i`, returning its bounds.
fn tf_ident(b: &[u8], i: usize) -> (usize, usize) {
    let mut j = i;
    while j < b.len() && (b[j].is_ascii_alphabetic() || b[j] == b'-') {
        j += 1;
    }
    (i, j)
}

/// Length units understood by the transform parser.
const TF_UNIT_NONE: u8 = 0;
const TF_UNIT_PCT: u8 = 1;
const TF_UNIT_PX: u8 = 2;
const TF_UNIT_DEG: u8 = 3;
const TF_UNIT_RAD: u8 = 4;
const TF_UNIT_GRAD: u8 = 5;
const TF_UNIT_TURN: u8 = 6;

/// Parse one number plus its unit at `*i`; advances `*i` past it.
fn tf_num_at(b: &[u8], i: &mut usize) -> Option<(f32, u8)> {
    let mut j = tf_ws(b, *i);
    let mut neg = false;
    if j < b.len() && (b[j] == b'-' || b[j] == b'+') {
        neg = b[j] == b'-';
        j += 1;
    }
    let mut int_part: f32 = 0.0;
    let mut any = false;
    while j < b.len() && b[j].is_ascii_digit() {
        int_part = int_part * 10.0 + (b[j] - b'0') as f32;
        j += 1;
        any = true;
    }
    let mut frac: f32 = 0.0;
    let mut scale: f32 = 1.0;
    if j < b.len() && b[j] == b'.' {
        j += 1;
        while j < b.len() && b[j].is_ascii_digit() {
            frac = frac * 10.0 + (b[j] - b'0') as f32;
            scale *= 10.0;
            j += 1;
            any = true;
        }
    }
    if !any {
        return None;
    }
    let mut v = int_part + frac / scale;
    if neg {
        v = -v;
    }
    let mut unit = TF_UNIT_NONE;
    if j < b.len() && b[j] == b'%' {
        unit = TF_UNIT_PCT;
        j += 1;
    } else if j < b.len() && b[j].is_ascii_alphabetic() {
        let (_, e) = tf_ident(b, j);
        let u = &b[j..e];
        if u.eq_ignore_ascii_case(b"px") {
            unit = TF_UNIT_PX;
        } else if u.eq_ignore_ascii_case(b"deg") {
            unit = TF_UNIT_DEG;
        } else if u.eq_ignore_ascii_case(b"rad") {
            unit = TF_UNIT_RAD;
        } else if u.eq_ignore_ascii_case(b"grad") {
            unit = TF_UNIT_GRAD;
        } else if u.eq_ignore_ascii_case(b"turn") {
            unit = TF_UNIT_TURN;
        } else {
            // Unknown units (`em`, `vw`, ...) are not supported: fall back to
            // identity instead of guessing a wrong length.
            return None;
        }
        j = e;
    }
    *i = j;
    Some((v, unit))
}

/// Resolve a translate length against the box extent for `%`.
fn tf_length(v: f32, unit: u8, extent: f32) -> Option<f32> {
    match unit {
        TF_UNIT_NONE | TF_UNIT_PX => Some(v),
        TF_UNIT_PCT => Some(v * extent * 0.01),
        _ => None,
    }
}

/// Resolve an angle to radians.
fn tf_angle(v: f32, unit: u8) -> Option<f32> {
    let deg = match unit {
        TF_UNIT_NONE | TF_UNIT_DEG => v,
        TF_UNIT_RAD => v * 57.295_78,
        TF_UNIT_GRAD => v * 0.9,
        TF_UNIT_TURN => v * 360.0,
        _ => return None,
    };
    Some(deg * 0.017_453_292)
}

/// One transform function as a matrix, or `None` for anything unsupported.
fn tf_func(name: &[u8], args: &[u8], w: f32, h: f32) -> Option<Mat2> {
    if name.eq_ignore_ascii_case(b"translate") {
        let mut i = 0usize;
        let (x, ux) = tf_num_at(args, &mut i)?;
        let x = tf_length(x, ux, w)?;
        let y = match tf_num_at(args, &mut i) {
            Some((v, u)) => tf_length(v, u, h)?,
            None => 0.0,
        };
        return Some(Mat2 {
            e: x,
            f: y,
            ..Mat2::IDENTITY
        });
    }
    if name.eq_ignore_ascii_case(b"translatex") {
        let mut i = 0usize;
        let (x, ux) = tf_num_at(args, &mut i)?;
        return Some(Mat2 {
            e: tf_length(x, ux, w)?,
            ..Mat2::IDENTITY
        });
    }
    if name.eq_ignore_ascii_case(b"translatey") {
        let mut i = 0usize;
        let (y, uy) = tf_num_at(args, &mut i)?;
        return Some(Mat2 {
            f: tf_length(y, uy, h)?,
            ..Mat2::IDENTITY
        });
    }
    if name.eq_ignore_ascii_case(b"scale") {
        let mut i = 0usize;
        let (sx, ux) = tf_num_at(args, &mut i)?;
        if ux != TF_UNIT_NONE {
            return None;
        }
        let sy = match tf_num_at(args, &mut i) {
            Some((v, u)) => {
                if u != TF_UNIT_NONE {
                    return None;
                }
                v
            }
            None => sx,
        };
        return Some(Mat2 {
            a: sx,
            d: sy,
            ..Mat2::IDENTITY
        });
    }
    if name.eq_ignore_ascii_case(b"scalex") {
        let mut i = 0usize;
        let (sx, ux) = tf_num_at(args, &mut i)?;
        if ux != TF_UNIT_NONE {
            return None;
        }
        return Some(Mat2 {
            a: sx,
            d: 1.0,
            ..Mat2::IDENTITY
        });
    }
    if name.eq_ignore_ascii_case(b"scaley") {
        let mut i = 0usize;
        let (sy, uy) = tf_num_at(args, &mut i)?;
        if uy != TF_UNIT_NONE {
            return None;
        }
        return Some(Mat2 {
            a: 1.0,
            d: sy,
            ..Mat2::IDENTITY
        });
    }
    if name.eq_ignore_ascii_case(b"rotate") {
        let mut i = 0usize;
        let (v, u) = tf_num_at(args, &mut i)?;
        let rad = tf_angle(v, u)?;
        let (s, c) = (super::engine::g_sin(rad), super::engine::g_cos(rad));
        return Some(Mat2 {
            a: c,
            b: s,
            c: -s,
            d: c,
            e: 0.0,
            f: 0.0,
        });
    }
    // matrix(), skew(), perspective() and friends are out of scope: identity.
    None
}

/// Compose a whole `transform` value; `None` means "leave the box untouched".
fn tf_parse(text: &[u8], w: f32, h: f32) -> Option<Mat2> {
    let mut m = Mat2::IDENTITY;
    let mut i = 0usize;
    let mut guard = 0usize;
    loop {
        i = tf_ws(text, i);
        if i >= text.len() {
            break;
        }
        if guard >= 8 {
            return None;
        }
        guard += 1;
        let (ns, ne) = tf_ident(text, i);
        if ns == ne {
            return None;
        }
        i = tf_ws(text, ne);
        if i >= text.len() || text[i] != b'(' {
            return None;
        }
        let mut depth = 1usize;
        let mut j = i + 1;
        while j < text.len() {
            if text[j] == b'(' {
                depth += 1;
            } else if text[j] == b')' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            j += 1;
        }
        if depth != 0 || j >= text.len() {
            return None;
        }
        let f = tf_func(&text[ns..ne], &text[i + 1..j], w, h)?;
        m = tf_mul(m, f);
        i = j + 1;
    }
    Some(m)
}

/// Resolve `transform-origin` to an offset in px from the box's top-left.
fn tf_origin_xy(text: &[u8], w: f32, h: f32) -> (f32, f32) {
    // Token axis: 1 = x keyword/percent, 2 = y keyword, 0 = bare number.
    let mut axis = [0u8; 2];
    let mut px = [false; 2];
    let mut val = [0f32; 2];
    let mut n = 0usize;
    let mut i = 0usize;
    let mut guard = 0usize;
    while n < 2 && guard < 4 {
        guard += 1;
        i = tf_ws(text, i);
        if i >= text.len() {
            break;
        }
        let (s, e) = tf_ident(text, i);
        if s != e {
            let kw = &text[s..e];
            i = e;
            if kw.eq_ignore_ascii_case(b"left") {
                axis[n] = 1;
                val[n] = 0.0;
            } else if kw.eq_ignore_ascii_case(b"right") {
                axis[n] = 1;
                val[n] = 1.0;
            } else if kw.eq_ignore_ascii_case(b"center") {
                axis[n] = 0;
                val[n] = 0.5;
            } else if kw.eq_ignore_ascii_case(b"top") {
                axis[n] = 2;
                val[n] = 0.0;
            } else if kw.eq_ignore_ascii_case(b"bottom") {
                axis[n] = 2;
                val[n] = 1.0;
            } else {
                break;
            }
            n += 1;
        } else if let Some((v, u)) = tf_num_at(text, &mut i) {
            if u == TF_UNIT_PCT {
                axis[n] = 0;
                val[n] = v * 0.01;
            } else if u == TF_UNIT_PX || u == TF_UNIT_NONE {
                // CSS allows a unitless 0 for a length.
                px[n] = true;
                val[n] = v;
            } else {
                break;
            }
            n += 1;
        } else {
            break;
        }
    }
    let x_of = |k: usize, w: f32| if px[k] { val[k] } else { val[k] * w };
    let y_of = |k: usize, h: f32| if px[k] { val[k] } else { val[k] * h };
    let (mut x, mut y) = (w * 0.5, h * 0.5);
    match n {
        0 => {}
        1 => {
            if axis[0] == 2 {
                y = y_of(0, h);
            } else {
                x = x_of(0, w);
            }
        }
        _ => {
            if axis[0] == 2 && axis[1] != 2 {
                y = y_of(0, h);
                x = x_of(1, w);
            } else {
                x = x_of(0, w);
                y = y_of(1, h);
            }
        }
    }
    (x, y)
}

/// Build an element's paint matrix (origin folded in), or `None` when the box
/// has no usable transform. Fixed/sticky boxes keep their existing pipeline.
fn tf_matrix(dom: &Dom, st: &Style, x0: i64, y0: i64, x1: i64, y1: i64) -> Option<Mat2> {
    if st.position == 3 || st.position == 4 {
        return None;
    }
    let text = super::css::grid_text(dom, st.tf);
    if text.is_empty() {
        return None;
    }
    let w = (x1 - x0) as f32;
    let h = (y1 - y0) as f32;
    let m = tf_parse(text, w, h)?;
    let otext = super::css::grid_text(dom, st.tf_origin);
    let (ox, oy) = if otext.is_empty() {
        (w * 0.5, h * 0.5)
    } else {
        tf_origin_xy(otext, w, h)
    };
    // p' = origin + M * (p - origin). The origin arrives relative to the box,
    // while paint maps absolute (content-space) coordinates, so fold the box
    // top-left in before building the translation part.
    let oax = x0 as f32 + ox;
    let oay = y0 as f32 + oy;
    Some(Mat2 {
        a: m.a,
        b: m.b,
        c: m.c,
        d: m.d,
        e: oax + m.e - (m.a * oax + m.c * oay),
        f: oay + m.f - (m.b * oax + m.d * oay),
    })
}

// ---------------------------------------------------------------------------
// Transform transitions (paint-layer timeline)
// ---------------------------------------------------------------------------
// The cascade cannot own transform interpolation: a matrix depends on the
// box's own geometry (percentage translations, `transform-origin`), which only
// the painter knows. So the painter remembers, per node, the matrix it last
// drew and the declaration text that produced it. When the declared text
// changes it snapshots the matrix currently on screen and eases towards the
// new one, so a class flip halfway through continues from what the user sees.
// A reflow that only moves or resizes the box keeps the same text and snaps,
// so scrolling or a neighbouring image arriving never spawns a fake
// transition. Time comes from `k::uptime_ms()`, and the shell's animation
// setting collapses everything to the target value.

#[derive(Clone, Copy)]
struct TfAnim {
    node: u16,
    used: bool,
    /// Declared `transform` / `transform-origin` handles of the target.
    tf: Str,
    origin: Str,
    from: Mat2,
    to: Mat2,
    /// Uptime when the delay ends (delay is folded in when the anim starts).
    start_ms: u64,
    dur_ms: u32,
    delay_ms: u32,
    ease: u8,
    bez: [i16; 4],
}

impl TfAnim {
    const EMPTY: TfAnim = TfAnim {
        node: 0,
        used: false,
        tf: Str::EMPTY,
        origin: Str::EMPTY,
        from: Mat2::IDENTITY,
        to: Mat2::IDENTITY,
        start_ms: 0,
        dur_ms: 0,
        delay_ms: 0,
        ease: 0,
        bez: [0, 0, 0, 0],
    };
}

const TF_ANIM_CAP: usize = 64;
static mut TF_ANIMS: [TfAnim; TF_ANIM_CAP] = [TfAnim::EMPTY; TF_ANIM_CAP];
static mut TF_ANIM_N: usize = 0;

fn tf_find(node: u16) -> Option<usize> {
    let n = unsafe { TF_ANIM_N };
    let mut i = 0usize;
    while i < n {
        let e = unsafe { *core::ptr::addr_of!(TF_ANIMS[i]) };
        if e.used && e.node == node {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn tf_alloc(node: u16) -> Option<usize> {
    let n = unsafe { TF_ANIM_N };
    let mut i = 0usize;
    while i < n {
        if !unsafe { (*core::ptr::addr_of!(TF_ANIMS[i])).used } {
            return Some(i);
        }
        i += 1;
    }
    if n >= TF_ANIM_CAP {
        return None;
    }
    unsafe {
        TF_ANIM_N = n + 1;
    }
    Some(n)
}

fn tf_lerp_m(a: &Mat2, b: &Mat2, t: i32) -> Mat2 {
    let f = t as f32 / 1000.0;
    Mat2 {
        a: a.a + (b.a - a.a) * f,
        b: a.b + (b.b - a.b) * f,
        c: a.c + (b.c - a.c) * f,
        d: a.d + (b.d - a.d) * f,
        e: a.e + (b.e - a.e) * f,
        f: a.f + (b.f - a.f) * f,
    }
}

fn tf_mat_eq(a: &Mat2, b: &Mat2) -> bool {
    tf_abs(a.a - b.a) < 0.01
        && tf_abs(a.b - b.b) < 0.01
        && tf_abs(a.c - b.c) < 0.01
        && tf_abs(a.d - b.d) < 0.01
        && tf_abs(a.e - b.e) < 0.01
        && tf_abs(a.f - b.f) < 0.01
}

fn tf_is_ident(m: &Mat2) -> bool {
    tf_abs(m.a - 1.0) < 0.001
        && tf_abs(m.b) < 0.001
        && tf_abs(m.c) < 0.001
        && tf_abs(m.d - 1.0) < 0.001
        && tf_abs(m.e) < 0.001
        && tf_abs(m.f) < 0.001
}

fn tf_cur(idx: usize, now: u64) -> Mat2 {
    let e = unsafe { *core::ptr::addr_of!(TF_ANIMS[idx]) };
    if !e.used || e.dur_ms == 0 || !crate::theme::animations() {
        return e.to;
    }
    let start = e.start_ms.saturating_add(e.delay_ms as u64);
    if now < start {
        return e.from;
    }
    let el = now - start;
    if el >= e.dur_ms as u64 {
        return e.to;
    }
    let t = ((el * 1000) / e.dur_ms as u64) as i32;
    let eased = super::engine::ease_value(e.ease, e.bez, t);
    tf_lerp_m(&e.from, &e.to, eased)
}

/// True while any transform timeline is still moving (the engine's settle
/// loop uses this to keep asking for repaint ticks).
pub(crate) fn tf_anim_active() -> bool {
    if !crate::theme::animations() {
        return false;
    }
    let now = k::uptime_ms();
    let n = unsafe { TF_ANIM_N };
    let mut i = 0usize;
    while i < n {
        let e = unsafe { *core::ptr::addr_of!(TF_ANIMS[i]) };
        if e.used && e.dur_ms > 0 {
            let end = e
                .start_ms
                .saturating_add(e.delay_ms as u64)
                .saturating_add(e.dur_ms as u64);
            if now < end {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// How many transform timelines are allocated (the host harness counts them
/// together with the style-property timelines).
pub(crate) fn tf_anim_count() -> u64 {
    if !crate::theme::animations() {
        return 0;
    }
    let now = k::uptime_ms();
    let n = unsafe { TF_ANIM_N };
    let mut count = 0u64;
    let mut i = 0usize;
    while i < n {
        let e = unsafe { *core::ptr::addr_of!(TF_ANIMS[i]) };
        if e.used && e.dur_ms > 0 {
            let end = e
                .start_ms
                .saturating_add(e.delay_ms as u64)
                .saturating_add(e.dur_ms as u64);
            if now < end {
                count += 1;
            }
        }
        i += 1;
    }
    count
}

/// Drop every transform timeline entry (new document, test scenario).
pub(crate) fn tf_reset() {
    unsafe {
        TF_ANIM_N = 0;
    }
}

/// Matrix paint should use for this box right now, if it differs from the
/// layout rect. `None` means "paint the box as laid out".
fn tf_animated(
    node: u16,
    dom: &Dom,
    st: &Style,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
) -> Option<Mat2> {
    let target = tf_matrix(dom, st, x0, y0, x1, y1).unwrap_or(Mat2::IDENTITY);
    let now = k::uptime_ms();
    let mut idx = match tf_find(node) {
        Some(i) => i,
        None => {
            // Nothing has ever animated on this node: only start tracking it
            // when a transform change could actually transition. A box that
            // declares a transform transition but paints at identity is not
            // a timeline; tracking it would count as a phantom animation.
            if tf_is_ident(&target) {
                return None;
            }
            if st.transition_mask & super::css::TRANS_TRANSFORM == 0
                || st.transition_ms == 0
                || !crate::theme::animations()
            {
                return Some(target);
            }
            match tf_alloc(node) {
                Some(i) => i,
                None => return if tf_is_ident(&target) { None } else { Some(target) },
            }
        }
    };
    let e = unsafe { *core::ptr::addr_of!(TF_ANIMS[idx]) };
    let same_decl = e.used
        && e.tf.off == st.tf.off
        && e.tf.len == st.tf.len
        && e.origin.off == st.tf_origin.off
        && e.origin.len == st.tf_origin.len;
    let mut next = e;
    if !same_decl {
        // The declared transform changed: ease from what is on screen now.
        let cur = tf_cur(idx, now);
        let mask_ok = st.transition_mask & super::css::TRANS_TRANSFORM != 0;
        let dur = if mask_ok && crate::theme::animations() {
            st.transition_ms as u32
        } else {
            0
        };
        next.node = node;
        next.used = true;
        next.tf = st.tf;
        next.origin = st.tf_origin;
        next.from = cur;
        next.to = target;
        next.start_ms = now;
        next.dur_ms = dur;
        next.delay_ms = st.transition_delay as u32;
        next.ease = st.transition_ease;
        next.bez = crate::web::css::bez_at(st.transition_bez);
    } else if !tf_mat_eq(&e.to, &target) {
        // Same declaration, different box geometry (a reflow): follow it
        // without animating.
        next.from = target;
        next.to = target;
        next.dur_ms = 0;
        next.start_ms = now;
    } else {
        // Nothing to do: hand back the current frame value.
        let m = tf_cur(idx, now);
        return if tf_is_ident(&m) { None } else { Some(m) };
    }
    unsafe {
        *core::ptr::addr_of_mut!(TF_ANIMS[idx]) = next;
    }
    let m = tf_cur(idx, now);
    if tf_is_ident(&m) {
        None
    } else {
        Some(m)
    }
}

/// Host test hook: the transform matrix paint would use for `node` right now,
/// as six i32 thousandths (a, b, c, d, e, f; 1000 = 1.0). Returns 1 when a
/// timeline entry exists for the node, 0 otherwise.
#[no_mangle]
pub extern "C" fn kimi_test_tf_matrix(node: u64, out: u64) -> u64 {
    if out == 0 {
        return 0;
    }
    let idx = match tf_find(node as u16) {
        Some(i) => i,
        None => return 0,
    };
    let m = tf_cur(idx, k::uptime_ms());
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut i32, 6) };
    dst[0] = (m.a * 1000.0) as i32;
    dst[1] = (m.b * 1000.0) as i32;
    dst[2] = (m.c * 1000.0) as i32;
    dst[3] = (m.d * 1000.0) as i32;
    dst[4] = (m.e * 1000.0) as i32;
    dst[5] = (m.f * 1000.0) as i32;
    1
}

/// Axis-aligned mapping (including 90/270 degree rotations)?
fn tf_is_axis(m: &Mat2) -> bool {
    (tf_abs(m.b) < 0.001 && tf_abs(m.c) < 0.001) || (tf_abs(m.a) < 0.001 && tf_abs(m.d) < 0.001)
}

fn tf_bbox(m: &Mat2, x0: i64, y0: i64, x1: i64, y1: i64) -> (i64, i64, i64, i64) {
    let (ax, ay) = tf_apply(m, x0 as f32, y0 as f32);
    let (bx, by) = tf_apply(m, x1 as f32, y0 as f32);
    let (cx, cy) = tf_apply(m, x0 as f32, y1 as f32);
    let (dx, dy) = tf_apply(m, x1 as f32, y1 as f32);
    let nx0 = tf_floor(ax.min(bx).min(cx).min(dx));
    let ny0 = tf_floor(ay.min(by).min(cy).min(dy));
    let nx1 = tf_ceil(ax.max(bx).max(cx).max(dx));
    let ny1 = tf_ceil(ay.max(by).max(cy).max(dy));
    (nx0, ny0, nx1, ny1)
}

fn tf_quad(m: &Mat2, x0: i64, y0: i64, x1: i64, y1: i64) -> [(f32, f32); 4] {
    [
        tf_apply(m, x0 as f32, y0 as f32),
        tf_apply(m, x1 as f32, y0 as f32),
        tf_apply(m, x1 as f32, y1 as f32),
        tf_apply(m, x0 as f32, y1 as f32),
    ]
}

/// Scanline-fill a convex quad with one colour (used for rotated boxes).
fn fill_quad(
    screen: &crate::draw::Screen,
    q: &[(f32, f32); 4],
    color: u32,
    alpha: u32,
    clip: [i64; 4],
) {
    if alpha == 0 {
        return;
    }
    let mut ymin = q[0].1;
    let mut ymax = q[0].1;
    for k in 1..4 {
        if q[k].1 < ymin {
            ymin = q[k].1;
        }
        if q[k].1 > ymax {
            ymax = q[k].1;
        }
    }
    let y_start = tf_floor(ymin).max(clip[1]);
    let y_end = tf_ceil(ymax).min(clip[3]);
    let mut y = y_start;
    while y < y_end {
        let cy = y as f32 + 0.5;
        let mut xs = [0f32; 4];
        let mut n = 0usize;
        let mut k = 0usize;
        while k < 4 {
            let (ax, ay) = q[k];
            let (bx, by) = q[(k + 1) & 3];
            if (ay <= cy && by > cy) || (by <= cy && ay > cy) {
                let t = (cy - ay) / (by - ay);
                xs[n] = ax + (bx - ax) * t;
                n += 1;
            }
            k += 1;
        }
        let mut a = 0usize;
        while a + 1 < n {
            let mut b = a + 1;
            while b < n {
                if xs[b] < xs[a] {
                    let t = xs[a];
                    xs[a] = xs[b];
                    xs[b] = t;
                }
                b += 1;
            }
            a += 1;
        }
        let mut k = 0usize;
        while k + 1 < n {
            let span0 = tf_ceil(xs[k]).max(clip[0]);
            let span1 = tf_ceil(xs[k + 1]).min(clip[2]);
            if span1 > span0 {
                fill_rect(screen, span0, y, span1 - span0, 1, clip, color, alpha);
            }
            k += 2;
        }
        y += 1;
    }
}

/// Paint a transformed box background (colour, CSS image or gradient).
fn paint_tf_bg(
    screen: &crate::draw::Screen,
    images: &ImageStore,
    st: &Style,
    img_word: u16,
    m: &Mat2,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    bg_a: u32,
    clip: [i64; 4],
) {
    if !tf_is_axis(m) {
        // Arbitrary rotation: background colour only (images/gradients stay
        // untransformed for now).
        fill_quad(screen, &tf_quad(m, x0, y0, x1, y1), st.bg, bg_a, clip);
        return;
    }
    let (nx0, ny0, nx1, ny1) = tf_bbox(m, x0, y0, x1, y1);
    if nx1 <= nx0 || ny1 <= ny0 {
        return;
    }
    let radius = st.radius.max(0) as i64;
    let inside = nx0 >= clip[0] && ny0 >= clip[1] && nx1 <= clip[2] && ny1 <= clip[3];
    if bg_a > 0 {
        if radius > 0 && inside && bg_a >= 255 {
            screen.round_rect(nx0, ny0, nx1 - nx0, ny1 - ny0, radius, st.bg);
        } else {
            fill_rect(screen, nx0, ny0, nx1 - nx0, ny1 - ny0, clip, st.bg, bg_a);
        }
    }
    let bg_key = img_word & super::engine::BMAP_KEY_MASK;
    let is_mask = img_word & super::engine::BMAP_MASK_BIT != 0;
    if bg_key == 0 || is_mask {
        return;
    }
    if let Some(img) = resolve_image(images, bg_key) {
        let (sw, sh) = bitmap_size(img);
        let n = sw.saturating_mul(sh);
        let off = img.off as usize;
        if n > 0 && (n as usize) <= images.px.len().saturating_sub(off) {
            if radius > 0 && inside {
                screen.image_rounded(
                    nx0,
                    ny0,
                    nx1 - nx0,
                    ny1 - ny0,
                    &images.px[off..off + n as usize],
                    sw,
                    sh,
                    radius,
                    clip,
                );
            } else {
                screen.image_scaled(
                    nx0,
                    ny0,
                    nx1 - nx0,
                    ny1 - ny0,
                    &images.px[off..off + n as usize],
                    sw,
                    sh,
                    clip,
                );
            }
        }
    }
}

/// Paint a transformed box border. Only axis-aligned mappings are supported;
/// rotated borders are skipped (documented limitation of this round).
fn paint_tf_border(
    screen: &crate::draw::Screen,
    m: &Mat2,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    bt: i64,
    br: i64,
    bb: i64,
    bl: i64,
    color: u32,
    clip: [i64; 4],
) {
    if !tf_is_axis(m) {
        return;
    }
    let (nx0, ny0, nx1, ny1) = tf_bbox(m, x0, y0, x1, y1);
    if bt > 0 {
        fill_rect(screen, nx0, ny0, nx1 - nx0, bt, clip, color, 255);
    }
    if bb > 0 {
        fill_rect(screen, nx0, ny1 - bb, nx1 - nx0, bb, clip, color, 255);
    }
    if bl > 0 {
        fill_rect(screen, nx0, ny0, bl, ny1 - ny0, clip, color, 255);
    }
    if br > 0 {
        fill_rect(screen, nx1 - br, ny0, br, ny1 - ny0, clip, color, 255);
    }
}

/// True when a `background-image` value is a CSS gradient function. The
/// engine rasterises these itself; unlike a picture they have no intrinsic
/// size, so the painter stretches them across the box instead of honouring
/// `background-size` / `background-repeat`.
fn is_gradient_text(b: &[u8]) -> bool {
    let mut t = b;
    while let Some((c, rest)) = t.split_first() {
        if *c == b' ' || *c == b'\t' || *c == b'\n' || *c == b'\r' {
            t = rest;
        } else {
            break;
        }
    }
    // Vendor prefixes are accepted the same way the engine's parser accepts
    // them.
    for prefix in [
        &b"-webkit-"[..],
        &b"-moz-"[..],
        &b"-o-"[..],
        &b"-ms-"[..],
        &b""[..],
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            if starts_ci(rest, b"linear-gradient(")
                || starts_ci(rest, b"radial-gradient(")
                || starts_ci(rest, b"repeating-linear-gradient(")
                || starts_ci(rest, b"repeating-radial-gradient(")
            {
                return true;
            }
        }
    }
    false
}

/// `background-size` / `background-position` / `background-repeat` parsed from
/// `Style.bg_spec`, which the cascade stores as "<size>;<position>;<repeat>"
/// with an empty part when the property is unset.
struct BgSpec {
    /// 0 = intrinsic size, 1 = cover, 2 = contain, 3 = explicit lengths.
    size: u8,
    w: i64,
    h: i64,
    w_pct: bool,
    h_pct: bool,
    w_auto: bool,
    h_auto: bool,
    /// True when an explicit position was given.
    pos: bool,
    x: i64,
    y: i64,
    x_pct: bool,
    y_pct: bool,
    /// 0 = repeat both, 1 = no-repeat, 2 = repeat-x, 3 = repeat-y.
    repeat: u8,
}

fn bg_trim(v: &[u8]) -> &[u8] {
    let mut a = 0usize;
    let mut b = v.len();
    while a < b && (v[a] == b' ' || v[a] == b'\t' || v[a] == b'\n' || v[a] == b'\r') {
        a += 1;
    }
    while b > a && (v[b - 1] == b' ' || v[b - 1] == b'\t' || v[b - 1] == b'\n' || v[b - 1] == b'\r') {
        b -= 1;
    }
    &v[a..b]
}

fn bg_kw(v: &[u8], kw: &[u8]) -> bool {
    if v.len() != kw.len() {
        return false;
    }
    let mut i = 0usize;
    while i < v.len() {
        let a = v[i];
        let b = kw[i];
        let al = if a >= b'A' && a <= b'Z' { a + 32 } else { a };
        if al != b {
            return false;
        }
        i += 1;
    }
    true
}

/// A length token: numbers in px (suffix optional) or percentages.
fn bg_len(v: &[u8]) -> Option<(i64, bool)> {
    let v = bg_trim(v);
    if v.is_empty() {
        return None;
    }
    let mut i = 0usize;
    let mut neg = false;
    if v[i] == b'-' || v[i] == b'+' {
        neg = v[i] == b'-';
        i += 1;
    }
    let mut value = 0i64;
    let mut digits = false;
    while i < v.len() && v[i] >= b'0' && v[i] <= b'9' {
        value = value.saturating_mul(10).saturating_add((v[i] - b'0') as i64);
        digits = true;
        i += 1;
    }
    if !digits {
        return None;
    }
    // Fractions on a concrete pixel length are not worth keeping; truncate.
    if i < v.len() && v[i] == b'.' {
        i += 1;
        while i < v.len() && v[i] >= b'0' && v[i] <= b'9' {
            i += 1;
        }
    }
    let rest = bg_trim(&v[i..]);
    let pct = if bg_kw(rest, b"%") {
        true
    } else if rest.is_empty() || bg_kw(rest, b"px") {
        false
    } else {
        return None;
    };
    if neg {
        value = -value;
    }
    Some((value, pct))
}

/// Split on a single separator, whitespace trimmed; returns the count.
fn bg_split<'a>(s: &'a [u8], sep: u8, out: &mut [&'a [u8]; 4]) -> usize {
    let mut n = 0usize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < s.len() {
        if s[i] == sep && n < out.len() {
            out[n] = bg_trim(&s[start..i]);
            n += 1;
            start = i + 1;
        }
        i += 1;
    }
    if n < out.len() {
        out[n] = bg_trim(&s[start..]);
        n += 1;
    }
    n
}

/// Split on whitespace into at most two tokens.
fn bg_words<'a>(s: &'a [u8], out: &mut [&'a [u8]; 2]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i < s.len() {
        while i < s.len() && (s[i] == b' ' || s[i] == b'\t' || s[i] == b'\n' || s[i] == b'\r') {
            i += 1;
        }
        if i >= s.len() {
            break;
        }
        let start = i;
        while i < s.len() && !(s[i] == b' ' || s[i] == b'\t' || s[i] == b'\n' || s[i] == b'\r') {
            i += 1;
        }
        if n < out.len() {
            out[n] = &s[start..i];
            n += 1;
        }
    }
    n
}

fn parse_bg_spec(s: &[u8]) -> BgSpec {
    let mut spec = BgSpec {
        size: 0,
        w: 0,
        h: 0,
        w_pct: false,
        h_pct: false,
        w_auto: true,
        h_auto: true,
        pos: false,
        x: 0,
        y: 0,
        x_pct: false,
        y_pct: false,
        repeat: 0,
    };
    let mut parts = [&[][..]; 4];
    let np = bg_split(s, b';', &mut parts);
    if np >= 1 && !parts[0].is_empty() {
        let mut kw = [&[][..]; 2];
        let nk = bg_words(parts[0], &mut kw);
        if nk == 1 && bg_kw(kw[0], b"cover") {
            spec.size = 1;
        } else if nk == 1 && bg_kw(kw[0], b"contain") {
            spec.size = 2;
        } else {
            spec.size = 3;
            let mut first = true;
            let mut k = 0usize;
            while k < nk {
                let tok = kw[k];
                let (val, pct, auto) = if bg_kw(tok, b"auto") {
                    (0i64, false, true)
                } else if let Some((v, p)) = bg_len(tok) {
                    (v, p, false)
                } else {
                    (0i64, false, true)
                };
                if first {
                    spec.w = val;
                    spec.w_pct = pct;
                    spec.w_auto = auto;
                    first = false;
                } else {
                    spec.h = val;
                    spec.h_pct = pct;
                    spec.h_auto = auto;
                }
                k += 1;
            }
        }
    }
    if np >= 2 && !parts[1].is_empty() {
        let mut kw = [&[][..]; 2];
        let nk = bg_words(parts[1], &mut kw);
        spec.pos = true;
        let mut have_x = false;
        let mut have_y = false;
        let mut k = 0usize;
        while k < nk {
            let tok = kw[k];
            if bg_kw(tok, b"left") {
                spec.x = 0;
                spec.x_pct = true;
                have_x = true;
            } else if bg_kw(tok, b"right") {
                spec.x = 100;
                spec.x_pct = true;
                have_x = true;
            } else if bg_kw(tok, b"center") {
                if !have_x {
                    spec.x = 50;
                    spec.x_pct = true;
                    have_x = true;
                } else if !have_y {
                    spec.y = 50;
                    spec.y_pct = true;
                    have_y = true;
                }
            } else if bg_kw(tok, b"top") {
                spec.y = 0;
                spec.y_pct = true;
                have_y = true;
            } else if bg_kw(tok, b"bottom") {
                spec.y = 100;
                spec.y_pct = true;
                have_y = true;
            } else if let Some((v, p)) = bg_len(tok) {
                if !have_x {
                    spec.x = v;
                    spec.x_pct = p;
                    have_x = true;
                } else if !have_y {
                    spec.y = v;
                    spec.y_pct = p;
                    have_y = true;
                }
            }
            k += 1;
        }
        if !have_x {
            spec.x = 50;
            spec.x_pct = true;
        }
        if !have_y {
            spec.y = 50;
            spec.y_pct = true;
        }
    }
    if np >= 3 && !parts[2].is_empty() {
        let r = parts[2];
        // `space`/`round` need per-tile gap rounding the blitter does not do;
        // a single un-tiled image is the closest faithful approximation.
        spec.repeat = if bg_kw(r, b"no-repeat") || bg_kw(r, b"space") || bg_kw(r, b"round") {
            1
        } else if bg_kw(r, b"repeat-x") {
            2
        } else if bg_kw(r, b"repeat-y") {
            3
        } else {
            0
        };
    }
    spec
}

/// Draw a background image into its box honouring size, position and repeat.
/// The default CSS behaviour is the intrinsic size at the top-left corner,
/// tiled; `cover`/`contain`/explicit lengths and all repeat keywords are
/// supported, `space`/`round` fall back to plain repeat.
fn draw_bg_image(
    screen: &crate::draw::Screen,
    images: &ImageStore,
    img: &Image,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    clip: [i64; 4],
    spec: &BgSpec,
) {
    let bw = x1 - x0;
    let bh = y1 - y0;
    if bw <= 0 || bh <= 0 || img.w <= 0 || img.h <= 0 {
        return;
    }
    // Everything below this line is either aspect arithmetic (which is
    // unchanged by a uniform reduction) or a sample of the stored bitmap, so
    // it must use the decoded size, not the intrinsic one.
    let (sw, sh) = bitmap_size(img);
    let (mut dw, mut dh) = match spec.size {
        1 => {
            if bw * sh >= bh * sw {
                (bw, (sh * bw + sw / 2) / sw)
            } else {
                ((sw * bh + sh / 2) / sh, bh)
            }
        }
        2 => {
            if bw * sh <= bh * sw {
                (bw, (sh * bw + sw / 2) / sw)
            } else {
                ((sw * bh + sh / 2) / sh, bh)
            }
        }
        3 => {
            let mut w = if spec.w_auto {
                0
            } else if spec.w_pct {
                bw * spec.w / 100
            } else {
                spec.w
            };
            let mut h = if spec.h_auto {
                0
            } else if spec.h_pct {
                bh * spec.h / 100
            } else {
                spec.h
            };
            if w <= 0 && h <= 0 {
                w = sw;
                h = sh;
            } else if w <= 0 {
                w = (sw * h + sh / 2) / sh;
            } else if h <= 0 {
                h = (sh * w + sw / 2) / sw;
            }
            (w, h)
        }
        _ => (sw, sh),
    };
    dw = dw.max(1);
    dh = dh.max(1);
    let mut dx = x0;
    let mut dy = y0;
    if spec.pos {
        dx = if spec.x_pct {
            x0 + (bw - dw) * spec.x / 100
        } else {
            x0 + spec.x
        };
        dy = if spec.y_pct {
            y0 + (bh - dh) * spec.y / 100
        } else {
            y0 + spec.y
        };
    }
    let area = [
        x0.max(clip[0]),
        y0.max(clip[1]),
        x1.min(clip[2]),
        y1.min(clip[3]),
    ];
    if area[0] >= area[2] || area[1] >= area[3] {
        return;
    }
    let rep_x = spec.repeat == 0 || spec.repeat == 2;
    let rep_y = spec.repeat == 0 || spec.repeat == 3;
    if !rep_x && !rep_y {
        draw_image(screen, images, img, dx, dy, dw, dh, area);
        return;
    }
    let mut sx = dx;
    let mut sy = dy;
    if rep_x {
        let mut g = 0usize;
        while sx > area[0] && g < 512 {
            sx -= dw;
            g += 1;
        }
        while sx + dw <= area[0] && g < 1024 {
            sx += dw;
            g += 1;
        }
    }
    if rep_y {
        let mut g = 0usize;
        while sy > area[1] && g < 512 {
            sy -= dh;
            g += 1;
        }
        while sy + dh <= area[1] && g < 1024 {
            sy += dh;
            g += 1;
        }
    }
    let mut ty = sy;
    let mut ny = 0usize;
    while ty < area[3] && ny < 256 {
        let mut tx = sx;
        let mut nx = 0usize;
        while tx < area[2] && nx < 256 {
            if tx + dw > area[0] && ty + dh > area[1] {
                draw_image(screen, images, img, tx, ty, dw, dh, area);
            }
            if !rep_x {
                break;
            }
            tx += dw;
            nx += 1;
        }
        if !rep_y {
            break;
        }
        ty += dh;
        ny += 1;
    }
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
    let (sw, sh) = bitmap_size(img);
    let pixels = sw * sh;
    let off = img.off as usize;
    if pixels <= 0 || off >= images.px.len() || pixels as usize > images.px.len() - off {
        return;
    }
    let src = &images.px[off..];
    screen.image_rounded(dx, dy, dw, dh, src, sw, sh, radius, clip);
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
/// Host probe: the raw `box-shadow` text the painter reads for an element id.
/// Diagnostics for `tools/host/harness_paint_extra.c`; it proves what the
/// cascade actually delivered after the raw-text channel hop.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_shadow_text(id: *const u8, idlen: usize, out: *mut u8, cap: usize) -> usize {
    if id.is_null() || out.is_null() || idlen == 0 || cap == 0 {
        return 0;
    }
    // SAFETY: the host harness passes readable/writable buffers.
    let want = unsafe { core::slice::from_raw_parts(id, idlen) };
    let e = super::engine::engine();
    let mut i = 0usize;
    while i < e.dom.count && i < 32768 {
        let nd = e.dom.node(i as u16);
        if nd.is_element() && e.dom.bytes(nd.id).eq_ignore_ascii_case(want) {
            let st = e.styles.get(i as u16);
            let text = crate::web::css::grid_text(&e.dom, st.box_shadow);
            let n = text.len().min(cap);
            unsafe {
                core::ptr::copy_nonoverlapping(text.as_ptr(), out, n);
            }
            return n;
        }
        i += 1;
    }
    0
}
/// Host probe: decoration state for an element id: bits 0..2 are
/// `Style.deco` (1 overline, 2 line-through), bit 4 is `Style.underline`,
/// bits 8.. the decoration colour.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_deco_bits(id: *const u8, idlen: usize) -> u64 {
    if id.is_null() || idlen == 0 {
        return 0;
    }
    // SAFETY: the host harness passes a readable range.
    let want = unsafe { core::slice::from_raw_parts(id, idlen) };
    let e = super::engine::engine();
    let mut i = 0usize;
    while i < e.dom.count && i < 32768 {
        let nd = e.dom.node(i as u16);
        if nd.is_element() && e.dom.bytes(nd.id).eq_ignore_ascii_case(want) {
            let st = e.styles.get(i as u16);
            let mut v = (st.deco & 3) as u64;
            if st.underline {
                v |= 0x10;
            }
            v |= (st.deco_color as u64) << 8;
            return v;
        }
        i += 1;
    }
    0
}
/// Host harness hook for the fixed/sticky/overflow fixture: load the page at
/// 480x800 (its `<meta name=viewport>` keeps the layout 1:1) and paint the
/// page content only into `out`, scrolled by `scroll_y`. Returns the bytes
/// written, or 0 when the page could not be loaded.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_scene_render(
    html: *const u8,
    len: usize,
    out: *mut u32,
    cap: usize,
    scroll_y: i32,
) -> u64 {
    const SCREEN_W: i32 = 480;
    const W: i32 = 440;
    const H: i32 = 800;
    if html.is_null() || out.is_null() || cap < (SCREEN_W as usize) * (H as usize) * 4 {
        return 0;
    }
    // SAFETY: the host harness passes a readable page and a framebuffer.
    let page = unsafe { core::slice::from_raw_parts(html, len) };
    let e = super::engine::engine();
    if !e.load_bytes(page, "file:///disk/fixed_sticky.html", W, H) {
        return 0;
    }
    e.vp.scroll_y = scroll_y.max(0).min(e.max_scroll());
    let screen = crate::draw::Screen::new(out as u64, SCREEN_W as u64, H as u64, (SCREEN_W as u64) * 4);
    e.draw(
        &screen,
        Rect {
            x: 0,
            y: 0,
            w: W,
            h: H,
        },
    );
    (W as u64) * (H as u64) * 4
}



/// Host harness probe: the engine's current layout width and paint zoom,
/// packed as `(layout_w << 32) | zoom`.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_zoom_now() -> u64 {
    let e = super::engine::engine();
    ((e.layout_w as u64) << 32) | (e.zoom as u64 & 0xFFFF_FFFF)
}
/// Host harness probe: the engine's geometry after a scene render, so a
/// failing pixel assertion can be told apart from a failing layout.
/// `out` receives: scroll_y, vp.w, vp.h, layout_w, zoom, frags.height,
/// sticky_count, sticky0.node, sticky0.y, sticky0.top, sticky0.end.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_scene_info(out: *mut i64, cap: usize) -> u64 {
    if out.is_null() || cap < 11 {
        return 0;
    }
    let e = super::engine::engine();
    let n = crate::web::layout::sticky_count();
    let sb = crate::web::layout::sticky_at(0);
    let vals = [e.vp.scroll_y as i64, e.vp.width as i64, e.vp.height as i64, e.layout_w, e.zoom, e.frags.height as i64, n as i64, sb.node as i64, sb.y as i64, sb.top as i64, sb.end as i64];
    let mut i = 0usize;
    while i < 11 {
        unsafe { *out.add(i) = vals[i]; }
        i += 1;
    }
    11
}