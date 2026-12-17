//! Home and app backdrop.
//!
//! The shell painted flat black behind everything, which is a large part of why
//! it read as a window manager rather than an OS. This module gives it a real
//! surface: a vertical gradient with two or three soft radial glows and, on the
//! graphite style, a faint grid. Everything is drawn with the renderer's own
//! primitives, allocates nothing and needs no floats -- glows are composited as
//! 2-pixel tiles whose alpha comes from a smoothstep radial falloff, quantised to
//! 16 levels and dithered with a Bayer matrix so neither banding nor tiling is
//! visible at these alphas.
//!
//! Styles:
//!   0 `deep indigo` -- indigo to near-black, violet and teal glows
//!   1 `aurora`      -- teal and violet, the most saturated of the four
//!   2 `dusk`        -- amber and rose, and the one style that follows the theme:
//!                     pale warm sky on a light theme, embers on a dark one
//!   3 `graphite`    -- neutral, almost monochrome, plus a faint grid
//!   4 `cheip`       -- indigo night sky: cool/lime glows and sparse stars; default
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
/// in logical pixels and `peak` the alpha at the centre.
///
/// Two things were wrong with the first version: the falloff was quadratic from
/// the centre, which leaves a visible rim where it hits zero, and the alpha went
/// straight to the compositor at 8-bit precision, which the device rounds into
/// bands -- the "faint seams" on the aurora style. This one uses a smoothstep
/// (zero slope at both ends, so overlapping glows and the band edge never show a
/// line), paints 2-px tiles instead of 4-px ones, and quantises the alpha to 16
/// levels with a 4x4 Bayer dither so what is left reads as noise, not banding.
fn glow(screen: &Screen, cx: i64, cy: i64, r: i64, color: u32, peak: i64, y0: i64, y1: i64) {
    if r <= 0 || peak <= 0 {
        return;
    }
    const TILE: i64 = 2;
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
                let f = ((r - d) * 255 / r).clamp(0, 255);
                // smoothstep(f): 3f^2 - 2f^3 in 0..=255.
                let smooth = f * f * (3 * 255 - 2 * f) / (255 * 255);
                let a = peak * smooth / 255;
                if a > 0 {
                    screen.fill_blend(tx, ty, TILE, TILE, color, dither16(a, tx, ty));
                }
            }
            tx += TILE;
        }
        ty += TILE;
    }
}

/// 4x4 ordered-dither matrix, values 0..=15 (Bayer).
const BAYER4: [i64; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];

/// Quantise an 8-bit alpha to 16 levels, then dither.
///
/// The compositor works in 8 bits, but the eye resolves far fewer levels across
/// a 700-pixel radial falloff; rounding to 16 evenly spaced steps (multiples of
/// 15 in 0..=255) and offsetting each pixel by the Bayer threshold keeps the
/// gradient from collapsing into visible rings.
fn dither16(a: i64, x: i64, y: i64) -> u32 {
    if a <= 0 {
        return 0;
    }
    if a >= 255 {
        return 255;
    }
    let scaled = a * 16;
    let base = scaled / 255;
    let frac = scaled - base * 255;
    let t = BAYER4[(((y & 3) * 4) + (x & 3)) as usize];
    let level = if frac * 16 >= (t + 1) * 255 { base + 1 } else { base };
    (level * 255 / 16) as u32
}

/// Perceived brightness of an 0xRRGGBB colour, 0..=255.
fn lum(c: u32) -> i64 {
    let r = ((c >> 16) & 0xff) as i64;
    let g = ((c >> 8) & 0xff) as i64;
    let b = (c & 0xff) as i64;
    (r * 299 + g * 587 + b * 114) / 1000
}

/// `glow` behind the NO_GLOW switch, so the two-statement call sites stay a
/// single expression.
fn maybe_glow(on: bool, screen: &Screen, cx: i64, cy: i64, r: i64, color: u32, peak: i64, y0: i64, y1: i64) {
    if on {
        glow(screen, cx, cy, r, color, peak, y0, y1);
    }
}
/// Sparse deterministic stars for the cheip night sky. A cheap integer hash
/// turns a coarse lattice into a repeatable scattering of 2-px dots; they are
/// low-alpha and cool-white so they read as depth, not noise. Only ~5% of the
/// lattice points light up, so the field stays quiet behind the clock.
fn cheip_stars(screen: &Screen, w: i64, y0: i64, y1: i64) {
    const STEP: i64 = 64;
    let mut y = y0 + STEP / 2;
    while y < y1 - 40 {
        let mut x = STEP / 2;
        while x < w {
            let mut h = (x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
                ^ (y as u64).wrapping_mul(0x85eb_ca6b_c2b2_9ab3);
            h ^= h >> 33;
            h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
            h ^= h >> 33;
            if h & 0xff < 12 {
                let alpha = 24 + ((h >> 8) & 0x1f) as u32;
                screen.fill_blend(x, y, 2, 2, 0xdfe6ff, alpha);
            }
            x += STEP;
        }
        y += STEP;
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
    match style % 5 {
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
            // Three low-frequency falloffs rather than small bright circles:
            // each one covers over half the screen, so the sum has no edge to
            // catch the eye and the quantiser has little work to hide.
            maybe_glow(glows, screen,
                w * 72 / 100,
                y0 + bh * 8 / 100,
                h * 52 / 100,
                0x22e0c0,
                58,
                y0,
                y1,
            );
            maybe_glow(glows, screen,
                w * 18 / 100,
                y0 + bh * 46 / 100,
                h * 58 / 100,
                0x8a52e8,
                50,
                y0,
                y1,
            );
            maybe_glow(glows, screen,
                w * 54 / 100,
                y0 + bh * 88 / 100,
                h * 46 / 100,
                0x186a8c,
                34,
                y0,
                y1,
            );
        }
        2 => {
            // Dusk is the one style that also has to work behind a light theme,
            // so it follows the palette instead of being hard-coded dark: pale
            // warm sky with dark ink on the light theme, embers on the dark one.
            if lum(theme::PANEL()) > 128 {
                let top = mix(theme::PANEL(), 0xfff1e2, 235);
                let bottom = mix(theme::PANEL(), 0xd9b3a6, 220);
                screen.gradient(0, y0, w, bh, top, bottom);
                maybe_glow(glows, screen,
                    w * 84 / 100,
                    y0 + bh * 16 / 100,
                    h * 54 / 100,
                    0xffb060,
                    58,
                    y0,
                    y1,
                );
                maybe_glow(glows, screen,
                    w * 16 / 100,
                    y0 + bh * 74 / 100,
                    h * 50 / 100,
                    0xe0879a,
                    42,
                    y0,
                    y1,
                );
            } else {
                let top = mix(theme::PANEL(), 0x4a2a2e, 235);
                let bottom = mix(theme::PANEL(), 0x140c0e, 245);
                screen.gradient(0, y0, w, bh, top, bottom);
                maybe_glow(glows, screen,
                    w * 84 / 100,
                    y0 + bh * 20 / 100,
                    h * 52 / 100,
                    0xf0a050,
                    60,
                    y0,
                    y1,
                );
                maybe_glow(glows, screen,
                    w * 14 / 100,
                    y0 + bh * 74 / 100,
                    h * 50 / 100,
                    0xd0507e,
                    44,
                    y0,
                    y1,
                );
            }
        }
        3 => {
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
        _ => {
            // Cheip, the default: a designed night sky rather than flat black.
            // A cool indigo gradient runs from a lighter top into deep near-black
            // at the bottom; three larger glows (blue, lime, violet) and a sparse
            // star field give the backdrop visible structure. Everything is
            // baked once into the existing WP_CACHE. The glows stay off the
            // upper-centre clock zone and use saturated-but-low-alpha colours so
            // white/lime text on top keeps its contrast.
            let top = mix(theme::PANEL(), 0x2b2c46, 205);
            let bottom = mix(theme::PANEL(), 0x08080e, 238);
            screen.gradient(0, y0, w, bh, top, bottom);
            maybe_glow(glows, screen,
                w * 16 / 100,
                y0 + bh * 22 / 100,
                h * 55 / 100,
                0x3a4a9e,
                78,
                y0,
                y1,
            );
            maybe_glow(glows, screen,
                w * 88 / 100,
                y0 + bh * 66 / 100,
                h * 58 / 100,
                0x2e7a58,
                66,
                y0,
                y1,
            );
            maybe_glow(glows, screen,
                w * 54 / 100,
                y0 + bh * 92 / 100,
                h * 42 / 100,
                0x624a86,
                50,
                y0,
                y1,
            );
            if glows {
                cheip_stars(screen, w, y0, y1);
            }
        }
    }
}

/// Paint the whole backdrop. `style` is taken modulo 5, so callers can pass a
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

/// The two ends of a style's vertical gradient, without the glows. Kept next to
/// `band` so the Settings picker and the real wallpaper can never drift apart.
fn palette(style: u8) -> (u32, u32) {
    match style % 5 {
        0 => (
            mix(theme::PANEL(), 0x2e3070, 205),
            mix(theme::PANEL(), 0x04040a, 245),
        ),
        1 => (
            mix(theme::PANEL(), 0x072026, 240),
            mix(theme::PANEL(), 0x03060e, 240),
        ),
        2 => {
            // Dusk follows the palette, so the swatch has to as well: pale warm
            // sky on a light theme, embers on a dark one.
            if lum(theme::PANEL()) > 128 {
                (
                    mix(theme::PANEL(), 0xfff1e2, 235),
                    mix(theme::PANEL(), 0xd9b3a6, 220),
                )
            } else {
                (
                    mix(theme::PANEL(), 0x4a2a2e, 235),
                    mix(theme::PANEL(), 0x140c0e, 245),
                )
            }
        }
        3 => (
            mix(theme::PANEL(), 0x24242a, 240),
            mix(theme::PANEL(), 0x08080b, 240),
        ),
        _ => (
            mix(theme::PANEL(), 0x2b2c46, 205),
            mix(theme::PANEL(), 0x08080e, 238),
        ),
    }
}

/// A miniature of `style` for the Settings wallpaper picker: rounded tile in the
/// style's own two tones, so the swatch actually shows what it selects.
pub fn swatch(screen: &Screen, style: u8, x: i64, y: i64, w: i64, h: i64) {
    let (top, bottom) = palette(style);
    screen.round_rect(x, y, w, h, 9, top);
    // The lower band carries the bottom tone; overlapping the rounded base means
    // the corners stay clean without needing a clip.
    screen.round_rect(x, y + h * 55 / 100, w, h - h * 55 / 100, 9, bottom);
}

// --- host contact sheet --------------------------------------------------

/// 480x800 sheet buffer, test-only: BSS, untouched by the shell.
static mut SHEET: [u32; 480 * 800] = [0; 480 * 800];
static mut SHEET_ROW: [u8; 480 * 3] = [0; 480 * 3];

const STYLE_NAMES: [&str; 5] = ["deep indigo", "aurora", "dusk", "graphite", "cheip (default)"];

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
    // Six bands: the five styles on the active (dark) theme, then dusk again on
    // the light theme, since that combination is the one it has to survive.
    let mut s = 0i64;
    while s < 6 {
        let y = 26 + s * 128;
        let light = s == 5;
        let saved = theme::active_theme();
        if light {
            theme::apply_theme(2);
        }
        band(screen, if light { 2 } else { s as u8 }, y, y + 122);
        theme::apply_theme(saved);
        screen.fill(0, y + 121, 480, 1, theme::OUTLINE());
        if light {
            screen.text(16, y + 6, "dusk / light theme", 1, theme::TEXT());
        } else {
            screen.text(16, y + 6, STYLE_NAMES[s as usize], 1, theme::TEXT());
        }
        scrim(screen, y + 90, 30, 190);
        screen.text(16, y + 96, "12:41", 1, theme::TEXT());
        screen.text(300, y + 96, "battery 82%", 1, theme::MUTED());
        s += 1;
    }
}