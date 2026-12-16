//! A real slippy map ??no browser, no webview.
//!
//! The screen is a Web-Mercator map whose basemap is satellite imagery
//! from Esri World Imagery (`.../World_Imagery/MapServer/tile/{z}/{y}/{x}`,
//! 256x256, no key). If an imagery tile fails (HTTP error or a non-PNG body)
//! that one tile falls back to the OpenStreetMap raster
//! (`https://tile.openstreetmap.org/{z}/{x}/{y}.png`), so Maps still shows a
//! usable map when imagery is blocked. Tiles are fetched through the libkimi
//! async fetch slots one at a time, so the UI thread never blocks on the
//! network, and the PNGs are decoded with the browser's image decoder.
//!
//! ## Memory
//!
//! Everything is static; there is no allocator in this OS. Byte cost:
//!
//! * `ENC` ??24 cached encoded tiles x 48 KiB = **1.125 MiB**. Only the encoded
//!   PNG is kept in the cache; a decoded 256x256 RGBA tile is 256 KiB, so
//!   keeping all 24 decoded would cost 6 MiB for no gain.
//! * `DEC` ??16 decoded tiles x 256 KiB = **4 MiB**, a small ring used for
//!   painting. A tile is decoded straight into its ring slot (no extra copy)
//!   the first time it is needed and the least recently painted slot is
//!   overwritten after that.
//! * `STORE` ??one `ImageStore` (16 MiB of BSS, the same arena the thumbnail
//!   loader keeps; pages are only touched while a decode runs) used as decode
//!   scratch.
//! * `MapApp` itself is a few hundred bytes; the download bookkeeping and the
//!   metadata tables are well under 1 KiB.
//!
//! So the app costs ~19.2 MiB of BSS and touches at most 1.125 MiB + 256 KiB of
//! it in the steady state.
//!
//! ## Scope
//!
//! This module is self-contained: [`MapApp`] owns all of the state and the
//! host wiring only has to call `poll`/`draw`/`tap`/`drag`/`busy`.
//!
//! Tile policy: both servers want sane behaviour, so requests stay few and
//! cached, imagery has a per-tile retry backoff, and a failing server is
//! demoted to the raster instead of being hammered. Esri's terms also require
//! the visible attribution this module paints in the bottom-right corner.

#![allow(static_mut_refs)]

use libkimi as k;

use crate::draw::Screen;
use crate::theme;
use crate::web::image;
use crate::web::ImageStore;

/// One tile edge, in screen pixels at integer zoom.
pub const TILE: i64 = 256;
/// Zoom range: the OSM tile scheme supports 0..=19; 3 is the useful floor.
pub const MIN_ZOOM: u8 = 3;
pub const MAX_ZOOM: u8 = 19;

/// Encoded-tile cache slots.
// Encoded tiles kept. Must hold *two* zoom levels' worth of view: the first
// draw of a zoom change still has the previous zoom's tiles in the cache, and
// a 480x853 viewport needs up to ~12 tiles per level, so a cache of 24 meant
// the oldest tiles of the new level were evicted again as soon as they were
// stored. `busy()` then saw them as missing and re-requested them, which is
// exactly the "three corner tiles hammered for ever" storm seen on the device
// (27 distinct tiles had been fetched, 24 fit, 3 could never stay). 48 covers
// the live set plus a full previous zoom level.
const CACHE: usize = 48;
/// Refuse anything bigger than this (a 256x256 PNG is 5-25 KiB in practice).
const TILE_BYTES: usize = 48 * 1024;
/// Decoded tiles kept for painting.
const RING: usize = 16;
const TILE_PX: usize = (TILE as usize) * (TILE as usize);
/// Fetch slots 0..=3 exist; 0..=2 are the browser's, so this module prefers 3.
/// A slot becomes reusable as soon as its transfer is no longer running (the
/// host never clears the done/error state, so it must not be read as "owned").
const SLOTS: usize = 4;
const SLOT_ORDER: [usize; SLOTS] = [3, 2, 1, 0];
/// How long a download may take before its slot is considered wedged. This is
/// wall-clock seconds on purpose: the shell repaints the map as fast as it can
/// while `busy()` is true (thousands of polls a second), so a patience counted
/// in polls would expire in a few milliseconds and restart the transfer before
/// it could ever finish ??which then kept `busy()` true forever.
const DL_TIMEOUT_S: u64 = 20;
/// Fallback patience when the host clock is unavailable (headless harness).
const DL_PATIENCE: u16 = 300;
const RETRY_BASE: u16 = 40;
const RETRY_MAX: u16 = 480;
/// How many requests may start in one `poll` (politeness).
const START_PER_POLL: usize = 2;
/// Decodes per frame. One tile is ~5-10 ms of PNG/JPEG work, and the shell
/// paints only while the app is busy, so two decodes in a frame may hold the
/// frame past an animation step. One decode plus a small time budget keeps
/// eases and glides moving while tiles stream in behind them.
const DECODE_PER_FRAME: usize = 1;
/// Wall-clock budget for decode work in one frame, when the clock works. One
/// decode normally fits; this stops a pathologically slow decoder from
/// stalling the frame even that once.
const DECODE_BUDGET_MS: u64 = 3;
/// A held finger with no movement for this long reloads the visible tiles.
const LONG_PRESS_MS: u64 = 600;
/// After this many frames with a mandatory (visible) tile still missing, stop
/// waiting for the previous level's pixels and fall back to placeholders, so a
/// tile that never arrives cannot pin stale imagery on screen.
const PENDING_ROUNDS_MAX: u8 = 2;
/// After this many failures a tile stops asking for repaints and stops being
/// requested at all, so a tile that cannot be stored cannot hammer the server.
const MAX_FAILS: u8 = 4;
/// Double-tap window, wall clock (the shell repaints on demand).
const DOUBLE_TAP_MS: u64 = 300;

const TMP: [&str; SLOTS] = [
    "/disk/tmp/map0.png",
    "/disk/tmp/map1.png",
    "/disk/tmp/map2.png",
    "/disk/tmp/map3.png",
];

const E7: f64 = 10_000_000.0;
const MAX_LAT: f64 = 85.051_128_78;

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct TileEnt {
    /// `z|x|y` packed by [`tile_key`]; 0 means "slot empty".
    key: u64,
    len: u32,
    fails: u8,
    /// Frames until a failed tile may be tried again.
    retry: u16,
    /// `Src as u8`: 0 = Esri imagery, 1 = OSM fallback. A tile starts on Esri
    /// and switches to OSM after one failed imagery request.
    src: u8,
}

const EMPTY_ENT: TileEnt = TileEnt {
    key: 0,
    len: 0,
    fails: 0,
    retry: 0,
    src: 0,
};

static mut ENC: [[u8; TILE_BYTES]; CACHE] = [[0; TILE_BYTES]; CACHE];
static mut META: [TileEnt; CACHE] = [EMPTY_ENT; CACHE];

#[derive(Clone, Copy)]
struct Dl {
    key: u64,
    slot: usize,
    waited: u16,
    /// Epoch seconds when the transfer started (0 = clock unavailable).
    started: u64,
    active: bool,
    src: u8,
}

const IDLE_DL: Dl = Dl {
    key: 0,
    slot: 0,
    waited: 0,
    started: 0,
    active: false,
    src: 0,
};

static mut DL: [Dl; SLOTS] = [IDLE_DL; SLOTS];

/// Is download slot state `state` (the third word of the progress triple) still
/// in flight? The host leaves a finished transfer at 2 (done) or 3 (error); 0 is
/// idle. Only 1 means a request is running right now and the slot is taken.
fn slot_running(state: u64) -> bool {
    state == 1
}

/// Decode scratch. 16 MiB of BSS, exactly like `hub::thumbs` ??pages are only
/// touched while a tile decode runs and the store is cleared afterwards.
static mut STORE: ImageStore = ImageStore::EMPTY;
/// Decoded tiles, keyed by [`tile_key`]; `key == 0` means the slot is unused.
static mut DEC: [[u32; TILE_PX]; RING] = [[0; TILE_PX]; RING];
static mut DEC_KEY: [u64; RING] = [0; RING];
static mut DEC_USE: [u32; RING] = [0; RING];
static mut USE: u32 = 0;
/// Encoded bytes of one tile, used to hand the cache entry to the decoder.
static mut DL_BUF: [u8; TILE_BYTES] = [0; TILE_BYTES];

fn tile_key(z: u8, x: i64, y: i64) -> u64 {
    (((z as u64) + 1) << 40) | (((x as u64) & 0x000f_ffff) << 20) | ((y as u64) & 0x000f_ffff)
}

fn key_z(key: u64) -> u8 {
    (((key >> 40) & 0x1f) as u8).saturating_sub(1)
}

fn key_x(key: u64) -> i64 {
    ((key >> 20) & 0x000f_ffff) as i64
}

fn key_y(key: u64) -> i64 {
    (key & 0x000f_ffff) as i64
}

// ---------------------------------------------------------------------------
// No-libm maths
// ---------------------------------------------------------------------------
//
// `core` has no `ln`/`tan`/`atan`, and this OS has no libm in userland, so the
// handful of transcendental functions Web-Mercator needs are implemented here
// with plain `f64` arithmetic. Accuracy is ~1e-12, far more than a 256 px tile
// can show.

const PI: f64 = core::f64::consts::PI;
const LN2: f64 = 0.693_147_180_559_945_3;

fn f_abs(x: f64) -> f64 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

fn f_floor(x: f64) -> f64 {
    let t = x as i64 as f64;
    if t > x {
        t - 1.0
    } else {
        t
    }
}

fn f_round(x: f64) -> f64 {
    f_floor(x + 0.5)
}

fn f_ldexp(x: f64, e: i64) -> f64 {
    if x == 0.0 {
        return 0.0;
    }
    let e = e.clamp(-1022, 1023);
    x * f64::from_bits(((1023 + e) as u64) << 52)
}

/// Natural logarithm: normalise to `m in [1,2)`, then the `atanh` series.
fn f_ln(x: f64) -> f64 {
    if x <= 0.0 {
        return -1.0e9;
    }
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    let z = (m - 1.0) / (m + 1.0);
    let z2 = z * z;
    let mut term = z;
    let mut sum = 0.0;
    let mut n = 1.0;
    while n < 45.0 {
        sum += term / n;
        term *= z2;
        n += 2.0;
        if f_abs(term) < 1e-19 {
            break;
        }
    }
    2.0 * sum + (e as f64) * LN2
}

/// `e^x` by range reduction to `|r| <= ln2/2` plus a Taylor series.
fn f_exp(x: f64) -> f64 {
    let x = x.clamp(-700.0, 700.0);
    let k = f_round(x / LN2);
    let r = x - k * LN2;
    let mut term = 1.0;
    let mut sum = 1.0;
    let mut n = 1.0;
    while n < 40.0 {
        term *= r / n;
        sum += term;
        n += 1.0;
        if f_abs(term) < 1e-18 * f_abs(sum) {
            break;
        }
    }
    f_ldexp(sum, k as i64)
}

fn f_sinh(x: f64) -> f64 {
    let a = f_exp(x);
    let b = f_exp(-x);
    (a - b) * 0.5
}

/// sin and cos together, quadrant reduced to `[-pi/4, pi/4]`.
fn f_sincos(x: f64) -> (f64, f64) {
    let two_pi = 2.0 * PI;
    let mut r = x - f_floor(x / two_pi) * two_pi;
    let half = PI * 0.5;
    let q = f_round(r / half) as i64;
    r -= (q as f64) * half;
    // Taylor on the reduced angle.
    let r2 = r * r;
    let mut s = r;
    let mut c = 1.0;
    let mut ts = r;
    let mut tc = 1.0;
    let mut n = 1.0;
    while n < 12.0 {
        ts *= -r2 / ((2.0 * n) * (2.0 * n + 1.0));
        tc *= -r2 / ((2.0 * n - 1.0) * (2.0 * n));
        s += ts;
        c += tc;
        n += 1.0;
    }
    match q.rem_euclid(4) {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

#[allow(dead_code)]
fn f_sin(x: f64) -> f64 {
    f_sincos(x).0
}

#[allow(dead_code)]
fn f_cos(x: f64) -> f64 {
    f_sincos(x).1
}

fn f_tan(x: f64) -> f64 {
    let (s, c) = f_sincos(x);
    if f_abs(c) < 1e-12 {
        if s >= 0.0 {
            1.0e9
        } else {
            -1.0e9
        }
    } else {
        s / c
    }
}

/// `atan` with the usual reciprocal and `pi/4` reductions, then a series on
/// `|v| <= 1/3`.
fn f_atan(x: f64) -> f64 {
    let neg = x < 0.0;
    let mut v = f_abs(x);
    let mut invert = false;
    if v > 1.0 {
        v = 1.0 / v;
        invert = true;
    }
    let mut add = 0.0;
    if v > 0.5 {
        v = (v - 1.0) / (v + 1.0);
        add = PI * 0.25;
    }
    let v2 = v * v;
    let mut term = v;
    let mut sum = 0.0;
    let mut n = 1.0;
    let mut sign = 1.0;
    while n < 60.0 {
        sum += sign * term / n;
        term *= v2;
        sign = -sign;
        n += 2.0;
        if f_abs(term) < 1e-20 {
            break;
        }
    }
    let mut a = add + sum;
    if invert {
        a = PI * 0.5 - a;
    }
    if neg {
        -a
    } else {
        a
    }
}

// ---------------------------------------------------------------------------
// Web-Mercator
// ---------------------------------------------------------------------------

/// Pixels across the whole world at `z` (`256 * 2^z`).
pub fn world_size(z: u8) -> f64 {
    (TILE as f64) * ((1u64 << (z.min(MAX_ZOOM) as u64)) as f64)
}

/// World pixel X for a longitude in degrees.
pub fn lon_to_world(lon: f64, z: u8) -> f64 {
    (lon + 180.0) / 360.0 * world_size(z)
}

/// World pixel Y for a latitude in degrees.
pub fn lat_to_world(lat: f64, z: u8) -> f64 {
    let lat = lat.clamp(-MAX_LAT, MAX_LAT);
    let r = lat * PI / 180.0;
    let t = f_tan(PI * 0.25 + r * 0.5);
    let y = (1.0 - f_ln(t) / PI) * 0.5;
    y * world_size(z)
}

pub fn world_to_lon(x: f64, z: u8) -> f64 {
    x / world_size(z) * 360.0 - 180.0
}

pub fn world_to_lat(y: f64, z: u8) -> f64 {
    let n = PI * (1.0 - 2.0 * y / world_size(z));
    f_atan(f_sinh(n)) * 180.0 / PI
}

/// Tile indices covering the view, row-major.
#[derive(Clone, Copy)]
struct Visible {
    tx0: i64,
    ty0: i64,
    tx1: i64,
    ty1: i64,
    /// Left edge of the view in world pixels.
    left: f64,
    top: f64,
}

// ---------------------------------------------------------------------------
// URLs
// ---------------------------------------------------------------------------

fn write_u64(buf: &mut [u8], at: &mut usize, mut v: u64) {
    let mut tmp = [0u8; 20];
    let mut n = 0;
    loop {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
        if v == 0 {
            break;
        }
    }
    while n > 0 {
        n -= 1;
        if *at < buf.len() {
            buf[*at] = tmp[n];
            *at += 1;
        }
    }
}

fn write_str(buf: &mut [u8], at: &mut usize, s: &[u8]) {
    for &b in s {
        if *at < buf.len() {
            buf[*at] = b;
            *at += 1;
        }
    }
}

/// Which tile server a request goes to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Src {
    /// Satellite imagery (Esri World Imagery). Index order is
    /// `{z}/{y}/{x}`, unlike the OSM scheme.
    Esri,
    /// The OSM raster map, used as a fallback when the imagery request fails
    /// (an HTTP error or a non-PNG body) so the app still shows a usable map.
    Osm,
}

/// Build a tile URL for `src`. Esri World Imagery is the default basemap: it
/// has worldwide satellite imagery with no key and path-style tiles.
fn tile_url(src: Src, z: u8, x: i64, y: i64, buf: &mut [u8; 128]) -> &str {
    let mut at = 0;
    match src {
        Src::Esri => {
            write_str(
                buf,
                &mut at,
                b"https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/",
            );
            write_u64(buf, &mut at, z as u64);
            write_str(buf, &mut at, b"/");
            write_u64(buf, &mut at, y as u64);
            write_str(buf, &mut at, b"/");
            write_u64(buf, &mut at, x as u64);
        }
        Src::Osm => {
            write_str(buf, &mut at, b"https://tile.openstreetmap.org/");
            write_u64(buf, &mut at, z as u64);
            write_str(buf, &mut at, b"/");
            write_u64(buf, &mut at, x as u64);
            write_str(buf, &mut at, b"/");
            write_u64(buf, &mut at, y as u64);
            write_str(buf, &mut at, b".png");
        }
    }
    core::str::from_utf8(&buf[..at]).unwrap_or("")
}

// ---------------------------------------------------------------------------
// Cache / decode helpers
// ---------------------------------------------------------------------------

fn cache_slot(key: u64) -> Option<usize> {
    unsafe {
        for i in 0..CACHE {
            if META[i].key == key && META[i].len > 0 {
                return Some(i);
            }
        }
        None
    }
}

/// Has this tile been given up on? True once it burned its retry budget
/// without ever producing a cache entry, so the painter can show a hatch
/// instead of a loading placeholder (a permanently missing tile must not look
/// like a slow one).
fn tile_given_up(key: u64) -> bool {
    unsafe {
        for i in 0..CACHE {
            if META[i].key == key {
                return META[i].len == 0 && META[i].fails >= MAX_FAILS;
            }
        }
        false
    }
}

/// Which server a tile prefers right now. Tiles default to the imagery
/// basemap and switch to the OSM raster after one failed imagery request.
fn tile_src(key: u64) -> Src {
    unsafe {
        for i in 0..CACHE {
            if META[i].key == key {
                return if META[i].src == 1 { Src::Osm } else { Src::Esri };
            }
        }
    }
    Src::Esri
}

/// Record that `key` must be fetched from `src` next time.
fn set_tile_src(key: u64, src: Src) {
    unsafe {
        for i in 0..CACHE {
            if META[i].key == key {
                META[i].src = src as u8;
                META[i].fails = 0;
                META[i].retry = RETRY_BASE;
                return;
            }
        }
        let idx = cache_victim();
        META[idx] = TileEnt {
            key,
            len: 0,
            fails: 0,
            retry: RETRY_BASE,
            src: src as u8,
        };
    }
}

/// Should a tile be put in the request queue this poll? Kept as a plain
/// function so the "no request storm" rules are testable without a network.
fn wants_tile(have: bool, inflight: bool, retry: u16, fails: u8) -> bool {
    !have && !inflight && retry == 0 && fails < MAX_FAILS
}

/// Reserve a cache slot: the LRU one that is not currently downloading.
fn cache_victim() -> usize {
    unsafe {
        for i in 0..CACHE {
            if META[i].key == 0 {
                return i;
            }
        }
        let mut best = 0;
        let mut best_stamp = u32::MAX;
        let mut best_score = u32::MAX;
        for i in 0..CACHE {
            let busy = DL.iter().any(|d| d.active && d.key == META[i].key);
            if busy {
                continue;
            }
            let score = if META[i].fails > 0 { 1_000 } else { 0 } + META[i].retry as u32;
            if META[i].key == 0 || score < best_score {
                best = i;
                best_score = score;
                best_stamp = USE;
            }
        }
        let _ = best_stamp;
        best
    }
}

/// Ring lookup without touching the LRU clock (used by [`MapApp::busy`], which
/// the host may call several times per frame).
fn decoded_has(key: u64) -> bool {
    unsafe {
        for i in 0..RING {
            if DEC_KEY[i] == key {
                return true;
            }
        }
        false
    }
}

fn decoded_slot(key: u64) -> Option<usize> {
    unsafe {
        for i in 0..RING {
            if DEC_KEY[i] == key {
                DEC_USE[i] = USE;
                return Some(i);
            }
        }
        None
    }
}

/// Decode `enc` straight into a ring slot (used by draw, budgeted).
fn decode_into_ring(key: u64, enc: &[u8]) -> Option<usize> {
    unsafe {
        let mut target = RING;
        for i in 0..RING {
            if DEC_KEY[i] == key {
                target = i;
                break;
            }
            if DEC_KEY[i] == 0 {
                target = i;
                break;
            }
        }
        if target == RING {
            let mut oldest = 0;
            for i in 1..RING {
                if DEC_USE[i] < DEC_USE[oldest] {
                    oldest = i;
                }
            }
            target = oldest;
        }
        let slot = core::ptr::addr_of_mut!(DEC[target]) as *mut u32;
        let out = core::slice::from_raw_parts_mut(slot, TILE_PX);
        let store = &mut *core::ptr::addr_of_mut!(STORE);
        if !image::decode_downsampled(enc, store, out, TILE as usize, TILE as usize) {
            return None;
        }
        DEC_KEY[target] = key;
        DEC_USE[target] = USE;
        USE = USE.wrapping_add(1);
        Some(target)
    }
}

// ---------------------------------------------------------------------------
// The app
// ---------------------------------------------------------------------------

/// Wall-clock duration of the double-tap / button zoom animation. A frame
/// count was wrong on device: the shell repaints as fast as it can (and much
/// slower than 60 Hz while tiles load), so "8 frames" was uneven and faster
/// than intended. `busy()` keeps the repaint loop alive for exactly this long.
const ZOOM_ANIM_MS: u32 = 180;
/// How long the zoom percentage chip stays up after the last zoom input. It
/// fades over the final quarter second instead of popping out.
const ZOOM_CHIP_MS: u32 = 1500;
/// Extra busy time after a timed overlay stops being drawn. The shell paints
/// while the app says it is busy; if busy went false at the same instant the
/// overlay expired, the last painted frame would still contain it and nothing
/// would repaint it away.
const OVERLAY_ERASE_MS: u32 = 250;
const ZOOM_CHIP_FADE_MS: u32 = 250;
/// How long the pin's coordinate label stays up after the pin is dropped.
const PIN_CARD_MS: u32 = 2500;
/// Percent of pinch scale per integer zoom step. A pinch that accumulates 25 %
/// of scale goes up one level, and the remainder keeps the layer scaled under
/// the fingers so the zoom reads as continuous.
const PINCH_STEP_PCT: i32 = 25;
/// Frames without a pinch event after which the pinch scale relaxes to 1.0.
/// A finger lift ends a pinch once no pinch event has arrived for this long
/// (wall clock; the host stops sending them when the second finger lifts).
const PINCH_SETTLE_MS: u64 = 200;
/// A gap longer than this in wall clock ends a pinch gesture. Frame counting
/// cannot do that job: the zoom animation keeps the repaint loop running at
/// hundreds of frames a second, so a finger held still would look like a new
/// gesture between any two events and each event would apply its steps again.
const PINCH_GESTURE_MS: u64 = 250;
/// Frames the recentre chip glides the view back to the fix over.
const GLIDE_FRAMES: u8 = 10;
/// Wall-clock settle for the residual pinch scale (replaces the frame count).
const SCALE_SETTLE_MS: u32 = 120;


/// A recentre animation: the view eases from the current centre to the
/// fix/pin instead of jumping.
#[derive(Clone, Copy)]
struct Glide {
    from: (i64, i64),
    to: (i64, i64),
    /// Frames elapsed.
    t: u8,
}

/// Self-contained slippy map. Host wiring: `new`, then per frame `poll` and
/// `draw`, plus `tap`/`drag`/`pinch` and `busy` to keep repainting while tiles
/// load.

pub struct MapApp {
    /// Latitude in 1e-7 degrees (fixed point keeps the struct `Copy`-cheap).
    lat7: i64,
    /// Longitude in 1e-7 degrees.
    lon7: i64,
    /// Legacy centre in 1e-4 degrees, as the app's `impl Maps` in apps.rs
    /// reads and writes it. `poll` adopts it when it changes.
    pub has_fix: bool,
    pub lat: i64,
    pub lon: i64,
    /// The legacy mirror as this app last wrote it. `poll` adopts `lat`/`lon`
    /// only when they differ from this, so a host write is applied once while
    /// our own truncated mirror copy never undoes a pan.
    mirror_lat: i64,
    mirror_lon: i64,
    /// True while the view follows the OS fix. A pan turns following off so the
    /// per-frame `set_location` call cannot drag the map back to the fix.
    follow: bool,
    pub accuracy: i64,
    /// One-line status, same shape as the old `Maps` struct.
    pub status: [u8; 64],
    pub status_len: usize,
    zoom: u8,
    /// View centre in world pixels at `zoom` (sub-pixel, so drag stays smooth).
    cx: f64,
    cy: f64,
    /// Inertia velocity, world pixels per frame.
    vx: f64,
    vy: f64,
    /// Pinned point, 1e-7 degrees.
    pin: Option<(i64, i64)>,
    /// Last known location (recentre target), 1e-7 degrees.
    home: Option<(i64, i64)>,
    /// Content rect from the last draw, and the control rects painted in it.
    area: (i64, i64, i64, i64),
    btn_zoom_in: (i64, i64, i64, i64),
    btn_zoom_out: (i64, i64, i64, i64),
    btn_recentre: (i64, i64, i64, i64),
    /// Frame counter (advanced by `poll`).
    frame: u32,
    /// Render scale for pinch and zoom animation (1.0 = steady), applied around
    /// `scale_anchor`, so zoom happens under the fingers rather than snapping.
    scale_from: f64,
    /// Nonzero while the zoom-scale animation is running.
    scale_t: u8,
    /// Animation duration and start, wall clock. Frames cannot time this: the
    /// shell repaints as fast as it can, which is nowhere near 60 Hz under
    /// tile loading, so 8 frames was both too fast and uneven.
    scale_ms: u64,
    scale_start: u64,
    scale_anchor: (i64, i64),
    /// Wall clock of the last zoom change, for the fading percentage chip.
    zoom_ms: u64,
    /// Wall clock when the current pin was dropped, for its fading label.
    pin_card_ms: u64,
    /// Pinch accumulation in percent inside one integer zoom step and the
    /// number of zoom steps already applied within the current gesture (the
    /// host reports the cumulative scale change since the fingers went down,
    /// so steps are applied against that total, never re-accumulated).
    pinch_acc: i32,
    pinch_applied: i32,
    /// Recentre glide from the current centre to the fix/pin.
    glide: Option<Glide>,
    /// Last tap, for double-tap detection: wall clock (ms) because the shell
    /// repaints on demand, so frame counts are not a reliable time base.
    tap_ms: u64,
    tap_pos: (i64, i64),
    /// Wall clock of the last pinch event. The host synthesises a single-finger
    /// click at the lift point when a pinch ends, so taps that arrive inside
    /// `DOUBLE_TAP_MS` of a pinch belong to the gesture and must be dropped.
    pinch_ms: u64,
    /// Wall clock when the current touch went down (`stop_motion` is called on
    /// touch-down by the shell) and whether it moved since. Together these tell
    /// a long-press (reload) from a tap (drop pin).
    press_ms: u64,
    press_moved: bool,
    /// Consecutive draw passes that still had a mandatory (visible) tile
    /// missing. Counts up while the current level cannot be completed and is
    /// reset as soon as every visible tile draws from real pixels.
    pending_rounds: u8,
    /// Rect of the "(c) OpenStreetMap" chip, recorded by `draw_overlays` so a tap
    /// can hit-test it without recomputing the text width.
    attr_rect: (i64, i64, i64, i64),
    /// Counters for the host probe (long-press reloads and copyright taps).
    reloads: u32,
    osm_opens: u32,
    /// `true` once a tile load has been attempted, so `busy` can stop asking
    /// for repaints when the network is simply unavailable.
    had_activity: bool,
}

#[allow(dead_code)]
impl MapApp {
    /// Default view: London at z13 (a dense city, so tiles are interesting).
    pub fn new() -> Self {
        let mut app = MapApp {
            lat7: 515_074_000,
            lon7: -1_278_000,
            has_fix: false,
            lat: 515_074,
            lon: -1_278,
            mirror_lat: 515_074,
            mirror_lon: -1_278,
            follow: true,
            accuracy: 0,
            status: [0u8; 64],
            status_len: 0,
            zoom: 13,
            cx: 0.0,
            cy: 0.0,
            vx: 0.0,
            vy: 0.0,
            pin: None,
            home: None,
            area: (0, 0, 0, 0),
            btn_zoom_in: (0, 0, 0, 0),
            btn_zoom_out: (0, 0, 0, 0),
            btn_recentre: (0, 0, 0, 0),
            frame: 0,
            scale_from: 1.0,
            scale_t: 0,
            scale_ms: 0,
            scale_start: 0,
            scale_anchor: (0, 0),
            zoom_ms: 0,
            pin_card_ms: 0,
            pinch_acc: 0,
            pinch_applied: 0,
            glide: None,
            tap_ms: 0,
            tap_pos: (0, 0),
            pinch_ms: 0,
            press_ms: 0,
            press_moved: false,
            pending_rounds: 0,
            attr_rect: (0, 0, 0, 0),
            reloads: 0,
            osm_opens: 0,
            had_activity: false,
        };
        app.set_center_latlon(app.lat7, app.lon7);
        app
    }

    /// Wire the OS location fix in: recentre target and (if the view was never
    /// moved) the initial centre too.
    pub fn set_location(&mut self, lat7: i64, lon7: i64) {
        let lat7 = lat7.clamp(-900_000_000, 900_000_000);
        let lon7 = norm_lon7(lon7);
        let first = !self.has_fix;
        self.has_fix = true;
        self.lat = lat7 / 1000;
        self.lon = lon7 / 1000;
        self.mirror_lat = self.lat;
        self.mirror_lon = self.lon;
        self.home = Some((lat7, lon7));
        // The shell re-sends the same fix every frame. Only move the view while
        // the user is "following" it; a pan turns following off (??turns it
        // back on), or the fix would snap the map back on every frame and no
        // pan could ever stick.
        if first || self.follow {
            self.set_center_latlon(lat7, lon7);
        }
    }

    pub fn has_home(&self) -> bool {
        self.home.is_some()
    }

    /// Current centre in 1e-7 degrees.
    pub fn center(&self) -> (i64, i64) {
        (self.lat7, self.lon7)
    }

    pub fn zoom(&self) -> u8 {
        self.zoom
    }

    pub fn set_zoom(&mut self, z: u8) {
        let z = z.clamp(MIN_ZOOM, MAX_ZOOM);
        if z == self.zoom {
            return;
        }
        let (lat, lon) = self.center_deg();
        self.zoom = z;
        self.set_center_deg(lat, lon);
        self.vx = 0.0;
        self.vy = 0.0;
    }

    /// Change zoom while keeping the geography under `anchor` fixed on screen.
    /// This is what makes a double tap zoom *at the tapped point* (a pinch
    /// around the fingers) instead of at the view centre, and it starts the
    /// scale animation so the layer grows/shrinks into place.
    fn zoom_at(&mut self, z: u8, anchor: (i64, i64)) {
        let z = z.clamp(MIN_ZOOM, MAX_ZOOM);
        let old = self.zoom;
        if z == old {
            return;
        }
        // Where the layer is on screen *right now*: a button press during an
        // ease must continue from the rendered size, not restart from 1.0 or
        // from the previous step's start (that compounded two animations).
        let cur_scale = self.render_scale().0;
        let (ax, ay, aw, ah) = self.area;
        if aw > 0 && ah > 0 {
            // Geographic point under the anchor, before the zoom changes.
            let wx = self.cx - aw as f64 * 0.5 + (anchor.0 - ax) as f64;
            let wy = self.cy - ah as f64 * 0.5 + (anchor.1 - ay) as f64;
            let lat = world_to_lat(wy, old);
            let lon = world_to_lon(wx, old);
            self.zoom = z;
            self.set_center_latlon((lat * E7) as i64, (norm_lon(lon) * E7) as i64);
            // Put the anchor back where it was under the new scale.
            let wz = world_size(z);
            let nwx = lon_to_world(norm_lon(lon), z);
            let nwy = lat_to_world(lat, z).clamp(0.0, wz);
            self.cx = wrap_x(nwx + aw as f64 * 0.5 - (anchor.0 - ax) as f64, wz);
            self.cy = (nwy + ah as f64 * 0.5 - (anchor.1 - ay) as f64).clamp(0.0, wz);
            self.sync_latlon();
        } else {
            let (lat, lon) = self.center_deg();
            self.zoom = z;
            self.set_center_deg(lat, lon);
        }
        // 2^(old-z): zooming in starts small and grows to 1.0, zooming out
        // starts large and shrinks, both around the anchor. Multiplying by the
        // currently rendered scale keeps a mid-ease press continuous.
        let delta = old as i64 - z as i64;
        self.scale_from = cur_scale * f_ldexp(1.0, delta);
        self.scale_t = 1;
        let now = k::uptime_ms();
        self.scale_ms = ZOOM_ANIM_MS as u64;
        self.scale_start = now;
        self.zoom_ms = now;
        self.scale_anchor = anchor;
        self.pinch_acc = 0;
        self.pinch_applied = 0;
        self.pinch_ms = 0;
        // Zooming at a point is looking around, not following a moving fix.
        self.follow = false;
        self.vx = 0.0;
        self.vy = 0.0;
        // A double tap while inertia or a recentre glide is running zooms at
        // the tapped point; the old motion must not keep moving the world under
        // the animation.
        self.glide = None;
        // A new level starts its "young" clock: the first couple of draw passes
        // may borrow the previous level's pixels for tiles still in flight.
        self.pending_rounds = 0;
    }

    /// Two-finger pinch step from the host shell. `delta_pct` is the **total**
    /// scale change since the fingers went down (the shell divides the current
    /// finger spread by the spread at the start of the gesture and scales it by
    /// 100, then passes that on every event), and `(cx, cy)` is the midpoint of
    /// the fingers on screen.
    ///
    /// Because the input is cumulative, this must not accumulate it again: the
    /// number of whole steps owed by the gesture is `delta_pct / 25`, and only
    /// the *difference* from the steps already applied becomes a zoom step.
    /// The leftover percent keeps the current tile layer scaled around the
    /// fingers, so the map animates under the gesture instead of snapping.
    pub fn pinch(&mut self, delta_pct: i64, cx: i64, cy: i64) {
        let (ax, ay, aw, ah) = self.area;
        if aw <= 0 || ah <= 0 {
            return;
        }
        let now = k::uptime_ms();
        // A new gesture is detected from the *input*, not from wall clock: the
        // shell's `delta_pct` is cumulative since the fingers went down and
        // restarts at 0, so a zero (or a value that went backwards) means the
        // previous gesture ended. A timed gap cannot decide this: injected or
        // busy-loop events arrive 200 ms+ apart inside ONE gesture, and letting
        // the gap reset the step count made every event re-apply its steps
        // (one spread still climbed a level every ~600 ms).
        let d = delta_pct.clamp(-600, 600) as i32;
        if d == 0 || d < self.pinch_applied.saturating_mul(PINCH_STEP_PCT) {
            self.pinch_applied = 0;
        }
        self.pinch_ms = now;
        self.zoom_ms = now;
        // Clamp the midpoint into the map so a finger drifting over the chrome
        // cannot scale from outside the view.
        let px = cx.clamp(ax, ax + aw - 1);
        let py = cy.clamp(ay, ay + ah - 1);
        self.scale_anchor = (px, py);
        self.scale_t = 0;
        let want = d / PINCH_STEP_PCT;
        let mut applied = self.pinch_applied;
        while applied < want {
            self.zoom_at(self.zoom.saturating_add(1), (px, py));
            applied += 1;
            // zoom_at resets the pinch bookkeeping; the gesture continues and
            // the residual delta keeps the layer scaled under the fingers.
            self.scale_t = 0;
            self.scale_anchor = (px, py);
        }
        while applied > want {
            self.zoom_at(self.zoom.saturating_sub(1), (px, py));
            applied -= 1;
            self.scale_t = 0;
            self.scale_anchor = (px, py);
        }
        // `zoom_at` ends the gesture bookkeeping; a step is still part of the
        // same gesture, so stamp it after the loop and keep the step count.
        self.pinch_ms = now;
        self.pinch_applied = applied;
        self.pinch_acc = (d - applied * PINCH_STEP_PCT).clamp(-24, 24);
    }

    /// True while the pinch layer is still scaled away from 1.0.
    fn pinch_active(&self) -> bool {
        self.pinch_ms != 0
            && self.pinch_acc != 0
            && k::uptime_ms().saturating_sub(self.pinch_ms) < PINCH_SETTLE_MS
    }

    /// Render scale and the point it is applied around. 1.0 = no scaling.
    fn render_scale(&self) -> (f64, (i64, i64)) {
        if self.scale_t > 0 && self.scale_ms > 0 {
            // Wall clock, not frames: the shell repaints far slower than 60 Hz
            // while tiles stream in, so a frame count made the animation both
            // faster than intended and uneven.
            let elapsed = k::uptime_ms().saturating_sub(self.scale_start);
            let t = (elapsed as f64 / self.scale_ms as f64).min(1.0);
            // smoothstep: slow start, slow end, no visible snap at either edge.
            let k = t * t * (3.0 - 2.0 * t);
            return (self.scale_from + (1.0 - self.scale_from) * k, self.scale_anchor);
        }
        if self.pinch_active() {
            let s = 1.0 + self.pinch_acc as f64 / 100.0;
            return (s.clamp(0.5, 2.0), self.scale_anchor);
        }
        (1.0, self.scale_anchor)
    }

    /// Magnification as a percentage of the zoom the map opens at (level 13):
    /// 100 % at z13, 200 % at z14, 50 % at z12. This is the *target* scale, not
    /// the animating one: the shell repaints on app-busy polls, so a frame taken
    /// mid-ease could show an arbitrary in-between value and then the next frame
    /// (after the window) would not show the chip at all. Reporting the level's
    /// own magnification makes the number deterministic on every frame.
    fn zoom_pct(&self) -> i64 {
        let base = f_ldexp(1.0, self.zoom as i64 - 13);
        f_round(base * 100.0).clamp(0.0, 9999.0) as i64
    }

    /// True while an animation wants frames: zoom scale, pinch settle, or the
    /// recentre glide. `busy` folds this in so the shell keeps repainting.
    fn animating(&self) -> bool {
        // `vx`/`vy` matter: a lift leaves velocity behind and the shell only
        // repaints while the app says it is busy, so without this the glide
        // never gets a frame to spend.
        (self.scale_t > 0 && k::uptime_ms().saturating_sub(self.scale_start) < self.scale_ms)
            || self.glide.is_some()
            || self.vx != 0.0
            || self.vy != 0.0
            || self.pinch_active()
            // The percentage chip and the pin label are time-limited overlays.
            // Without this the shell stops repainting the moment the zoom
            // animation ends, so the chip would freeze on screen for ever
            // instead of fading after 1.5 s. Ask for a few extra frames past
            // the window as well: the shell paints *while* busy and stops when
            // busy goes false, so the frame that removes the overlay has to
            // happen before the last busy frame, not after it.
            || (self.zoom_ms != 0
                && k::uptime_ms().saturating_sub(self.zoom_ms)
                    < ZOOM_CHIP_MS as u64 + OVERLAY_ERASE_MS as u64)
            || (self.pin_card_ms != 0
                && k::uptime_ms().saturating_sub(self.pin_card_ms)
                    < PIN_CARD_MS as u64 + OVERLAY_ERASE_MS as u64)
    }

    /// Ease the view back to the fix (or the pin) over `GLIDE_FRAMES` frames.
    /// Called by the recentre chip; `recentre` stays instant for callers that
    /// want it (tests, and the OS re-centring on a fresh fix).
    fn glide_home(&mut self) {
        if let Some((lat, lon)) = self.home.or(self.pin) {
            self.glide = Some(Glide {
                from: (self.lat7, self.lon7),
                to: (lat, lon),
                t: 0,
            });
            self.vx = 0.0;
            self.vy = 0.0;
        }
    }

    fn step_glide(&mut self) {
        let Some(g) = self.glide else { return };
        let t = (g.t as f64 / GLIDE_FRAMES as f64).min(1.0);
        // smoothstep so the chip's recentre starts and stops softly.
        let k = t * t * (3.0 - 2.0 * t);
        let lat = g.from.0 as f64 + (g.to.0 as f64 - g.from.0 as f64) * k;
        let lon = g.from.1 as f64 + (g.to.1 as f64 - g.from.1 as f64) * k;
        self.set_center_latlon(lat as i64, lon as i64);
        if g.t + 1 >= GLIDE_FRAMES {
            self.set_center_latlon(g.to.0, g.to.1);
            self.glide = None;
        } else {
            self.glide = Some(Glide { t: g.t + 1, ..g });
        }
    }

    /// True while the map still has work to do: a tile request in flight, or a
    /// visible tile that is neither cached nor given up on. The host keeps
    /// repainting while this is true, which is what fills the view in with no
    /// input. Tiles that keep failing stop counting after `MAX_FAILS`, so a
    /// blocked CDN cannot pin the redraw loop at full rate.
    pub fn busy(&self) -> bool {
        if self.animating() {
            return true;
        }
        unsafe {
            if DL.iter().any(|d| d.active) {
                return true;
            }
            let Some(v) = self.visible() else { return false };
            let tiles = 1i64 << self.zoom;
            let mut pending = false;
            self.for_each_visible(&v, |tx, ty| {
                if pending {
                    return;
                }
                let key = tile_key(self.zoom, tx.rem_euclid(tiles), ty);
                if decoded_has(key) {
                    return;
                }
                // Count failures so a tile that will never decode stops asking
                // for frames. Anything else ??not fetched, fetched, or cached
                // but not yet in the paint ring ??means the painter still owes
                // this tile a real image.
                let mut fails = 0u8;
                for i in 0..CACHE {
                    if META[i].key == key {
                        fails = META[i].fails;
                    }
                }
                if fails < MAX_FAILS {
                    pending = true;
                }
            });
            pending
        }
    }

    /// Recentre on the location fix, else on the pin.
    pub fn recentre(&mut self) {
        if let Some((lat, lon)) = self.home.or(self.pin) {
            self.set_center_latlon(lat, lon);
            self.vx = 0.0;
            self.vy = 0.0;
            self.follow = true;
        }
    }

    fn center_deg(&self) -> (f64, f64) {
        let z = self.zoom;
        (world_to_lat(self.cy, z), world_to_lon(self.cx, z))
    }

    fn set_center_latlon(&mut self, lat7: i64, lon7: i64) {
        let z = self.zoom;
        let lat = (lat7 as f64) / E7;
        let lon = (lon7 as f64) / E7;
        self.lat7 = lat7;
        self.lon7 = norm_lon7(lon7);
        // Keep the legacy 1e-4-degree mirror in step, or `poll`'s adoption of a
        // host-written centre would undo every pan/glide on the next frame.
        self.lat = self.lat7 / 1000;
        self.lon = self.lon7 / 1000;
        self.mirror_lat = self.lat;
        self.mirror_lon = self.lon;
        self.cx = lon_to_world(lon, z);
        self.cy = lat_to_world(lat, z).clamp(0.0, world_size(z));
    }

    fn set_center_deg(&mut self, lat: f64, lon: f64) {
        let lat = lat.clamp(-MAX_LAT, MAX_LAT);
        self.set_center_latlon((lat * E7) as i64, (norm_lon(lon) * E7) as i64);
    }

    /// Apply a pan in screen pixels: move the centre, and leave a little
    /// velocity for `step_inertia` to spend.
    fn pan(&mut self, dx: i64, dy: i64) {
        let n = world_size(self.zoom);
        self.cx = wrap_x(self.cx - dx as f64, n);
        self.cy = (self.cy - dy as f64).clamp(0.0, n);
        self.follow = false;
        self.sync_latlon();
    }

    fn sync_latlon(&mut self) {
        let (lat, lon) = self.center_deg();
        self.lat7 = (lat * E7) as i64;
        self.lon7 = (norm_lon(lon) * E7) as i64;
    }

    fn step_inertia(&mut self) {
        if self.vx == 0.0 && self.vy == 0.0 {
            return;
        }
        let n = world_size(self.zoom);
        self.cx = wrap_x(self.cx + self.vx, n);
        self.cy = (self.cy + self.vy).clamp(0.0, n);
        // Exponential decay with a stop threshold: without the threshold the
        // velocity approaches zero asymptotically and the map never settles.
        self.vx *= 0.90;
        self.vy *= 0.90;
        if f_abs(self.vx) < 0.6 {
            self.vx = 0.0;
        }
        if f_abs(self.vy) < 0.6 {
            self.vy = 0.0;
        }
        self.sync_latlon();
    }

    fn visible(&self) -> Option<Visible> {
        let (ax, ay, aw, ah) = self.area;
        if aw <= 0 || ah <= 0 {
            return None;
        }
        let _ = (ax, ay);
        let n = world_size(self.zoom);
        let left = self.cx - aw as f64 * 0.5;
        let top = self.cy - ah as f64 * 0.5;
        let tx0 = f_floor(left / TILE as f64) as i64;
        let ty0 = f_floor(top / TILE as f64) as i64;
        let tx1 = f_floor((left + aw as f64) / TILE as f64) as i64;
        let ty1 = f_floor((top + ah as f64) / TILE as f64) as i64;
        let tiles = 1i64 << self.zoom;
        let _ = n;
        Some(Visible {
            tx0: tx0.rem_euclid(tiles.max(1)),
            ty0: ty0.max(0),
            tx1: tx1.rem_euclid(tiles.max(1)),
            ty1: ty1.clamp(0, tiles - 1),
            left,
            top,
        })
    }

    /// Iterate the visible tile coordinates in an order that puts the centre
    /// first (so the interesting tiles arrive first).
    fn for_each_visible<F: FnMut(i64, i64)>(&self, v: &Visible, mut f: F) {
        let tiles = 1i64 << self.zoom;
        let (ax, ay, aw, ah) = self.area;
        let centre_tx = f_floor((self.cx - ax as f64) / TILE as f64) as i64;
        let centre_ty = f_floor((self.cy - ay as f64) / TILE as f64) as i64;
        let _ = (aw, ah);
        let mut ring = 0i64;
        let max_ring = (v.tx1 - v.tx0).abs().max((v.ty1 - v.ty0).abs()) + 2;
        while ring <= max_ring {
            let mut any = false;
            for ty in v.ty0..=v.ty1 {
                for tx in v.tx0..=v.tx1 {
                    let dx = (tx - centre_tx).abs();
                    let dy = (ty - centre_ty).abs();
                    let cheb = dx.max(dy);
                    if cheb == ring {
                        any = true;
                        f(tx.rem_euclid(tiles), ty);
                    }
                }
            }
            if !any && ring > 0 {
                break;
            }
            ring += 1;
        }
    }

    /// Advance downloads and inertia by one frame. Call once per frame.
    pub fn poll(&mut self) {
        // apps.rs's legacy `impl Maps` writes the 1e-4-degree centre fields;
        // adopt a moved centre so that wiring keeps working. Compare against the
        // mirror we last wrote, not against `lat7`: `set_center_latlon` stores
        // `lat` with integer division, so comparing to `lat7` fired every frame
        // and snapped the centre back, cancelling every pan.
        if (self.lat, self.lon) != (self.mirror_lat, self.mirror_lon) {
            self.mirror_lat = self.lat;
            self.mirror_lon = self.lon;
            let lat7 = (self.lat * 1000).clamp(-900_000_000, 900_000_000);
            let lon7 = self.lon * 1000;
            self.set_center_latlon(lat7, lon7);
        }
        self.frame = self.frame.wrapping_add(1);
        self.step_glide();
        if self.scale_t > 0
            && k::uptime_ms().saturating_sub(self.scale_start) >= self.scale_ms
        {
            self.scale_t = 0;
        }
        // The fingers lifted: ease the residual pinch scale back to 1.0 so the
        // layer settles under the last frame instead of snapping.
        if self.pinch_acc != 0 && !self.pinch_active() && self.scale_t == 0 {
            self.scale_from = 1.0 + self.pinch_acc as f64 / 100.0;
            self.pinch_acc = 0;
            // Do NOT clear `pinch_applied` here: this settle also runs in the
            // gap *between* events of one slow gesture (injected touches, a
            // busy UI thread), and clearing it made every event re-apply a
            // step. The next gesture is detected from `delta_pct` instead.
            self.pinch_ms = 0;
            self.scale_t = 1;
            self.scale_ms = SCALE_SETTLE_MS as u64;
            self.scale_start = k::uptime_ms();
        }
        unsafe {
            for i in 0..CACHE {
                if META[i].retry > 0 {
                    META[i].retry -= 1;
                }
            }
        }
        self.step_inertia();
        self.drive_downloads();
        self.start_requests();
    }

    fn drive_downloads(&mut self) {
        unsafe {
            let now = k::local_time().map(|f| f[0]).unwrap_or(0);
            for s in 0..SLOTS {
                if !DL[s].active {
                    continue;
                }
                let mut out = [0u64; 3];
                // `Dl.slot` indexes TMP and SLOT_ORDER, not the host slot id:
                // the request for buffer b runs on host slot SLOT_ORDER[b], so
                // the progress has to be asked for that slot too.
                let host_slot = SLOT_ORDER[DL[s].slot];
                let valid = k::fetch_progress_slot(host_slot as u64, &mut out);
                DL[s].waited += 1;
                let done = valid && out[2] == 2;
                // Time-based patience when the clock works, poll-based only as
                // a fallback: the repaint loop can run thousands of polls per
                // second, and a poll-count patience restarts a transfer long
                // before the host had a chance to write one byte.
                let stale = if now != 0 && DL[s].started != 0 {
                    now.saturating_sub(DL[s].started) > DL_TIMEOUT_S
                } else {
                    DL[s].waited > DL_PATIENCE
                };
                let failed = (valid && out[2] == 3) || stale;
                if !done && !failed {
                    continue;
                }
                let key = DL[s].key;
                let src = if DL[s].src == 1 { Src::Osm } else { Src::Esri };
                DL[s].active = false;
                if done {
                    if !self.store_download(key, s, src) {
                        self.note_failure(key, src);
                    }
                } else {
                    self.note_failure(key, src);
                }
            }
        }
    }

    /// Read the finished download into the encoded cache.
    fn store_download(&mut self, key: u64, slot: usize, src: Src) -> bool {
        unsafe {
            let path = TMP[DL[slot].slot];
            let h = match k::open(path) {
                Some(h) => h,
                None => return false,
            };
            let buf = core::ptr::addr_of_mut!(DL_BUF) as *mut u8;
            let mut n = 0usize;
            while n < TILE_BYTES {
                let part = core::slice::from_raw_parts_mut(buf.add(n), TILE_BYTES - n);
                let got = k::read_file(h, n, part);
                if got == 0 {
                    break;
                }
                n += got;
            }
            k::close(h);
            let _ = k::unlink(path);
            // A real tile is a PNG (OSM) or a baseline JPEG (Esri World
            // Imagery serves JPEG); anything else (an HTML error page, a
            // truncated file) is a failure for this tile.
            let head = core::slice::from_raw_parts(buf, n);
            let png = head.starts_with(b"\x89PNG\r\n\x1a\n");
            let jpeg = n >= 3 && head[0] == 0xFF && head[1] == 0xD8 && head[2] == 0xFF;
            if n < 64 || !(png || jpeg) {
                return false;
            }
            let idx = cache_victim();
            for i in 0..CACHE {
                if META[i].key == key {
                    let idx = i;
                    let dst = core::ptr::addr_of_mut!(ENC[idx]) as *mut u8;
                    core::ptr::copy_nonoverlapping(buf, dst, n);
                    META[idx].len = n as u32;
                    META[idx].fails = 0;
                    META[idx].retry = 0;
                    META[idx].src = src as u8;
                    return true;
                }
            }
            let dst = core::ptr::addr_of_mut!(ENC[idx]) as *mut u8;
            core::ptr::copy_nonoverlapping(buf, dst, n);
            META[idx].key = key;
            META[idx].len = n as u32;
            META[idx].fails = 0;
            META[idx].retry = 0;
            META[idx].src = src as u8;
            true
        }
    }

    /// One failed attempt. An imagery (Esri) failure demotes the tile to the OSM
/// raster and does not consume its retry budget; OSM failures count towards
/// `MAX_FAILS` so a broken tile eventually stops being requested.
    fn note_failure(&mut self, key: u64, src: Src) {
        match src {
            Src::Esri => set_tile_src(key, Src::Osm),
            Src::Osm => self.mark_failed(key),
        }
    }

    fn mark_failed(&mut self, key: u64) {
        unsafe {
            for i in 0..CACHE {
                if META[i].key == key {
                    META[i].fails = META[i].fails.saturating_add(1);
                    let shift = (META[i].fails as u16).min(4);
                    META[i].retry = (RETRY_BASE << shift).min(RETRY_MAX);
                    return;
                }
            }
            // Not cached yet: remember the failure in a free slot so the
            // backoff is honoured without a retry storm.
            let idx = cache_victim();
            META[idx] = TileEnt {
                key,
                len: 0,
                fails: 1,
                retry: RETRY_BASE,
                src: 1,
            };
        }
    }

    fn start_requests(&mut self) {
        let Some(v) = self.visible() else { return };
        let tiles = 1i64 << self.zoom;
        unsafe {
            // Which tiles do we still want, in centre-first order?
            let mut wanted: [(u64, u8); 16] = [(0, 0); 16];
            let mut n_wanted = 0usize;
            self.for_each_visible(&v, |tx, ty| {
                if n_wanted >= wanted.len() {
                    return;
                }
                let key = tile_key(self.zoom, tx.rem_euclid(tiles), ty);
                let have = cache_slot(key).is_some();
                let inflight = DL.iter().any(|d| d.active && d.key == key);
                let retry = {
                    let mut r = 0u16;
                    for i in 0..CACHE {
                        if META[i].key == key {
                            r = META[i].retry;
                        }
                    }
                    r
                };
                let fails = {
                    let mut f = 0u8;
                    for i in 0..CACHE {
                        if META[i].key == key {
                            f = META[i].fails;
                        }
                    }
                    f
                };
                // Give up after the retry budget: a tile that cannot be
                // stored must not be requested forever (the shell would spin at
                // 100 % and hammer the tile server).
                if wants_tile(have, inflight, retry, fails) {
                    wanted[n_wanted] = (key, 0);
                    n_wanted += 1;
                }
            });
            // Claim free slots and start requests.
            let mut started = 0usize;
            for s in 0..SLOTS {
                if started >= START_PER_POLL || n_wanted == 0 {
                    break;
                }
                if DL[s].active {
                    continue;
                }
                let mut out = [0u64; 3];
                let valid = k::fetch_progress_slot(SLOT_ORDER[s] as u64, &mut out);
                if !valid {
                    continue;
                }
                // Only a slot whose transfer is *running* is owned by someone
                // else. The host never resets the per-slot state after a
                // transfer (it goes 1 -> 2 done / 3 error and stays there), so
                // treating "not idle" as "owned" left every slot unusable
                // after its first use: four tiles arrived at launch and the
                // map never requested another one. The browser's image pump
                // likewise only starts on slots it tracks as free.
                if slot_running(out[2]) {
                    continue;
                }
                let (key, _) = wanted[0];
                // Shift the queue.
                for i in 1..n_wanted {
                    wanted[i - 1] = wanted[i];
                }
                n_wanted -= 1;
                let z = key_z(key);
                let tx = key_x(key);
                let ty = key_y(key);
                let src = tile_src(key);
                let mut url_buf = [0u8; 128];
                let url = tile_url(src, z, tx, ty, &mut url_buf);
                if k::fetch_async_slot(url, TMP[s], "", "", SLOT_ORDER[s] as u64) {
                    DL[s] = Dl {
                        key,
                        slot: s,
                        waited: 0,
                        started: k::local_time().map(|f| f[0]).unwrap_or(0),
                        active: true,
                        src: src as u8,
                    };
                    started += 1;
                } else {
                    self.note_failure(key, src);
                }
            }
        }
    }

    // -- painting ----------------------------------------------------------

    /// Draw into `area` (the fullscreen content rect the host hands over, minus
    /// the system bar). Controls are painted on top of the map.
    pub fn draw(&mut self, screen: &Screen, area: (i64, i64, i64, i64)) {
        self.area = area;
        let (ax, ay, aw, ah) = area;
        if aw <= 0 || ah <= 0 {
            return;
        }
        let clip = [ax, ay, ax + aw, ay + ah];
        screen.fill(ax, ay, aw, ah, 0x00dd_d8cc);
        unsafe {
            USE = USE.wrapping_add(1);
        }
        let Some(v) = self.visible() else { return };
        let tiles = 1i64 << self.zoom;
        let mut decodes = 0usize;
        // Pinch / zoom animation: scale the whole tile layer around the gesture
        // point so the map zooms under the fingers instead of snapping.
        let (scale, anchor) = self.render_scale();
        let scaled = (scale - 1.0).abs() > 0.001;
        let off = |v: i64, c: i64| -> i64 {
            if scaled {
                c + f_round((v - c) as f64 * scale) as i64
            } else {
                v
            }
        };
        let ts = if scaled {
            f_round(TILE as f64 * scale).max(1.0) as i64
        } else {
            TILE
        };
        // Frame budget for decoder work: one tile a frame, and never more than
        // a few milliseconds, so an ease/glide is not held hostage by a slow
        // PNG or JPEG. When the clock is unavailable (headless harness) the
        // per-frame count is the whole budget.
        let decode_t0 = k::uptime_ms();
        // With `DECODE_PER_FRAME == 1` the count is the binding limit; the
        // millisecond budget only matters if it is ever raised, and the first
        // decode of a frame is always allowed so a slow frame still makes
        // progress instead of stalling the level forever.
        let decode_budget_ok = |n: usize| -> bool {
            n < DECODE_PER_FRAME
                && (n == 0
                    || decode_t0 == 0
                    || k::uptime_ms().saturating_sub(decode_t0) <= DECODE_BUDGET_MS)
        };
        // A mandatory tile is one the current level needs on screen: visible,
        // not decoded yet, and not written off. While one is missing the level
        // is still "young" and the previous level's pixels are allowed to fill
        // the gap.
        let mut mandatory_missing = false;
        let mut ty = v.ty0;
        while ty <= v.ty1 {
            let mut tx = v.tx0;
            loop {
                if tx > v.tx1 {
                    break;
                }
                let sx0 = ax + f_round((tx as f64) * (TILE as f64) - v.left) as i64;
                let sy0 = ay + f_round((ty as f64) * (TILE as f64) - v.top) as i64;
                let sx = off(sx0, anchor.0);
                let sy = off(sy0, anchor.1);
                let key = tile_key(self.zoom, tx.rem_euclid(tiles), ty);
                let mut painted = false;
                if let Some(r) = decoded_slot(key) {
                    unsafe {
                        let base = core::ptr::addr_of!(DEC[r]) as *const u32;
                        let pix = core::slice::from_raw_parts(base, TILE_PX);
                        screen.image_scaled(sx, sy, ts, ts, pix, TILE, TILE, clip);
                    }
                    painted = true;
                } else if decode_budget_ok(decodes) {
                    if let Some(c) = cache_slot(key) {
                        unsafe {
                            let base = core::ptr::addr_of!(ENC[c]) as *const u8;
                            let enc = core::slice::from_raw_parts(base, META[c].len as usize);
                            if decode_into_ring(key, enc).is_some() {
                                decodes += 1;
                                let r = decoded_slot(key).unwrap_or(0);
                                let base = core::ptr::addr_of!(DEC[r]) as *const u32;
                                let pix = core::slice::from_raw_parts(base, TILE_PX);
                                screen.image_scaled(sx, sy, ts, ts, pix, TILE, TILE, clip);
                                painted = true;
                            } else {
                                self.mark_failed(key);
                            }
                        }
                    }
                }
                if decoded_slot(key).is_none() && !tile_given_up(key) {
                    mandatory_missing = true;
                }
                // Previous level as a placeholder: the tile at z-1 that covers
                // this one is drawn at 2x, positioned so its quadrant lines up,
                // and clipped to this tile. Swapping to the new level's own
                // placeholders is deferred: that only happens once the level has
                // been pending for `PENDING_ROUNDS_MAX` passes.
                if !painted && self.zoom > MIN_ZOOM && self.parent_placeholder_ok() {
                    let pz = self.zoom - 1;
                    let ptx = tx.div_euclid(2).rem_euclid(1i64 << pz);
                    let pty = ty.div_euclid(2);
                    let pkey = tile_key(pz, ptx, pty);
                    let mut slot = decoded_slot(pkey);
                    if slot.is_none() && decode_budget_ok(decodes) {
                        if let Some(c) = cache_slot(pkey) {
                            unsafe {
                                let base = core::ptr::addr_of!(ENC[c]) as *const u8;
                                let enc =
                                    core::slice::from_raw_parts(base, META[c].len as usize);
                                if decode_into_ring(pkey, enc).is_some() {
                                    decodes += 1;
                                    slot = decoded_slot(pkey);
                                }
                            }
                        }
                    }
                    if let Some(r) = slot {
                        unsafe {
                            let base = core::ptr::addr_of!(DEC[r]) as *const u32;
                            let pix = core::slice::from_raw_parts(base, TILE_PX);
                            let px0 = sx0 - tx.rem_euclid(2) as i64 * ts;
                            let py0 = sy0 - ty.rem_euclid(2) as i64 * ts;
                            let pxs = off(px0, anchor.0);
                            let pys = off(py0, anchor.1);
                            let c0 = [
                                sx.max(clip[0]),
                                sy.max(clip[1]),
                                (sx + ts).min(clip[2]),
                                (sy + ts).min(clip[3]),
                            ];
                            if c0[0] < c0[2] && c0[1] < c0[3] {
                                screen.image_scaled(
                                    pxs,
                                    pys,
                                    ts * 2,
                                    ts * 2,
                                    pix,
                                    TILE,
                                    TILE,
                                    c0,
                                );
                                painted = true;
                            }
                        }
                    }
                }
                if !painted {
                    // Flat placeholder, faintly checkered so it reads as
                    // "loading" rather than "the sea". A tile that burned its
                    // retry budget gets a stippled hatch instead, so a tile
                    // that will never arrive is visibly different from one
                    // that is merely slow.
                    let x0 = sx.max(clip[0]);
                    let y0 = sy.max(clip[1]);
                    let x1 = (sx + ts).min(clip[2]);
                    let y1 = (sy + ts).min(clip[3]);
                    if x0 < x1 && y0 < y1 {
                        if tile_given_up(key) {
                            screen.fill(x0, y0, x1 - x0, y1 - y0, 0x00e3_ddd1);
                            let mut yy = y0;
                            while yy < y1 {
                                let mut xx = x0 + (((yy - y0) / 7) % 3) * 2;
                                while xx < x1 {
                                    let w = (x1 - xx).min(3);
                                    screen.fill(xx, yy, w, 1, 0x00c4_bea2);
                                    xx += 7;
                                }
                                yy += 5;
                            }
                        } else {
                            let shade = if (tx + ty) & 1 == 0 { 0x00e6_e1d6 } else { 0x00e9_e4da };
                            screen.fill(x0, y0, x1 - x0, y1 - y0, shade);
                        }
                    }
                }
                tx += 1;
                if tx > v.tx1 + 1 {
                    break;
                }
            }
            ty += 1;
        }
        // Age the "young level" state: a level whose mandatory tiles never show
        // up stops borrowing the previous level's pixels after a couple of
        // passes, so a permanently missing tile is visible as a placeholder.
        if mandatory_missing {
            self.pending_rounds = self.pending_rounds.saturating_add(1);
        } else {
            self.pending_rounds = 0;
        }
        self.draw_overlays(screen, area);
    }

    fn draw_overlays(&mut self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        let _ = (ax, ay);
        // Pin marker.
        if let Some((plat, plon)) = self.pin {
            let z = self.zoom;
            let wx = lon_to_world((plon as f64) / E7, z);
            let wy = lat_to_world((plat as f64) / E7, z);
            let sx = ax + f_round(wx - (self.cx - aw as f64 * 0.5)) as i64;
            let sy = ay + f_round(wy - (self.cy - ah as f64 * 0.5)) as i64;
            screen.circle(sx, sy, 6, theme::RED());
            screen.circle(sx, sy, 2, 0x00ff_ffff);
            screen.line(sx, sy, sx, sy + 12, 2, theme::RED());
            // The coordinate label belongs to the pin (it appears when the pin
            // is dropped, above the marker) and fades away. A permanently
            // on-screen coordinate pill is not something a real map shows.
            let age = k::uptime_ms().saturating_sub(self.pin_card_ms);
            if self.pin_card_ms != 0 && age < PIN_CARD_MS as u64 {
                self.draw_card(screen, area, plat, plon, sx, sy);
            }
        }
        // Zoom chip.
        let mut zbuf = [0u8; 8];
        let mut zn = 0;
        zbuf[zn] = b'z';
        zn += 1;
        let d = self.zoom;
        if d >= 10 {
            zbuf[zn] = b'0' + d / 10;
            zn += 1;
        }
        zbuf[zn] = b'0' + d % 10;
        zn += 1;
        let label = core::str::from_utf8(&zbuf[..zn]).unwrap_or("z");
        let chip_w = Screen::text_width(label, 1) + 16;
        let chip = (ax + aw - chip_w - 10, ay + 10, chip_w, 18);
        Self::panel(screen, chip.0, chip.1, chip.2, chip.3, 9);
        screen.text(chip.0 + 8, chip.1 + 4, label, 1, theme::TEXT());
        // Zoom transition chip: shows the current scale as a percentage while
        // the zoom animation runs (100 % at rest) and fades out ~1.5 s after the
        // last zoom input, so it costs no screen space in steady state.
        let zage = k::uptime_ms().saturating_sub(self.zoom_ms);
        if self.zoom_ms != 0 && zage < ZOOM_CHIP_MS as u64 {
            let pct = self.zoom_pct();
            let mut pb = [0u8; 8];
            let mut pn = 0;
            let mut v = pct as u32;
            let mut digits = [0u8; 3];
            let mut dn = 0;
            if v == 0 {
                digits[0] = b'0';
                dn = 1;
            }
            while v > 0 && dn < 3 {
                digits[dn] = b'0' + (v % 10) as u8;
                v /= 10;
                dn += 1;
            }
            while dn > 0 {
                dn -= 1;
                pb[pn] = digits[dn];
                pn += 1;
            }
            pb[pn] = b'%';
            pn += 1;
            let plabel = core::str::from_utf8(&pb[..pn]).unwrap_or("");
            let pw = Screen::text_width(plabel, 1) + 16;
            let px = ax + 10;
            let py = ay + 36;
            // Fade over the last `ZOOM_CHIP_FADE_MS` of the chip's life.
            let alpha = if zage + ZOOM_CHIP_FADE_MS as u64 > ZOOM_CHIP_MS as u64 {
                ((ZOOM_CHIP_MS as u64 - zage) * 255 / ZOOM_CHIP_FADE_MS as u64) as u32
            } else {
                255
            };
            screen.round_rect_blend(px, py, pw, 18, 9, theme::SURFACE(), alpha);
            screen.text(px + 8, py + 4, plabel, 1, theme::TEXT());
        }
        // Map controls: +, -, recentre.
        let bw = 30;
        let bx = ax + aw - bw - 10;
        let gap = 6;
        // Keep the column clear of the shell's bottom gesture strip: with the
        // recentre button 8 px from the edge a slightly low tap started a
        // swipe-up and sent the user to the home screen instead of recentring.
        let bottom = ay + ah - 44 - bw;
        self.btn_zoom_in = (bx, bottom - 2 * (bw + gap), bw, bw);
        self.btn_zoom_out = (bx, bottom - (bw + gap), bw, bw);
        self.btn_recentre = (bx, bottom, bw, bw);
        self.draw_button(screen, self.btn_zoom_in, b"+");
        self.draw_button(screen, self.btn_zoom_out, b"-");
        self.draw_button(screen, self.btn_recentre, b"o");
        // Layer chip: Esri World Imagery is the basemap (OSM raster is only a
        // per-tile fallback), so name the layer here.
        let layer = "Satellite";
        let lw = Screen::text_width(layer, 1) + 16;
        Self::panel(screen, ax + 10, ay + 10, lw, 18, 9);
        screen.text(ax + 18, ay + 14, layer, 1, theme::TEXT());
        // Scale bar, bottom-left: a bar sized to a round metric distance with
        // the equivalent in feet, which is what makes the screen read as a map.
        let (metres, bar_px) = self.scale_bar();
        let mut sbuf = [0u8; 40];
        let n = scale_label(metres, &mut sbuf);
        let label = core::str::from_utf8(&sbuf[..n]).unwrap_or("");
        let sy = ay + ah - 46;
        if bar_px > 0 && label.len() > 0 {
            let lw = Screen::text_width(label, 1);
            let panel_w = bar_px.max(lw) + 12;
            Self::panel(screen, ax + 6, sy - 20, panel_w, 36, 5);
            screen.text(ax + 10, sy - 16, label, 1, theme::TEXT());
            screen.line(ax + 10, sy + 8, ax + 10 + bar_px, sy + 8, 2, theme::TEXT());
            screen.fill(ax + 10, sy + 3, 2, 8, theme::TEXT());
            screen.fill(ax + 10 + bar_px - 1, sy + 3, 2, 8, theme::TEXT());
        }
        // Imagery attribution is required by Esri's terms; it lives opposite
        // the scale bar so both are always on screen.
        let attr = "\u{a9} Esri, Maxar, Earthstar Geographics";
        let tw = Screen::text_width(attr, 1);
        let pad = 4;
        // Sits just above the shell's centre-coordinate chip, which is painted
        // after the app and would otherwise cover the credits.
        let axr = ax + aw - tw - pad * 2 - 44;
        Self::panel(screen, axr, ay + ah - 54, tw + pad * 2, 14, 4);
        screen.text(axr + pad, ay + ah - 52, attr, 1, theme::MUTED());
        // OSM raster is the per-tile fallback, and its licence asks for visible
        // attribution too. This chip is also a control: tapping it opens the
        // copyright page (the rect is recorded for `tap`).
        let osm = "\u{a9} OpenStreetMap";
        let ow = Screen::text_width(osm, 1) + pad * 2;
        let oxr = (axr - ow - 4).max(ax + 6);
        Self::panel(screen, oxr, ay + ah - 54, ow, 14, 4);
        screen.text(oxr + pad, ay + ah - 52, osm, 1, theme::MUTED());
        self.attr_rect = (oxr, ay + ah - 54, ow, 14);
        // North indicator: this map is always north-up, and a small compass is
        // the cue that says so at a glance (below the zoom chip so nothing
        // overlaps).
        let nx = ax + aw - 40;
        let ny = ay + 34;
        Self::panel(screen, nx, ny, 30, 36, 5);
        let mut row = 0i64;
        while row < 9 {
            let half = row / 2 + 1;
            screen.fill(nx + 15 - half, ny + 3 + row, half * 2, 1, theme::TEXT());
            row += 1;
        }
        screen.text(nx + 10, ny + 20, "N", 1, theme::TEXT());
    }

    /// Distance the scale bar represents (metres) and its pixel width, picking
    /// the largest round distance (1/2/5 ? 10^n) that fits in ~96 px at the
    /// centre latitude.
    fn scale_bar(&self) -> (i64, i64) {
        let mpp = self.metres_per_px();
        if mpp <= 0.0 {
            return (0, 0);
        }
        let mut best = (1i64, 0i64);
        let mut base = 1i64;
        for _ in 0..7 {
            for m in [1i64, 2, 5] {
                let d = base * m;
                let px = f_round(d as f64 / mpp) as i64;
                if px <= 96 && px >= 1 {
                    best = (d, px);
                }
            }
            base *= 10;
        }
        best
    }

    /// Metres per screen pixel at the view centre (Web-Mercator, 256 px tiles).
    fn metres_per_px(&self) -> f64 {
        let lat = (self.lat7 as f64 / E7).clamp(-MAX_LAT, MAX_LAT);
        let circumference = 40_075_016.686;
        circumference * f_cos(lat * PI / 180.0) / (TILE as f64 * f_ldexp(1.0, self.zoom as i64))
    }

    /// Filled panel with a 1 px outline. `Screen` has no outline primitive,
    /// so this is an outline-coloured rounded rect with a surface inset.
    fn panel(screen: &Screen, x: i64, y: i64, w: i64, h: i64, radius: i64) {
        screen.round_rect(x, y, w, h, radius, theme::OUTLINE());
        if w > 2 && h > 2 {
            screen.round_rect(x + 1, y + 1, w - 2, h - 2, (radius - 1).max(1), theme::SURFACE());
        }
    }

    fn draw_button(&self, screen: &Screen, r: (i64, i64, i64, i64), label: &[u8]) {
        let (x, y, w, h) = r;
        Self::panel(screen, x, y, w, h, 8);
        // The atlas has no reliable minus/plus glyphs at this size, so the
        // symbols are drawn as geometry.
        let c = theme::TEXT();
        let (cx, cy) = (x + w / 2, y + h / 2);
        let arm = (w / 5).max(4);
        match label {
            b"+" => {
                screen.fill(cx - arm, cy - 1, arm * 2, 2, c);
                screen.fill(cx - 1, cy - arm, 2, arm * 2, c);
            }
            b"-" => screen.fill(cx - arm, cy - 1, arm * 2, 2, c),
            b"o" => {
                screen.ring(cx, cy, arm - 1, 2, c);
                screen.fill(cx - 1, cy - 1, 2, 2, c);
            }
            _ => {
                let s = core::str::from_utf8(label).unwrap_or("+");
                let tw = Screen::text_width(s, 2);
                screen.text(x + (w - tw) / 2, y + (h - 14) / 2, s, 2, c);
            }
        }
    }

    fn draw_card(
        &self,
        screen: &Screen,
        area: (i64, i64, i64, i64),
        lat7: i64,
        lon7: i64,
        sx: i64,
        sy: i64,
    ) {
        let (ax, ay, aw, _ah) = area;
        let mut buf = [0u8; 40];
        let mut at = 0;
        at = fmt_coord(&mut buf, at, lat7);
        buf[at] = b',';
        at += 1;
        buf[at] = b' ';
        at += 1;
        at = fmt_coord(&mut buf, at, lon7);
        let text = core::str::from_utf8(&buf[..at]).unwrap_or("");
        let tw = Screen::text_width(text, 1);
        let w = tw + 20;
        // Above the marker, kept inside the map area on either edge.
        let x = (sx - w / 2).clamp(ax + 4, ax + aw - w - 4);
        let y = (sy - 34).max(ay + 4);
        Self::panel(screen, x, y, w, 22, 8);
        screen.text(x + 10, y + 6, text, 1, theme::TEXT());
    }

    // -- input -------------------------------------------------------------

    /// A tap at screen coordinates `p` (`(x, y)` in the same space `draw` was
    /// given). Drops the pin, or hits a control, or zooms on double-tap.
    pub fn tap(&mut self, p: (i64, i64)) {
        // How long the finger was down, measured before `stop_motion` resets
        // the press clock below. `press_ms` is set on touch-down by the shell.
        let now = k::uptime_ms();
        let held = now.saturating_sub(self.press_ms);
        let long_press =
            self.press_ms != 0 && held >= LONG_PRESS_MS && !self.press_moved;
        // A new touch stops any glide/inertia where it is.
        self.stop_motion();
        // A two-finger gesture ends with a pointer-up that the shell may report
        // as a tap at the remaining finger; a pinch must not drop a pin at its
        // midpoint, so a tap that lands right after a pinch event is ignored.
        if self.pinch_ms != 0
            && k::uptime_ms().saturating_sub(self.pinch_ms) < PINCH_SETTLE_MS + 100
        {
            return;
        }
        let (x, y) = p;
        let (ax, ay, aw, ah) = self.area;
        let centre = (ax + aw / 2, ay + ah / 2);
        if inside(self.btn_zoom_in, x, y) {
            self.zoom_at(self.zoom + 1, centre);
            return;
        }
        if inside(self.btn_zoom_out, x, y) {
            self.zoom_at(self.zoom - 1, centre);
            return;
        }
        if inside(self.btn_recentre, x, y) {
            self.glide_home();
            return;
        }
        // The attribution chip is interactive: tapping it opens the OSM
        // copyright page through the shell's existing URL-request channel.
        if self.attr_rect.2 > 0 && inside(self.attr_rect, x, y) {
            self.open_osm_copyright();
            return;
        }
        if aw <= 0 || ah <= 0 || x < ax || y < ay || x >= ax + aw || y >= ay + ah {
            return;
        }
        // A held finger with no movement reloads the current level's tiles
        // instead of dropping a pin.
        if long_press {
            self.reload_visible();
            self.tap_ms = 0;
            return;
        }
        let now = k::uptime_ms();
        // The shell turns the end of a pinch into a click at the lift point.
        // That is not a tap: a pinch must not drop a pin or arm a double tap.
        if self.pinch_ms != 0 && now.saturating_sub(self.pinch_ms) < DOUBLE_TAP_MS + 100 {
            self.pinch_ms = 0;
            self.tap_ms = 0;
            return;
        }
        let double = self.tap_ms != 0
            && now.saturating_sub(self.tap_ms) < DOUBLE_TAP_MS
            && (x - self.tap_pos.0).abs() < 28
            && (y - self.tap_pos.1).abs() < 28;
        if double {
            // Zoom under the tapped point, not the view centre.
            self.zoom_at(self.zoom + 1, (x, y));
            self.tap_ms = 0;
            self.tap_pos = (x, y);
            return;
        }
        self.tap_ms = now;
        self.tap_pos = (x, y);
        let wx = self.cx - aw as f64 * 0.5 + (x - ax) as f64;
        let wy = self.cy - ah as f64 * 0.5 + (y - ay) as f64;
        let z = self.zoom;
        let lat = world_to_lat(wy, z);
        let lon = world_to_lon(wx, z);
        self.pin = Some(((lat * E7) as i64, (norm_lon(lon) * E7) as i64));
        self.pin_card_ms = now;
    }

    /// Stop any inertia/glide. The shell can call this when a finger lands so a
/// new touch freezes the map immediately instead of at the next move.
    pub fn stop_motion(&mut self) {
        self.vx = 0.0;
        self.vy = 0.0;
        self.glide = None;
        // The shell calls this when a finger lands, so this is also where a
        // press starts: a release 600 ms later without movement is a long
        // press (reload), not a tap (drop pin).
        self.press_ms = k::uptime_ms();
        self.press_moved = false;
    }

    /// Open the OSM copyright page. The shell already owns the URL-request channel
/// that the OS uses for `am start --es url ...` deep links, so a Maps tap only
/// has to hand it the address; no new app-switching path is introduced.
    fn open_osm_copyright(&mut self) {
        self.osm_opens = self.osm_opens.saturating_add(1);
        let url = b"https://www.openstreetmap.org/copyright";
        #[cfg(not(target_os = "none"))]
        {
            let _ = crate::kimi_request_url(url.as_ptr() as u64, url.len() as u64);
        }
        #[cfg(target_os = "none")]
        let _ = url;
    }

    /// Forget the stored pixels of every visible tile so `poll` requests them
    /// again. Used by a long press; keeps the map where it is.
    fn reload_visible(&mut self) {
        let Some(v) = self.visible() else { return };
        let tiles = 1i64 << self.zoom;
        self.reloads = self.reloads.saturating_add(1);
        self.pending_rounds = 0;
        unsafe {
            let mut ty = v.ty0;
            while ty <= v.ty1 {
                let mut tx = v.tx0;
                while tx <= v.tx1 {
                    let key = tile_key(self.zoom, tx.rem_euclid(tiles), ty);
                    for i in 0..CACHE {
                        if META[i].key == key {
                            META[i].len = 0;
                            META[i].fails = 0;
                            META[i].retry = 0;
                        }
                    }
                    for i in 0..RING {
                        if DEC_KEY[i] == key {
                            DEC_KEY[i] = 0;
                        }
                    }
                    tx += 1;
                }
                ty += 1;
            }
        }
    }

    /// A missing tile may be covered with the previous zoom level's pixels
    /// (upscaled 2x) only while the level is young; after a couple of passes it
    /// is better to show the honest placeholder than to keep stale imagery.
    fn parent_placeholder_ok(&self) -> bool {
        self.pending_rounds <= PENDING_ROUNDS_MAX
    }

    /// A drag of `(dx, dy)` screen pixels; velocity is kept for inertia.
    pub fn drag(&mut self, dx: i64, dy: i64) {
        // Any real movement means the press is a pan, not a long press.
        if dx.abs() > 1 || dy.abs() > 1 {
            self.press_moved = true;
        }
        if dx == 0 && dy == 0 {
            // A finger that has stopped moving bleeds off the momentum, so a
            // slow drag that ends at rest does not fling when it lifts.
            self.vx *= 0.70;
            self.vy *= 0.70;
            return;
        }
        // A real move cancels the recentre glide: the finger takes over.
        self.glide = None;
        // The shell reports BOTH a pan delta (the first finger) and a pinch step
        // for the same two-finger move (apps::maps_touch_move runs while a press
        // is down, and the pinch path runs alongside it). A pan must not reset
        // the pinch bookkeeping: doing so made every move re-apply a zoom step,
        // so one spread climbed a level per event (z13 -> z19 on the emulator)
        // instead of one level per 25 % of finger travel.
        if self.pinch_ms != 0 && k::uptime_ms().saturating_sub(self.pinch_ms) < PINCH_GESTURE_MS {
            return;
        }
        self.pan(dx, dy);
        // Momentum: blend each event's delta into a smoothed velocity instead
        // of replacing it, or the last (usually tiny) sample of a gesture would
        // be the whole fling. Capped so an injected 400 px jump cannot launch
        // the map off the screen.
        let tvx = -(dx as f64);
        let tvy = -(dy as f64);
        self.vx = (self.vx * 0.70 + tvx * 1.6).clamp(-34.0, 34.0);
        self.vy = (self.vy * 0.70 + tvy * 1.6).clamp(-34.0, 34.0);
        // A drag is not a tap: drop the armed tap so a quick tap right after a
        // pan cannot turn into a double-tap zoom.
        self.tap_ms = 0;
        // Do NOT clear the pinch bookkeeping here. The shell also reports a pan
        // delta for the first finger during a two-finger move, and this runs
        // between pinch events: clearing `pinch_applied` made the next pinch
        // event re-apply a step (one spread climbed a level per event, z13 ->
        // z17 on the emulator). A new gesture is detected from `delta_pct`.
        // Fast real gestures never reach this point anyway: the guard above
        // returns while a pinch event is fresh. A pan *does* keep its velocity
        // and the tap is dropped; the pinch state settles from `poll`.
    }
}

impl Default for MapApp {
    fn default() -> Self {
        Self::new()
    }
}

fn inside(r: (i64, i64, i64, i64), x: i64, y: i64) -> bool {
    x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3
}

fn wrap_x(x: f64, n: f64) -> f64 {
    let mut v = x;
    while v < 0.0 {
        v += n;
    }
    while v >= n {
        v -= n;
    }
    v
}

fn norm_lon(lon: f64) -> f64 {
    let mut v = lon;
    while v < -180.0 {
        v += 360.0;
    }
    while v >= 180.0 {
        v -= 360.0;
    }
    v
}

fn norm_lon7(v: i64) -> i64 {
    let mut x = v;
    while x < -1_800_000_000 {
        x += 3_600_000_000;
    }
    while x >= 1_800_000_000 {
        x -= 3_600_000_000;
    }
    x
}

/// Write the scale-bar label: `500 m / 1640 ft` (km for round kilometres).
fn scale_label(metres: i64, buf: &mut [u8; 40]) -> usize {
    let mut at = 0;
    if metres >= 1000 && metres % 1000 == 0 {
        write_u64(buf, &mut at, (metres / 1000) as u64);
        write_str(buf, &mut at, b" km");
    } else {
        write_u64(buf, &mut at, metres as u64);
        write_str(buf, &mut at, b" m");
    }
    write_str(buf, &mut at, b" / ");
    let ft = f_round((metres as f64) * 3.280_839_895) as i64;
    write_u64(buf, &mut at, ft as u64);
    write_str(buf, &mut at, b" ft");
    at
}

/// Write `lat7` as a signed decimal with four fractional digits.
fn fmt_coord(buf: &mut [u8; 40], mut at: usize, v: i64) -> usize {
    let neg = v < 0;
    let m = v.unsigned_abs();
    let whole = m / 10_000_000;
    let frac = ((m % 10_000_000) / 1000) as u32;
    if neg {
        buf[at] = b'-';
        at += 1;
    }
    let mut digits = [0u8; 12];
    let mut n = 0;
    let mut w = whole;
    loop {
        digits[n] = b'0' + (w % 10) as u8;
        w /= 10;
        n += 1;
        if w == 0 {
            break;
        }
    }
    while n > 0 {
        n -= 1;
        buf[at] = digits[n];
        at += 1;
    }
    buf[at] = b'.';
    at += 1;
    buf[at] = b'0' + ((frac / 1000) % 10) as u8;
    at += 1;
    buf[at] = b'0' + ((frac / 100) % 10) as u8;
    at += 1;
    buf[at] = b'0' + ((frac / 10) % 10) as u8;
    at += 1;
    buf[at] = b'0' + (frac % 10) as u8;
    at += 1;
    at
}

// ---------------------------------------------------------------------------
// Host probe
// ---------------------------------------------------------------------------

#[cfg(not(target_os = "none"))]
mod probe {
    use super::*;

    const W: usize = 480;
    const H: usize = 800;
    static mut FB: [u32; W * H] = [0; W * H];
    const PNG_CAP: usize = 270_000;
    static mut PNG: [u8; PNG_CAP] = [0; PNG_CAP];

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                let mask = (c & 1).wrapping_neg();
                c = (c >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !c
    }

    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &x in data {
            a = (a + x as u32) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }

    fn be32(buf: &mut [u8], at: usize, v: u32) {
        buf[at] = (v >> 24) as u8;
        buf[at + 1] = (v >> 16) as u8;
        buf[at + 2] = (v >> 8) as u8;
        buf[at + 3] = v as u8;
    }

    fn chunk(buf: &mut [u8], at: &mut usize, kind: &[u8; 4], data: &[u8]) {
        be32(buf, *at, data.len() as u32);
        *at += 4;
        let start = *at;
        buf[*at..*at + 4].copy_from_slice(kind);
        *at += 4;
        buf[*at..*at + data.len()].copy_from_slice(data);
        *at += data.len();
        let crc = crc32(&buf[start..*at]);
        be32(buf, *at, crc);
        *at += 4;
    }

    /// Build an 8-bit RGBA 256x256 PNG using stored (uncompressed) deflate
    /// blocks ??no compressor needed, and the decoder never has to inflate.
    fn build_png() -> usize {
        let buf = unsafe { &mut *core::ptr::addr_of_mut!(PNG) };
        buf[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut at = 8;
        let mut ihdr = [0u8; 13];
        be32(&mut ihdr, 0, TILE as u32);
        be32(&mut ihdr, 4, TILE as u32);
        ihdr[8] = 8;
        ihdr[9] = 6;
        chunk(buf, &mut at, b"IHDR", &ihdr);
        // zlib stream: header + stored blocks + adler32.
        let raw_len = (TILE as usize) * ((TILE as usize) * 4 + 1);
        let z = at + 8 + 6;
        const RAW_CAP: usize = (TILE as usize) * ((TILE as usize) * 4 + 1);
        let mut adler_data: [u8; RAW_CAP] = [0; RAW_CAP];
        let mut raw_at = 0usize;
        for y in 0..TILE as usize {
            adler_data[raw_at] = 0;
            raw_at += 1;
            for x in 0..TILE as usize {
                adler_data[raw_at] = ((x * 5) & 0xff) as u8;
                adler_data[raw_at + 1] = ((y * 7) & 0xff) as u8;
                adler_data[raw_at + 2] = ((x + y) & 0xff) as u8;
                adler_data[raw_at + 3] = 255;
                raw_at += 4;
            }
        }
        let idat_start = at;
        at += 8; // length + type written later
        buf[at] = 0x78;
        buf[at + 1] = 0x01;
        at += 2;
        let mut off = 0usize;
        while off < raw_len {
            let n = (raw_len - off).min(65_535);
            let last = off + n >= raw_len;
            buf[at] = if last { 1 } else { 0 };
            at += 1;
            buf[at] = (n & 0xff) as u8;
            buf[at + 1] = (n >> 8) as u8;
            buf[at + 2] = !(n & 0xff) as u8;
            buf[at + 3] = !(n >> 8) as u8;
            at += 4;
            buf[at..at + n].copy_from_slice(&adler_data[off..off + n]);
            at += n;
            off += n;
        }
        let ad = adler32(&adler_data[..raw_len]);
        be32(buf, at, ad);
        at += 4;
        let idat_len = at - (idat_start + 8);
        be32(buf, idat_start, idat_len as u32);
        buf[idat_start + 4..idat_start + 8].copy_from_slice(b"IDAT");
        let crc = crc32(&buf[idat_start + 4..at]);
        be32(buf, at, crc);
        at += 4;
        let _ = z;
        chunk(buf, &mut at, b"IEND", &[]);
        at
    }

    /// Build a small 16x16 RGBA PNG (stored deflate) for the "fetched tile
    /// reaches the ring" check. `decode_downsampled` scales it up to 256x256,
    /// and at ~1 KiB it fits the encoded-tile cache slot that a real 256x256
    /// stored-deflate PNG (256 KiB) cannot ??the cache only accepts 48 KiB.
    fn build_png_small() -> usize {
        const S: usize = 16;
        let buf = unsafe { &mut *core::ptr::addr_of_mut!(PNG) };
        buf[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut at = 8;
        let mut ihdr = [0u8; 13];
        be32(&mut ihdr, 0, S as u32);
        be32(&mut ihdr, 4, S as u32);
        ihdr[8] = 8;
        ihdr[9] = 6;
        chunk(buf, &mut at, b"IHDR", &ihdr);
        let raw_len = S * (S * 4 + 1);
        let mut adler_data = [0u8; S * (S * 4 + 1)];
        let mut raw_at = 0usize;
        for y in 0..S {
            adler_data[raw_at] = 0;
            raw_at += 1;
            for x in 0..S {
                adler_data[raw_at] = ((x * 5) & 0xff) as u8;
                adler_data[raw_at + 1] = ((y * 7) & 0xff) as u8;
                adler_data[raw_at + 2] = ((x + y) & 0xff) as u8;
                adler_data[raw_at + 3] = 255;
                raw_at += 4;
            }
        }
        let idat_start = at;
        at += 8; // length + type written later
        buf[at] = 0x78;
        buf[at + 1] = 0x01;
        at += 2;
        let mut off = 0usize;
        while off < raw_len {
            let n = (raw_len - off).min(65_535);
            let last = off + n >= raw_len;
            buf[at] = if last { 1 } else { 0 };
            at += 1;
            buf[at] = (n & 0xff) as u8;
            buf[at + 1] = (n >> 8) as u8;
            buf[at + 2] = !(n & 0xff) as u8;
            buf[at + 3] = !(n >> 8) as u8;
            at += 4;
            buf[at..at + n].copy_from_slice(&adler_data[off..off + n]);
            at += n;
            off += n;
        }
        let ad = adler32(&adler_data[..raw_len]);
        be32(buf, at, ad);
        at += 4;
        let idat_len = at - (idat_start + 8);
        be32(buf, idat_start, idat_len as u32);
        buf[idat_start + 4..idat_start + 8].copy_from_slice(b"IDAT");
        let crc = crc32(&buf[idat_start + 4..at]);
        be32(buf, at, crc);
        at += 4;
        chunk(buf, &mut at, b"IEND", &[]);
        at
    }

    fn close(a: f64, b: f64, tol: f64) -> bool {
        f_abs(a - b) <= tol
    }

    /// Section mask, so a host harness can bisect a hang: bit 1 = the pure
    /// maths, bit 16 = the PNG decode+blit. Default: run everything.
    static mut STAGE: u64 = 1 | 16;

    /// Host-only knob used by the probe harness.
    #[no_mangle]
    pub extern "C" fn kimi_test_maps_stage(mask: u64) {
        unsafe {
            STAGE = mask;
        }
    }

    /// Host-only: draw the app (no tiles loaded, so the map shows its loading
    /// placeholders) into `out` at 480x800. Returns bytes written.
    #[no_mangle]
    pub extern "C" fn kimi_test_maps_render(out: *mut u32, cap: usize) -> u64 {
        if cap < W * H {
            return 0;
        }
        let mut app = MapApp::new();
        let screen = Screen::new(out as u64, W as u64, H as u64, (W * 4) as u64);
        app.draw(&screen, (0, 0, W as i64, H as i64));
        (W * H * 4) as u64
    }

    /// Host probe: projection, decode+blit, inertia. Bits:
    /// 1 null island tile, 2 London z10 world px, 4 Beijing z14 world px,
    /// 8 inverse round-trip, 16 PNG decode+blit, 32 inertia settles,
    /// 64 tile URL, 128 pinned-tap coordinate round-trip.
    #[no_mangle]
    pub extern "C" fn kimi_test_maps() -> u64 {
        let stage = unsafe { STAGE };
        let mut bits = 0u64;
        // (a) projection.
        let x0 = lon_to_world(0.0, 0);
        let y0 = lat_to_world(0.0, 0);
        if close(x0, 128.0, 0.01) && close(y0, 128.0, 0.01) {
            bits |= 1;
        }
        let lx = lon_to_world(-0.1278, 10);
        let ly = lat_to_world(51.5074, 10);
        if close(lx, 130_978.9389, 0.02) && close(ly, 87_169.5706, 0.02) {
            bits |= 2;
        }
        let bx = lon_to_world(116.4074, 14);
        let by = lat_to_world(39.9042, 14);
        if close(bx, 3_453_396.5096, 0.05) && close(by, 1_589_332.0867, 0.05) {
            let tx = f_floor(bx / TILE as f64) as i64;
            let ty = f_floor(by / TILE as f64) as i64;
            if tx == 13_489 && ty == 6_208 {
                bits |= 4;
            }
        }
        // Inverse.
        let lat = world_to_lat(ly, 10);
        let lon = world_to_lon(lx, 10);
        if close(lat, 51.5074, 1e-6) && close(lon, -0.1278, 1e-6) {
            bits |= 8;
        }
        // (b) decode + blit.
        if stage & 16 != 0 {
        let n = build_png();
        unsafe {
            let store = &mut *core::ptr::addr_of_mut!(STORE);
            store.clear();
            if let Some(id) = image::decode(&PNG[..n], store) {
                bits |= 256;
                if let Some(img) = store.get(id) {
                    if img.src_w == TILE as i32 && img.src_h == TILE as i32 {
                        bits |= 512;
                    }
                    let (sw, sh, off) = (img.src_w as i64, img.src_h as i64, img.off as usize);
                    if sw == TILE && sh == TILE {
                        let px = &store.px[off..off + TILE_PX];
                        let fb = core::ptr::addr_of_mut!(FB) as *mut u32;
                        let fb_buf = fb;
                        let screen = Screen::new(fb as u64, W as u64, H as u64, (W * 4) as u64);
                        screen.fill(0, 0, W as i64, H as i64, 0);
                        screen.image_scaled(40, 60, TILE, TILE, px, TILE, TILE, [0, 0, W as i64, H as i64]);
                        let mut ok = true;
                        for &(px_, py_) in &[(40i64, 60i64), (100, 140), (280, 300)] {
                            let sx = (px_ - 40) as usize;
                            let sy = (py_ - 60) as usize;
                            // Read the framebuffer directly: the Screen maps
                            // 1:1 here (480 logical = 480 physical), and the
                            // blit must have landed at this exact offset.
                            let got = *fb_buf.add((py_ as usize) * W + (px_ as usize));
                            let want = px[sy * TILE as usize + sx];
                            // Both keep the colour in the top three bytes, so a
                            // matching pixel proves the blit landed at exactly
                            // the destination offset requested above.
                            let fb_rgb = got & 0x00ff_ffff;
                            let src_rgb = (want >> 8) & 0x00ff_ffff;
                            let same = fb_rgb == src_rgb;
                            if !same {
                                ok = false;
                            }
                        }
                        if ok {
                            bits |= 16;
                        }
                    }
                }
            }
        }
        }
        // (c) tile URL.
        let mut ubuf = [0u8; 128];
        let url = tile_url(Src::Osm, 14, 13_489, 6_208, &mut ubuf);
        if url == "https://tile.openstreetmap.org/14/13489/6208.png" {
            bits |= 64;
        }
        // (d) tap ??pin round-trip: pin the view centre, then check the stored
        // coordinate matches the centre again.
        let mut m = MapApp::new();
        m.area = (0, 0, 480, 800);
        let (clat, clon) = m.center();
        m.tap((240, 400));
        let (plat, plon) = m.pin.unwrap_or((0, 0));
        if (plat - clat).unsigned_abs() < 30_000 && (plon - clon).unsigned_abs() < 30_000 {
            bits |= 128;
        }
        // (e) inertia settles to zero and stops moving.
        m.drag(160, 0);
        let mut frames = 0;
        while frames < 400 && (m.vx != 0.0 || m.vy != 0.0) {
            m.step_inertia();
            frames += 1;
        }
        let settled = m.vx == 0.0 && m.vy == 0.0 && frames < 400;
        let before = m.cx;
        for _ in 0..8 {
            m.step_inertia();
        }
        if settled && f_abs(m.cx - before) < 1e-9 {
            bits |= 32;
        }
        bits
    }

    /// Device interaction regressions: double-tap zoom, false doubles, drag
    /// cancelling a tap, the OS fix driving `recentre`, edge taps resolving in
    /// the right place, and `busy` reporting work that is still owed.
    #[no_mangle]
    pub extern "C" fn kimi_test_map_bugs() -> u64 {
        let mut ok = [false; 33];
        let area = (0i64, 96i64, 480i64, 704i64);
        let mut app = MapApp::new();
        app.set_location(515_074_000, -1_278_000);
        let screen = unsafe {
            Screen::new(FB.as_mut_ptr() as u64, W as u64, H as u64, (W * 4) as u64)
        };
        app.draw(&screen, area);
        let cx = area.0 + area.2 / 2;
        let cy = area.1 + area.3 / 2;

        // 1. A double tap on the map zooms in by one level.
        let z0 = app.zoom();
        app.tap((cx, cy));
        app.tap((cx, cy));
        ok[0] = app.zoom() == z0 + 1;

        // 2. Two taps far apart are two single taps, not a double.
        let z1 = app.zoom();
        app.tap((cx + 60, cy));
        app.tap((cx + 140, cy));
        ok[1] = app.zoom() == z1;

        // 3. Dragging between the taps cancels the armed tap.
        app.tap((cx + 60, cy + 90));
        app.drag(30, 0);
        app.tap((cx + 60, cy + 90));
        ok[2] = app.zoom() == z1;

        // 4. A pan stops the view following the fix, so the shell's per-frame
        //    `set_location` cannot drag the map back; ??(recentre) resumes it.
        app.drag(180, 140);
        let panned = app.center();
        app.set_location(374_220_000, -1_220_841_000);
        let after_fix = app.center();
        let held = (after_fix.0 - panned.0).abs() < 10_000 && (after_fix.1 - panned.1).abs() < 10_000;
        app.recentre();
        let c = app.center();
        ok[3] = held && (c.0 - 374_220_000).abs() < 10_000 && (c.1 + 1_220_841_000).abs() < 10_000;

        // 5. A later fix replaces the previous one.
        app.set_location(515_074_000, -1_278_000);
        app.drag(-260, 0);
        app.recentre();
        let c = app.center();
        ok[4] = (c.0 - 515_074_000).abs() < 10_000 && (c.1 + 1_278_000).abs() < 10_000;

        // 6. A tap near the right edge puts the pin right of the centre (the
        //    old code added the area origin a second time).
        app.set_zoom(15);
        let right = area.0 + area.2 - 10;
        app.tap((right, cy));
        let pin = app.pin.unwrap_or((0, 0));
        ok[5] = pin.1 > app.center().1;

        // 7. A tap left of the centre moves the pin by the tapped world offset.
        let before = app.center();
        app.tap((cx - 40, cy));
        let pin = app.pin.unwrap_or((0, 0));
        let per_px = 360.0 / (TILE as f64 * (1u32 << 15) as f64);
        let want = before.1 as f64 / E7 - 40.0 * per_px;
        ok[6] = ((pin.1 as f64 / E7) - want).abs() < 0.0004;

        // 8. A tap below the centre is below the centre in latitude too.
        let z = app.zoom();
        let want_lat = world_to_lat(app.cy + 100.0, z);
        app.tap((cx, cy + 100));
        let pin = app.pin.unwrap_or((0, 0));
        ok[7] = ((pin.0 as f64 / E7) - want_lat).abs() < 0.0004;

        // 9. `busy` is false before the map knows its viewport.
        let mut idle = MapApp::new();
        idle.draw(&screen, (0, 0, 0, 0));
        ok[8] = !idle.busy();

        // 10. `busy` is true while visible tiles are still owed, so the host
        //     keeps polling and fills the view without a touch.
        let mut owed = MapApp::new();
        owed.set_location(515_074_000, -1_278_000);
        owed.draw(&screen, area);
        ok[9] = owed.busy();

        // 11. A tile that is cached but not yet decoded is still owed to the
        //     painter, so the host must keep repainting until it reaches the
        //     ring. (Device bug: four fetches, one painted tile, then idle
        //     forever because `busy` only looked at the download cache.)
        let mut cached = MapApp::new();
        cached.set_location(515_074_000, -1_278_000);
        cached.draw(&screen, area);
        let mut seeded = 0usize;
        unsafe {
            DEC_KEY = [0; RING];
            if let Some(v) = cached.visible() {
                let tiles = 1i64 << cached.zoom;
                cached.for_each_visible(&v, |tx, ty| {
                    if seeded >= RING {
                        return;
                    }
                    let key = tile_key(cached.zoom, tx.rem_euclid(tiles), ty);
                    ENC[seeded][..8].copy_from_slice(&[0u8; 8]);
                    META[seeded] = TileEnt {
                        key,
                        len: 8,
                        fails: 0,
                        retry: 0,
                        src: 0,
                    };
                    seeded += 1;
                });
            }
        }
        ok[10] = seeded > 0 && cached.busy();

        // 12. Once the retry budget is spent the map stops requesting frames
        //     instead of spinning on tiles that will never arrive.
        unsafe {
            let mut seen = 0usize;
            if let Some(v) = cached.visible() {
                let tiles = 1i64 << cached.zoom;
                cached.for_each_visible(&v, |tx, ty| {
                    let key = tile_key(cached.zoom, tx.rem_euclid(tiles), ty);
                    for i in 0..CACHE {
                        if META[i].key == key {
                            META[i].fails = MAX_FAILS;
                        }
                    }
                    seen += 1;
                });
            }
            ok[11] = seen > 0 && !cached.busy();
        }

        // 13. End to end: seed every visible tile with a real PNG (16x16;
        //     `decode_downsampled` upscales it into the 256x256 ring slot) and
        //     let the draw loop run for RING frames. Every tile must end up in
        //     the ring and `busy` must go quiet. This is the loop the host
        //     drives: one decode per frame, and it must terminate with a full
        //     map, not one tile and an idle shell.
        let mut filling = MapApp::new();
        filling.set_location(515_074_000, -1_278_000);
        filling.draw(&screen, area);
        let png_len = build_png_small();
        let mut planted = 0usize;
        unsafe {
            DEC_KEY = [0; RING];
            if let Some(v) = filling.visible() {
                let tiles = 1i64 << filling.zoom;
                filling.for_each_visible(&v, |tx, ty| {
                    if planted >= RING {
                        return;
                    }
                    let key = tile_key(filling.zoom, tx.rem_euclid(tiles), ty);
                    ENC[planted][..png_len].copy_from_slice(&PNG[..png_len]);
                    META[planted] = TileEnt {
                        key,
                        len: png_len as u32,
                        fails: 0,
                        retry: 0,
                        src: 0,
                    };
                    planted += 1;
                });
            }
            for _ in 0..RING + 2 {
                filling.draw(&screen, area);
            }
            let mut undecoded = 0usize;
            if let Some(v) = filling.visible() {
                let tiles = 1i64 << filling.zoom;
                filling.for_each_visible(&v, |tx, ty| {
                    let key = tile_key(filling.zoom, tx.rem_euclid(tiles), ty);
                    if !decoded_has(key) {
                        undecoded += 1;
                    }
                });
            }
            ok[12] = planted > 0 && undecoded == 0 && !filling.busy();
        }

        // 14. A finished transfer must hand its slot back. The host leaves the
        //     per-slot state at 2 (done) or 3 (error) forever, so treating
        //     anything but 0 as "owned" stranded every slot after its first
        //     use: on the device exactly four `fetchAsyncEx` lines appeared at
        //     launch and the map never requested another tile, leaving most of
        //     the view blank at every zoom level. Only 1 (running) may block.
        ok[13] = !slot_running(0) && !slot_running(2) && !slot_running(3) && slot_running(1);

        // 15. No request storm: a tile that already failed `MAX_FAILS` times
        //     must be dropped from the queue, and a tile with backoff pending
        //     must wait. Without this, one unstorable tile was re-requested
        //     thousands of times (750 `fetchAsyncEx` lines for a single URL on
        //     the device) and kept the shell at 100 % CPU. The patience for a
        //     wedged slot is also wall clock now, not poll count, because the
        //     repaint loop can run thousands of polls a second.
        ok[14] = wants_tile(false, false, 0, 0)
            && !wants_tile(false, false, 0, MAX_FAILS)
            && !wants_tile(false, false, DL_PATIENCE, 0)
            && !wants_tile(true, false, 0, 0)
            && !wants_tile(false, true, 0, 0);

        // 16. A tile that burned its retry budget draws a 'tile unavailable'
        //     hatch instead of the loading checker. The predicate must see the
        //     empty cache entry with the spent budget, and must not fire for a
        //     tile that merely has no entry yet.
        unsafe {
            let key = tile_key(filling.zoom, 0, 0);
            META[0] = TileEnt { key, len: 0, fails: MAX_FAILS, retry: 0, src: 1 };
            ok[15] = tile_given_up(key) && !tile_given_up(tile_key(filling.zoom, 7, 999_999));
        }

        // 17. Tile URLs: Esri World Imagery is the default basemap and uses the
        //     ArcGIS `{z}/{y}/{x}` order; the OSM raster fallback keeps
        //     `{z}/{x}/{y}.png`.
        let mut eb = [0u8; 128];
        let mut ob = [0u8; 128];
        let esri = tile_url(Src::Esri, 13, 658, 1588, &mut eb);
        let osm = tile_url(Src::Osm, 13, 658, 1588, &mut ob);
        ok[16] = esri
            == "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/13/1588/658"
            && osm == "https://tile.openstreetmap.org/13/658/1588.png";

        // 18. Scale bar: over London at z13 a kilometre is ~84 px, a round
        //     distance inside the 96 px cap.
        let mut sb = MapApp::new();
        sb.set_location(515_074_000, -1_278_000);
        sb.draw(&screen, area);
        let (bar_m, bar_px) = sb.scale_bar();
        ok[17] = bar_m == 1000 && bar_px >= 40 && bar_px <= 96;

        // 19. Pinch: +30 % crosses one integer level and keeps the residual
        //     scale around the fingers (a jump to 1.0 would snap under them).
        let mut pz = MapApp::new();
        pz.set_location(515_074_000, -1_278_000);
        pz.draw(&screen, area);
        let pz0 = pz.zoom();
        pz.pinch(30, cx + 100, cy + 40);
        let (ps, _) = pz.render_scale();
        ok[18] = pz.zoom() == pz0 + 1 && ps > 1.0 && ps < 1.2;

        // 20. Animated zoom: starts at half scale (zooming in one level) and
        //     settles at exactly 1.0 after the wall-clock window, whatever the
        //     frame rate is (a frame count made it faster than intended).
        let mut az = MapApp::new();
        az.set_location(515_074_000, -1_278_000);
        az.draw(&screen, area);
        az.zoom_at(az.zoom() + 1, (cx, cy));
        let s_start = az.render_scale().0;
        let t0 = k::uptime_ms();
        while k::uptime_ms().saturating_sub(t0) < ZOOM_ANIM_MS as u64 + 40 {
            core::hint::spin_loop();
        }
        az.poll();
        ok[19] = (s_start - 0.5).abs() < 0.2
            && az.zoom() == 14
            && (az.render_scale().0 - 1.0).abs() < 1e-9;

        // 21. The recentre chip glides home over GLIDE_FRAMES frames instead of
        //     teleporting, and lands exactly on the fix.
        let mut gl = MapApp::new();
        gl.set_location(515_074_000, -1_278_000);
        gl.draw(&screen, area);
        gl.set_location(374_220_000, -1_220_841_000);
        gl.recentre();
        gl.drag(300, 200);
        let before = gl.center();
        let btn = gl.btn_recentre;
        gl.tap((btn.0 + btn.2 / 2, btn.1 + btn.3 / 2));
        let mut moved = false;
        for _ in 0..GLIDE_FRAMES + 2 {
            gl.poll();
            if gl.center() != before {
                moved = true;
            }
        }
        let gc = gl.center();
        ok[20] = moved
            && (gc.0 - 374_220_000).abs() < 1000
            && (gc.1 + 1_220_841_000).abs() < 1000;

        // 22. Residual pinch scale settles back to 1.0 instead of snapping.
        let mut st = MapApp::new();
        st.set_location(515_074_000, -1_278_000);
        st.draw(&screen, area);
        st.pinch(30, cx, cy);
        let mid = st.render_scale().0;
        // The settle is wall-clock driven: let the finger-lift window pass.
        let t0 = k::uptime_ms();
        while k::uptime_ms().saturating_sub(t0) < PINCH_SETTLE_MS + 40 {
            core::hint::spin_loop();
        }
        st.poll(); // starts the wall-clock settle
        let t1 = k::uptime_ms();
        while k::uptime_ms().saturating_sub(t1) < 40 {
            core::hint::spin_loop();
        }
        let sv = st.render_scale().0;
        let saw_anim = sv > 1.0 && sv < mid;
        while k::uptime_ms().saturating_sub(t1) < SCALE_SETTLE_MS as u64 + 40 {
            core::hint::spin_loop();
        }
        st.poll();
        ok[21] = mid > 1.0 && saw_anim && (st.render_scale().0 - 1.0).abs() < 1e-9;

        // 23. The shell reports the *cumulative* scale change since the fingers
        //     went down (`(dist/start - 1) * 100` on every event), so a gesture
        //     that grows 10 %, 20 %, 25 %, 60 % owes two zoom steps in total ??        //     not one per event. Re-accumulating it turned a single spread into
        //     six levels on the device.
        let mut cum = MapApp::new();
        cum.set_location(515_074_000, -1_278_000);
        cum.draw(&screen, area);
        let cz0 = cum.zoom();
        cum.pinch(10, cx, cy);
        let s10 = cum.render_scale().0;
        cum.pinch(20, cx, cy);
        let s20 = cum.render_scale().0;
        cum.pinch(25, cx, cy);
        let z25 = cum.zoom();
        cum.pinch(60, cx, cy);
        let s60 = cum.render_scale().0;
        ok[22] = z25 == cz0 + 1
            && cum.zoom() == cz0 + 2
            && s10 > 1.05
            && s20 > 1.15
            && s60 > 1.05
            && s60 < 1.15;

        // 24. The shell synthesises a click where the first finger lifts, so a
        //     pinch would otherwise drop a pin (or arm a double tap) as it ends.
        //     A tap right after a pinch must be swallowed.
        let mut pt = MapApp::new();
        pt.set_location(515_074_000, -1_278_000);
        pt.draw(&screen, area);
        pt.pinch(30, cx, cy);
        let zt = pt.zoom();
        pt.tap((cx, cy));
        ok[23] = pt.pin.is_none() && pt.zoom() == zt && pt.tap_ms == 0;

        // 25. Zoom animation frames do not start a new gesture. The old code
        //     counted frames since the last pinch event, so with the animation
        //     loop running the step count reset between events and every event
        //     applied its steps again ??one spread went five levels on device.
        let mut fr = MapApp::new();
        fr.set_location(515_074_000, -1_278_000);
        fr.draw(&screen, area);
        let fz = fr.zoom();
        fr.pinch(30, cx, cy);
        let t2 = k::uptime_ms();
        while k::uptime_ms().saturating_sub(t2) < ZOOM_ANIM_MS as u64 + 40 {
            core::hint::spin_loop();
        }
        fr.poll();
        fr.pinch(30, cx, cy);
        let same = fr.zoom();
        fr.pinch(60, cx, cy);
        ok[24] = same == fz + 1 && fr.zoom() == fz + 2;

        // 26. A double tap while inertia is running stops the glide and zooms
        //     at the tapped point instead of the map fighting the animation.
        let mut dt = MapApp::new();
        dt.set_location(515_074_000, -1_278_000);
        dt.draw(&screen, area);
        dt.drag(120, 0);
        let dz = dt.zoom();
        let had_v = dt.vx != 0.0;
        let tx = cx + 40;
        let ty = cy + 20;
        dt.tap((tx, ty));
        dt.tap((tx, ty));
        ok[25] = had_v && dt.vx == 0.0 && dt.vy == 0.0 && dt.zoom() == dz + 1;

        // 27. The zoom percentage chip is up during/just after a zoom, reads a
        //     value between the two levels mid-animation, and is gone once its
        //     window expires.
        let mut zc = MapApp::new();
        zc.set_location(515_074_000, -1_278_000);
        zc.draw(&screen, area);
        zc.zoom_at(zc.zoom() + 1, (cx, cy));
        let fresh = k::uptime_ms().saturating_sub(zc.zoom_ms) < ZOOM_CHIP_MS as u64;
        let t3 = k::uptime_ms();
        while k::uptime_ms().saturating_sub(t3) < (ZOOM_ANIM_MS / 2) as u64 {
            core::hint::spin_loop();
        }
        // The chip reports the settled magnification of the level (100 % at the
        // opening z13, 200 % one level in), so it must read 200 % both while the
        // ease runs and after it, and be gone once its window expires.
        let mid_pct = zc.zoom_pct();
        zc.scale_t = 0;
        let end_pct = zc.zoom_pct();
        zc.zoom_ms = k::uptime_ms().saturating_sub(ZOOM_CHIP_MS as u64 + 50);
        let expired = k::uptime_ms().saturating_sub(zc.zoom_ms) >= ZOOM_CHIP_MS as u64;
        ok[26] = fresh && mid_pct == 200 && end_pct == 200 && expired;

        // 28. The chip/label windows keep the repaint loop alive (otherwise the
        //     shell stops drawing the moment the zoom animation ends and the
        //     chip freezes on screen instead of fading).
        let mut an = MapApp::new();
        an.set_location(515_074_000, -1_278_000);
        an.draw(&screen, area);
        an.zoom_at(an.zoom() + 1, (cx, cy));
        let busy_chip = an.animating();
        an.zoom_ms = k::uptime_ms()
            .saturating_sub(ZOOM_CHIP_MS as u64 + OVERLAY_ERASE_MS as u64 + 50);
        an.scale_t = 0;
        let idle_chip = an.animating();
        ok[27] = busy_chip && !idle_chip;

        // 29. A zoom-button press during an ease continues from the rendered
        //     scale: no jump back to the step's start, and the glide is gone.
        let mut pg = MapApp::new();
        pg.set_location(515_074_000, -1_278_000);
        pg.draw(&screen, area);
        pg.zoom_at(pg.zoom() + 1, (cx, cy));
        // Simulate a mid-ease frame: 90 % of the way from 0.55 to 1.0.
        pg.scale_from = 0.55;
        pg.scale_t = 1;
        pg.scale_ms = 180;
        pg.scale_start = k::uptime_ms().saturating_sub(162);
        pg.vx = 12.0;
        let cur = pg.render_scale().0;
        let before_zoom = pg.zoom();
        pg.tap((pg.btn_zoom_in.0 + 10, pg.btn_zoom_in.1 + 10));
        let cont = (pg.scale_from - cur * 0.5).abs() < 0.02;
        ok[28] = pg.zoom() == before_zoom + 1 && pg.vx == 0.0 && pg.glide.is_none() && cont;

        // 30. Decode budget is one tile a frame, and the placeholder policy lets
        //     a missing mandatory tile borrow the previous level for at most
        //     PENDING_ROUNDS_MAX passes.
        let mut ph = MapApp::new();
        ph.pending_rounds = 0;
        let young_parent = ph.parent_placeholder_ok();
        ph.pending_rounds = PENDING_ROUNDS_MAX;
        let last_parent = ph.parent_placeholder_ok();
        ph.pending_rounds = PENDING_ROUNDS_MAX + 1;
        let honest_placeholder = !ph.parent_placeholder_ok();
        ok[29] = DECODE_PER_FRAME == 1 && young_parent && last_parent && honest_placeholder;

        // 31. Long press (600 ms, no movement) reloads the visible tiles instead
        //     of dropping a pin.
        let mut lp = MapApp::new();
        lp.set_location(515_074_000, -1_278_000);
        lp.draw(&screen, area);
        lp.stop_motion(); // shell touch-down
        lp.press_ms = k::uptime_ms().saturating_sub(LONG_PRESS_MS + 50);
        lp.press_moved = false;
        lp.tap((cx, cy));
        ok[30] = lp.reloads == 1 && lp.pin.is_none() && lp.zoom() == 13;

        // 32. A short tap still drops a pin (and does not reload), and a drag
        //     longer than the press means the release is not a long press.
        let mut st = MapApp::new();
        st.set_location(515_074_000, -1_278_000);
        st.draw(&screen, area);
        st.stop_motion();
        st.press_ms = k::uptime_ms().saturating_sub(100);
        st.tap((cx, cy));
        let short_pin = st.pin.is_some() && st.reloads == 0;
        let mut md = MapApp::new();
        md.set_location(515_074_000, -1_278_000);
        md.draw(&screen, area);
        md.stop_motion();
        md.press_ms = k::uptime_ms().saturating_sub(LONG_PRESS_MS + 50);
        md.drag(40, 0);
        md.tap((cx, cy));
        ok[31] = short_pin && md.reloads == 0;

        // 33. The OSM attribution chip is a control: tapping its painted rect
        //     asks the shell to open the copyright page and does not drop a pin.
        let mut ac = MapApp::new();
        ac.set_location(515_074_000, -1_278_000);
        ac.draw(&screen, area);
        let ar = ac.attr_rect;
        ac.tap((ar.0 + ar.2 / 2, ar.1 + ar.3 / 2));
        ok[32] = ar.2 > 0 && ac.osm_opens == 1 && ac.pin.is_none();

        let mut passed = 0u64;
        let mut bits = 0u64;
        for (i, good) in ok.iter().enumerate() {
            if *good {
                passed += 1;
                bits |= 1u64 << i;
            }
        }
        unsafe {
            INFO[0] = 33;
            INFO[1] = passed;
            INFO[2] = app.zoom() as u64;
            INFO[3] = app.center().0 as u64;
            INFO[4] = app.center().1 as u64;
            INFO[5] = app.pin.map_or(0, |p| p.0 as u64);
        }
        bits
    }

    /// Numbers behind `kimi_test_map_bugs`.
    static mut INFO: [u64; 6] = [0; 6];

    /// `[checks, passed, zoom, lat7, lon7, pin_lat7]`.
    #[no_mangle]
    pub extern "C" fn kimi_test_map_bugs_info(out: *mut u64, cap: usize) -> u64 {
        if out.is_null() || cap < 6 {
            return 0;
        }
        unsafe {
            for i in 0..6 { *out.add(i) = INFO[i]; }
        }
        6
    }

}
