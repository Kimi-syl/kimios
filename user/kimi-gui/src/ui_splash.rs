//! Static launch splash.
//!
//! Drawn straight to the framebuffer while the browser engine is still
//! starting up, so the first thing on screen is the product mark instead of an
//! empty browser chrome. Everything here is integer-only, allocation-free and
//! safe to call before any service is ready: it only touches `draw::Screen`
//! primitives.
//!
//! Usage from the GUI loop, before the real scene is drawn:
//!
//! ```ignore
//! if ui_splash::active(now_ms) {
//!     ui_splash::draw(&screen, now_ms);
//!     dirty = true;
//!     continue;
//! }
//! ```
//!
//! `begin()` records the start time, `active()` says whether the splash should
//! still own the screen, and `draw()` paints one frame. Keeping the splash up
//! for a short minimum (`HOLD_MS`) stops a fast start from flashing.

use crate::draw::Screen;

/// Splash background, top and bottom of the vertical gradient.
const BG_TOP: u32 = 0xFF0E0F14;
const BG_BOTTOM: u32 = 0xFF191C23;
/// Logo tile body, and a slightly lighter top edge for a soft bevel.
const TILE: u32 = 0xFF232832;
const TILE_TOP: u32 = 0xFF2C3340;
/// Thin rim around the tile.
const TILE_RIM: u32 = 0xFF3A4152;
/// Accent used by the mark and the progress knob.
const ACCENT: u32 = 0xFF5B9CFF;
const TEXT_MAIN: u32 = 0xFFF2F4F8;
const TEXT_DIM: u32 = 0xFF8A93A6;
/// Track of the progress knob.
const TRACK: u32 = 0xFF262B36;
/// How long the splash keeps the screen at minimum, in milliseconds.
pub const HOLD_MS: u64 = 900;
/// One cycle of the progress knob, in milliseconds.
const PULSE_MS: u32 = 1200;

/// Start time of the current splash, in milliseconds, or `u64::MAX` when the
/// splash is not running.
static mut START_MS: u64 = u64::MAX;

/// Mark the splash as started at `now_ms`.
pub fn begin(now_ms: u64) {
    // SAFETY: only the GUI thread touches the splash state.
    unsafe { START_MS = now_ms };
}

/// Stop showing the splash; the real scene takes over.
pub fn finish() {
    // SAFETY: only the GUI thread touches the splash state.
    unsafe { START_MS = u64::MAX };
}

/// True while the splash should still be drawn.
pub fn active(now_ms: u64) -> bool {
    // SAFETY: only the GUI thread touches the splash state.
    let start = unsafe { START_MS };
    if start == u64::MAX {
        return false;
    }
    now_ms.saturating_sub(start) < HOLD_MS
}

/// Milliseconds since the splash started (0 when it is not running).
pub fn elapsed(now_ms: u64) -> u64 {
    // SAFETY: only the GUI thread touches the splash state.
    let start = unsafe { START_MS };
    if start == u64::MAX {
        0
    } else {
        now_ms.saturating_sub(start)
    }
}

/// Three-dot pulse above the knob; `phase` is the millisecond clock.
fn dots(screen: &Screen, cx: i64, y: i64, phase: u32) {
    let step = PULSE_MS / 3;
    let mut i = 0i64;
    while i < 3 {
        let shifted = (phase + (i as u32) * (step / 4)) % step;
        let half = (step / 2) as i64;
        let d = (shifted as i64 - half).abs();
        let alpha = (150 - d * 150 / half.max(1)).max(24) as u32;
        screen.circle(cx + (i - 1) * 22, y, 3, TRACK);
        screen.circle(cx + (i - 1) * 22, y, 3, mix(TEXT_DIM, ACCENT, alpha * 256 / 150));
        i += 1;
    }
}

/// Paint one splash frame.
pub fn draw(screen: &Screen, now_ms: u64) {
    let w = screen.width();
    let h = screen.height();
    if w <= 0 || h <= 0 {
        return;
    }

    screen.gradient(0, 0, w, h, BG_TOP, BG_BOTTOM);

    // Logo tile, slightly above the middle so the caption sits under it.
    let tile = (w * 28 / 100).clamp(96, 168);
    let tx = (w - tile) / 2;
    let ty = (h - tile) / 2 - h / 10;
    let radius = (tile / 7).max(8);
    screen.round_rect(tx, ty, tile, tile, radius, TILE_RIM);
    screen.round_rect(tx + 1, ty + 1, tile - 2, tile - 2, radius, TILE);
    // Faint inner glow so the tile does not read as a flat cut-out.
    screen.round_rect(tx + 3, ty + 3, tile - 6, tile / 3, (radius - 2).max(2), TILE_TOP);
    screen.round_rect(tx + 3, ty + tile / 5, tile - 6, tile / 3, 2, TILE);

    // The mark: a thick "K" built from three strokes, plus a small accent dot.
    let cx = tx + tile / 2;
    let cy = ty + tile / 2;
    let arm = tile * 27 / 100;
    let thick = (tile / 11).max(4);
    screen.line(cx - arm / 2, cy - arm, cx - arm / 2, cy + arm, thick, TEXT_MAIN);
    screen.line(cx - arm / 2, cy, cx + arm / 2, cy - arm, thick, ACCENT);
    screen.line(cx - arm / 2, cy, cx + arm / 2, cy + arm, thick, ACCENT);
    screen.circle(tx + tile - tile / 9, ty + tile / 9, (tile / 24).max(3), ACCENT);

    // Caption.
    let title_scale = (w / 150).clamp(2, 5);
    let caption_y = ty + tile + tile / 5;
    screen.text_centered(cx, caption_y, "Kimi Browser", title_scale, TEXT_MAIN);
    screen.text_centered(cx, caption_y + title_scale * 20, "starting up", 1, TEXT_DIM);

    // Pulsing dots + a knob travelling along a thin track.
    let pulse_y = caption_y + title_scale * 20 + 34;
    dots(screen, cx, pulse_y, (now_ms % PULSE_MS as u64) as u32);

    let track_w = (w * 34 / 100).max(120);
    let track_x = (w - track_w) / 2;
    let track_y = pulse_y + 28;
    let knob = track_w / 3;
    let period = PULSE_MS as i64;
    let p = (now_ms % PULSE_MS as u64) as i64;
    let travel = if p < period / 2 { p } else { period - p };
    let knob_x = track_x + (track_w - knob) * travel / (period / 2).max(1);
    screen.round_rect(track_x, track_y, track_w, 3, 2, TRACK);
    screen.round_rect(knob_x, track_y, knob, 3, 2, ACCENT);

    // Bottom mark line, dim.
    screen.text_centered(cx, h - h / 12, "kimi os", 1, TEXT_DIM);
}

/// Integer colour blend used for the pulse dots, `t` in 0..=256.
fn mix(a: u32, b: u32, t: u32) -> u32 {
    let t = t.min(256);
    let inv = 256 - t;
    let mut out = 0u32;
    let mut shift = 24;
    loop {
        let ca = (a >> shift) & 0xFF;
        let cb = (b >> shift) & 0xFF;
        let v = (ca * inv + cb * t) >> 8;
        out |= (v & 0xFF) << shift;
        if shift == 0 {
            break;
        }
        shift -= 8;
    }
    out
}