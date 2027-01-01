//! Native-pixel software renderer for the KimiOS phone UI.
//!
//! Shell coordinates use a 480-unit width. App space reserves a separate
//! navigation strip, so a keyboard or web toolbar never sits under a button.
//! Shapes and glyph coverage are rasterised in physical pixels.

use crate::font_data::{self, Font};

const LOGICAL_WIDTH: i64 = 480;
const APP_HEIGHT: i64 = 800;

// Android renders directly into the first portrait surface. Fixed buffers
// bound the cache memory without requiring a guest heap. Other hosts keep
// their existing 1080p budget. Larger frames always have a direct draw path.
#[cfg(target_os="android")]
pub const FRAME_PIXELS: usize = 1440*3200;
#[cfg(not(target_os="android"))]
pub const FRAME_PIXELS: usize = 1080*1920;

/// 53 logical pixels on the native 1080x1920 canvas. Keep the control strip
/// reachable on compact devices without changing the apps' 480x800 contract.
pub fn navigation_height(height: i64) -> i64 {
    (height - APP_HEIGHT).clamp(48, 56)
}

fn ui_size(scale: i64) -> i64 {
    match scale {
        1 => 13,
        2 => 20,
        3 => 30,
        _ => 11 * scale,
    }
}

/// Horizontal advance of one glyph, in font units (1 em = `font.em`).
///
/// The built-in SANS atlas advances the space at only 0.156 em, so at typical
/// body sizes it rounds to ~1.7 logical px and words visibly run together. A
/// 0.25 em floor gives normal word spacing; fonts that already set a wider
/// space (MONO, PIXEL) are unaffected.
fn advance_units(font: &Font, ch: char, glyph: &font_data::Glyph) -> i64 {
    let advance = glyph.advance as i64;
    if ch == ' ' {
        advance.max(font.em as i64 / 4)
    } else {
        advance
    }
}

/// Em size at which text switches to the 24 px title atlas. Callers pass
/// `11 * scale`, so this is scale 2 and up (titles, big numbers); scale-1 body
/// text stays on the 12 px atlas it was tuned for.
const BIG_EM: i64 = 20;

/// Em size at which text switches to the 48 px display atlas (lock-screen and
/// Home-header clocks at scale 4-5). Below this the 24 px atlas is still the
/// closer fit: upscaling it to a 44 px clock would only put the uneven stems
/// back, which is why the boundary sits at 4x the 11 px scale.
const DISPLAY_EM: i64 = 44;

/// Resolve one character to the face and glyph that draw (or measure) it.
///
/// Pick the face closest to the requested size, in this order: the 48 px
/// display atlas at `DISPLAY_EM` and above, the 24 px title atlas at `BIG_EM`
/// and above, the caller's face, and finally the bundled CJK fallback. A face
/// narrower than the request still wins when it has the glyph: it is the least
/// upscaled one, and every caller rescales advances by the em ratio.
pub(crate) fn resolve_glyph<'a>(
    ch: char,
    size: i64,
    base: &'a Font,
) -> Option<(&'a Font, &'a font_data::Glyph)> {
    if size >= DISPLAY_EM {
        if let Some(display) = crate::font_store::ui48() {
            if let Some(g) = display.glyph_for(ch as u32) {
                return Some((display, g));
            }
        }
    }
    if size >= BIG_EM {
        if let Some(big) = crate::font_store::ui24() {
            if let Some(g) = big.glyph_for(ch as u32) {
                return Some((big, g));
            }
        }
    }
    if let Some(g) = base.glyph_for(ch as u32) {
        return Some((base, g));
    }
    if let Some(fb) = crate::font_store::cjk() {
        if let Some(g) = fb.glyph_for(ch as u32) {
            return Some((fb, g));
        }
    }
    None
}

/// Advance in the primary font's em units: the pen is tracked at 1/primary-em
/// resolution, so a glyph drawn by a different face (24 px atlas, CJK fallback)
/// has its advance converted before it is accumulated.
fn scale_advance(primary: &Font, face: &Font, ch: char, glyph: &font_data::Glyph) -> i64 {
    let adv = advance_units(face, ch, glyph);
    if face.em == primary.em {
        adv
    } else {
        adv * primary.em as i64 / face.em as i64
    }
}

/// The shell font has enough resolution for 2x and 3x devices. Preserve other
/// selected UI faces, and leave the existing CSS family resolver independent.
fn text_glyph(ch: char, size: i64, base: &Font) -> Option<(&Font, &font_data::Glyph)> {
    if core::ptr::eq(base, crate::theme::ui_font()) {
        if size >= 42 && crate::theme::active_font() == 0 {
            if let Some(face) = crate::font_store::clock() {
                if let Some(g) = face.glyph_for(ch as u32) {
                    return Some((face, g));
                }
            }
        }
        if let Some(g) = base.glyph_for(ch as u32) { return Some((base, g)); }
    }
    resolve_glyph(ch, size, base)
}

pub struct Screen {
    pixels: *mut u32,
    physical_width: i64,
    physical_height: i64,
    stride: i64,
    logical_height: i64,
    app_space: core::cell::Cell<bool>,
    /// Accumulated dirty bounding box in physical pixels [x0, y0, x1, y1].
    dirty: core::cell::Cell<[i64; 4]>,
}

impl Screen {
    pub fn new(base: u64, width: u64, height: u64, stride_bytes: u64) -> Self {
        let physical_width = width as i64;
        let physical_height = height as i64;
        let logical_height = (LOGICAL_WIDTH * physical_height / physical_width).max(480);
        Self {
            pixels: base as *mut u32,
            physical_width,
            physical_height,
            stride: (stride_bytes / 4) as i64,
            logical_height,
            app_space: core::cell::Cell::new(false),
            dirty: core::cell::Cell::new([i64::MAX, i64::MAX, i64::MIN, i64::MIN]),
        }
    }

    /// Expand the dirty bounding box to include a physical-pixel rectangle.
    fn mark_dirty(&self, x0: i64, y0: i64, x1: i64, y1: i64) {
        let x0 = x0.max(0);
        let y0 = y0.max(0);
        let x1 = x1.min(self.physical_width);
        let y1 = y1.min(self.physical_height);
        if x0 >= x1 || y0 >= y1 { return; }
        let mut d = self.dirty.get();
        if x0 < d[0] {
            d[0] = x0;
        }
        if y0 < d[1] {
            d[1] = y0;
        }
        if x1 > d[2] {
            d[2] = x1;
        }
        if y1 > d[3] {
            d[3] = y1;
        }
        self.dirty.set(d);
    }

    /// Clear the dirty box (call at the start of a frame).
    pub fn reset_dirty(&self) {
        self.dirty.set([i64::MAX, i64::MAX, i64::MIN, i64::MIN]);
    }

    /// The accumulated dirty box, if anything was drawn.
    pub fn dirty_rect(&self) -> Option<[i64; 4]> {
        let d = self.dirty.get();
        if d[0] < d[2] && d[1] < d[3] {
            Some(d)
        } else {
            None
        }
    }

    /// Mark the whole screen dirty (force a full present).
    pub fn mark_full_dirty(&self) {
        self.mark_dirty(0, 0, self.physical_width, self.physical_height);
    }

    /// Raw back-buffer pointer / stride / physical size (for cached blits).
    pub fn back_ptr(&self) -> *mut u32 { self.pixels }
    pub fn stride_pixels(&self) -> i64 { self.stride }
    pub fn physical_size(&self) -> (i64, i64) { (self.physical_width, self.physical_height) }

    /// Apps are laid out in a fixed 480x800 space; on shorter/wider screens
    /// that space is mapped onto the full framebuffer (uniform compression).
    pub fn set_app_space(&self, enabled: bool) {
        self.app_space.set(enabled);
    }

    /// Position a square illustration within the app layout without stretching
    /// it when the app viewport is taller than the design canvas.
    pub fn square(&self,cy:i64,paint:impl FnOnce(i64)) {
        if self.app_space.get() && self.content_height()>APP_HEIGHT {
            self.set_app_space(false);
            paint((cy*self.content_height()+APP_HEIGHT/2)/APP_HEIGHT);
            self.set_app_space(true);
        } else {
            paint(cy);
        }
    }

    pub fn content_height(&self) -> i64 {
        self.logical_height - navigation_height(self.logical_height)
    }

    pub fn app_y(&self, y: i64) -> i64 {
        // App space is painted at the same scale as x (see map_y), so a
        // shell-space y is already the app-space y.
        y
    }

    /// Compress a design-space y into the real logical height (home/lock).
    pub fn sy(&self, y: i64) -> i64 {
        y * self.height() / APP_HEIGHT
    }

    pub fn width(&self) -> i64 {
        LOGICAL_WIDTH
    }

    pub fn height(&self) -> i64 {
        if self.app_space.get() { APP_HEIGHT } else { self.logical_height }
    }

    /// Home/lock logical height, independent of the app-space mode.
    pub fn logical_height(&self) -> i64 {
        self.logical_height
    }

    #[allow(dead_code)]
    pub fn pixel(&self, x: i64, y: i64) -> u32 {
        let px = self.map_x(x).clamp(0, self.physical_width - 1);
        let py = self.map_y(y).clamp(0, self.physical_height - 1);
        unsafe { self.pixels.add((py * self.stride + px) as usize).read() }
    }

    pub fn map_x(&self, x: i64) -> i64 {
        x * self.physical_width / LOGICAL_WIDTH
    }

    pub fn map_y(&self, y: i64) -> i64 {
        if self.app_space.get() {
            // Uniform scale with x: stretching 800 app units over a taller
            // content area distorted tiles/images vertically on iPad.
            y * self.physical_width / LOGICAL_WIDTH
        } else {
            y * self.physical_height / self.logical_height
        }
    }

    fn solid_run(&self, start: i64, length: i64, color: u32) {
        if length <= 0 {
            return;
        }
        if length < 16 {
            unsafe {
                let base = self.pixels.add(start as usize);
                for index in 0..length {
                    base.add(index as usize).write(color);
                }
            }
            return;
        }
        let pattern = color as u64 | ((color as u64) << 32);
        let mut index = 0i64;
        unsafe {
            let base = self.pixels.add(start as usize);
            if start % 2 != 0 {
                base.write(color);
                index = 1;
            }
            let pointer = base.add(index as usize) as *mut u64;
            let pairs = (length - index) / 2;
            for pair in 0..pairs {
                pointer.add(pair as usize).write(pattern);
            }
            if (length - index) % 2 == 1 {
                base.add((length - 1) as usize).write(color);
            }
        }
    }

    fn phys_fill(&self, x: i64, y: i64, width: i64, height: i64, color: u32) {
        let x0 = x.clamp(0, self.physical_width);
        let y0 = y.clamp(0, self.physical_height);
        let x1 = (x + width).clamp(0, self.physical_width);
        let y1 = (y + height).clamp(0, self.physical_height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        self.mark_dirty(x0, y0, x1, y1);
        if x0 == 0 && x1 == self.physical_width && self.stride == self.physical_width {
            self.solid_run(y0 * self.stride, (y1 - y0) * self.stride, color);
            return;
        }
        for row in y0..y1 {
            self.solid_run(row * self.stride + x0, x1 - x0, color);
        }
    }

    fn phys_blend(&self, x: i64, y: i64, color: u32, alpha: u32) {
        if x < 0 || y < 0 || x >= self.physical_width || y >= self.physical_height {
            return;
        }
        let inverse = 255 - alpha.min(255);
        let index = y * self.stride + x;
        unsafe {
            let destination = self.pixels.add(index as usize).read();
            let mix = |shift: u32| {
                let front = (color >> shift) & 0xff;
                let back = (destination >> shift) & 0xff;
                ((front * alpha + back * inverse) / 255) & 0xff
            };
            let blended = (mix(16) << 16) | (mix(8) << 8) | mix(0);
            self.pixels.add(index as usize).write(blended);
        }
    }

    /// Blit an RGBA8 sprite sub-cell (`cw`?`ch` at `sx,sy` inside a `sw`?`sh`
    /// atlas) at logical `(dx,dy)`, nearest-neighbour scaled by `scale`
    /// art-pixels and alpha-blended. `mirror` flips horizontally. Used by the
    /// pet overlay; pixel-art stays crisp because each art pixel maps to an
    /// integer block of physical pixels.
    pub fn sprite(
        &self,
        dx: i64,
        dy: i64,
        scale: i64,
        src: &[u8],
        sw: i64,
        sh: i64,
        sx: i64,
        sy: i64,
        cw: i64,
        ch: i64,
        mirror: bool,
    ) {
        let pscale = (self.physical_width / LOGICAL_WIDTH) * scale.max(1);
        if pscale <= 0 || cw <= 0 || ch <= 0 || sw <= 0 || sh <= 0 {
            return;
        }
        let px0 = self.map_x(dx);
        let py0 = self.map_y(dy);
        self.mark_dirty(px0, py0, px0 + cw * pscale, py0 + ch * pscale);
        for ay in 0..ch {
            let row = sy + ay;
            if row < 0 || row >= sh {
                continue;
            }
            for ax in 0..cw {
                let col = sx + if mirror { cw - 1 - ax } else { ax };
                if col < 0 || col >= sw {
                    continue;
                }
                let o = ((row * sw + col) * 4) as usize;
                if o + 4 > src.len() {
                    continue;
                }
                let a = src[o + 3] as u32;
                if a == 0 {
                    continue;
                }
                let color =
                    ((src[o] as u32) << 16) | ((src[o + 1] as u32) << 8) | src[o + 2] as u32;
                let bx = px0 + ax * pscale;
                let by = py0 + ay * pscale;
                if a >= 255 {
                    self.phys_fill(bx, by, pscale, pscale, color);
                } else {
                    for yy in 0..pscale {
                        for xx in 0..pscale {
                            self.phys_blend(bx + xx, by + yy, color, a);
                        }
                    }
                }
            }
        }
    }

    /// Fractionally scaled sprite blit: the on-screen size is
/// `cw * (physical_width/LOGICAL_WIDTH) * num/den`, so callers can size a sprite
/// by percentage without being limited to integer scale factors. Nearest
/// neighbour, like `sprite`.
    #[allow(clippy::too_many_arguments)]
    pub fn sprite_scaled(
        &self,
        dx: i64,
        dy: i64,
        num: i64,
        den: i64,
        src: &[u8],
        sw: i64,
        sh: i64,
        sx: i64,
        sy: i64,
        cw: i64,
        ch: i64,
        mirror: bool,
    ) {
        let base = self.physical_width / LOGICAL_WIDTH;
        if base <= 0 || num <= 0 || den <= 0 || cw <= 0 || ch <= 0 || sw <= 0 || sh <= 0 {
            return;
        }
        let dw = (cw * base * num + den / 2) / den;
        let dh = (ch * base * num + den / 2) / den;
        if dw <= 0 || dh <= 0 {
            return;
        }
        let px0 = self.map_x(dx);
        let py0 = self.map_y(dy);
        self.mark_dirty(px0, py0, px0 + dw, py0 + dh);
        for oy in 0..dh {
            let row = sy + oy * ch / dh;
            if row < 0 || row >= sh {
                continue;
            }
            for ox in 0..dw {
                let ax = ox * cw / dw;
                let col = sx + if mirror { cw - 1 - ax } else { ax };
                if col < 0 || col >= sw {
                    continue;
                }
                let o = ((row * sw + col) * 4) as usize;
                if o + 4 > src.len() {
                    continue;
                }
                let a = src[o + 3] as u32;
                if a == 0 {
                    continue;
                }
                let color =
                    ((src[o] as u32) << 16) | ((src[o + 1] as u32) << 8) | src[o + 2] as u32;
                if a >= 255 {
                    self.phys_fill(px0 + ox, py0 + oy, 1, 1, color);
                } else {
                    self.phys_blend(px0 + ox, py0 + oy, color, a);
                }
            }
        }
    }

    /// Blit a `0xRRGGBBAA` pixel buffer into an arbitrary destination rect
    /// (nearest neighbour), clipped to a screen-space rect `clip = [x0,y0,x1,y1]`.
    /// Used by the browser engine to draw images at CSS sizes.
    #[allow(clippy::too_many_arguments)]
    pub fn image_scaled(
        &self,
        dx: i64,
        dy: i64,
        dw: i64,
        dh: i64,
        src: &[u32],
        sw: i64,
        sh: i64,
        clip: [i64; 4],
    ) {
        if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 || src.is_empty() {
            return;
        }
        let x0 = dx.max(clip[0]);
        let y0 = dy.max(clip[1]);
        let x1 = (dx + dw).min(clip[2]);
        let y1 = (dy + dh).min(clip[3]);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let pscale = (self.physical_width / LOGICAL_WIDTH).max(1);
        let _ = pscale;
        let px0 = self.map_x(x0).clamp(0, self.physical_width);
        let py0 = self.map_y(y0).clamp(0, self.physical_height);
        let px1 = self.map_x(x1).clamp(0, self.physical_width);
        let py1 = self.map_y(y1).clamp(0, self.physical_height);
        if px1 <= px0 || py1 <= py0 {
            return;
        }
        self.mark_dirty(px0, py0, px1, py1);
        let dw_px = (px1 - px0).max(1);
        let dh_px = (py1 - py0).max(1);
        let mut py = py0;
        while py < py1 {
            let sy = ((py - py0) * sh / dh_px).clamp(0, sh - 1);
            let mut px = px0;
            while px < px1 {
                let sx = ((px - px0) * sw / dw_px).clamp(0, sw - 1);
                let p = src[(sy * sw + sx) as usize];
                let a = p & 0xff;
                if a != 0 {
                    let color = (p >> 8) & 0x00ff_ffff;
                    if a >= 250 {
                        self.phys_fill(px, py, 1, 1, color);
                    } else {
                        self.phys_blend(px, py, color, a);
                    }
                }
                px += 1;
            }
            py += 1;
        }
    }

    /// Blit a packed RGBA8 buffer (row-major, `sw * sh * 4` bytes) into a
    /// destination rect, nearest neighbour, clipped to `clip`. Used by the
    /// guest browser renderer, which hands back the page as raw RGBA bytes
    /// rather than our packed 0xRRGGBBAA words.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_rgba(
        &self,
        dx: i64,
        dy: i64,
        dw: i64,
        dh: i64,
        src: &[u8],
        sw: i64,
        sh: i64,
        clip: [i64; 4],
    ) {
        if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 || (src.len() as i64) < sw * sh * 4 {
            return;
        }
        let x0 = dx.max(clip[0]);
        let y0 = dy.max(clip[1]);
        let x1 = (dx + dw).min(clip[2]);
        let y1 = (dy + dh).min(clip[3]);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let px0 = self.map_x(x0).clamp(0, self.physical_width);
        let py0 = self.map_y(y0).clamp(0, self.physical_height);
        let px1 = self.map_x(x1).clamp(0, self.physical_width);
        let py1 = self.map_y(y1).clamp(0, self.physical_height);
        if px1 <= px0 || py1 <= py0 {
            return;
        }
        self.mark_dirty(px0, py0, px1, py1);
        let dw_px = (px1 - px0).max(1);
        let dh_px = (py1 - py0).max(1);
        let mut py = py0;
        while py < py1 {
            let sy = ((py - py0) * sh / dh_px).clamp(0, sh - 1);
            let row = (sy * sw * 4) as usize;
            let mut px = px0;
            while px < px1 {
                let sx = ((px - px0) * sw / dw_px).clamp(0, sw - 1);
                let o = row + (sx * 4) as usize;
                let a = src[o + 3] as u32;
                if a != 0 {
                    let color = ((src[o] as u32) << 16)
                        | ((src[o + 1] as u32) << 8)
                        | src[o + 2] as u32;
                    if a >= 250 {
                        self.phys_fill(px, py, 1, 1, color);
                    } else {
                        self.phys_blend(px, py, color, a);
                    }
                }
                px += 1;
            }
            py += 1;
        }
    }

    /// Like [`image_scaled`](Self::image_scaled), but masks the corners to a
    /// rounded rectangle of `radius` logical pixels and bilinearly filters the
    /// source pixels so previews and avatars stay smooth without stair-stepping.
    pub fn image_rounded(
        &self,
        dx: i64,
        dy: i64,
        dw: i64,
        dh: i64,
        src: &[u32],
        sw: i64,
        sh: i64,
        radius: i64,
        clip: [i64; 4],
    ) {
        if radius <= 0 {
            self.image_scaled(dx, dy, dw, dh, src, sw, sh, clip);
            return;
        }
        if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 || src.is_empty() {
            return;
        }
        let x0 = dx.max(clip[0]);
        let y0 = dy.max(clip[1]);
        let x1 = (dx + dw).min(clip[2]);
        let y1 = (dy + dh).min(clip[3]);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let px0 = self.map_x(x0).clamp(0, self.physical_width);
        let py0 = self.map_y(y0).clamp(0, self.physical_height);
        let px1 = self.map_x(x1).clamp(0, self.physical_width);
        let py1 = self.map_y(y1).clamp(0, self.physical_height);
        if px1 <= px0 || py1 <= py0 {
            return;
        }
        self.mark_dirty(px0, py0, px1, py1);
        let dw_px = (px1 - px0).max(1);
        let dh_px = (py1 - py0).max(1);
        let du = (sw << 16) / dw_px;
        let dv = (sh << 16) / dh_px;
        let r = radius.min(dw.min(dh) / 2).max(1) * 16;
        let wide = dw * 16;
        let high = dh * 16;
        let mut py = py0;
        while py < py1 {
            let v = ((py - py0) * dv + dv / 2 - 32768).max(0);
            let sy0 = (v >> 16).min(sh - 1);
            let sy1 = (sy0 + 1).min(sh - 1);
            let fy = ((v >> 8) & 255) as u32;
            let row0 = (sy0 * sw) as usize;
            let row1 = (sy1 * sw) as usize;
            let ly = ((py - py0) * high / dh_px).min(high);
            let cy = ly.clamp(r, high - r);
            let dyl = ly - cy;
            let mut px = px0;
            while px < px1 {
                let lx = ((px - px0) * wide / dw_px).min(wide);
                let cx = lx.clamp(r, wide - r);
                let dxl = lx - cx;
                let dist = Self::isqrt((dxl * dxl + dyl * dyl) as u64) as i64;
                let cover = (r - dist + 8).clamp(0, 16);
                if cover > 0 {
                    let u = ((px - px0) * du + du / 2 - 32768).max(0);
                    let sx0 = (u >> 16).min(sw - 1) as usize;
                    let sx1 = (sx0 + 1).min((sw - 1) as usize);
                    let fx = ((u >> 8) & 255) as u32;
                    let c00 = src[row0 + sx0];
                    let c10 = src[row0 + sx1];
                    let c01 = src[row1 + sx0];
                    let c11 = src[row1 + sx1];
                    let interp = |shift: u32| -> u32 {
                        let top = ((c00 >> shift) & 0xff) * (256 - fx) + ((c10 >> shift) & 0xff) * fx;
                        let bot = ((c01 >> shift) & 0xff) * (256 - fx) + ((c11 >> shift) & 0xff) * fx;
                        (top * (256 - fy) + bot * fy + 32768) >> 16
                    };
                    let mut a = interp(0);
                    if a != 0 {
                        if cover < 16 {
                            a = a * cover as u32 / 16;
                        }
                        let color = (interp(24) << 16) | (interp(16) << 8) | interp(8);
                        if a >= 250 {
                            self.phys_fill(px, py, 1, 1, color);
                        } else if a > 0 {
                            self.phys_blend(px, py, color, a);
                        }
                    }
                }
                px += 1;
            }
            py += 1;
        }
    }

    /// Blit a square tile `(tx, ty, ts, ts)` from an `0xRRGGBBAA` atlas of
    /// width `atlas_w` into `(dx, dy, size, size)` with subpixel-antialiased
    /// rounded corners and a subtle glass rim sheen. Uses area supersampling
    /// when shrinking below half size and bilinear interpolation otherwise,
    /// keeping app icons razor-sharp from 20 px folder miniatures up to 1440p.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_icon_tile(
        &self,
        dx: i64,
        dy: i64,
        size: i64,
        radius: i64,
        src: &[u32],
        atlas_w: i64,
        tx: i64,
        ty: i64,
        ts: i64,
    ) {
        if size <= 0 || ts <= 0 || atlas_w <= 0 || src.is_empty() {
            return;
        }
        let px0 = self.map_x(dx);
        let py0 = self.map_y(dy);
        let px1 = self.map_x(dx + size);
        let py1 = self.map_y(dy + size);
        let dw_px = (px1 - px0).max(1);
        let dh_px = (py1 - py0).max(1);
        let cx0 = px0.max(0);
        let cy0 = py0.max(0);
        let cx1 = px1.min(self.physical_width);
        let cy1 = py1.min(self.physical_height);
        if cx0 >= cx1 || cy0 >= cy1 {
            return;
        }
        self.mark_dirty(cx0, cy0, cx1, cy1);
        let du = (ts << 16) / dw_px;
        let dv = (ts << 16) / dh_px;
        let taps = ((du.max(dv) + 32768) >> 16).clamp(1, 4);
        // Subpixel rounded-rect corner geometry in 24.8 physical pixels.
        let r_px = (self.map_x(radius)).clamp(1, dw_px.min(dh_px) / 2);
        let r_fp = r_px << 8;
        let wide_fp = dw_px << 8;
        let high_fp = dh_px << 8;
        for py in cy0..cy1 {
            let oy = py - py0;
            let ly = (oy << 8) + 128;
            let cy_c = ly.clamp(r_fp, high_fp - r_fp);
            let dyl = ly - cy_c;
            let v_base = oy * dv;
            // Subtle top-to-bottom glass highlight along the 1.5-px inner rim.
            let rim_glow = if dw_px >= 64 {
                (52 - (oy * 36 / dh_px)).clamp(14, 52) as u32
            } else {
                0
            };
            for px in cx0..cx1 {
                let ox = px - px0;
                let lx = (ox << 8) + 128;
                let cx_c = lx.clamp(r_fp, wide_fp - r_fp);
                let dxl = lx - cx_c;
                let dist = if dxl == 0 && dyl == 0 {
                    0
                } else {
                    Self::isqrt((dxl * dxl + dyl * dyl) as u64) as i64
                };
                let cover = (r_fp - dist + 128).clamp(0, 256) as u32;
                if cover == 0 {
                    continue;
                }
                let u_base = ox * du;
                let (mut r_ch, mut g_ch, mut b_ch) = if taps >= 2 {
                    let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
                    let step_u = du / taps;
                    let step_v = dv / taps;
                    for j in 0..taps {
                        let sy = ty + ((v_base + step_v / 2 + j * step_v) >> 16).clamp(0, ts - 1);
                        let row = (sy * atlas_w) as usize;
                        for i in 0..taps {
                            let sx = tx + ((u_base + step_u / 2 + i * step_u) >> 16).clamp(0, ts - 1);
                            let c = src[row + sx as usize];
                            sr += (c >> 24) & 0xff;
                            sg += (c >> 16) & 0xff;
                            sb += (c >> 8) & 0xff;
                        }
                    }
                    let div = (taps * taps) as u32;
                    (sr / div, sg / div, sb / div)
                } else {
                    let u = (u_base + du / 2 - 32768).max(0);
                    let v = (v_base + dv / 2 - 32768).max(0);
                    let sx0 = (u >> 16).min(ts - 1);
                    let sx1 = (sx0 + 1).min(ts - 1);
                    let sy0 = (v >> 16).min(ts - 1);
                    let sy1 = (sy0 + 1).min(ts - 1);
                    let fx = ((u >> 8) & 255) as u32;
                    let fy = ((v >> 8) & 255) as u32;
                    let r0 = ((ty + sy0) * atlas_w) as usize;
                    let r1 = ((ty + sy1) * atlas_w) as usize;
                    let c00 = src[r0 + (tx + sx0) as usize];
                    let c10 = src[r0 + (tx + sx1) as usize];
                    let c01 = src[r1 + (tx + sx0) as usize];
                    let c11 = src[r1 + (tx + sx1) as usize];
                    let interp = |shift: u32| -> u32 {
                        let top = ((c00 >> shift) & 0xff) * (256 - fx) + ((c10 >> shift) & 0xff) * fx;
                        let bot = ((c01 >> shift) & 0xff) * (256 - fx) + ((c11 >> shift) & 0xff) * fx;
                        (top * (256 - fy) + bot * fy + 32768) >> 16
                    };
                    (interp(24), interp(16), interp(8))
                };
                // Hairline inner specular rim on the rounded badge border.
                if rim_glow > 0 {
                    let edge_in = if dxl == 0 && dyl == 0 {
                        ox.min(dw_px - 1 - ox).min(oy).min(dh_px - 1 - oy) << 8
                    } else {
                        r_fp - dist
                    };
                    if edge_in >= 0 && edge_in < 384 {
                        let a = rim_glow;
                        r_ch = (r_ch * (255 - a) + 255 * a) / 255;
                        g_ch = (g_ch * (255 - a) + 255 * a) / 255;
                        b_ch = (b_ch * (255 - a) + 255 * a) / 255;
                    }
                }
                let color = (r_ch << 16) | (g_ch << 8) | b_ch;
                if cover >= 255 {
                    self.phys_fill(px, py, 1, 1, color);
                } else {
                    self.phys_blend(px, py, color, cover);
                }
            }
        }
    }

    /// Integer square root, shared with the painter's rounded-corner masks.
    pub fn isqrt(value: u64) -> u64 {
        let mut v = value;
        let mut result = 0u64;
        let mut bit = 1u64 << 62;
        while bit > v {
            bit >>= 2;
        }
        while bit != 0 {
            if v >= result + bit {
                v -= result + bit;
                result = (result >> 1) + bit;
            } else {
                result >>= 1;
            }
            bit >>= 2;
        }
        result
    }

    /// Fill a rect with `color` (0xRRGGBB) at `alpha` (0..=255) blended over
    /// whatever is below. Used by the browser painter for translucent CSS
    /// backgrounds.
    pub fn fill_alpha(&self, x: i64, y: i64, width: i64, height: i64, color: u32, alpha: u32) {
        if alpha == 0 || width <= 0 || height <= 0 {
            return;
        }
        if alpha >= 255 {
            self.fill(x, y, width, height, color);
            return;
        }
        let px0 = self.map_x(x).clamp(0, self.physical_width);
        let py0 = self.map_y(y).clamp(0, self.physical_height);
        let px1 = self.map_x(x + width).clamp(0, self.physical_width);
        let py1 = self.map_y(y + height).clamp(0, self.physical_height);
        if px0 >= px1 || py0 >= py1 {
            return;
        }
        self.mark_dirty(px0, py0, px1, py1);
        let mut py = py0;
        while py < py1 {
            let mut px = px0;
            while px < px1 {
                self.phys_blend(px, py, color, alpha);
                px += 1;
            }
            py += 1;
        }
    }

    pub fn fill(&self, x: i64, y: i64, width: i64, height: i64, color: u32) {
        self.phys_fill(
            self.map_x(x),
            self.map_y(y),
            self.map_x(x + width) - self.map_x(x),
            self.map_y(y + height) - self.map_y(y),
            color,
        );
    }

    pub fn gradient(&self, x: i64, y: i64, width: i64, height: i64, top: u32, bottom: u32) {
        if height <= 0 {
            return;
        }
        let x0 = self.map_x(x).max(0);
        let x1 = self.map_x(x + width).min(self.physical_width);
        let y0 = self.map_y(y).max(0);
        let y1 = self.map_y(y + height).min(self.physical_height);
        let total = (y1 - y0).max(1);
        // Interpolate in 16-bit fixed point and dither the last fraction of a
        // step across a 4-row repeating pattern. Without this a near-black
        // gradient over 1900 physical rows quantises to ~8-row bands, which is
        // exactly what made the home backdrop look stripy.
        for row in y0..y1 {
            let t = (row - y0) * 65535 / total;
            let mut color = 0u32;
            let mut shift = 0u32;
            while shift < 24 {
                let a = ((top >> shift) & 0xff) as i64;
                let b = ((bottom >> shift) & 0xff) as i64;
                let fp = a * (65535 - t) + b * t;
                // Ordered dither: one quarter of a code step, cycling 0,1,2,3.
                let dither = ((row & 3) * 16384) as i64;
                let v = ((fp + dither) / 65535).clamp(0, 255) as u32;
                color |= (v & 0xff) << shift;
                shift += 8;
            }
            self.phys_fill(x0, row, x1 - x0, 1, color);
        }
    }

    pub fn fill_blend(&self, x: i64, y: i64, width: i64, height: i64, color: u32, alpha: u32) {
        let x0 = self.map_x(x);
        let y0 = self.map_y(y);
        let x1 = self.map_x(x + width);
        let y1 = self.map_y(y + height);
        self.mark_dirty(x0, y0, x1, y1);
        for row in y0..y1 {
            for column in x0..x1 {
                self.phys_blend(column, row, color, alpha);
            }
        }
    }

    // Horizontal coverage spans in 24.8 fixed point. Only the two edge
    // pixels need blending on an opaque row.
    fn span(&self, y: i64, left: i64, right: i64, color: u32, alpha: u32) {
        if y < 0 || y >= self.physical_height || right <= left { return; }
        let l = left.max(0);
        let r = right.min(self.physical_width << 8);
        if l >= r { return; }
        let x = l >> 8;
        let end = r >> 8;
        if x == end {
            self.phys_blend(x, y, color, ((r-l) as u32 * alpha) >> 8);
            return;
        }
        let start = (l + 255) >> 8;
        if start != x {
            self.phys_blend(x, y, color, ((256 - (l & 255)) as u32 * alpha) >> 8);
        }
        if alpha == 255 {
            self.solid_run(y * self.stride + start, end - start, color);
        } else {
            for px in start..end { self.phys_blend(px, y, color, alpha); }
        }
        if r & 255 != 0 {
            self.phys_blend(end, y, color, ((r & 255) as u32 * alpha) >> 8);
        }
    }

    pub fn round_rect(&self, x: i64, y: i64, w: i64, h: i64, radius: i64, color: u32) {
        self.round_fill(x, y, w, h, radius, color, color, 255);
    }

    pub fn round_gradient(&self, x: i64, y: i64, w: i64, h: i64, radius: i64, top: u32, bottom: u32) {
        self.round_fill(x, y, w, h, radius, top, bottom, 255);
    }

    fn round_fill(&self, x: i64, y: i64, w: i64, h: i64, radius: i64, top: u32, bottom: u32, alpha: u32) {
        if w <= 0 || h <= 0 || alpha == 0 { return; }
        let (l, t) = (self.map_x(x), self.map_y(y));
        let (r, b) = (self.map_x(x + w), self.map_y(y + h));
        let rad = self.map_x(radius).min((r-l)/2).min((b-t)/2).max(0);
        self.mark_dirty(l, t, r, b);
        let rr = rad << 8;
        for row in t.max(0)..b.min(self.physical_height) {
            let d = rad - (row-t).min(b-row-1);
            let inset = if d > 0 {
                let dy = (d << 8) - 128;
                rr - isqrt((rr * rr - dy * dy) as u64) as i64
            } else { 0 };
            let c = if top == bottom { top } else {
                lerp_color(top, bottom, ((row-t) * 255 / (b-t-1).max(1)) as u32)
            };
            self.span(row, (l << 8) + inset, (r << 8) - inset, c, alpha.min(255));
        }
    }

    /// Outlined card, cheip-os style: a 1 px `OUTLINE()` border with the fill
    /// inset inside it. The fill defaults to the theme's black so a card reads
    /// as an outline on the backdrop rather than as a lighter slab.
    pub fn card(&self, x: i64, y: i64, width: i64, height: i64, radius: i64) {
        self.card_fill(x, y, width, height, radius, crate::theme::BLACK());
    }

    /// Outlined card with an explicit fill (a raised row, a selected tile).
    pub fn card_fill(&self, x: i64, y: i64, width: i64, height: i64, radius: i64, fill: u32) {
        self.round_rect(x, y, width, height, radius, crate::theme::OUTLINE());
        if width > 2 && height > 2 {
            self.round_rect(x + 1, y + 1, width - 2, height - 2, (radius - 1).max(0), fill);
        }
    }

    /// Same subpixel edge math as a filled rounded rectangle, with the
    /// interior left transparent. Used for the Recents button over artwork.
    pub fn round_outline(&self,cx:i64,cy:i64,size:i64,radius:i64,stroke:i64,color:u32) {
        let half=self.map_x(size)/2;
        if half<1 {return;}
        let t=self.map_x(stroke).clamp(1,half);
        let r=self.map_x(radius).clamp(0,half);
        let (x,y)=(self.map_x(cx),self.map_y(cy));
        self.mark_dirty(x-half,y-half,x+half,y+half);
        let inset=|rad:i64,edge:i64| {
            if rad<=edge {return 0;}
            let rr=rad<<8;
            let dy=((rad-edge)<<8)-128;
            rr-isqrt((rr*rr-dy*dy) as u64) as i64
        };
        for row in (y-half).max(0)..(y+half).min(self.physical_height){
            let edge=(row-y+half).min(y+half-row-1);
            let outer=(half<<8)-inset(r,edge);
            let inner=if edge<t {0}else{((half-t)<<8)-inset((r-t).max(0),edge-t)};
            self.span(row,(x<<8)-outer,(x<<8)-inner,color,255);
            self.span(row,(x<<8)+inner,(x<<8)+outer,color,255);
        }
    }

    pub fn round_rect_blend(&self, x: i64, y: i64, w: i64, h: i64, radius: i64, color: u32, alpha: u32) {
        self.round_fill(x, y, w, h, radius, color, color, alpha);
    }

    pub fn circle(&self, cx: i64, cy: i64, radius: i64, color: u32) {
        self.ring(cx, cy, radius, radius, color);
    }

    pub fn ring(&self, cx: i64, cy: i64, radius: i64, thickness: i64, color: u32) {
        if radius <= 0 || thickness <= 0 { return; }
        let x = self.map_x(cx);
        let y = self.map_y(cy);
        let r = self.map_x(radius);
        let inside = self.map_x((radius - thickness).max(0)) << 8;
        let outer = r << 8;
        self.mark_dirty(x - r, y - r, x + r, y + r);
        for row in (y-r).max(0)..(y+r).min(self.physical_height) {
            let d = ((row-y) << 8) + 128;
            let a = isqrt((outer * outer - d * d) as u64) as i64;
            let middle = x << 8;
            if d.abs() < inside {
                let b = isqrt((inside * inside - d * d) as u64) as i64;
                self.span(row, middle - a, middle - b, color, 255);
                self.span(row, middle + b, middle + a, color, 255);
            } else {
                self.span(row, middle - a, middle + a, color, 255);
            }
        }
    }

    pub fn line(&self, x0: i64, y0: i64, x1: i64, y1: i64, thickness: i64, color: u32) {
        self.stroke(x0 * 240, y0 * 240, x1 * 240, y1 * 240, thickness.max(1) * 240, color);
    }

    /// Round-ended line in 1/240 logical units, matching the icon grid. Walk
    /// just the band around the major axis, even for a screen-wide diagonal.
    pub fn stroke(&self, x0: i64, y0: i64, x1: i64, y1: i64, width: i64, color: u32) {
        let sx = |v: i64| v * self.physical_width * 16 / (240 * LOGICAL_WIDTH);
        let sy = |v: i64| v * self.map_y(self.height()) * 16 / (240 * self.height());
        let (mut ax, mut ay, mut bx, mut by) = (sx(x0), sy(y0), sx(x1), sy(y1));
        let radius = (sx(width) / 2).max(8);
        let edge = radius + 8;
        self.mark_dirty((ax.min(bx)-edge)>>4, (ay.min(by)-edge)>>4,
                        ((ax.max(bx)+edge)>>4)+1, ((ay.max(by)+edge)>>4)+1);
        let steep = (by-ay).abs() > (bx-ax).abs();
        if steep {
            core::mem::swap(&mut ax, &mut ay);
            core::mem::swap(&mut bx, &mut by);
        }
        if ax > bx {
            core::mem::swap(&mut ax, &mut bx);
            core::mem::swap(&mut ay, &mut by);
        }
        let (dx, dy) = (bx-ax, by-ay);
        let len2 = dx*dx + dy*dy;
        let len = (isqrt(len2 as u64) as i64).max(1);
        let limit = if steep { self.physical_height } else { self.physical_width };
        for x in ((ax-edge)>>4).max(0)..=(((bx+edge)>>4).min(limit-1)) {
            let u = x * 16 + 8 - ax;
            let cy = ay + dy * u.clamp(0,dx) / dx.max(1);
            let band = edge * 3 / 2;
            for y in (cy-band)>>4..=(cy+band)>>4 {
                let v = y * 16 + 8 - ay;
                let dot = u*dx + v*dy;
                let d = if dot <= 0 || dot >= len2 {
                    let (du, dv) = if dot <= 0 { (u,v) } else { (u-dx, v-dy) };
                    let sq = du*du + dv*dv;
                    if sq >= edge*edge { continue; }
                    isqrt(sq as u64) as i64
                } else {
                    (u*dy - v*dx).abs() / len
                };
                if d < edge {
                    let a = ((edge-d)*16).min(255) as u32;
                    if steep { self.phys_blend(y, x, color, a); }
                    else { self.phys_blend(x, y, color, a); }
                }
            }
        }
    }

    /// Logical type sizes for shell components, independent of screen density.
    pub fn label(&self, x: i64, y: i64, text: &str, size: i64, color: u32) -> i64 {
        self.font_text(x, y, text, size, color, crate::theme::ui_font())
    }

    pub fn measure(text: &str, size: i64) -> i64 {
        Self::font_width(text, size, crate::theme::ui_font())
    }

    pub fn centered(&self, cx: i64, cy: i64, text: &str, size: i64, color: u32) {
        let left = cx - Self::measure(text, size) / 2;
        self.label(left, cy - (size * 64 + 50) / 100, text, size, color);
    }

    /// End-ellipsis with matching advance measurement and UTF-8 boundaries.
    pub fn label_fit(&self, x: i64, y: i64, text: &str, size: i64, max: i64, color: u32) {
        if Self::measure(text, size) <= max {
            self.label(x, y, text, size, color);
            return;
        }
        let more = "...";
        let room = max - Self::measure(more, size);
        if room < 0 { return; }
        let mut len = 0;
        for (start, ch) in text.char_indices() {
            let end = start + ch.len_utf8();
            if Self::measure(&text[..end], size) > room { break; }
            len = end;
        }
        let end = self.label(x, y, text[..len].trim_end(), size, color);
        self.label(end, y, more, size, color);
    }

    /// Text using the legacy app size steps.
    pub fn text(&self, x: i64, y: i64, text: &str, scale: i64, color: u32) -> i64 {
        self.font_text(x, y, text, ui_size(scale), color, crate::theme::ui_font())
    }

    pub fn text_mono(&self, x: i64, y: i64, text: &str, scale: i64, color: u32) -> i64 {
        self.font_text(x, y, text, 11 * scale, color, &font_data::MONO)
    }

    pub fn font_text(
        &self,
        x: i64,
        y: i64,
        text: &str,
        size: i64,
        color: u32,
        font: &Font,
    ) -> i64 {
        let em = font.em as i64;
        // Pen is tracked in 1/em px so fractional advances accumulate. Truncating
        // each advance to whole px dropped narrow glyphs entirely at small sizes
        // (space 20/128 em * 11 px => 1 px, period likewise), which ran words
        // together ("KimiOS 0.1 is up to date" rendered as "KimiOS0lisuptodate").
        let mut pen_fp = x * em;
        let pen_x = |p: i64| (p * self.physical_width + em * LOGICAL_WIDTH / 2)
            .div_euclid(em * LOGICAL_WIDTH);
        for ch in text.chars() {
            // A space never needs ink, and it must never pick up the `?` that
            // marks a missing glyph: a font whose atlas happens to have no
            // space record would then put `?` in every word gap. Keep the same
            // floor `layout::char_px` uses so wrapping and painting agree.
            if ch == ' ' {
                let adv = match text_glyph(' ', size, font) {
                    Some((face, g)) => scale_advance(font, face, ' ', g),
                    None => em / 3,
                };
                pen_fp += adv * size;
                continue;
            }
            // Fall back to the 24 px title atlas for big text and to the
            // bundled CJK atlas for codepoints the Latin faces do not cover
            // (Japanese Hub model names).
            let Some((use_font, glyph)) = text_glyph(ch, size, font) else {
                // No live font can draw this codepoint (rare hanzi outside GB2312
                // level 1, emoji, private use). Draw the placeholder `?` so a
                // reader sees that a character is missing instead of silently
                // losing it, and keep the pen advancing at the same rate.
                if let Some((pf, q)) = text_glyph('?', size, font) {
                    if q.w > 0 && q.h > 0 {
                        self.draw_font_glyph(pf, q, pen_x(pen_fp), y, size, color);
                    }
                    pen_fp += scale_advance(font, pf, '?', q) * size;
                } else {
                    pen_fp += (size * 4 / 10) * em;
                }
                continue;
            };
            if glyph.w > 0 && glyph.h > 0 {
                self.draw_font_glyph(use_font, glyph, pen_x(pen_fp), y, size, color);
            }
            pen_fp += scale_advance(font, use_font, ch, glyph) * size;
        }
        pen_fp / em
    }

    fn draw_font_glyph(
        &self,
        font: &Font,
        glyph: &font_data::Glyph,
        pen_x: i64,
        pen_y: i64,
        size: i64,
        color: u32,
    ) {
        let em = font.em as i64;
        if size <= 0 { return; }
        // Round only *after* conversion to physical pixels. Quantising either
        // the pen or the mask bounds to whole logical units caused wavy stems.
        let dx = em * LOGICAL_WIDTH;
        let dy = em * self.height();
        let area_h = self.map_y(self.height());
        let horizontal = |n: i64| (n * size * self.physical_width + dx / 2).div_euclid(dx);
        // Taller phones have extra space between rows. Centre the type on
        // that row, keeping the glyph aspect ratio of the original typeface.
        let center=em*64/100;
        let anchor=((pen_y*em+center*size)*area_h+dy/2).div_euclid(dy);
        let vertical=|n:i64| {
            if self.app_space.get() && area_h*LOGICAL_WIDTH > self.physical_width*APP_HEIGHT {
                anchor+horizontal(n-center)
            } else {
                ((pen_y*em+n*size)*area_h+dy/2).div_euclid(dy)
            }
        };
        let w = glyph.w as i64;
        let h = glyph.h as i64;
        let ox = pen_x + horizontal(glyph.x0 as i64);
        let oy = vertical(glyph.y0 as i64);
        let pw = horizontal(w).max(1);
        let ph = (vertical(glyph.y0 as i64 + h) - oy).max(1);
        self.mark_dirty(ox, oy, ox + pw, oy + ph);
        let base = glyph.offset as usize;
        let mask = &font.alpha[base..base + (w * h) as usize];
        let du = (w << 16) / pw;
        let dv = (h << 16) / ph;
        // Average coverage when shrinking a detailed mask. At native size the
        // centre of a destination pixel must sample the exact source texel.
        let taps = ((du.max(dv) + 32768) >> 16).clamp(1, 4);
        for py in (0.max(-oy))..ph.min(self.physical_height - oy) {
            let v = py * dv;
            for px in (0.max(-ox))..pw.min(self.physical_width - ox) {
                let u = px * du;
                let alpha = if taps >= 2 {
                    let mut coverage = 0u32;
                    let step = du / taps;
                    let line = dv / taps;
                    for j in 0..taps {
                        let row = ((v + line / 2 + j * line) >> 16) * w;
                        for i in 0..taps {
                            let col = (u + step / 2 + i * step) >> 16;
                            coverage += mask[(row + col) as usize] as u32;
                        }
                    }
                    coverage / (taps * taps) as u32
                } else {
                    let sx = (u + du / 2 - 32768).max(0);
                    let sy = (v + dv / 2 - 32768).max(0);
                    let x0 = sx >> 16;
                    let y0 = sy >> 16;
                    let x1 = (x0 + 1).min(w - 1);
                    let y1 = (y0 + 1).min(h - 1);
                    let fx = (sx >> 8 & 255) as u32;
                    let fy = (sy >> 8 & 255) as u32;
                    let at = |y: i64| mask[(y * w + x0) as usize] as u32 * (256 - fx)
                        + mask[(y * w + x1) as usize] as u32 * fx;
                    (at(y0) * (256 - fy) + at(y1) * fy + 32768) >> 16
                };
                if alpha != 0 { self.phys_blend(ox + px, oy + py, color, alpha); }
            }
        }
    }

    pub fn text_width(text: &str, scale: i64) -> i64 {
        Self::font_width(text, ui_size(scale), crate::theme::ui_font())
    }

    pub fn font_width(text: &str, size: i64, font: &Font) -> i64 {
        let em = font.em as i64;
        // Accumulate in 1/em px to stay exactly consistent with `font_text`,
        // which matters for `text_centered` alignment of small text. The face
        // picker is the same one the painter uses, so a big title measures in
        // the 24 px atlas exactly as it is drawn.
        let mut width_fp = 0i64;
        for ch in text.chars() {
            match text_glyph(ch, size, font) {
                Some((face, g)) => width_fp += scale_advance(font, face, ch, g) * size,
                None if ch == ' ' => width_fp += em / 3 * size,
                None => {
                    width_fp += match text_glyph('?', size, font) {
                        Some((face, g)) => scale_advance(font, face, '?', g) * size,
                        None => (size * 4 / 10) * em,
                    };
                }
            }
        }
        width_fp / em
    }

    pub fn text_centered(&self, cx: i64, y: i64, text: &str, scale: i64, color: u32) {
        let x = cx - Self::text_width(text, scale) / 2;
        self.text(x, y, text, scale, color);
    }

    /// Nothing OS dot-matrix type (Ndot-55) for clocks.

    /// Nearest-neighbour version of `draw_font_glyph`, with a coverage
    /// threshold. The dot matrix face is a 128 em atlas whose dots are a few
    /// pixels wide, so scaling it down bilinearly (which is what `text_dots`
    /// did) smears the dots into a ragged smudge. Sampling nearest turns each
    /// source pixel into a crisp square, which is the LED look the clock wants.
    fn draw_font_glyph_hard(
        &self,
        font: &Font,
        glyph: &font_data::Glyph,
        pen_x: i64,
        pen_y: i64,
        size: i64,
        color: u32,
    ) {
        let em = font.em as i64;
        let gx = pen_x + glyph.x0 as i64 * size / em;
        let gy = pen_y + glyph.y0 as i64 * size / em;
        let gw = ((glyph.w as i64 * size + em - 1) / em).max(1);
        let gh = ((glyph.h as i64 * size + em - 1) / em).max(1);
        let ox = self.map_x(gx);
        let oy = self.map_y(gy);
        let pw = (self.map_x(gx + gw) - ox).max(1);
        let ph = (self.map_y(gy + gh) - oy).max(1);
        self.mark_dirty(ox, oy, ox + pw, oy + ph);

        let w = glyph.w as i64;
        let h = glyph.h as i64;
        let base = glyph.offset as usize;
        for py in 0..ph {
            let sv = (py * h / ph).min(h - 1);
            let row = base + (sv * w) as usize;
            for px in 0..pw {
                let su = (px * w / pw).min(w - 1);
                if font.alpha[row + su as usize] > 96 {
                    self.phys_blend(ox + px, oy + py, color, 255);
                }
            }
        }
    }

    /// Draw `text` with the dot matrix face at `size` px, nearest-neighbour.
    /// Advances match `text_dots`, so widths stay interchangeable.
    pub fn text_dots_hard(&self, x: i64, y: i64, text: &str, size: i64, color: u32) -> i64 {
        let font = &font_data::DOT;
        let em = font.em as i64;
        let mut pen_fp = x * em;
        for ch in text.chars() {
            let Some(glyph) = font.glyph_for(ch as u32) else {
                pen_fp += em / 2 * size;
                continue;
            };
            if glyph.w > 0 && glyph.h > 0 {
                self.draw_font_glyph_hard(font, glyph, pen_fp / em, y, size, color);
            }
            pen_fp += scale_advance(font, font, ch, glyph) * size;
        }
        pen_fp / em
    }

    pub fn text_dots(&self, x: i64, y: i64, text: &str, cell: i64, _radius: i64, color: u32) -> i64 {
        self.font_text(x, y, text, cell * 8, color, &font_data::DOT)
    }

    pub fn dots_text_width(text: &str, cell: i64) -> i64 {
        Self::font_width(text, cell * 8, &font_data::DOT)
    }
}

pub fn isqrt(value: u64) -> u64 {
    if value == 0 {
        return 0;
    }
    let mut x = 1u64 << ((64 - value.leading_zeros() + 1) / 2);
    let mut y = (x + value / x) / 2;
    while y < x {
        x = y;
        y = (x + value / x) / 2;
    }
    x
}

fn lerp_color(top: u32, bottom: u32, t: u32) -> u32 {
    let mix = |shift: u32| {
        let a = (top >> shift) & 0xff;
        let b = (bottom >> shift) & 0xff;
        ((a * (255 - t) + b * t) / 255) & 0xff
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

/// Harness check for the 24 px title atlas and the 48 px display atlas. One bit
/// per check: 0 the title atlas loaded, 1 'A' present, 2 'g' present, 3 '%'
/// present, 4 U+2014 em dash present, 5 `Glyph` is 16 bytes, 6 "Market" measures
/// wider at 24 px than at 12 px, 7 the 24 px 'M' has ink in its first atlas row,
/// 16 the 48 px atlas fails to load, 32 digit '8' at 48 px does not resolve to a
/// 48 px glyph (either bit means a broken display atlas).
/// Returns 0 when the title atlas did not attach, so a missing blob fails loudly.
#[no_mangle]
pub extern "C" fn kimi_test_font_big() -> u64 {
    let Some(big) = crate::font_store::ui24() else {
        return 0;
    };
    let mut bits = 1u64;
    if big.glyph_for(b'A' as u32).is_some() {
        bits |= 1 << 1;
    }
    if big.glyph_for(b'g' as u32).is_some() {
        bits |= 1 << 2;
    }
    if big.glyph_for(b'%' as u32).is_some() {
        bits |= 1 << 3;
    }
    if big.glyph_for(0x2014).is_some() {
        bits |= 1 << 4;
    }
    if core::mem::size_of::<font_data::Glyph>() == 16 {
        bits |= 1 << 5;
    }
    let small = Screen::font_width("Market", 12, crate::theme::ui_font());
    let large = Screen::font_width("Market", 24, big);
    if large > small {
        bits |= 1 << 6;
    }
    if let Some(m) = big.glyph_for(b'M' as u32) {
        let row = m.w as usize;
        let start = m.offset as usize;
        if m.w > 0 && m.h > 0 && start + row <= big.alpha.len() {
            let mut ink = false;
            for i in 0..row {
                if big.alpha[start + i] > 0 {
                    ink = true;
                }
            }
            if ink {
                bits |= 1 << 7;
            }
        }
    }
    // The display atlas is part of the same picker ladder, so the probe checks
    // both ends of it: the blob must load and 48 px digits must come from it
    // (not from an upscaled 24 px glyph).
    if crate::font_store::ui48().is_none() {
        bits |= 1 << 16;
    }
    if let Some(g) = resolve_glyph('8', 48, crate::theme::ui_font()) {
        if g.0.em != 48 {
            bits |= 1 << 32;
        }
    } else {
        bits |= 1 << 32;
    }
    bits
}