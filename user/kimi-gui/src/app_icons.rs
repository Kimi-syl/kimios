//! Anime-styled smartphone OS app icons backed by a 6x3 cel-shaded atlas
//! (`assets/app_icons.png`, 160x160 per tile). Small status/UI line icons still
//! live in `icons.rs`. The atlas is decoded lazily once into a static buffer
//! and blitted with supersampling/bilinear filtering and subpixel-antialiased
//! rounded corners so icons stay crisp from 20 px folder miniatures to 1440p.

use super::*;

pub(super) const ATLAS_PNG: &[u8] = include_bytes!("../assets/app_icons.png");
const COLS: usize = 6;
const ROWS: usize = 3;
const TILE: usize = 160;
const ATLAS_W: usize = COLS * TILE;
const ATLAS_H: usize = ROWS * TILE;

static mut ATLAS: [u32; ATLAS_W * ATLAS_H] = [0; ATLAS_W * ATLAS_H];
static mut ATLAS_STATE: u8 = 0; // 0 = unloaded, 1 = ok, 2 = failed

const INK: u32 = 0x191836;

pub(super) fn invalidate() {
    // One GUI thread owns the decode cache.
    unsafe { ATLAS_STATE = 0; }
}

fn atlas() -> Option<&'static [u32]> {
    unsafe {
        if ATLAS_STATE == 0 {
            let buf = &mut *core::ptr::addr_of_mut!(ATLAS);
            ATLAS_STATE = if crate::packs::decode_icons(buf) {
                1
            } else { match crate::web::image::full_png(ATLAS_PNG, buf) {
                Some((w, h)) if w == ATLAS_W && h == ATLAS_H => 1,
                _ => 2,
            }};
        }
        if ATLAS_STATE == 1 {
            Some(&*core::ptr::addr_of!(ATLAS))
        } else {
            None
        }
    }
}

fn tile_index(app: AppKind) -> usize {
    use AppKind::*;
    match app {
        Music => 0,
        Clock => 1,
        Calculator => 2,
        Notes => 3,
        Maps => 4,
        Photos => 5,
        Files => 6,
        Weather => 7,
        Pet => 8,
        Browser => 9,
        Terminal => 10,
        Settings => 11,
        Market => 12,
        Monitor => 13,
        Plugins => 14,
        AiStudio => 15,
        OpenCode => 16,
        Apk | Dvm => 17,
    }
}

fn fallback_colors(app: AppKind) -> (u32, u32) {
    use AppKind::*;
    match app {
        Music => (0x9d426c, 0x5c2142),
        Clock => (0x7f75a5, 0x544b79),
        Calculator => (0x4b538a, 0x26294f),
        Notes => (0xf6c39c, 0xd8886e),
        Maps => (0x71c5c2, 0x3b7a78),
        Photos => (0xb59ef4, 0x766bc9),
        Files => (0xf8d297, 0xd9925c),
        Weather => (0x478cd6, 0x8bc1e8),
        Pet => (0x675b98, 0xc3788b),
        Browser => (0x2f5391, 0x1a305d),
        Terminal => (0x3e4068, 0x20223c),
        Settings => (0x9599b6, 0x626685),
        Market => (0xa471d6, 0x6b4aa7),
        Monitor => (0xd06278, 0x7b3353),
        Plugins => (0x3d99ad, 0x215772),
        AiStudio => (0x45437c, 0x26224b),
        OpenCode => (0x29566e, 0x162b42),
        Apk | Dvm => (0x4ca98e, 0x25695c),
    }
}

pub(super) fn draw(s: &Screen, app: AppKind, cx: i64, cy: i64, size: i64, pressed: bool) {
    s.square(cy, |y| paint(s, app, cx, y, size, pressed));
}

fn paint(s: &Screen, app: AppKind, cx: i64, cy: i64, size: i64, pressed: bool) {
    let size = if pressed { size * 92 / 100 } else { size };
    let (x, y) = (cx - size / 2, cy - size / 2);
    let r = (size * 26 / 100).max(4);
    if size >= 40 {
        s.round_rect_blend(x, y + 3, size, size, r, 0x07081e, 96);
    }
    if let Some(px) = atlas() {
        let idx = tile_index(app);
        let tx = ((idx % COLS) * TILE) as i64;
        let ty = ((idx / COLS) * TILE) as i64;
        s.blit_icon_tile(x, y, size, r, px, ATLAS_W as i64, tx, ty, TILE as i64);
    } else {
        let (a, b) = fallback_colors(app);
        s.round_gradient(x, y, size, size, r, a, b);
        draw_glyph(s, app, cx, cy, (size * 52 / 100).max(12), 0xfffdff);
    }
    if pressed {
        s.round_rect_blend(x, y, size, size, r, INK, 44);
    }
}
