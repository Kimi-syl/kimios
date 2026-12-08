//! Home and app backdrop.
//!
//! The shell painted flat black behind everything, which is a large part of why
//! it read as a window manager rather than an OS. This module gives it a real
//! surface: a vertical gradient with two soft radial glows and, on the graphite
//! style, a faint grid. Everything is drawn with the renderer's own primitives,
//! allocates nothing and needs no floats -- glows are composited as 4-pixel
//! tiles whose alpha comes from an integer radial falloff, cheap enough to run
//! every frame and smooth enough that the tiling is invisible at these alphas.
//!
//! Styles:
//!   0 `deep indigo` -- indigo to near-black, violet and teal glows
//!   1 `aurora`      -- teal and violet, the most saturated of the four
//!   2 `dusk`        -- amber and rose over slate
//!   3 `graphite`    -- neutral, almost monochrome, plus a faint grid
//!
//! [`scrim`] is the darkening wash the shell puts behind status bars and text so
//! a bright wallpaper can never cost contrast.

use crate::draw::Screen;
use crate::theme;

/// Linear interpolation between two 0xRRGGBB colours; `t` is 0..=255.
fn mix(a: u32, b: u32, t: i64) -> u32 {
    let t = t.clamp(0, 255);
    let mut out = 0u32;
    let mut shift = 0;
    while shift < 24 {
        let ca = ((a >> shift) & 0xff) as i64;
        let cb = ((b >> shift) & 0xff) as i64;
        let v = (ca + (cb - ca) * t / 255) as u32;
        out |= (v & 0xff) << shift;
        shift += 8;
    }
    out
}

/// A soft radial glow clipped to the vertical band `y0..y1`. `r` is the radius
/// in logical pixels and `peak` the alpha at the centre; alpha falls off
/// quadratically so the edge never shows a seam.
fn glow(screen: &Screen, cx: i64, cy: i64, r: i64, color: u32, peak: i64, y0: i64, y1: i64) {
    if r <= 0 || peak <= 0 {
        return;
    }
    const TILE: i64 = 4;
    let r2 = r * r;
    let top = (cy - r).max(y0);
    let bottom = (cy + r).min(y1);
    let mut ty = top - top.rem_euclid(TILE);
    while ty < bottom {
        let dy = ty + TILE / 2 - cy;
        let mut tx = cx - r - (cx - r).rem_euclid(TILE);
        while tx < cx + r {
            let dx = tx + TILE / 2 - cx;
            let d2 = dx * dx + dy * dy;
            if d2 < r2 && ty >= y0 {
                let d = Screen::isqrt(d2 as u64) as i64;
                let f = r - d;
                let a = peak * f * f / (r * r);
                if a > 0 {
                    screen.fill_blend(tx, ty, TILE, TILE, color, a as u32);
                }
            }
            tx += TILE;
        }
        ty += TILE;
    }
}

/// `glow` behind the NO_GLOW switch, so the two-statement call sites stay a
/// single expression.
fn maybe_glow(on: bool, screen: &Screen, cx: i64, cy: i64, r: i64, color: u32, peak: i64, y0: i64, y1: i64) {
    if on {
        glow(screen, cx, cy, r, color, peak, y0, y1);
    }
}
/// Faint grid inside a band, used by the graphite style.
fn grid(screen: &Screen, w: i64, y0: i64, y1: i64, step: i64, color: u32, alpha: u32) {
    let mut x = step;
    while x < w {
        screen.fill_blend(x, y0, 1, y1 - y0, color, alpha);
        x += step;
    }
    let mut y = y0 + step;
    while y < y1 {
        screen.fill_blend(0, y, w, 1, color, alpha);
        y += step;
    }
}

/// Set this bit in `style` to skip the two soft glows and keep only the
/// gradient (plus the grid on style 3). The gradient is one lerp per row, so it
/// costs about the same as the flat fill it replaces; the glows are the part
/// that costs a few milliseconds, and a caller that redraws the backdrop every
/// animation frame can trade them away.
pub const NO_GLOW: u8 = 0x80;

/// Paint one style into the vertical band `y0..y1` of `screen`.
fn band(screen: &Screen, style: u8, y0: i64, y1: i64) {
    let w = screen.width();
    let h = (y1 - y0).max(1);
    let glows = style & NO_GLOW == 0;
    let y0 = y0.max(0);
    let y1 = y1.min(screen.height());
    if y1 <= y0 {
        return;
    }
    let bh = y1 - y0;
    match style % 4 {
        0 => {
            let top = mix(theme::PANEL(), 0x2e3070, 205);
            let bottom = mix(theme::PANEL(), 0x04040a, 245);
            screen.gradient(0, y0, w, bh, top, bottom);
            maybe_glow(glows, screen,
                w * 20 / 100,
                y0 + bh * 14 / 100,
                h * 40 / 100,
                0x6a56d8,
                74,
                y0,
                y1,
            );
            maybe_glow(glows, screen,
                w * 88 / 100,
                y0 + bh * 58 / 100,
                h * 32 / 100,
                0x14a0c8,
                54,
                y0,
                y1,
            );
        }
        1 => {
            let top = mix(theme::PANEL(), 0x072026, 240);
            let bottom = mix(theme::PANEL(), 0x03060e, 240);
            screen.gradient(0, y0, w, bh, top, bottom);
            maybe_glow(glows, screen,
                w * 72 / 100,
                y0 + bh * 10 / 100,
                h * 34 / 100,
                0x22e0c0,
                72,
                y0,
                y1,
            );
            maybe_glow(glows, screen,
                w * 18 / 100,
                y0 + bh * 50 / 100,
                h * 38 / 100,
                0x8a52e8,
                64,
                y0,
                y1,
            );
            maybe_glow(glows, screen,
                w * 55 / 100,
                y0 + bh * 90 / 100,
                h * 28 / 100,
                0x186a8c,
                40,
                y0,
                y1,
            );
        }
        2 => {
            let top = mix(theme::PANEL(), 0x341c28, 240);
            let bottom = mix(theme::PANEL(), 0x08070c, 240);
            screen.gradient(0, y0, w, bh, top, bottom);
            maybe_glow(glows, screen,
                w * 82 / 100,
                y0 + bh * 24 / 100,
                h * 32 / 100,
                0xf0a050,
                60,
                y0,
                y1,
            );
            maybe_glow(glows, screen,
                w * 12 / 100,
                y0 + bh * 76 / 100,
                h * 36 / 100,
                0xd0507e,
                52,
                y0,
                y1,
            );
        }
        _ => {
            let top = mix(theme::PANEL(), 0x24242a, 240);
            let bottom = mix(theme::PANEL(), 0x08080b, 240);
            screen.gradient(0, y0, w, bh, top, bottom);
            maybe_glow(glows, screen,
                w * 28 / 100,
                y0 + bh * 10 / 100,
                h * 46 / 100,
                0x6e7a9e,
                46,
                y0,
                y1,
            );
            maybe_glow(glows, screen,
                w * 86 / 100,
                y0 + bh * 80 / 100,
                h * 40 / 100,
                0x3c3e4c,
                24,
                y0,
                y1,
            );
            grid(screen, w, y0, y1, 88, 0x8c8cff, 3);
        }
    }
}

/// Paint the whole backdrop. `style` is taken modulo 4, so callers can pass a
/// rota counter without clamping.
pub fn draw(screen: &Screen, style: u8) {
    band(screen, style, 0, screen.height());
}

/// Darken a horizontal band, for status bars and any text that sits directly on
/// the wallpaper. `strength` is the alpha at the core of the band; the edges
/// feather out by up to 48 px so the transition never shows a line.
pub fn scrim(screen: &Screen, y: i64, h: i64, strength: u8) {
    if h <= 0 || strength == 0 {
        return;
    }
    let sw = screen.width();
    let sh = screen.height();
    let y0 = y.max(0);
    let y1 = (y + h).min(sh);
    if y1 <= y0 {
        return;
    }
    let a = strength as u32;
    screen.fill_blend(0, y0, sw, y1 - y0, theme::BLACK(), a);
    let feather = (h / 3).clamp(1, 48);
    let up = (y0 - feather).max(0);
    let down = (y1 + feather).min(sh);
    if up < y0 {
        let steps = y0 - up;
        let mut i = 0;
        while i < steps {
            let t = (i + 1) * 255 / (steps + 1);
            let alpha = (a as i64 * t / 255) as u32;
            screen.fill_blend(0, up + i, sw, 1, theme::BLACK(), alpha);
            i += 1;
        }
    }
    if down > y1 {
        let steps = down - y1;
        let mut i = 0;
        while i < steps {
            let t = (steps - i) * 255 / (steps + 1);
            let alpha = (a as i64 * t / 255) as u32;
            screen.fill_blend(0, y1 + i, sw, 1, theme::BLACK(), alpha);
            i += 1;
        }
    }
}

// --- host contact sheet --------------------------------------------------

/// 480x800 sheet buffer, test-only: BSS, untouched by the shell.
static mut SHEET: [u32; 480 * 800] = [0; 480 * 800];
static mut SHEET_ROW: [u8; 480 * 3] = [0; 480 * 3];

const STYLE_NAMES: [&str; 4] = ["deep indigo", "aurora", "dusk", "graphite"];

/// Render the four wallpaper styles to a binary PPM at `dst`. Returns 0 on
/// success, 1 when the file cannot be created, 2 on a short write, 3 on a bad
/// path -- the same codes `kimi_test_render` uses.
#[no_mangle]
pub extern "C" fn kimi_test_wallpapers(dst: u64) -> u64 {
    let mut n = 0usize;
    unsafe {
        while *(dst as *const u8).add(n) != 0 {
            n += 1;
        }
    }
    let Ok(path) = (unsafe { core::str::from_utf8(core::slice::from_raw_parts(dst as *const u8, n)) })
    else {
        return 3;
    };
    let screen = Screen::new(core::ptr::addr_of_mut!(SHEET) as u64, 480, 800, 480 * 4);
    draw_sheet(&screen);

    let Some(handle) = libkimi::create(path) else {
        return 1;
    };
    let header: &[u8] = b"P6\n480 800\n255\n";
    let mut off = libkimi::write_file(handle, 0, header);
    if off != header.len() {
        libkimi::close(handle);
        return 2;
    }
    let row = unsafe { &mut *core::ptr::addr_of_mut!(SHEET_ROW) };
    let mut y = 0usize;
    while y < 800 {
        let base = unsafe { (core::ptr::addr_of!(SHEET) as *const u32).add(y * 480) };
        let mut x = 0usize;
        while x < 480 {
            let v = unsafe { base.add(x).read() };
            row[x * 3] = ((v >> 16) & 0xff) as u8;
            row[x * 3 + 1] = ((v >> 8) & 0xff) as u8;
            row[x * 3 + 2] = (v & 0xff) as u8;
            x += 1;
        }
        let wrote = libkimi::write_file(handle, off, row);
        if wrote != row.len() {
            libkimi::close(handle);
            return 2;
        }
        off += wrote;
        y += 1;
    }
    libkimi::close(handle);
    0
}

fn draw_sheet(screen: &Screen) {
    screen.fill(0, 0, 480, 800, theme::BLACK());
    screen.text(18, 10, "KIMIOS WALLPAPERS", 1, theme::TEXT());
    // Four bands of 186 px: style name, the real backdrop, and a scrim strip
    // with sample text so the wash can be judged at the same time.
    let mut s = 0i64;
    while s < 4 {
        let y = 30 + s * 192;
        band(screen, s as u8, y, y + 186);
        screen.fill(0, y + 185, 480, 1, theme::OUTLINE());
        screen.text(16, y + 6, STYLE_NAMES[s as usize], 1, theme::TEXT());
        scrim(screen, y + 148, 34, 190);
        screen.text(16, y + 156, "12:41", 1, theme::TEXT());
        screen.text(300, y + 156, "battery 82%", 1, theme::MUTED());
        s += 1;
    }
}