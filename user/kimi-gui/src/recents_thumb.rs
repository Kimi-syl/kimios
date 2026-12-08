//! Recents thumbnails: a downsampled snapshot of the whole logical screen, so
//! the app switcher can show what the app looked like instead of a generic
//! icon. This is the replacement for the three-slot cache that used to live in
//! `main.rs` (`SHOT_W/SHOT_H`, `SHOTS`, `capture_shot`, `shot_for`): the shell
//! only has to call [`capture`], [`draw_card`] and [`forget`].
//!
//! * [`capture`] stores a 120x180 nearest-neighbour copy of the screen the
//!   app last drew (status bar included - it reads well in a card);
//! * [`draw_card`] blits that snapshot into the card rect with rounded
//!   corners, clipped to it, and returns `false` when the app has no
//!   snapshot so the caller can keep the icon card;
//! * [`forget`] drops the snapshot when the app leaves the recents list.
//!
//! ## Memory
//!
//! Eight fixed slots, 120x180 pixels each: `120 * 180 * 4 * 8` =
//! **691 200 bytes** of BSS, plus 8 key bytes, an 8-byte eviction cursor and
//! the 32-byte optional rect. There is no allocator and no growth path.
//!
//! ## Pixel format
//!
//! Snapshots are stored in the framebuffer's `RRGGBBAA` word order -
//! `(r << 24) | (g << 16) | (b << 8) | 0xff` - because
//! [`Screen::image_scaled`]/[`Screen::image_rounded`] take the alpha from the
//! low byte and the colour from the next 24 bits. The screen itself is
//! `0xAARRGGBB`, so [`capture`] swizzles while downsampling.
//!
//! ## Region
//!
//! The snapshot covers the whole logical screen (`0..width`,
//! `0..logical_height`). If the shell ever wants a sub-rect, [`set_content_rect`]
//! sets one; it is clamped to what the framebuffer really has.
//!
//! ASCII only.

#![allow(static_mut_refs)]
// `AppKind` is crate-private by design; the shell calls these three functions
// from `main.rs`, so the public signatures are what the module offers.
#![allow(private_interfaces)]

use core::ptr::addr_of_mut;

use crate::draw::Screen;
use crate::AppKind;

/// Snapshot width in logical pixels.
pub const W: usize = 120;
/// Snapshot height in logical pixels.
pub const H: usize = 180;
/// Pixels per snapshot.
pub const PIXELS: usize = W * H;
/// Number of app slots (8 apps cached, evicted round-robin when full).
pub const SLOTS: usize = 8;
/// Snapshot width as an `i64` (for the draw helpers).
pub const OUT_W: i64 = W as i64;
/// Snapshot height as an `i64`.
pub const OUT_H: i64 = H as i64;
/// Pixels per snapshot as an `i64`.
pub const OUT_PIXELS: usize = PIXELS;

/// Snapshot pixels, one slot per app. BSS: 691 200 bytes.
static mut SNAP: [[u32; PIXELS]; SLOTS] = [[0; PIXELS]; SLOTS];
/// The app occupying each slot, `None` when the slot is free.
static mut KEYS: [Option<AppKind>; SLOTS] = [None; SLOTS];
/// Slot picked next when every slot is taken.
static mut EVICT: usize = 0;
/// Optional rect override; `top < 0` means "use the whole logical screen".
static mut RECT: [i64; 4] = [-1, -1, -1, -1];

/// Override the captured rect in logical pixels (`x0, y0, x1, y1`, exclusive
/// upper bounds). Negative values restore the whole-screen default.
pub fn set_content_rect(x0: i64, y0: i64, x1: i64, y1: i64) {
    unsafe {
        let r = &mut *addr_of_mut!(RECT);
        if x0 < 0 || y0 < 0 || x1 < 0 || y1 < 0 {
            *r = [-1, -1, -1, -1];
        } else {
            *r = [x0, y0, x1, y1];
        }
    }
}

/// The capture rect for `screen`, clamped to what the framebuffer really has.
fn content_rect(screen: &Screen) -> (i64, i64, i64, i64) {
    let width = screen.width();
    let height = screen.logical_height();
    let r = unsafe { *addr_of_ptr() };
    let (mut x0, mut y0, mut x1, mut y1) = if r[0] >= 0 {
        (r[0], r[1], r[2], r[3])
    } else {
        (0, 0, width, height)
    };
    x0 = x0.clamp(0, width);
    x1 = x1.clamp(0, width);
    y0 = y0.clamp(0, height);
    y1 = y1.clamp(0, height);
    if x1 <= x0 {
        x1 = width;
    }
    if y1 <= y0 {
        y1 = height;
    }
    (x0, y0, x1, y1)
}

fn addr_of_ptr() -> *const [i64; 4] {
    addr_of_mut!(RECT).cast_const()
}

fn keys() -> &'static mut [Option<AppKind>; SLOTS] {
    unsafe { &mut *addr_of_mut!(KEYS) }
}

fn snap() -> &'static mut [[u32; PIXELS]; SLOTS] {
    unsafe { &mut *addr_of_mut!(SNAP) }
}

fn slot_of(app: AppKind) -> Option<usize> {
    let k = keys();
    let mut i = 0;
    while i < SLOTS {
        if k[i] == Some(app) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Number of apps that currently have a snapshot. For the host probe and for
/// a shell that wants to say "no recents yet"; not needed for drawing.
pub fn count() -> usize {
    let k = keys();
    let mut n = 0;
    let mut i = 0;
    while i < SLOTS {
        if k[i].is_some() {
            n += 1;
        }
        i += 1;
    }
    n
}

/// The raw snapshot of `app`, in `RRGGBBAA` words, or `None` when it has none.
/// This is the drop-in for the old `shot_for`.
pub fn shot(app: AppKind) -> Option<&'static [u32]> {
    let slot = slot_of(app)?;
    let grid = snap();
    Some(&grid[slot][..])
}

/// Take a snapshot of `app` from `screen`. Replaces the app's previous
/// snapshot; when all eight slots are taken the next one is reused.
pub fn capture(screen: &Screen, app: AppKind) {
    let (x0, y0, x1, y1) = content_rect(screen);
    let sw = (x1 - x0).max(1);
    let sh = (y1 - y0).max(1);
    let slot = match slot_of(app) {
        Some(i) => i,
        None => {
            let k = keys();
            let mut free = None;
            let mut i = 0;
            while i < SLOTS {
                if k[i].is_none() {
                    free = Some(i);
                    break;
                }
                i += 1;
            }
            match free {
                Some(i) => {
                    k[i] = Some(app);
                    i
                }
                None => {
                    let i = unsafe { *addr_of_mut!(EVICT) } % SLOTS;
                    k[i] = Some(app);
                    unsafe { *addr_of_mut!(EVICT) = (i + 1) % SLOTS };
                    i
                }
            }
        }
    };
    let grid = snap();
    let dst = &mut grid[slot];
    let mut y = 0i64;
    while y < OUT_H {
        // Nearest neighbour, sampled at the centre of each destination pixel.
        let sy = y0 + ((2 * y + 1) * sh) / (2 * OUT_H);
        let mut x = 0i64;
        let row = (y * OUT_W) as usize;
        while x < OUT_W {
            let sx = x0 + ((2 * x + 1) * sw) / (2 * OUT_W);
            // Screen words are 0xAARRGGBB; snapshots are 0xRRGGBBAA.
            let p = screen.pixel(sx, sy);
            dst[row + x as usize] =
                ((p & 0x00ff_0000) << 8) | ((p & 0x0000_ff00) << 8) | ((p & 0xff) << 8) | 0xff;
            x += 1;
        }
        y += 1;
    }
}

/// Paint `app`'s snapshot into `(x, y, w, h)` with rounded corners, clipped to
/// that rect. Returns `false` when the app has no snapshot, so the caller can
/// fall back to the icon card.
pub fn draw_card(screen: &Screen, app: AppKind, x: i64, y: i64, w: i64, h: i64) -> bool {
    let Some(slot) = slot_of(app) else {
        return false;
    };
    if w <= 0 || h <= 0 {
        return false;
    }
    let radius = (w.min(h) / 9).max(4).min(24);
    let clip = [x, y, x + w, y + h];
    let grid = snap();
    // `image_rounded` masks the corners with the same per-row inset
    // (`r - isqrt(r*r - dy*dy)`) the home tiles use, and clips to `clip`.
    screen.image_rounded(x, y, w, h, &grid[slot], OUT_W, OUT_H, radius, clip);
    true
}

/// Drop the app's snapshot (it leaves the recents list). The slot becomes free
/// for the next captured app.
pub fn forget(app: AppKind) {
    let k = keys();
    let mut i = 0;
    while i < SLOTS {
        if k[i] == Some(app) {
            k[i] = None;
        }
        i += 1;
    }
}

// -- host probe -----------------------------------------------------------

/// Bitmask probe for the host harness; 0 means every check passed.
///
/// * bit 0 - capture then `draw_card` changes pixels (and keeps the colour),
/// * bit 1 - `draw_card` returns false before any capture,
/// * bit 2 - `forget` clears the snapshot,
/// * bit 3 - the grid is [`W`] x [`H`] and samples both screen corners,
/// * bit 4 - two apps keep distinct snapshots,
/// * bit 5 - re-capturing an app reuses its slot (the count does not grow),
/// * bit 6 - an app that was never captured reports no snapshot,
/// * bit 7 - a pure-black capture still counts as a snapshot.
///
/// `fb` is a host framebuffer of `width` x `height` logical pixels (the
/// harness passes a heap buffer, so the module's own BSS stays clean).
#[no_mangle]
pub extern "C" fn kimi_test_recents_thumb(fb: *mut u32, width: i64, height: i64) -> u64 {
    let mut bad = 0u64;
    if fb.is_null() || width < W as i64 || height < H as i64 {
        return !0u64;
    }
    let screen = Screen::new(fb as u64, width as u64, height as u64, (width * 4) as u64);
    let clear = |color: u32| {
        let mut y = 0;
        while y < height {
            let mut x = 0;
            while x < width {
                unsafe { *fb.add((y * width + x) as usize) = color };
                x += 1;
            }
            y += 1;
        }
    };

    // bit 1: before any capture, draw_card must report "no snapshot".
    clear(0xff000000);
    if draw_card(&screen, AppKind::Clock, 10, 10, 160, 240) {
        bad |= 1 << 1;
    }

    // bit 0: capture a coloured screen, wipe it, blit the snapshot back.
    set_content_rect(-1, -1, -1, -1);
    clear(0xff3366cc);
    capture(&screen, AppKind::Files);
    clear(0xff000000);
    if !draw_card(&screen, AppKind::Files, 40, 200, 160, 240) {
        bad |= 1 << 0;
    } else {
        let p = screen.pixel(120, 320) & 0x00ff_ffff;
        // 0x3366cc survives the swizzle: r=0x33, g=0x66, b=0xcc.
        if p != 0x0033_66cc {
            bad |= 1 << 0;
        }
    }

    // bit 3: grid dimensions, and the top-left and bottom-right of the screen
    // reach the first and last snapshot pixels.
    if W != 120 || H != 180 || PIXELS != 21600 {
        bad |= 1 << 3;
    }
    clear(0xff000000);
    let mut y = 0;
    while y < 40 {
        let mut x = 0;
        while x < 40 {
            unsafe { *fb.add((y * width + x) as usize) = 0xffff0000 };
            x += 1;
        }
        y += 1;
    }
    y = height - 40;
    while y < height {
        let mut x = width - 40;
        while x < width {
            unsafe { *fb.add((y * width + x) as usize) = 0xff0000ff };
            x += 1;
        }
        y += 1;
    }
    capture(&screen, AppKind::Photos);
    {
        let grid = snap();
        let s = slot_of(AppKind::Photos).unwrap_or(0);
        let first = grid[s][0];
        let last = grid[s][PIXELS - 1];
        // Stored words are RRGGBBAA: red is the top byte, blue the second.
        if (first >> 24) == 0 || ((last >> 8) & 0xff) == 0 {
            bad |= 1 << 3;
        }
    }

    // bit 4: two apps must not share a snapshot.
    clear(0xff000000);
    clear(0xff00ff00);
    capture(&screen, AppKind::Maps);
    {
        let grid = snap();
        let a = slot_of(AppKind::Photos).unwrap_or(0);
        let b = slot_of(AppKind::Maps).unwrap_or(1);
        if a == b || grid[a][0] == grid[b][0] {
            bad |= 1 << 4;
        }
    }

    // bit 5: re-capture reuses the slot; the cached count does not grow.
    let before = count();
    capture(&screen, AppKind::Maps);
    if count() != before {
        bad |= 1 << 5;
    }

    // bit 6: an app that never drew has no snapshot.
    if draw_card(&screen, AppKind::Dvm, 0, 0, 100, 150) || shot(AppKind::Dvm).is_some() {
        bad |= 1 << 6;
    }

    // bit 2: forget clears (and frees the slot for the count).
    capture(&screen, AppKind::Notes);
    forget(AppKind::Notes);
    if draw_card(&screen, AppKind::Notes, 0, 0, 100, 150) || shot(AppKind::Notes).is_some() {
        bad |= 1 << 2;
    }

    // bit 7: a black capture is a real snapshot.
    clear(0xff000000);
    capture(&screen, AppKind::Pet);
    if !draw_card(&screen, AppKind::Pet, 0, 0, 100, 150) || shot(AppKind::Pet).is_none() {
        bad |= 1 << 7;
    }

    bad
}

/// Test-only: the module's BSS cost in bytes (snapshot grid + keys + cursor +
/// rect), so the report does not have to read `nm`.
#[no_mangle]
pub extern "C" fn kimi_recents_thumb_bytes() -> u64 {
    let grid = (PIXELS * SLOTS * core::mem::size_of::<u32>()) as u64;
    let keys = (SLOTS * core::mem::size_of::<Option<AppKind>>()) as u64;
    let misc = (core::mem::size_of::<usize>() + core::mem::size_of::<[i64; 4]>()) as u64;
    grid + keys + misc
}