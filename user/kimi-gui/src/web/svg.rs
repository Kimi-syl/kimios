//! Minimal SVG rasteriser for the browser engine.
//!
//! This covers the subset of static SVG that real pages use for icons and
//! logos: `<svg>` with `viewBox`/`width`/`height`/`preserveAspectRatio`,
//! nested `<g>` groups with `transform`, the basic shapes (`path`, `rect`,
//! `circle`, `ellipse`, `line`, `polyline`, `polygon`) and the presentation
//! attributes (`fill`, `fill-opacity`, `fill-rule`, `stroke`,
//! `stroke-width`, `stroke-opacity`, `opacity`, `color`) plus a small inline
//! `style` parser.
//!
//! Curves and arcs are flattened into polylines, fills use a scanline
//! rasteriser with non-zero or even-odd winding and the stroke is built from
//! per-segment quads with round joins. Rows are supersampled four times and
//! horizontal coverage is measured exactly, so the result is anti-aliased.
//!
//! `<use href="#id">` is resolved for ids in the same document (shapes,
//! `<g>`/`<a>` wrappers and `<symbol>`/nested `<svg>` templates). A symbol's
//! `viewBox` is fitted into the box the `<use>` asks for (`width`/`height` on
//! the use, else the symbol's own attributes) before its content is drawn, and
//! `x`/`y`/`transform` on the `<use>` itself compose as usual. Nested
//! instances resolve too; ids already being expanded are dropped, so a
//! self-referencing `<use>` draws once and stops instead of recursing.
//!
//! Paint servers: `linearGradient`/`radialGradient` (plus their `repeating-`
//! forms via `spreadMethod`) are collected from anywhere in the document and
//! reached through `fill="url(#id)"` / `stroke="url(#id)"`. Stops honour
//! `offset`, `stop-color` and `stop-opacity` (attribute or inline style), and
//! gradients inherit through `xlink:href`/`href`. `gradientUnits`
//! `objectBoundingBox` (default) and `userSpaceOnUse` are both mapped; percent
//! coordinates are accepted. A reference to an unknown id paints nothing, as
//! SVG requires.
//!
//! `<text>` is painted through the UI font atlas: `x`, `y` (baseline),
//! `font-size`, `text-anchor` (`start`/`middle`/`end`), `font-weight` (bold is
//! synthesised by a second pass), `fill` and the accumulated element
//! `transform` are honoured, and each destination pixel is mapped back through
//! the inverse transform so rotated and scaled text is exact. `<tspan>` runs
//! share the line (the pen carries on from the previous run) and may override
//! `x`, `y`, `font-size`, `text-anchor`, `font-weight` and `fill`; characters
//! missing from the atlas fall back to the CJK face and then to the built-in
//! 8x8 font.
//!
//! Not supported (ignored, not errors): patterns, filters, clip paths, masks,
//! markers, CSS stylesheets, `<textPath>`, `font-family` selection (every run
//! uses the UI font) and dashed strokes. `currentColor` resolves to the colour
//! property, which callers leave at black. Pathological documents are rejected
//! rather than rendered badly.
//!
//! Everything lives in fixed static buffers: this module never allocates and
//! is safe to call from the no_std browser crate.

use core::cell::UnsafeCell;

use super::{GradSpec, GradStop};
use crate::font_data::{self, Font};

/// Largest raster this module will produce (matches the image store limit).
const MAX_DIM: usize = 4096;
/// Pixel budget for an SVG whose natural size is too big for the image store.
/// The store holds 512K pixels for the whole page, so a document that would be
/// rejected outright is decoded at a size that leaves room for its neighbours:
/// the Debian home page pulls eight Inkscape pages (`width="540mm"`, 2040x1536
/// user units) at once, and 48K px each (about 252x190) is already far more
/// than an icon is ever shown at.
const INTRINSIC_PX_BUDGET: usize = 48 * 1024;
/// Gradients kept per document.
const GRAD_CAP: usize = 16;
/// Stops kept per gradient.
const GSTOP_CAP: usize = 8;
/// Maximum number of edges in one fill or stroke pass.
const EDGE_CAP: usize = 12288;
/// Maximum number of polyline points in one shape.
const PTS_CAP: usize = 16384;
/// Maximum number of subpaths in one shape.
const SP_CAP: usize = 512;
/// Maximum number of scanline crossings kept per sub-row.
const IX_CAP: usize = 2048;
/// Vertical supersampling factor.
const SUB: usize = 4;
/// Coverage of a fully covered pixel (SUB * 256).
const COV_ONE: u32 = (SUB as u32) * 256;
/// Nested group depth limit.
const MAX_DEPTH: usize = 32;
/// Attributes kept per tag.
const MAX_ATTRS: usize = 32;
/// Tags processed before giving up (defends against huge documents).
const MAX_TAGS: usize = 200000;

const PI: f32 = 3.14159265358979;
const TAU: f32 = 6.28318530717959;
const KAPPA: f32 = 0.55228474983079;

/// One rasterised scanline edge in device space.
#[derive(Clone, Copy)]
struct Edge {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    ymin: f32,
    ymax: f32,
}

const EDGE_ZERO: Edge = Edge { x0: 0.0, y0: 0.0, x1: 0.0, y1: 0.0, ymin: 0.0, ymax: 0.0 };

/// Scratch buffers used by one rasterisation pass.
/// One gradient colour stop.
#[derive(Clone, Copy)]
struct GStop {
    off: f32,
    color: u32,
}

const GSTOP_ZERO: GStop = GStop { off: 0.0, color: 0 };

/// One paint-server definition collected from the document.
#[derive(Clone, Copy)]
struct GDef {
    exists: bool,
    hash: u32,
    /// 0 linear, 1 radial.
    kind: u8,
    /// 0 objectBoundingBox, 1 userSpaceOnUse.
    units: u8,
    /// 0 pad, 1 reflect, 2 repeat.
    spread: u8,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    n: u8,
    stops: [GStop; GSTOP_CAP],
}

const GDEF_NEW: GDef = GDef {
    exists: false,
    hash: 0,
    kind: 0,
    units: 0,
    spread: 0,
    x1: 0.0,
    y1: 0.0,
    x2: 1.0,
    y2: 0.0,
    cx: 0.5,
    cy: 0.5,
    rx: 0.5,
    ry: 0.5,
    n: 0,
    stops: [GSTOP_ZERO; GSTOP_CAP],
};

struct Buf {
    edges: [Edge; EDGE_CAP],
    ne: usize,
    pts: [(f32, f32); PTS_CAP],
    np: usize,
    sp: [u32; SP_CAP],
    sp_closed: [bool; SP_CAP],
    nsp: usize,
    cov: [u32; MAX_DIM],
    ix: [f32; IX_CAP],
    idir: [i8; IX_CAP],
    grads: [GDef; GRAD_CAP],
    ngrad: usize,
    /// Index of the gradient whose `<stop>` children are being collected.
    open_grad: i16,
    /// Whether the open gradient has produced a stop of its own yet.
    open_own: bool,
}

const BUF_INIT: Buf = Buf {
    edges: [EDGE_ZERO; EDGE_CAP],
    ne: 0,
    pts: [(0.0, 0.0); PTS_CAP],
    np: 0,
    sp: [0; SP_CAP],
    sp_closed: [false; SP_CAP],
    nsp: 0,
    cov: [0; MAX_DIM],
    ix: [0.0; IX_CAP],
    idir: [0; IX_CAP],
    grads: [GDEF_NEW; GRAD_CAP],
    ngrad: 0,
    open_grad: -1,
    open_own: false,
};

struct BufCell(UnsafeCell<Buf>);

// SAFETY: the renderer runs on the single UI thread of the browser and is
// never re-entered (rasterize does not call itself).
unsafe impl Sync for BufCell {}

static BUF: BufCell = BufCell(UnsafeCell::new(BUF_INIT));

fn buf() -> &'static mut Buf {
    // SAFETY: see the comment on BufCell: single threaded and non-re-entrant.
    unsafe { &mut *BUF.0.get() }
}

/// Affine transform: x' = a*x + c*y + e, y' = b*x + d*y + f.
#[derive(Clone, Copy)]
struct Mat {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Mat {
    const ID: Mat = Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    fn mul(&self, o: &Mat) -> Mat {
        Mat {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
        }
    }

    fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }

    /// Inverse affine, used to map a device pixel back to user space (text
    /// glyphs are painted by walking the transformed bounding box).
    fn inv(&self) -> Mat {
        let det = self.a * self.d - self.b * self.c;
        if !(fabsf(det) > 1.0e-9) {
            return Mat::ID;
        }
        let id = 1.0 / det;
        let a = self.d * id;
        let b = -self.b * id;
        let c = -self.c * id;
        let d = self.a * id;
        Mat { a, b, c, d, e: -(a * self.e + c * self.f), f: -(b * self.e + d * self.f) }
    }

    /// Largest axis scale factor, used to adapt the flattening tolerance.
    fn scale(&self) -> f32 {
        let sx = fsqrt(self.a * self.a + self.b * self.b);
        let sy = fsqrt(self.c * self.c + self.d * self.d);
        if sx > sy { sx } else { sy }
    }
}

/// Inherited drawing state for one element.
#[derive(Clone, Copy)]
struct Ctx {
    tf: Mat,
    fill: u32,
    has_fill: bool,
    fill_op: u8,
    stroke: u32,
    has_stroke: bool,
    stroke_op: u8,
    width: f32,
    /// `stroke-linecap`: 0 butt, 1 round (initial), 2 square.
    cap: u8,
    /// `stroke-linejoin`: 0 miter, 1 round (initial), 2 bevel. Only round and
    /// bevel differ in output; a miter join is drawn as a bevel.
    join: u8,
    rule: u8,
    opacity: u8,
    tol: f32,
    color: u32,
    /// Hash of a `url(#id)` fill paint server, 0 for a plain colour fill.
    fill_grad: u32,
    /// Hash of a `url(#id)` stroke paint server, 0 for a plain colour stroke.
    stroke_grad: u32,
    /// User-space viewport size, the reference for percentage lengths on inner
    /// elements (`width="50%"`): the root `viewBox` size, or the document's
    /// natural size when there is no viewBox. 0 means "unknown".
    vw: f32,
    vh: f32,
}

const CTX_INIT: Ctx = Ctx {
    tf: Mat::ID,
    fill: 0x000000ff,
    has_fill: true,
    fill_op: 255,
    stroke: 0,
    has_stroke: false,
    stroke_op: 255,
    width: 1.0,
    cap: 1,
    join: 1,
    rule: 0,
    opacity: 255,
    tol: 0.25,
    color: 0x000000ff,
    fill_grad: 0,
    stroke_grad: 0,
    vw: 0.0,
    vh: 0.0,
};

/// Path building state (current point in user space).
struct PB {
    cur: (f32, f32),
    start: (f32, f32),
    have: bool,
}

// ---------------------------------------------------------------------------
// Small float helpers (core has no libm, so these are hand written).
// ---------------------------------------------------------------------------

fn fabsf(x: f32) -> f32 {
    if x < 0.0 { -x } else { x }
}

fn fsqrt(x: f32) -> f32 {
    if !(x > 0.0) {
        return 0.0;
    }
    if x > 1.0e30 {
        return x;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1fbd1df5);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y
}

fn fceil(x: f32) -> f32 {
    let t = x as i64;
    let t = t as f32;
    if t < x { t + 1.0 } else { t }
}

fn ffloor(x: f32) -> f32 {
    let t = x as i64;
    let t = t as f32;
    if t > x { t - 1.0 } else { t }
}

fn sinf(x: f32) -> f32 {
    let mut v = x;
    if !(v > -1.0e6 && v < 1.0e6) {
        return 0.0;
    }
    let k = (v * (1.0 / TAU)) as i64;
    v -= k as f32 * TAU;
    if v > PI {
        v -= TAU;
    } else if v < -PI {
        v += TAU;
    }
    let x2 = v * v;
    v * (1.0
        - x2 * (1.0 / 6.0
            - x2 * (1.0 / 120.0
                - x2 * (1.0 / 5040.0 - x2 * (1.0 / 362880.0 - x2 * (1.0 / 39916800.0))))))
}

fn cosf(x: f32) -> f32 {
    sinf(x + PI * 0.5)
}

fn tanf(x: f32) -> f32 {
    let c = cosf(x);
    if fabsf(c) < 1.0e-6 {
        if x >= 0.0 { 1.0e6 } else { -1.0e6 }
    } else {
        sinf(x) / c
    }
}

/// atan on [-inf, inf], accurate enough for arc geometry.
fn atanf(x: f32) -> f32 {
    let ax = fabsf(x);
    let mut v = ax;
    if ax > 1.0 {
        v = 1.0 / ax;
    }
    let v2 = v * v;
    let r = v
        * (0.9998660 + v2 * (-0.3302995 + v2 * (0.1801410 + v2 * (-0.0851330 + v2 * 0.0208351))));
    let r = if ax > 1.0 { PI * 0.5 - r } else { r };
    if x < 0.0 { -r } else { r }
}

fn atan2f(y: f32, x: f32) -> f32 {
    if x > 0.0 {
        atanf(y / x)
    } else if x < 0.0 {
        if y >= 0.0 { atanf(y / x) + PI } else { atanf(y / x) - PI }
    } else if y > 0.0 {
        PI * 0.5
    } else if y < 0.0 {
        -PI * 0.5
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// Byte scanning helpers.
// ---------------------------------------------------------------------------

fn is_ws(c: u8) -> bool {
    c == b' ' || c == b'\t' || c == b'\r' || c == b'\n' || c == 0x0c
}

fn skip_ws(d: &[u8], p: &mut usize) {
    while *p < d.len() && is_ws(d[*p]) {
        *p += 1;
    }
}

fn skip_ws_comma(d: &[u8], p: &mut usize) {
    while *p < d.len() && (is_ws(d[*p]) || d[*p] == b',') {
        *p += 1;
    }
}

fn eq_ci(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i].to_ascii_lowercase() != b[i].to_ascii_lowercase() {
            return false;
        }
        i += 1;
    }
    true
}

fn trim(v: &[u8]) -> &[u8] {
    let mut a = 0;
    let mut b = v.len();
    while a < b && is_ws(v[a]) {
        a += 1;
    }
    while b > a && is_ws(v[b - 1]) {
        b -= 1;
    }
    &v[a..b]
}

fn num(v: &[u8], p: &mut usize) -> Option<f32> {
    skip_ws_comma(v, p);
    if *p >= v.len() {
        return None;
    }
    let start = *p;
    let mut neg = false;
    if v[*p] == b'+' || v[*p] == b'-' {
        neg = v[*p] == b'-';
        *p += 1;
    }
    let mut int_part: f64 = 0.0;
    let mut any = false;
    while *p < v.len() && v[*p].is_ascii_digit() {
        int_part = int_part * 10.0 + (v[*p] - b'0') as f64;
        *p += 1;
        any = true;
        if int_part > 1.0e12 {
            int_part = 1.0e12;
        }
    }
    let mut frac: f64 = 0.0;
    let mut scale = 1.0f64;
    if *p < v.len() && v[*p] == b'.' {
        *p += 1;
        while *p < v.len() && v[*p].is_ascii_digit() {
            frac = frac * 10.0 + (v[*p] - b'0') as f64;
            scale *= 10.0;
            *p += 1;
            any = true;
        }
    }
    if !any {
        *p = start;
        return None;
    }
    let mut val = int_part + frac / scale;
    if *p < v.len() && (v[*p] == b'e' || v[*p] == b'E') {
        let save = *p;
        *p += 1;
        let mut eneg = false;
        if *p < v.len() && (v[*p] == b'+' || v[*p] == b'-') {
            eneg = v[*p] == b'-';
            *p += 1;
        }
        if *p < v.len() && v[*p].is_ascii_digit() {
            let mut e: i32 = 0;
            while *p < v.len() && v[*p].is_ascii_digit() {
                e = e * 10 + (v[*p] - b'0') as i32;
                *p += 1;
                if e > 38 {
                    e = 38;
                }
            }
            let mut mul = 1.0f64;
            let mut i = 0;
            while i < e {
                mul *= 10.0;
                i += 1;
            }
            if eneg { val /= mul; } else { val *= mul; }
        } else {
            *p = save;
        }
    }
    let mut out = val as f32;
    if neg {
        out = -out;
    }
    Some(out)
}

/// Parse a length (px by default, a few absolute units, no percentages).
fn length_px(v: &[u8]) -> Option<f32> {
    let v = trim(v);
    let mut p = 0usize;
    let n = num(v, &mut p)?;
    let unit = trim(&v[p..]);
    let scale = if unit.is_empty() || eq_ci(unit, b"px") {
        1.0
    } else if eq_ci(unit, b"pt") {
        1.3333333
    } else if eq_ci(unit, b"pc") {
        16.0
    } else if eq_ci(unit, b"mm") {
        3.7795275
    } else if eq_ci(unit, b"cm") {
        37.795275
    } else if eq_ci(unit, b"in") {
        96.0
    } else if eq_ci(unit, b"em") {
        16.0
    } else if eq_ci(unit, b"ex") {
        8.0
    } else {
        return None;
    };
    Some(n * scale)
}

/// Parse a length that may be a percentage of `base` (`"50%"`), else a plain
/// length. `base <= 0.0` means the viewport is unknown, so a percentage is
/// ignored rather than resolved against zero.
fn pct_px(v: &[u8], base: f32) -> Option<f32> {
    let v = trim(v);
    if v.is_empty() {
        return None;
    }
    if v[v.len() - 1] == b'%' {
        if !(base > 0.0) {
            return None;
        }
        let mut p = 0usize;
        let n = num(&v[..v.len() - 1], &mut p)?;
        return Some(n * base / 100.0);
    }
    length_px(v)
}

/// Parse an opacity value: 0..1 or a percentage, clamped to a byte.
fn opacity_u8(v: &[u8]) -> Option<u8> {
    let v = trim(v);
    let mut p = 0usize;
    let n = num(v, &mut p)?;
    let pct = p < v.len() && v[p] == b'%';
    let f = if pct { n * 0.01 } else { n };
    let f = if f < 0.0 { 0.0 } else if f > 1.0 { 1.0 } else { f };
    Some((f * 255.0 + 0.5) as u8)
}

fn hex_val(c: u8) -> Option<u32> {
    match c {
        b'0'..=b'9' => Some((c - b'0') as u32),
        b'a'..=b'f' => Some((c - b'a' + 10) as u32),
        b'A'..=b'F' => Some((c - b'A' + 10) as u32),
        _ => None,
    }
}

fn named_color(name: &[u8]) -> Option<u32> {
    const NAMES: [(&[u8], u32); 22] = [
        (b"black", 0x000000ff),
        (b"silver", 0xc0c0c0ff),
        (b"gray", 0x808080ff),
        (b"grey", 0x808080ff),
        (b"white", 0xffffffff),
        (b"maroon", 0x800000ff),
        (b"red", 0xff0000ff),
        (b"purple", 0x800080ff),
        (b"fuchsia", 0xff00ffff),
        (b"green", 0x008000ff),
        (b"lime", 0x00ff00ff),
        (b"olive", 0x808000ff),
        (b"yellow", 0xffff00ff),
        (b"navy", 0x000080ff),
        (b"blue", 0x0000ffff),
        (b"teal", 0x008080ff),
        (b"aqua", 0x00ffffff),
        (b"cyan", 0x00ffffff),
        (b"magenta", 0xff00ffff),
        (b"orange", 0xffa500ff),
        (b"transparent", 0x00000000),
        (b"currentcolor", 0x00000000),
    ];
    let mut i = 0;
    while i < NAMES.len() {
        if eq_ci(name, NAMES[i].0) {
            return Some(NAMES[i].1);
        }
        i += 1;
    }
    None
}

/// Parse a paint value into 0xRRGGBBAA. `currentcolor` maps to `cur`.
fn color_value(v: &[u8], cur: u32) -> Option<u32> {
    let v = trim(v);
    if v.is_empty() {
        return None;
    }
    if eq_ci(v, b"currentcolor") {
        return Some(cur);
    }
    if let Some(c) = named_color(v) {
        return Some(c);
    }
    if v[0] == b'#' {
        let h = &v[1..];
        if h.len() == 3 || h.len() == 4 {
            let mut out = 0u32;
            let mut i = 0;
            while i < h.len() {
                let n = hex_val(h[i])?;
                out = (out << 8) | (n * 17);
                i += 1;
            }
            if h.len() == 3 {
                out = (out << 8) | 0xff;
            }
            return Some(out);
        }
        if h.len() == 6 || h.len() == 8 {
            let mut out = 0u32;
            let mut i = 0;
            while i < h.len() {
                let hi = hex_val(h[i])?;
                let lo = hex_val(h[i + 1])?;
                out = (out << 8) | (hi * 16 + lo);
                i += 2;
            }
            if h.len() == 6 {
                out = (out << 8) | 0xff;
            }
            return Some(out);
        }
        return None;
    }
    let rgb = v.len() > 4 && eq_ci(&v[..4], b"rgb(");
    let rgba = v.len() > 5 && eq_ci(&v[..5], b"rgba(");
    if rgb || rgba {
        let mut p = 0usize;
        while p < v.len() && v[p] != b'(' {
            p += 1;
        }
        p += 1;
        let mut ch = [0u32; 4];
        let mut n = 0;
        while n < 4 {
            skip_ws_comma(v, &mut p);
            if p >= v.len() {
                break;
            }
            let x = match num(v, &mut p) {
                Some(x) => x,
                None => break,
            };
            if p < v.len() && v[p] == b'%' {
                ch[n] = ((x * 2.55) + 0.5) as u32;
                p += 1;
            } else {
                ch[n] = x as u32;
            }
            n += 1;
        }
        if n >= 3 {
            let a = if n >= 4 { ch[3] } else { 255 };
            return Some(
                (ch[0].min(255) << 24)
                    | (ch[1].min(255) << 16)
                    | (ch[2].min(255) << 8)
                    | a.min(255),
            );
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Tag and attribute scanning.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Attr {
    n0: u32,
    n1: u32,
    v0: u32,
    v1: u32,
}

const ATTR_ZERO: Attr = Attr { n0: 0, n1: 0, v0: 0, v1: 0 };

#[derive(Clone, Copy)]
struct Tag {
    name0: usize,
    name1: usize,
    end: bool,
    self_close: bool,
    nattr: usize,
}

fn read_tag(d: &[u8], p: &mut usize, attrs: &mut [Attr; MAX_ATTRS]) -> Option<Tag> {
    let n = d.len();
    loop {
        while *p < n && d[*p] != b'<' {
            *p += 1;
        }
        if *p + 1 >= n {
            return None;
        }
        if d[*p + 1] == b'!' {
            if d[*p..].starts_with(b"<!--") {
                let mut q = *p + 4;
                while q + 2 < n && !(d[q] == b'-' && d[q + 1] == b'-' && d[q + 2] == b'>') {
                    q += 1;
                }
                *p = if q + 3 <= n { q + 3 } else { n };
                continue;
            }
            let mut q = *p + 2;
            while q < n && d[q] != b'>' {
                q += 1;
            }
            *p = if q < n { q + 1 } else { n };
            continue;
        }
        if d[*p + 1] == b'?' {
            let mut q = *p + 2;
            while q + 1 < n && !(d[q] == b'?' && d[q + 1] == b'>') {
                q += 1;
            }
            *p = if q + 2 <= n { q + 2 } else { n };
            continue;
        }
        break;
    }
    *p += 1;
    let mut end = false;
    if *p < n && d[*p] == b'/' {
        end = true;
        *p += 1;
    }
    let name0 = *p;
    while *p < n && !is_ws(d[*p]) && d[*p] != b'>' && d[*p] != b'/' {
        *p += 1;
    }
    let name1 = *p;
    let mut nattr = 0usize;
    let mut self_close = false;
    loop {
        while *p < n && (is_ws(d[*p]) || d[*p] == b'/') {
            if d[*p] == b'/' {
                self_close = true;
            }
            *p += 1;
        }
        if *p >= n {
            break;
        }
        if d[*p] == b'>' {
            *p += 1;
            break;
        }
        let a0 = *p;
        while *p < n && !is_ws(d[*p]) && d[*p] != b'=' && d[*p] != b'>' && d[*p] != b'/' {
            *p += 1;
        }
        let a1 = *p;
        skip_ws(d, p);
        let mut v0 = a1;
        let mut v1 = a1;
        if *p < n && d[*p] == b'=' {
            *p += 1;
            skip_ws(d, p);
            if *p < n && (d[*p] == b'"' || d[*p] == b'\'') {
                let q = d[*p];
                *p += 1;
                v0 = *p;
                while *p < n && d[*p] != q {
                    *p += 1;
                }
                v1 = *p;
                if *p < n {
                    *p += 1;
                }
            } else {
                v0 = *p;
                while *p < n && !is_ws(d[*p]) && d[*p] != b'>' {
                    *p += 1;
                }
                v1 = *p;
            }
        }
        if nattr < MAX_ATTRS && a1 > a0 {
            attrs[nattr] = Attr { n0: a0 as u32, n1: a1 as u32, v0: v0 as u32, v1: v1 as u32 };
            nattr += 1;
        }
        if self_close && *p < n && d[*p] == b'>' {
            *p += 1;
            break;
        }
    }
    Some(Tag { name0, name1, end, self_close, nattr })
}

fn attr_val<'a>(d: &'a [u8], attrs: &[Attr], nattr: usize, name: &[u8]) -> Option<&'a [u8]> {
    let mut i = 0;
    while i < nattr {
        let a = attrs[i];
        let n0 = a.n0 as usize;
        let n1 = a.n1 as usize;
        if n1 <= d.len() && eq_ci(&d[n0..n1], name) {
            let v0 = a.v0 as usize;
            let v1 = a.v1 as usize;
            if v1 <= d.len() && v0 <= v1 {
                return Some(&d[v0..v1]);
            }
        }
        i += 1;
    }
    None
}

fn skip_subtree(d: &[u8], p: &mut usize, name: &[u8]) {
    let mut attrs = [ATTR_ZERO; MAX_ATTRS];
    let mut depth = 1usize;
    let mut guard = 0usize;
    while let Some(t) = read_tag(d, p, &mut attrs) {
        guard += 1;
        if guard > MAX_TAGS {
            return;
        }
        if !eq_ci(&d[t.name0..t.name1], name) {
            continue;
        }
        if t.end {
            depth -= 1;
            if depth == 0 {
                return;
            }
        } else if !t.self_close {
            depth += 1;
        }
    }
}

fn find_root(d: &[u8], p: &mut usize, attrs: &mut [Attr; MAX_ATTRS], nattr: &mut usize) -> bool {
    let mut guard = 0usize;
    while let Some(t) = read_tag(d, p, attrs) {
        guard += 1;
        if guard > MAX_TAGS {
            return false;
        }
        if !t.end && eq_ci(&d[t.name0..t.name1], b"svg") {
            *nattr = t.nattr;
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Transform and style parsing.
// ---------------------------------------------------------------------------

fn parse_transform(v: &[u8], parent: &Mat) -> Mat {
    let mut acc = *parent;
    let mut p = 0usize;
    let n = v.len();
    loop {
        skip_ws_comma(v, &mut p);
        if p >= n {
            break;
        }
        let n0 = p;
        while p < n && !is_ws(v[p]) && v[p] != b'(' && v[p] != b',' {
            p += 1;
        }
        let name = &v[n0..p];
        skip_ws(v, &mut p);
        if p >= n || v[p] != b'(' {
            break;
        }
        p += 1;
        let a0 = p;
        while p < n && v[p] != b')' {
            p += 1;
        }
        let args = &v[a0..p];
        if p < n {
            p += 1;
        }
        let mut q = 0usize;
        let mut vals = [0.0f32; 6];
        let mut nv = 0;
        while nv < 6 {
            match num(args, &mut q) {
                Some(x) => {
                    vals[nv] = x;
                    nv += 1;
                }
                None => break,
            }
        }
        let m = if eq_ci(name, b"translate") {
            Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: vals[0], f: if nv > 1 { vals[1] } else { 0.0 } }
        } else if eq_ci(name, b"scale") {
            let sy = if nv > 1 { vals[1] } else { vals[0] };
            Mat { a: vals[0], b: 0.0, c: 0.0, d: sy, e: 0.0, f: 0.0 }
        } else if eq_ci(name, b"rotate") {
            let ang = vals[0] * (PI / 180.0);
            let (s, c) = (sinf(ang), cosf(ang));
            let rot = Mat { a: c, b: s, c: -s, d: c, e: 0.0, f: 0.0 };
            if nv >= 3 {
                let t1 = Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: vals[1], f: vals[2] };
                let t2 = Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: -vals[1], f: -vals[2] };
                t1.mul(&rot).mul(&t2)
            } else {
                rot
            }
        } else if eq_ci(name, b"matrix") && nv >= 6 {
            Mat { a: vals[0], b: vals[1], c: vals[2], d: vals[3], e: vals[4], f: vals[5] }
        } else if eq_ci(name, b"skewx") {
            Mat { a: 1.0, b: 0.0, c: tanf(vals[0] * (PI / 180.0)), d: 1.0, e: 0.0, f: 0.0 }
        } else if eq_ci(name, b"skewy") {
            Mat { a: 1.0, b: tanf(vals[0] * (PI / 180.0)), c: 0.0, d: 1.0, e: 0.0, f: 0.0 }
        } else {
            Mat::ID
        };
        acc = acc.mul(&m);
    }
    acc
}

// ---------------------------------------------------------------------------
// Gradient paint servers.
// ---------------------------------------------------------------------------

/// FNV-1a hash of an element id. Zero is reserved for "no paint server".
fn grad_hash(id: &[u8]) -> u32 {
    let mut h = 2166136261u32;
    let mut i = 0usize;
    while i < id.len() {
        h ^= id[i] as u32;
        h = h.wrapping_mul(16777619);
        i += 1;
    }
    if h == 0 {
        1
    } else {
        h
    }
}

/// Parse a `url(#id)` paint value and return the referenced id hash.
fn grad_ref_id(v: &[u8]) -> Option<u32> {
    let v = trim(v);
    if v.len() < 6 {
        return None;
    }
    if !(v[0] == b'u' || v[0] == b'U')
        || !(v[1] == b'r' || v[1] == b'R')
        || !(v[2] == b'l' || v[2] == b'L')
        || v[3] != b'('
    {
        return None;
    }
    let mut i = 4usize;
    while i < v.len() && v[i] != b'#' {
        if v[i] == b')' {
            return None;
        }
        i += 1;
    }
    if i >= v.len() {
        return None;
    }
    i += 1;
    let s = i;
    while i < v.len() && v[i] != b')' && v[i] != b'"' && v[i] != b'\'' && !is_ws(v[i]) {
        i += 1;
    }
    if i == s {
        return None;
    }
    Some(grad_hash(&v[s..i]))
}

/// Gradient coordinate: a plain number, or a percentage as a 0..1 fraction.
fn grad_num(v: &[u8]) -> Option<f32> {
    let v = trim(v);
    let mut p = 0usize;
    let n = num(v, &mut p)?;
    skip_ws(v, &mut p);
    if p < v.len() && v[p] == b'%' {
        return Some(n / 100.0);
    }
    Some(n)
}

/// Stop offset: a number or a percentage in 0..1.
fn grad_offset(v: &[u8]) -> Option<f32> {
    let mut n = grad_num(v)?;
    if n < 0.0 {
        n = 0.0;
    }
    if n > 1.0 {
        n = 1.0;
    }
    Some(n)
}

/// Apply `stop-color`/`stop-opacity` found in an inline style attribute.
fn grad_stop_style(sty: &[u8], color: &mut u32, op: &mut u8) {
    let mut p = 0usize;
    let n = sty.len();
    while p < n {
        while p < n && (is_ws(sty[p]) || sty[p] == b';') {
            p += 1;
        }
        let k0 = p;
        while p < n && sty[p] != b':' && sty[p] != b';' {
            p += 1;
        }
        let k1 = p;
        if p < n && sty[p] == b':' {
            p += 1;
            let v0 = p;
            while p < n && sty[p] != b';' {
                p += 1;
            }
            let key = trim(&sty[k0..k1]);
            let val = trim(&sty[v0..p]);
            if eq_ci(key, b"stop-color") {
                if let Some(c) = color_value(val, *color) {
                    *color = c;
                }
            } else if eq_ci(key, b"stop-opacity") {
                if let Some(o) = opacity_u8(val) {
                    *op = o;
                }
            }
        } else {
            p += 1;
        }
    }
}

/// Walk the document once and collect every gradient definition and its stops.
///
/// Definitions are looked up by the FNV hash of their `id`, which keeps the
/// `Ctx` copyable without borrowing the document. Duplicate ids keep the first
/// definition, as SVG does.
fn grad_collect(b: &mut Buf, d: &[u8], start: usize) {
    b.ngrad = 0;
    b.open_grad = -1;
    b.open_own = false;
    let mut attrs = [ATTR_ZERO; MAX_ATTRS];
    let mut p = start;
    let mut guard = 0usize;
    loop {
        let t = match read_tag(d, &mut p, &mut attrs) {
            Some(t) => t,
            None => break,
        };
        guard += 1;
        if guard > MAX_TAGS {
            break;
        }
        let name = &d[t.name0..t.name1];
        let linear = eq_ci(name, b"lineargradient");
        let radial = eq_ci(name, b"radialgradient");
        if t.end {
            if b.open_grad >= 0 && (linear || radial) {
                b.open_grad = -1;
                b.open_own = false;
            }
            continue;
        }
        if eq_ci(name, b"stop") {
            if b.open_grad >= 0 {
                let gi = b.open_grad as usize;
                if gi < GRAD_CAP && (b.grads[gi].n as usize) < GSTOP_CAP {
                    if !b.open_own {
                        b.grads[gi].n = 0;
                        b.open_own = true;
                    }
                    let mut off = attr_val(d, &attrs, t.nattr, b"offset")
                        .and_then(grad_offset)
                        .unwrap_or(0.0);
                    let mut c = attr_val(d, &attrs, t.nattr, b"stop-color")
                        .and_then(|v| color_value(v, 0x000000ff))
                        .unwrap_or(0x000000ff);
                    let mut op = attr_val(d, &attrs, t.nattr, b"stop-opacity")
                        .and_then(opacity_u8)
                        .unwrap_or(255);
                    if let Some(sty) = attr_val(d, &attrs, t.nattr, b"style") {
                        grad_stop_style(sty, &mut c, &mut op);
                    }
                    let a = (c & 0xff) * (op as u32) / 255;
                    c = (c & 0xffffff00) | a;
                    let n = b.grads[gi].n as usize;
                    if n > 0 && off < b.grads[gi].stops[n - 1].off {
                        off = b.grads[gi].stops[n - 1].off;
                    }
                    b.grads[gi].stops[n] = GStop { off, color: c };
                    b.grads[gi].n += 1;
                }
            }
            continue;
        }
        if !linear && !radial {
            continue;
        }
        if b.ngrad >= GRAD_CAP || b.open_grad >= 0 {
            continue;
        }
        let mut gd = GDEF_NEW;
        gd.exists = true;
        gd.kind = if radial { 1 } else { 0 };
        if let Some(idv) = attr_val(d, &attrs, t.nattr, b"id") {
            gd.hash = grad_hash(idv);
        }
        let self_hash = gd.hash;
        // Stops and coordinates inherit through href before local attributes
        // override them (MediaWiki and most icon sets rely on this).
        if let Some(hv) = attr_val(d, &attrs, t.nattr, b"xlink:href")
            .or_else(|| attr_val(d, &attrs, t.nattr, b"href"))
        {
            if hv.len() > 1 && hv[0] == b'#' {
                let h = grad_hash(&hv[1..]);
                let mut k = 0usize;
                while k < b.ngrad {
                    if b.grads[k].exists && b.grads[k].hash == h {
                        gd = b.grads[k];
                        gd.hash = self_hash;
                        gd.exists = self_hash != 0;
                        gd.kind = if radial { 1 } else { 0 };
                        break;
                    }
                    k += 1;
                }
            }
        }
        if let Some(v) = attr_val(d, &attrs, t.nattr, b"gradientUnits") {
            gd.units = if eq_ci(trim(v), b"userspaceonuse") { 1 } else { 0 };
        }
        if let Some(v) = attr_val(d, &attrs, t.nattr, b"spreadMethod") {
            let v = trim(v);
            gd.spread = if eq_ci(v, b"reflect") {
                1
            } else if eq_ci(v, b"repeat") {
                2
            } else {
                0
            };
        }
        if linear {
            if let Some(v) = attr_val(d, &attrs, t.nattr, b"x1").and_then(grad_num) {
                gd.x1 = v;
            }
            if let Some(v) = attr_val(d, &attrs, t.nattr, b"y1").and_then(grad_num) {
                gd.y1 = v;
            }
            if let Some(v) = attr_val(d, &attrs, t.nattr, b"x2").and_then(grad_num) {
                gd.x2 = v;
            }
            if let Some(v) = attr_val(d, &attrs, t.nattr, b"y2").and_then(grad_num) {
                gd.y2 = v;
            }
        } else {
            if let Some(v) = attr_val(d, &attrs, t.nattr, b"cx").and_then(grad_num) {
                gd.cx = v;
            }
            if let Some(v) = attr_val(d, &attrs, t.nattr, b"cy").and_then(grad_num) {
                gd.cy = v;
            }
            if let Some(v) = attr_val(d, &attrs, t.nattr, b"r").and_then(grad_num) {
                gd.rx = v;
                gd.ry = v;
            }
            if let Some(v) = attr_val(d, &attrs, t.nattr, b"rx").and_then(grad_num) {
                gd.rx = v;
            }
            if let Some(v) = attr_val(d, &attrs, t.nattr, b"ry").and_then(grad_num) {
                gd.ry = v;
            }
        }
        let idx = b.ngrad;
        if !t.self_close {
            b.open_grad = idx as i16;
            b.open_own = false;
        }
        b.grads[idx] = gd;
        b.ngrad += 1;
    }
}

/// Build the device-space ramp for a paint reference, or None when the
/// reference does not resolve to a usable gradient (SVG paints nothing then).
fn grad_build(
    b: &Buf,
    hash: u32,
    bx0: f32,
    by0: f32,
    bx1: f32,
    by1: f32,
    tf: &Mat,
) -> Option<GradSpec> {
    if hash == 0 {
        return None;
    }
    let mut i = 0usize;
    let mut found = false;
    let mut g = GDEF_NEW;
    while i < b.ngrad {
        if b.grads[i].exists && b.grads[i].hash == hash {
            g = b.grads[i];
            found = true;
            break;
        }
        i += 1;
    }
    if !found || g.n < 2 {
        return None;
    }
    let mut s = GradSpec::new();
    s.kind = g.kind;
    s.spread = g.spread;
    let bw = bx1 - bx0;
    let bh = by1 - by0;
    if g.kind == 0 {
        let (x1, y1, x2, y2) = if g.units == 1 {
            let (a, c) = tf.apply(g.x1, g.y1);
            let (d, e) = tf.apply(g.x2, g.y2);
            (a, c, d, e)
        } else {
            (bx0 + g.x1 * bw, by0 + g.y1 * bh, bx0 + g.x2 * bw, by0 + g.y2 * bh)
        };
        s.x1 = x1;
        s.y1 = y1;
        s.x2 = x2;
        s.y2 = y2;
        if g.spread == 2 {
            let dx = x2 - x1;
            let dy = y2 - y1;
            s.period = fsqrt(dx * dx + dy * dy);
            if s.period <= 0.0 {
                s.period = 1.0;
            }
        }
    } else {
        let sc = tf.scale();
        let (cx, cy, rx, ry) = if g.units == 1 {
            let (a, c) = tf.apply(g.cx, g.cy);
            (a, c, g.rx * sc, g.ry * sc)
        } else {
            (bx0 + g.cx * bw, by0 + g.cy * bh, g.rx * bw, g.ry * bh)
        };
        s.cx = cx;
        s.cy = cy;
        s.rx = rx;
        s.ry = ry;
        if g.spread == 2 {
            s.period = 1.0;
        }
    }
    let mut k = 0usize;
    while k < g.n as usize {
        s.stops[k] = GradStop { off: g.stops[k].off, color: g.stops[k].color };
        k += 1;
    }
    s.n = g.n;
    Some(s)
}

fn apply_decl(ctx: &mut Ctx, key: &[u8], val: &[u8]) {
    let val = trim(val);
    if eq_ci(key, b"fill") {
        if eq_ci(val, b"none") {
            ctx.has_fill = false;
            ctx.fill_grad = 0;
        } else if let Some(h) = grad_ref_id(val) {
            ctx.fill_grad = h;
            ctx.has_fill = true;
        } else if let Some(c) = color_value(val, ctx.color) {
            ctx.fill = c;
            ctx.has_fill = true;
            ctx.fill_grad = 0;
        }
    } else if eq_ci(key, b"fill-opacity") {
        if let Some(o) = opacity_u8(val) {
            ctx.fill_op = o;
        }
    } else if eq_ci(key, b"fill-rule") {
        if eq_ci(val, b"evenodd") {
            ctx.rule = 1;
        } else if eq_ci(val, b"nonzero") {
            ctx.rule = 0;
        }
    } else if eq_ci(key, b"stroke") {
        if eq_ci(val, b"none") {
            ctx.has_stroke = false;
            ctx.stroke_grad = 0;
        } else if let Some(h) = grad_ref_id(val) {
            ctx.stroke_grad = h;
            ctx.has_stroke = true;
        } else if let Some(c) = color_value(val, ctx.color) {
            ctx.stroke = c;
            ctx.has_stroke = true;
            ctx.stroke_grad = 0;
        }
    } else if eq_ci(key, b"stroke-opacity") {
        if let Some(o) = opacity_u8(val) {
            ctx.stroke_op = o;
        }
    } else if eq_ci(key, b"stroke-width") {
        if let Some(w) = length_px(val) {
            if w >= 0.0 {
                ctx.width = w;
            }
        }
    } else if eq_ci(key, b"stroke-linecap") {
        if eq_ci(val, b"butt") {
            ctx.cap = 0;
        } else if eq_ci(val, b"round") {
            ctx.cap = 1;
        } else if eq_ci(val, b"square") {
            ctx.cap = 2;
        }
    } else if eq_ci(key, b"stroke-linejoin") {
        if eq_ci(val, b"miter") || eq_ci(val, b"miter-clip") || eq_ci(val, b"arcs") {
            ctx.join = 0;
        } else if eq_ci(val, b"round") {
            ctx.join = 1;
        } else if eq_ci(val, b"bevel") {
            ctx.join = 2;
        }
    } else if eq_ci(key, b"opacity") {
        if let Some(o) = opacity_u8(val) {
            ctx.opacity = o;
        }
    } else if eq_ci(key, b"color") {
        if let Some(c) = color_value(val, ctx.color) {
            ctx.color = c;
        }
    } else if eq_ci(key, b"display") {
        if eq_ci(val, b"none") {
            ctx.has_fill = false;
            ctx.has_stroke = false;
        }
    }
}

fn apply_style_string(ctx: &mut Ctx, sty: &[u8]) {
    let mut p = 0usize;
    let n = sty.len();
    while p < n {
        while p < n && (is_ws(sty[p]) || sty[p] == b';') {
            p += 1;
        }
        let k0 = p;
        while p < n && sty[p] != b':' && sty[p] != b';' {
            p += 1;
        }
        let k1 = p;
        if p < n && sty[p] == b':' {
            p += 1;
            let v0 = p;
            while p < n && sty[p] != b';' {
                p += 1;
            }
            let v1 = p;
            apply_decl(ctx, trim(&sty[k0..k1]), trim(&sty[v0..v1]));
        } else {
            p += 1;
        }
    }
}

fn style_element(parent: &Ctx, d: &[u8], attrs: &[Attr], nattr: usize) -> Ctx {
    let mut ctx = *parent;
    let mut i = 0;
    while i < nattr {
        let a = attrs[i];
        let n0 = a.n0 as usize;
        let n1 = a.n1 as usize;
        let v0 = a.v0 as usize;
        let v1 = a.v1 as usize;
        if n1 <= d.len() && v1 <= d.len() && v0 <= v1 {
            apply_decl(&mut ctx, &d[n0..n1], &d[v0..v1]);
        }
        i += 1;
    }
    if let Some(sty) = attr_val(d, attrs, nattr, b"style") {
        apply_style_string(&mut ctx, sty);
    }
    ctx
}

// ---------------------------------------------------------------------------
// Geometry helpers.
// ---------------------------------------------------------------------------

fn pb_reset(b: &mut Buf, pb: &mut PB) {
    b.np = 0;
    b.nsp = 0;
    b.ne = 0;
    pb.cur = (0.0, 0.0);
    pb.start = (0.0, 0.0);
    pb.have = false;
}

fn pb_move_to(b: &mut Buf, pb: &mut PB, x: f32, y: f32) {
    if b.nsp < SP_CAP && b.np < PTS_CAP {
        b.sp[b.nsp] = b.np as u32;
        b.sp_closed[b.nsp] = false;
        b.nsp += 1;
        b.pts[b.np] = (x, y);
        b.np += 1;
    }
    pb.cur = (x, y);
    pb.start = (x, y);
    pb.have = true;
}

fn pb_line_to(b: &mut Buf, pb: &mut PB, x: f32, y: f32) {
    if !pb.have {
        pb_move_to(b, pb, x, y);
        return;
    }
    if b.np < PTS_CAP {
        b.pts[b.np] = (x, y);
        b.np += 1;
    }
    pb.cur = (x, y);
}

fn pb_close(b: &mut Buf, pb: &mut PB) {
    if b.nsp > 0 {
        b.sp_closed[b.nsp - 1] = true;
    }
    pb.cur = pb.start;
    pb.have = false;
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = a.0 - b.0;
    let dy = a.1 - b.1;
    fsqrt(dx * dx + dy * dy)
}

fn pb_quad(b: &mut Buf, pb: &mut PB, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), tol: f32) {
    let d = dist(p0, p1) + dist(p1, p2);
    let mut n = fsqrt(d / tol.max(0.02)) as usize;
    if n < 2 {
        n = 2;
    }
    if n > 48 {
        n = 48;
    }
    let mut i = 1;
    while i <= n {
        let t = i as f32 / n as f32;
        let it = 1.0 - t;
        let x = it * it * p0.0 + 2.0 * it * t * p1.0 + t * t * p2.0;
        let y = it * it * p0.1 + 2.0 * it * t * p1.1 + t * t * p2.1;
        pb_line_to(b, pb, x, y);
        i += 1;
    }
}

fn pb_cubic(
    b: &mut Buf,
    pb: &mut PB,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    tol: f32,
) {
    let d = dist(p0, p1) + dist(p1, p2) + dist(p2, p3);
    let mut n = fsqrt(d / tol.max(0.02)) as usize;
    if n < 2 {
        n = 2;
    }
    if n > 64 {
        n = 64;
    }
    let mut i = 1;
    while i <= n {
        let t = i as f32 / n as f32;
        let it = 1.0 - t;
        let a = it * it * it;
        let bb = 3.0 * it * it * t;
        let c = 3.0 * it * t * t;
        let dd = t * t * t;
        let x = a * p0.0 + bb * p1.0 + c * p2.0 + dd * p3.0;
        let y = a * p0.1 + bb * p1.1 + c * p2.1 + dd * p3.1;
        pb_line_to(b, pb, x, y);
        i += 1;
    }
}

fn ellipse_point(cx: f32, cy: f32, rx: f32, ry: f32, sp: f32, cp: f32, s: f32, c: f32) -> (f32, f32) {
    (cx + rx * c * cp - ry * s * sp, cy + rx * c * sp + ry * s * cp)
}

fn ellipse_deriv(rx: f32, ry: f32, sp: f32, cp: f32, s: f32, c: f32) -> (f32, f32) {
    (-rx * s * cp - ry * c * sp, -rx * s * sp + ry * c * cp)
}

#[allow(clippy::too_many_arguments)]
fn pb_arc(
    b: &mut Buf,
    pb: &mut PB,
    rx0: f32,
    ry0: f32,
    rot_deg: f32,
    large: bool,
    sweep: bool,
    x: f32,
    y: f32,
    tol: f32,
) {
    let (x1, y1) = pb.cur;
    if !pb.have {
        pb_move_to(b, pb, x, y);
        return;
    }
    let mut rx = fabsf(rx0);
    let mut ry = fabsf(ry0);
    if rx < 1.0e-6 || ry < 1.0e-6 {
        pb_line_to(b, pb, x, y);
        return;
    }
    if fabsf(x1 - x) < 1.0e-6 && fabsf(y1 - y) < 1.0e-6 {
        pb_line_to(b, pb, x, y);
        return;
    }
    let phi = rot_deg * (PI / 180.0);
    let sp = sinf(phi);
    let cp = cosf(phi);
    let dx2 = (x1 - x) * 0.5;
    let dy2 = (y1 - y) * 0.5;
    let x1p = cp * dx2 + sp * dy2;
    let y1p = -sp * dx2 + cp * dy2;
    let lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lam > 1.0 {
        let s = fsqrt(lam);
        rx *= s;
        ry *= s;
    }
    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let num = rx2 * ry2 - rx2 * y1p * y1p - ry2 * x1p * x1p;
    let den = rx2 * y1p * y1p + ry2 * x1p * x1p;
    let mut coef = 0.0;
    if den > 0.0 {
        let q = num / den;
        if q > 0.0 {
            coef = fsqrt(q);
        }
    }
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);
    let cx = cp * cxp - sp * cyp + (x1 + x) * 0.5;
    let cy = sp * cxp + cp * cyp + (y1 + y) * 0.5;
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = atan2f(uy, ux);
    let mut dth = atan2f(ux * vy - uy * vx, ux * vx + uy * vy);
    if !sweep && dth > 0.0 {
        dth -= TAU;
    } else if sweep && dth < 0.0 {
        dth += TAU;
    }
    if dth == 0.0 {
        pb_line_to(b, pb, x, y);
        return;
    }
    let mut nseg = fceil(fabsf(dth) / (PI * 0.5)) as usize;
    if nseg < 1 {
        nseg = 1;
    }
    if nseg > 8 {
        nseg = 8;
    }
    let delta = dth / nseg as f32;
    let alpha = (4.0 / 3.0) * tanf(delta * 0.25);
    let mut t = theta1;
    let mut seg = 0;
    while seg < nseg {
        let t2 = t + delta;
        let (s1, c1) = (sinf(t), cosf(t));
        let (s2, c2) = (sinf(t2), cosf(t2));
        let p0 = ellipse_point(cx, cy, rx, ry, sp, cp, s1, c1);
        let p3 = ellipse_point(cx, cy, rx, ry, sp, cp, s2, c2);
        let d1 = ellipse_deriv(rx, ry, sp, cp, s1, c1);
        let d2 = ellipse_deriv(rx, ry, sp, cp, s2, c2);
        let c1p = (p0.0 + alpha * d1.0, p0.1 + alpha * d1.1);
        let c2p = (p3.0 - alpha * d2.0, p3.1 - alpha * d2.1);
        pb.cur = p0;
        pb_cubic(b, pb, p0, c1p, c2p, p3, tol);
        t = t2;
        seg += 1;
    }
    if b.np > 0 {
        b.pts[b.np - 1] = (x, y);
    }
    pb.cur = (x, y);
}

// ---------------------------------------------------------------------------
// Path data parsing.
// ---------------------------------------------------------------------------

fn path_cmd(c: u8) -> bool {
    matches!(
        c,
        b'M' | b'm'
            | b'L'
            | b'l'
            | b'H'
            | b'h'
            | b'V'
            | b'v'
            | b'C'
            | b'c'
            | b'S'
            | b's'
            | b'Q'
            | b'q'
            | b'T'
            | b't'
            | b'A'
            | b'a'
            | b'Z'
            | b'z'
    )
}

fn arc_flag(d: &[u8], p: &mut usize) -> Option<bool> {
    skip_ws_comma(d, p);
    if *p >= d.len() {
        return None;
    }
    let c = d[*p];
    if c == b'0' {
        *p += 1;
        Some(false)
    } else if c == b'1' {
        *p += 1;
        Some(true)
    } else {
        None
    }
}

fn geom_path(b: &mut Buf, pb: &mut PB, d: &[u8], tol: f32) -> bool {
    let mut p = 0usize;
    let n = d.len();
    let mut cmd = 0u8;
    let mut m_first = false;
    let mut last_cubic_ctrl = (0.0f32, 0.0f32);
    let mut last_quad_ctrl = (0.0f32, 0.0f32);
    let mut prev_up = 0u8;
    let mut guard = 0usize;
    loop {
        skip_ws_comma(d, &mut p);
        if p >= n {
            break;
        }
        let c = d[p];
        if path_cmd(c) {
            cmd = c;
            p += 1;
            if cmd == b'M' || cmd == b'm' {
                m_first = true;
            }
            guard += 1;
            if guard > MAX_TAGS {
                return false;
            }
        } else if cmd == 0 || cmd == b'Z' || cmd == b'z' {
            return false;
        }
        let up = cmd.to_ascii_uppercase();
        let rel = cmd.is_ascii_lowercase();
        let (bx, by) = if rel { pb.cur } else { (0.0, 0.0) };
        match up {
            b'M' => {
                let x = match num(d, &mut p) { Some(v) => v, None => return false };
                let y = match num(d, &mut p) { Some(v) => v, None => return false };
                if m_first {
                    pb_move_to(b, pb, bx + x, by + y);
                    m_first = false;
                    prev_up = b'M';
                } else {
                    pb_line_to(b, pb, bx + x, by + y);
                    prev_up = b'L';
                }
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                let x = match num(d, &mut p) { Some(v) => v, None => return false };
                let y = match num(d, &mut p) { Some(v) => v, None => return false };
                pb_line_to(b, pb, bx + x, by + y);
                prev_up = b'L';
            }
            b'H' => {
                let x = match num(d, &mut p) { Some(v) => v, None => return false };
                pb_line_to(b, pb, bx + x, pb.cur.1);
                prev_up = b'H';
            }
            b'V' => {
                let y = match num(d, &mut p) { Some(v) => v, None => return false };
                pb_line_to(b, pb, pb.cur.0, by + y);
                prev_up = b'V';
            }
            b'C' => {
                let x1 = match num(d, &mut p) { Some(v) => v, None => return false };
                let y1 = match num(d, &mut p) { Some(v) => v, None => return false };
                let x2 = match num(d, &mut p) { Some(v) => v, None => return false };
                let y2 = match num(d, &mut p) { Some(v) => v, None => return false };
                let x = match num(d, &mut p) { Some(v) => v, None => return false };
                let y = match num(d, &mut p) { Some(v) => v, None => return false };
                let p0 = pb.cur;
                let p1 = (bx + x1, by + y1);
                let p2 = (bx + x2, by + y2);
                let p3 = (bx + x, by + y);
                pb_cubic(b, pb, p0, p1, p2, p3, tol);
                last_cubic_ctrl = p2;
                prev_up = b'C';
            }
            b'S' => {
                let x2 = match num(d, &mut p) { Some(v) => v, None => return false };
                let y2 = match num(d, &mut p) { Some(v) => v, None => return false };
                let x = match num(d, &mut p) { Some(v) => v, None => return false };
                let y = match num(d, &mut p) { Some(v) => v, None => return false };
                let p0 = pb.cur;
                let p1 = if prev_up == b'C' || prev_up == b'S' {
                    (2.0 * p0.0 - last_cubic_ctrl.0, 2.0 * p0.1 - last_cubic_ctrl.1)
                } else {
                    p0
                };
                let p2 = (bx + x2, by + y2);
                let p3 = (bx + x, by + y);
                pb_cubic(b, pb, p0, p1, p2, p3, tol);
                last_cubic_ctrl = p2;
                prev_up = b'S';
            }
            b'Q' => {
                let x1 = match num(d, &mut p) { Some(v) => v, None => return false };
                let y1 = match num(d, &mut p) { Some(v) => v, None => return false };
                let x = match num(d, &mut p) { Some(v) => v, None => return false };
                let y = match num(d, &mut p) { Some(v) => v, None => return false };
                let p0 = pb.cur;
                let p1 = (bx + x1, by + y1);
                let p2 = (bx + x, by + y);
                pb_quad(b, pb, p0, p1, p2, tol);
                last_quad_ctrl = p1;
                prev_up = b'Q';
            }
            b'T' => {
                let x = match num(d, &mut p) { Some(v) => v, None => return false };
                let y = match num(d, &mut p) { Some(v) => v, None => return false };
                let p0 = pb.cur;
                let p1 = if prev_up == b'Q' || prev_up == b'T' {
                    (2.0 * p0.0 - last_quad_ctrl.0, 2.0 * p0.1 - last_quad_ctrl.1)
                } else {
                    p0
                };
                let p2 = (bx + x, by + y);
                pb_quad(b, pb, p0, p1, p2, tol);
                last_quad_ctrl = p1;
                prev_up = b'T';
            }
            b'A' => {
                let rx = match num(d, &mut p) { Some(v) => v, None => return false };
                let ry = match num(d, &mut p) { Some(v) => v, None => return false };
                let rot = match num(d, &mut p) { Some(v) => v, None => return false };
                let large = match arc_flag(d, &mut p) { Some(v) => v, None => return false };
                let sweep = match arc_flag(d, &mut p) { Some(v) => v, None => return false };
                let x = match num(d, &mut p) { Some(v) => v, None => return false };
                let y = match num(d, &mut p) { Some(v) => v, None => return false };
                pb_arc(b, pb, rx, ry, rot, large, sweep, bx + x, by + y, tol);
                prev_up = b'A';
            }
            b'Z' => {
                pb_close(b, pb);
                prev_up = b'Z';
            }
            _ => return false,
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Shape construction.
// ---------------------------------------------------------------------------

fn geom_rect(
    b: &mut Buf,
    pb: &mut PB,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rx0: f32,
    ry0: f32,
    tol: f32,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let mut rx = if rx0 > 0.0 { rx0 } else { 0.0 };
    let mut ry = if ry0 > 0.0 { ry0 } else { 0.0 };
    if rx == 0.0 && ry > 0.0 {
        rx = ry;
    }
    if ry == 0.0 && rx > 0.0 {
        ry = rx;
    }
    let hw = w * 0.5;
    let hh = h * 0.5;
    if rx > hw {
        rx = hw;
    }
    if ry > hh {
        ry = hh;
    }
    if rx <= 0.0 || ry <= 0.0 {
        pb_move_to(b, pb, x, y);
        pb_line_to(b, pb, x + w, y);
        pb_line_to(b, pb, x + w, y + h);
        pb_line_to(b, pb, x, y + h);
        pb_close(b, pb);
        return;
    }
    let kx = rx * KAPPA;
    let ky = ry * KAPPA;
    pb_move_to(b, pb, x + rx, y);
    pb_line_to(b, pb, x + w - rx, y);
    pb_cubic(b, pb, (x + w - rx, y), (x + w - rx + kx, y), (x + w, y + ry - ky), (x + w, y + ry), tol);
    pb_line_to(b, pb, x + w, y + h - ry);
    pb_cubic(b, pb, (x + w, y + h - ry), (x + w, y + h - ry + ky), (x + w - rx + kx, y + h), (x + w - rx, y + h), tol);
    pb_line_to(b, pb, x + rx, y + h);
    pb_cubic(b, pb, (x + rx, y + h), (x + rx - kx, y + h), (x, y + h - ry + ky), (x, y + h - ry), tol);
    pb_line_to(b, pb, x, y + ry);
    pb_cubic(b, pb, (x, y + ry), (x, y + ry - ky), (x + rx - kx, y), (x + rx, y), tol);
    pb_close(b, pb);
}

fn geom_ellipse(b: &mut Buf, pb: &mut PB, cx: f32, cy: f32, rx: f32, ry: f32, tol: f32) {
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    let kx = rx * KAPPA;
    let ky = ry * KAPPA;
    pb_move_to(b, pb, cx + rx, cy);
    pb_cubic(b, pb, (cx + rx, cy), (cx + rx, cy + ky), (cx + kx, cy + ry), (cx, cy + ry), tol);
    pb_cubic(b, pb, (cx, cy + ry), (cx - kx, cy + ry), (cx - rx, cy + ky), (cx - rx, cy), tol);
    pb_cubic(b, pb, (cx - rx, cy), (cx - rx, cy - ky), (cx - kx, cy - ry), (cx, cy - ry), tol);
    pb_cubic(b, pb, (cx, cy - ry), (cx + kx, cy - ry), (cx + rx, cy - ky), (cx + rx, cy), tol);
    pb_close(b, pb);
}

fn geom_points(b: &mut Buf, pb: &mut PB, v: &[u8], close_shape: bool) {
    let mut p = 0usize;
    let mut first = true;
    loop {
        let x = match num(v, &mut p) { Some(x) => x, None => break };
        let y = match num(v, &mut p) { Some(y) => y, None => break };
        if first {
            pb_move_to(b, pb, x, y);
            first = false;
        } else {
            pb_line_to(b, pb, x, y);
        }
    }
    if close_shape && !first {
        pb_close(b, pb);
    }
}

// ---------------------------------------------------------------------------
// Edge accumulation.
// ---------------------------------------------------------------------------

fn add_edge(b: &mut Buf, tf: &Mat, x0: f32, y0: f32, x1: f32, y1: f32) {
    if b.ne >= EDGE_CAP {
        return;
    }
    let (dx0, dy0) = tf.apply(x0, y0);
    let (dx1, dy1) = tf.apply(x1, y1);
    if !(dx0.is_finite() && dy0.is_finite() && dx1.is_finite() && dy1.is_finite()) {
        return;
    }
    let cx0 = clamp_coord(dx0);
    let cy0 = clamp_coord(dy0);
    let cx1 = clamp_coord(dx1);
    let cy1 = clamp_coord(dy1);
    if cy0 == cy1 {
        return;
    }
    let (ymin, ymax) = if cy0 < cy1 { (cy0, cy1) } else { (cy1, cy0) };
    b.edges[b.ne] = Edge { x0: cx0, y0: cy0, x1: cx1, y1: cy1, ymin, ymax };
    b.ne += 1;
}

fn clamp_coord(v: f32) -> f32 {
    if v < -1.0e6 {
        -1.0e6
    } else if v > 1.0e6 {
        1.0e6
    } else {
        v
    }
}

/// Turn the polyline points into fill edges (open subpaths are closed).
fn fill_edges(b: &mut Buf, tf: &Mat) {
    let mut s = 0usize;
    while s < b.nsp {
        let start = b.sp[s] as usize;
        let end = if s + 1 < b.nsp { b.sp[s + 1] as usize } else { b.np };
        if end > start + 1 {
            let mut i = start;
            while i + 1 < end {
                let a = b.pts[i];
                let c = b.pts[i + 1];
                add_edge(b, tf, a.0, a.1, c.0, c.1);
                i += 1;
            }
            let a = b.pts[end - 1];
            let c = b.pts[start];
            if fabsf(a.0 - c.0) > 0.0 || fabsf(a.1 - c.1) > 0.0 {
                add_edge(b, tf, a.0, a.1, c.0, c.1);
            }
        }
        s += 1;
    }
}

fn stroke_circle(b: &mut Buf, tf: &Mat, cx: f32, cy: f32, r: f32) {
    let n = 14usize;
    let mut prev = (cx + r, cy);
    let mut i = 1;
    while i <= n {
        let a = TAU * (i as f32) / (n as f32);
        let pt = (cx + r * cosf(a), cy + r * sinf(a));
        add_edge(b, tf, prev.0, prev.1, pt.0, pt.1);
        prev = pt;
        i += 1;
    }
}

fn stroke_quads(b: &mut Buf, tf: &Mat, w: f32, cap: u8, join: u8) {
    if w <= 0.0 {
        return;
    }
    let half = w * 0.5;
    let mut s = 0usize;
    while s < b.nsp {
        let start = b.sp[s] as usize;
        let end = if s + 1 < b.nsp { b.sp[s + 1] as usize } else { b.np };
        let count = end.saturating_sub(start);
        if count >= 2 {
            let closed = b.sp_closed[s];
            let segs = if closed { count } else { count - 1 };
            let mut k = 0usize;
            let mut i = start;
            while k < segs {
                let ia = i;
                let ib = if i + 1 < end { i + 1 } else { start };
                let mut p0 = b.pts[ia];
                let mut p1 = b.pts[ib];
                let dx = p1.0 - p0.0;
                let dy = p1.1 - p0.1;
                let len = fsqrt(dx * dx + dy * dy);
                if len > 1.0e-6 {
                    // Square caps extend the first and last segment of an open
                    // subpath by half the stroke width; butt and round caps do
                    // not change the segment, round adds a disc below.
                    if !closed && cap == 2 {
                        let ux = dx / len * half;
                        let uy = dy / len * half;
                        if k == 0 {
                            p0 = (p0.0 - ux, p0.1 - uy);
                        }
                        if k + 1 == segs {
                            p1 = (p1.0 + ux, p1.1 + uy);
                        }
                    }
                    let nx = -dy / len * half;
                    let ny = dx / len * half;
                    let a = (p0.0 + nx, p0.1 + ny);
                    let bb = (p1.0 + nx, p1.1 + ny);
                    let c = (p1.0 - nx, p1.1 - ny);
                    let dd = (p0.0 - nx, p0.1 - ny);
                    add_edge(b, tf, a.0, a.1, bb.0, bb.1);
                    add_edge(b, tf, bb.0, bb.1, c.0, c.1);
                    add_edge(b, tf, c.0, c.1, dd.0, dd.1);
                    add_edge(b, tf, dd.0, dd.1, a.0, a.1);
                }
                i = if i + 1 < end { i + 1 } else { start };
                k += 1;
            }
            // Round joins keep thick strokes connected at corners; round caps
            // are the same disc at the two ends of an open subpath. Butt and
            // square caps want no disc, and miter/bevel joins are drawn as the
            // bare quads (a bevel join) instead of a disc.
            let mut j = start;
            while j < end {
                let at_end = !closed && (j == start || j + 1 == end);
                let want = if at_end { cap == 1 } else { join == 1 };
                if want {
                    stroke_circle(b, tf, b.pts[j].0, b.pts[j].1, half);
                }
                j += 1;
            }
        }
        s += 1;
    }
}

// ---------------------------------------------------------------------------
// Scanline rasteriser.
// ---------------------------------------------------------------------------

fn add_span(cov: &mut [u32], w: usize, xa: f32, xb: f32) {
    let mut a = xa;
    let mut bb = xb;
    if a < 0.0 {
        a = 0.0;
    }
    if bb > w as f32 {
        bb = w as f32;
    }
    if bb <= a {
        return;
    }
    let p0 = a as usize;
    let mut p1 = fceil(bb) as usize;
    if p1 > w {
        p1 = w;
    }
    let mut px = p0;
    while px < p1 {
        let l = if a > px as f32 { a } else { px as f32 };
        let r = if bb < (px + 1) as f32 { bb } else { (px + 1) as f32 };
        if r > l {
            cov[px] += ((r - l) * 256.0) as u32;
        }
        px += 1;
    }
}

fn blend_px(dst: &mut u32, r: u8, g: u8, b: u8, a: u32) {
    if a == 0 {
        return;
    }
    let d = *dst;
    if a >= 255 {
        *dst = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 255;
        return;
    }
    let da = d & 0xff;
    if da == 0 {
        *dst = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | a;
        return;
    }
    let ia = 255 - a;
    let oa = a + (da * ia) / 255;
    if oa == 0 {
        *dst = 0;
        return;
    }
    let dr = (d >> 24) & 0xff;
    let dg = (d >> 16) & 0xff;
    let db = (d >> 8) & 0xff;
    let nr = ((r as u32) * a + dr * da * ia / 255) / oa;
    let ng = ((g as u32) * a + dg * da * ia / 255) / oa;
    let nb = ((b as u32) * a + db * da * ia / 255) / oa;
    *dst = (nr.min(255) << 24) | (ng.min(255) << 16) | (nb.min(255) << 8) | oa;
}

#[allow(clippy::too_many_arguments)]
fn scan_fill(
    b: &mut Buf,
    out: &mut [u32],
    w: usize,
    h: usize,
    ne: usize,
    rule: u8,
    color: u32,
    alpha: u8,
    opacity: u8,
    tint: Option<u32>,
    grad: Option<&GradSpec>,
) {
    if ne == 0 || alpha == 0 || opacity == 0 {
        return;
    }
    let (cr, cg, cb) = match tint {
        Some(t) => (((t >> 24) & 0xff) as u8, ((t >> 16) & 0xff) as u8, ((t >> 8) & 0xff) as u8),
        None => (((color >> 24) & 0xff) as u8, ((color >> 16) & 0xff) as u8, ((color >> 8) & 0xff) as u8),
    };
    let ymax_px = h.min(MAX_DIM);
    let mut y = 0usize;
    while y < ymax_px {
        let mut x = 0usize;
        while x < w {
            b.cov[x] = 0;
            x += 1;
        }
        let mut row_ok = true;
        let mut s = 0usize;
        while s < SUB {
            let sy = y as f32 + (s as f32 + 0.5) / (SUB as f32);
            let mut n = 0usize;
            let mut i = 0usize;
            while i < ne {
                let e = b.edges[i];
                if sy < e.ymin || sy >= e.ymax {
                    i += 1;
                    continue;
                }
                let dy = e.y1 - e.y0;
                if dy == 0.0 {
                    i += 1;
                    continue;
                }
                let t = (sy - e.y0) / dy;
                let xx = e.x0 + (e.x1 - e.x0) * t;
                if !xx.is_finite() {
                    i += 1;
                    continue;
                }
                if n >= IX_CAP {
                    row_ok = false;
                    break;
                }
                let mut j = n;
                while j > 0 && b.ix[j - 1] > xx {
                    b.ix[j] = b.ix[j - 1];
                    b.idir[j] = b.idir[j - 1];
                    j -= 1;
                }
                b.ix[j] = xx;
                b.idir[j] = if e.y1 > e.y0 { 1 } else { -1 };
                n += 1;
                i += 1;
            }
            if !row_ok {
                break;
            }
            let mut wind = 0i32;
            let mut on = false;
            let mut sx = 0.0f32;
            let mut k = 0usize;
            while k < n {
                let was = on;
                wind += if rule == 1 { 1 } else { b.idir[k] as i32 };
                on = if rule == 1 { (wind & 1) != 0 } else { wind != 0 };
                if !was && on {
                    sx = b.ix[k];
                } else if was && !on {
                    add_span(&mut b.cov, w, sx, b.ix[k]);
                }
                k += 1;
            }
            s += 1;
        }
        if row_ok {
            let row = y * w;
            let mut x2 = 0usize;
            while x2 < w {
                let c = b.cov[x2];
                if c > 0 {
                    let cov = if c > COV_ONE { COV_ONE } else { c };
                    let mut a = cov * (alpha as u32) * (opacity as u32) / (COV_ONE * 255);
                    if a > 255 {
                        a = 255;
                    }
                    if a > 0 {
                        match grad {
                            Some(gs) => {
                                let gc = gs.sample(x2 as f32 + 0.5, y as f32 + 0.5);
                                let ga = gc & 0xff;
                                let mut aa = a * ga / 255;
                                if aa > 255 {
                                    aa = 255;
                                }
                                if aa > 0 {
                                    blend_px(
                                        &mut out[row + x2],
                                        ((gc >> 24) & 0xff) as u8,
                                        ((gc >> 16) & 0xff) as u8,
                                        ((gc >> 8) & 0xff) as u8,
                                        aa,
                                    );
                                }
                            }
                            None => blend_px(&mut out[row + x2], cr, cg, cb, a),
                        }
                    }
                }
                x2 += 1;
            }
        }
        y += 1;
    }
}

// ---------------------------------------------------------------------------
// Element drawing.
// ---------------------------------------------------------------------------

fn draw_shape(
    b: &mut Buf,
    out: &mut [u32],
    w: usize,
    h: usize,
    name: &[u8],
    d: &[u8],
    attrs: &[Attr],
    nattr: usize,
    ctx: &Ctx,
    tint: Option<u32>,
) {
    let mut pb = PB { cur: (0.0, 0.0), start: (0.0, 0.0), have: false };
    pb_reset(b, &mut pb);
    let tol = ctx.tol;
    // Shape lengths may be percentages of the user-space viewport ("50%"),
    // which is the root `viewBox` size (or the document's natural size when
    // there is no viewBox), so the horizontal and vertical references differ.
    let nf = |key: &[u8], def: f32, vert: bool| -> f32 {
        match attr_val(d, attrs, nattr, key) {
            Some(v) => {
                let base = if vert { ctx.vh } else { ctx.vw };
                pct_px(v, base).unwrap_or(def)
            }
            None => def,
        }
    };
    // `r` percentages resolve against the "normalized diagonal".
    let nr = |key: &[u8], def: f32| -> f32 {
        match attr_val(d, attrs, nattr, key) {
            Some(v) => {
                let diag = fsqrt((ctx.vw * ctx.vw + ctx.vh * ctx.vh) / 2.0);
                pct_px(v, diag).unwrap_or(def)
            }
            None => def,
        }
    };
    if eq_ci(name, b"rect") {
        let x = nf(b"x", 0.0, false);
        let y = nf(b"y", 0.0, true);
        let rw = nf(b"width", 0.0, false);
        let rh = nf(b"height", 0.0, true);
        let rx = nf(b"rx", 0.0, false);
        let ry = nf(b"ry", 0.0, true);
        geom_rect(b, &mut pb, x, y, rw, rh, rx, ry, tol);
    } else if eq_ci(name, b"circle") {
        let cx = nf(b"cx", 0.0, false);
        let cy = nf(b"cy", 0.0, true);
        let r = nr(b"r", 0.0);
        geom_ellipse(b, &mut pb, cx, cy, r, r, tol);
    } else if eq_ci(name, b"ellipse") {
        let cx = nf(b"cx", 0.0, false);
        let cy = nf(b"cy", 0.0, true);
        let rx = nf(b"rx", 0.0, false);
        let ry = nf(b"ry", 0.0, true);
        geom_ellipse(b, &mut pb, cx, cy, rx, ry, tol);
    } else if eq_ci(name, b"line") {
        let x1 = nf(b"x1", 0.0, false);
        let y1 = nf(b"y1", 0.0, true);
        let x2 = nf(b"x2", 0.0, false);
        let y2 = nf(b"y2", 0.0, true);
        pb_move_to(b, &mut pb, x1, y1);
        pb_line_to(b, &mut pb, x2, y2);
    } else if eq_ci(name, b"polyline") || eq_ci(name, b"polygon") {
        if let Some(v) = attr_val(d, attrs, nattr, b"points") {
            geom_points(b, &mut pb, v, eq_ci(name, b"polygon"));
        }
    } else if eq_ci(name, b"path") {
        if let Some(v) = attr_val(d, attrs, nattr, b"d") {
            if !geom_path(b, &mut pb, v, tol) {
                return;
            }
        }
    } else {
        return;
    }
    if b.nsp == 0 {
        return;
    }
    // Path bounds in device space: objectBoundingBox gradients are relative
    // to the shape's user-space box, so the transform is applied after.
    let mut bx0 = 3.0e38f32;
    let mut by0 = 3.0e38f32;
    let mut bx1 = -3.0e38f32;
    let mut by1 = -3.0e38f32;
    let mut pi = 0usize;
    while pi < b.np {
        let q = b.pts[pi];
        let (qx, qy) = ctx.tf.apply(q.0, q.1);
        if qx < bx0 {
            bx0 = qx;
        }
        if qx > bx1 {
            bx1 = qx;
        }
        if qy < by0 {
            by0 = qy;
        }
        if qy > by1 {
            by1 = qy;
        }
        pi += 1;
    }
    if !(bx0 <= bx1 && by0 <= by1) {
        bx0 = 0.0;
        by0 = 0.0;
        bx1 = 0.0;
        by1 = 0.0;
    }
    let mut fspec: Option<GradSpec> = None;
    if ctx.fill_grad != 0 && tint.is_none() {
        fspec = grad_build(b, ctx.fill_grad, bx0, by0, bx1, by1, &ctx.tf);
    }
    let fill_missing = ctx.fill_grad != 0 && tint.is_none() && fspec.is_none();
    if ctx.has_fill && ctx.fill_op > 0 && !fill_missing {
        b.ne = 0;
        fill_edges(b, &ctx.tf);
        let ne = b.ne;
        scan_fill(
            b,
            out,
            w,
            h,
            ne,
            ctx.rule,
            ctx.fill,
            ctx.fill_op,
            ctx.opacity,
            tint,
            fspec.as_ref(),
        );
    }
    let mut sspec: Option<GradSpec> = None;
    if ctx.stroke_grad != 0 && tint.is_none() {
        sspec = grad_build(b, ctx.stroke_grad, bx0, by0, bx1, by1, &ctx.tf);
    }
    let stroke_missing = ctx.stroke_grad != 0 && tint.is_none() && sspec.is_none();
    if ctx.has_stroke && ctx.stroke_op > 0 && ctx.width > 0.0 && !stroke_missing {
        b.ne = 0;
        stroke_quads(b, &ctx.tf, ctx.width, ctx.cap, ctx.join);
        let ne = b.ne;
        scan_fill(
            b,
            out,
            w,
            h,
            ne,
            0,
            ctx.stroke,
            ctx.stroke_op,
            ctx.opacity,
            tint,
            sspec.as_ref(),
        );
    }
    b.ne = 0;
}

/// Draw the element whose `id` matches, in `ctx`: the target of `<use>`.
///
/// Shape elements are drawn directly; a `<g>`/`<a>` wrapper is walked and its
/// nested shapes are drawn too. A `<symbol>`/nested `<svg>` is instantiated the
/// way SVG defines it: its `viewBox` is fitted into the box the `<use>` asked
/// for (`width`/`height` on the use, else the symbol's own), and its children
/// are drawn through that matrix. `<use>` targets may themselves contain a
/// `<use>`, so `guard` carries the 64-bit hashes of the ids already being
/// expanded and an id seen twice is dropped instead of recursing forever.
fn id_hash(id: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < id.len() {
        h ^= id[i] as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
        i += 1;
    }
    h
}

#[allow(clippy::too_many_arguments)]
fn draw_ref(
    b: &mut Buf,
    out: &mut [u32],
    w: usize,
    h: usize,
    d: &[u8],
    id: &[u8],
    ctx: &Ctx,
    tint: Option<u32>,
    inst_w: f32,
    inst_h: f32,
    guard: &[u64],
    depth: usize,
) -> bool {
    let my_hash = id_hash(id);
    let mut g = 0usize;
    while g < guard.len() {
        if guard[g] == my_hash {
            return false;
        }
        g += 1;
    }
    if depth > 4 {
        return false;
    }
    let mut p = 0usize;
    let mut attrs = [ATTR_ZERO; MAX_ATTRS];
    let mut guardn = 0usize;
    while let Some(t) = read_tag(d, &mut p, &mut attrs) {
        guardn += 1;
        if guardn > MAX_TAGS {
            return false;
        }
        if t.end {
            continue;
        }
        let hit = match attr_val(d, &attrs, t.nattr, b"id") {
            Some(v) => v == id,
            None => false,
        };
        if !hit {
            continue;
        }
        let name = &d[t.name0..t.name1];
        let mut el = style_element(ctx, d, &attrs, t.nattr);
        if let Some(tv) = attr_val(d, &attrs, t.nattr, b"transform") {
            el.tf = ctx.tf.mul(&parse_transform(tv, &Mat::ID));
        }
        let groupy = eq_ci(name, b"g")
            || eq_ci(name, b"a")
            || eq_ci(name, b"symbol")
            || eq_ci(name, b"svg");
        if eq_ci(name, b"symbol") || eq_ci(name, b"svg") {
            // A symbol is a template: its viewBox fits the box the caller asked
            // for (the <use> width/height, else the symbol's own attributes),
            // and the content is then drawn through that matrix.
            let mut iw = inst_w;
            let mut ih = inst_h;
            if iw <= 0.0 {
                iw = attr_val(d, &attrs, t.nattr, b"width")
                    .and_then(length_px)
                    .unwrap_or(0.0);
            }
            if ih <= 0.0 {
                ih = attr_val(d, &attrs, t.nattr, b"height")
                    .and_then(length_px)
                    .unwrap_or(0.0);
            }
            if let Some(vb) = attr_val(d, &attrs, t.nattr, b"viewBox").and_then(parse_viewbox) {
                if iw > 0.0 && ih > 0.0 {
                    let par = attr_val(d, &attrs, t.nattr, b"preserveAspectRatio").unwrap_or(b"");
                    let m = view_matrix(vb.0, vb.1, vb.2, vb.3, par, iw as usize, ih as usize);
                    el.tf = el.tf.mul(&m);
                }
            }
        } else if !groupy {
            draw_shape(b, out, w, h, name, d, &attrs, t.nattr, &el, tint);
            return true;
        }
        // Walk a referenced group's children, honouring nested groups and
        // instances (<use href="#other">) inside them.
        let mut q = p;
        let mut a2 = [ATTR_ZERO; MAX_ATTRS];
        let mut g2 = 0usize;
        let mut owner = el;
        let mut close = 0usize;
        while let Some(t2) = read_tag(d, &mut q, &mut a2) {
            g2 += 1;
            if g2 > MAX_TAGS {
                return false;
            }
            let nm = &d[t2.name0..t2.name1];
            let same = eq_ci(nm, name);
            if t2.end {
                if same {
                    if close == 0 {
                        return true;
                    }
                    close -= 1;
                }
                continue;
            }
            if same && !t2.self_close {
                close += 1;
                continue;
            }
            if skip_children(nm) {
                if !t2.self_close {
                    skip_subtree(d, &mut q, nm);
                }
                continue;
            }
            let mut m2 = style_element(&owner, d, &a2, t2.nattr);
            if let Some(tv) = attr_val(d, &a2, t2.nattr, b"transform") {
                m2.tf = owner.tf.mul(&parse_transform(tv, &Mat::ID));
            }
            if eq_ci(nm, b"text") {
                draw_text(out, w, h, d, &mut q, &a2, t2.nattr, &m2, tint);
                continue;
            }
            if eq_ci(nm, b"use") {
                if let Some(href) = attr_val(d, &a2, t2.nattr, b"xlink:href")
                    .or_else(|| attr_val(d, &a2, t2.nattr, b"href"))
                {
                    if href.len() > 1 && href[0] == b'#' {
                        let x = attr_val(d, &a2, t2.nattr, b"x")
                            .and_then(length_px)
                            .unwrap_or(0.0);
                        let y = attr_val(d, &a2, t2.nattr, b"y")
                            .and_then(length_px)
                            .unwrap_or(0.0);
                        let mut uc = m2;
                        if x != 0.0 || y != 0.0 {
                            let tm = Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: x, f: y };
                            uc.tf = m2.tf.mul(&tm);
                        }
                        let uw = attr_val(d, &a2, t2.nattr, b"width")
                            .and_then(length_px)
                            .unwrap_or(0.0);
                        let uh = attr_val(d, &a2, t2.nattr, b"height")
                            .and_then(length_px)
                            .unwrap_or(0.0);
                        let mut g2l = [0u64; 8];
                        let n = guard.len().min(7);
                        g2l[..n].copy_from_slice(&guard[..n]);
                        g2l[n] = my_hash;
                        draw_ref(b, out, w, h, d, &href[1..], &uc, tint, uw, uh, &g2l[..n + 1], depth + 1);
                    }
                }
                continue;
            }
            if groupy && (eq_ci(nm, b"g") || eq_ci(nm, b"a") || eq_ci(nm, b"svg")) {
                if !t2.self_close {
                    owner = m2;
                    close += 1;
                }
                continue;
            }
            draw_shape(b, out, w, h, nm, d, &a2, t2.nattr, &m2, tint);
        }
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Text (`<text>` / `<tspan>`).
//
// SVG text is painted with the same alpha atlas the UI uses (`font_data`), so
// a logo's wordmark looks like the rest of the system rather than like a
// stroked outline font. Glyphs are transformed by the element's matrix: the
// destination bounding box is walked and each pixel is mapped back through the
// inverse matrix, which keeps rotate/scale exact instead of pretending the
// transform is axis-aligned.
// ---------------------------------------------------------------------------

/// Longest single text run collected (bytes). Longer runs are truncated; a
/// run is one `<text>` body or one `<tspan>` body.
const MAX_TEXT_RUN: usize = 96;

#[derive(Clone, Copy)]
struct TextRun {
    x: f32,
    y: f32,
    size: f32,
    /// 0 start, 1 middle, 2 end.
    anchor: u8,
    bold: bool,
}

fn anchor_parse(v: &[u8]) -> u8 {
    let v = trim(v);
    if eq_ci(v, b"middle") {
        1
    } else if eq_ci(v, b"end") {
        2
    } else {
        0
    }
}

fn weight_bold(v: &[u8]) -> bool {
    let v = trim(v);
    if eq_ci(v, b"bold") || eq_ci(v, b"bolder") {
        return true;
    }
    if eq_ci(v, b"lighter") || eq_ci(v, b"normal") {
        return false;
    }
    let mut p = 0usize;
    match num(v, &mut p) {
        Some(n) => n >= 600.0,
        None => false,
    }
}

/// Append character data to a run buffer, collapsing whitespace the way
/// inline SVG text does (newlines and tabs become one space, runs of spaces
/// collapse, and a run never starts with a space).
fn text_push(buf: &mut [u8], len: &mut usize, chunk: &[u8]) {
    let mut i = 0usize;
    while i < chunk.len() && *len < buf.len() {
        let c = chunk[i];
        let sp = c == b' ' || c == b'\t' || c == b'\n' || c == b'\r';
        if sp {
            if *len > 0 && buf[*len - 1] != b' ' {
                buf[*len] = b' ';
                *len += 1;
            }
            while i < chunk.len() && matches!(chunk[i], b' ' | b'\t' | b'\n' | b'\r') {
                i += 1;
            }
            continue;
        }
        buf[*len] = c;
        *len += 1;
        i += 1;
    }
}

/// Bilinear sample of a glyph's alpha coverage at unit-square coordinates
/// `u`/`v` (both 0..1, origin at the glyph's top-left).
fn glyph_alpha(font: &Font, g: &font_data::Glyph, u: f32, v: f32) -> u32 {
    let gw = g.w as i32;
    let gh = g.h as i32;
    if gw <= 0 || gh <= 0 {
        return 0;
    }
    let sx = u * g.w as f32;
    let sy = v * g.h as f32;
    let x0 = (sx as i32).clamp(0, gw - 1);
    let y0 = (sy as i32).clamp(0, gh - 1);
    let x1 = (x0 + 1).min(gw - 1);
    let y1 = (y0 + 1).min(gh - 1);
    let fx = sx - x0 as f32;
    let fy = sy - y0 as f32;
    let base = g.offset as usize;
    let row0 = base + (y0 as usize) * (gw as usize);
    let row1 = base + (y1 as usize) * (gw as usize);
    let a00 = font.alpha[row0 + x0 as usize] as f32;
    let a10 = font.alpha[row0 + x1 as usize] as f32;
    let a01 = font.alpha[row1 + x0 as usize] as f32;
    let a11 = font.alpha[row1 + x1 as usize] as f32;
    let top = a00 + (a10 - a00) * fx;
    let bot = a01 + (a11 - a01) * fx;
    let a = top + (bot - top) * fy;
    if a <= 0.0 {
        0
    } else if a >= 255.0 {
        255
    } else {
        a as u32
    }
}

/// Paint one glyph: `pen_x` is the pen position, `top_y` the top of the em box,
/// `sc` the user-space size of one font unit.
#[allow(clippy::too_many_arguments)]
fn draw_glyph(
    out: &mut [u32],
    w: usize,
    h: usize,
    font: &Font,
    g: &font_data::Glyph,
    pen_x: f32,
    top_y: f32,
    sc: f32,
    ctx: &Ctx,
    tint: Option<u32>,
) {
    let gx = pen_x + g.x0 as f32 * sc;
    let gy = top_y + g.y0 as f32 * sc;
    let gw = g.w as f32 * sc;
    let gh = g.h as f32 * sc;
    if !(gw > 0.0) || !(gh > 0.0) {
        return;
    }
    let tf = ctx.tf;
    let (ax, ay) = tf.apply(gx, gy);
    let (bx, by) = tf.apply(gx + gw, gy);
    let (cx, cy) = tf.apply(gx, gy + gh);
    let (dx, dy) = tf.apply(gx + gw, gy + gh);
    let minx = ax.min(bx).min(cx).min(dx);
    let maxx = ax.max(bx).max(cx).max(dx);
    let miny = ay.min(by).min(cy).min(dy);
    let maxy = ay.max(by).max(cy).max(dy);
    if !(minx <= maxx) || !(miny <= maxy) {
        return;
    }
    let px0 = ffloor(minx).max(0.0) as usize;
    let py0 = ffloor(miny).max(0.0) as usize;
    let px1 = (fceil(maxx) as usize).min(w);
    let py1 = (fceil(maxy) as usize).min(h);
    if px0 >= px1 || py0 >= py1 {
        return;
    }
    let inv = tf.inv();
    let color = tint.unwrap_or(ctx.fill);
    let cr = ((color >> 24) & 0xff) as u8;
    let cg = ((color >> 16) & 0xff) as u8;
    let cb = ((color >> 8) & 0xff) as u8;
    let op = (ctx.opacity as u32 * ctx.fill_op as u32) / 255;
    if op == 0 {
        return;
    }
    let mut py = py0;
    while py < py1 {
        let mut px = px0;
        while px < px1 {
            let (ux, uy) = inv.apply(px as f32 + 0.5, py as f32 + 0.5);
            let u = (ux - gx) / gw;
            let v = (uy - gy) / gh;
            if u >= 0.0 && u < 1.0 && v >= 0.0 && v < 1.0 {
                let a = glyph_alpha(font, g, u, v);
                if a > 0 {
                    let a = a * op / 255;
                    blend_px(&mut out[py * w + px], cr, cg, cb, a);
                }
            }
            px += 1;
        }
        py += 1;
    }
}

/// Paint one text run and return the pen position after it, so consecutive
/// `<tspan>` runs continue on the same line instead of all starting at `x`.
/// `text` is UTF-8 (invalid bytes fall back to '?').
#[allow(clippy::too_many_arguments)]
fn paint_text_run(
    out: &mut [u32],
    w: usize,
    h: usize,
    text: &[u8],
    len: usize,
    run: &TextRun,
    ctx: &Ctx,
    tint: Option<u32>,
) -> f32 {
    if len == 0 || ctx.fill_op == 0 || ctx.opacity == 0 {
        return run.x;
    }
    let font = match crate::font_store::font() {
        Some(f) => f,
        None => &font_data::SANS,
    };
    let em = font.em as f32;
    if !(em > 0.0) {
        return run.x;
    }
    let sc = run.size / em;
    let mut s = match core::str::from_utf8(&text[..len]) {
        Ok(s) => s,
        Err(_) => "",
    };
    if s.is_empty() {
        // Invalid UTF-8: fall back to one byte per character.
        s = "";
    }
    let chars: &[u8] = &text[..len];
    let mut width = 0.0f32;
    let mut i = 0usize;
    while i < chars.len() {
        let (cp, n) = utf8_at(chars, i);
        width += match font.glyph_for(cp) {
            Some(g) => g.advance as f32 * sc,
            None => run.size * 0.42,
        };
        i += n;
    }
    let mut pen = match run.anchor {
        1 => run.x - width * 0.5,
        2 => run.x - width,
        _ => run.x,
    };
    let top = run.y - font.ascent as f32 * sc;
    let _ = s;
    let mut i = 0usize;
    while i < chars.len() {
        let (cp, n) = utf8_at(chars, i);
        i += n;
        let mut f2 = font;
        let mut g = font.glyph_for(cp);
        if g.is_none() {
            if let Some(cjk) = crate::font_store::cjk() {
                if let Some(g2) = cjk.glyph_for(cp) {
                    f2 = cjk;
                    g = Some(g2);
                }
            }
        }
        match g {
            Some(g) => {
                if g.w > 0 && g.h > 0 {
                    draw_glyph(out, w, h, f2, g, pen, top, sc, ctx, tint);
                    if run.bold {
                        // No bold face in the atlas: a second pass offset by a
                        // few percent of the em thickens the strokes the way a
                        // synthetic bold does.
                        let dx = run.size * 0.045;
                        draw_glyph(out, w, h, f2, g, pen + dx, top, sc, ctx, tint);
                    }
                }
                pen += g.advance as f32 * sc;
            }
            None => pen += run.size * 0.42,
        }
    }
    pen
}

/// Decode one UTF-8 character, returning it and its byte length. Invalid
/// sequences decode as '?' with length 1 so painting always advances.
fn utf8_at(d: &[u8], at: usize) -> (u32, usize) {
    let b0 = d[at];
    if b0 < 0x80 {
        return (b0 as u32, 1);
    }
    let (want, mut cp) = if b0 & 0xe0 == 0xc0 {
        (2usize, (b0 & 0x1f) as u32)
    } else if b0 & 0xf0 == 0xe0 {
        (3usize, (b0 & 0x0f) as u32)
    } else if b0 & 0xf8 == 0xf0 {
        (4usize, (b0 & 0x07) as u32)
    } else {
        return (b'?' as u32, 1);
    };
    if at + want > d.len() {
        return (b'?' as u32, 1);
    }
    let mut k = 1usize;
    while k < want {
        let b = d[at + k];
        if b & 0xc0 != 0x80 {
            return (b'?' as u32, 1);
        }
        cp = (cp << 6) | (b & 0x3f) as u32;
        k += 1;
    }
    (cp, want)
}

/// Paint a `<text>` element and its `<tspan>` children, leaving `p` just past
/// `</text>` (or at the document end when the close tag is missing).
fn draw_text(
    out: &mut [u32],
    w: usize,
    h: usize,
    d: &[u8],
    p: &mut usize,
    attrs: &[Attr],
    nattr: usize,
    ctx: &Ctx,
    tint: Option<u32>,
) {
    let mut run = TextRun {
        x: attr_val(d, attrs, nattr, b"x")
            .and_then(|v| pct_px(v, ctx.vw))
            .unwrap_or(0.0),
        y: attr_val(d, attrs, nattr, b"y")
            .and_then(|v| pct_px(v, ctx.vh))
            .unwrap_or(0.0),
        size: attr_val(d, attrs, nattr, b"font-size").and_then(length_px).unwrap_or(16.0),
        anchor: attr_val(d, attrs, nattr, b"text-anchor").map(anchor_parse).unwrap_or(0),
        bold: attr_val(d, attrs, nattr, b"font-weight").map(weight_bold).unwrap_or(false),
    };
    if !(run.size > 0.0) {
        run.size = 16.0;
    }
    let mut cur = *ctx;
    let mut buf = [0u8; MAX_TEXT_RUN];
    let mut len = 0usize;
    let mut guard = 0usize;
    loop {
        if *p >= d.len() || guard > MAX_TAGS {
            paint_text_run(out, w, h, &buf, len, &run, &cur, tint);
            return;
        }
        guard += 1;
        if d[*p] != b'<' {
            let start = *p;
            while *p < d.len() && d[*p] != b'<' {
                *p += 1;
            }
            text_push(&mut buf, &mut len, &d[start..*p]);
            continue;
        }
        let mut a2 = [ATTR_ZERO; MAX_ATTRS];
        let t = match read_tag(d, p, &mut a2) {
            Some(t) => t,
            None => break,
        };
        let name = &d[t.name0..t.name1];
        if t.end {
            if eq_ci(name, b"text") {
                paint_text_run(out, w, h, &buf, len, &run, &cur, tint);
                return;
            }
            if eq_ci(name, b"tspan") {
                run.x = paint_text_run(out, w, h, &buf, len, &run, &cur, tint);
                len = 0;
                cur = *ctx;
            }
            continue;
        }
        if eq_ci(name, b"tspan") {
            run.x = paint_text_run(out, w, h, &buf, len, &run, &cur, tint);
            len = 0;
            cur = style_element(ctx, d, &a2, t.nattr);
            if let Some(v) = attr_val(d, &a2, t.nattr, b"x") {
                if let Some(x) = pct_px(v, cur.vw) {
                    run.x = x;
                }
            }
            if let Some(v) = attr_val(d, &a2, t.nattr, b"y") {
                if let Some(y) = pct_px(v, cur.vh) {
                    run.y = y;
                }
            }
            if let Some(v) = attr_val(d, &a2, t.nattr, b"font-size") {
                if let Some(sz) = length_px(v) {
                    run.size = if sz > 0.0 { sz } else { 16.0 };
                }
            }
            if let Some(v) = attr_val(d, &a2, t.nattr, b"text-anchor") {
                run.anchor = anchor_parse(v);
            }
            if let Some(v) = attr_val(d, &a2, t.nattr, b"font-weight") {
                run.bold = weight_bold(v);
            }
            continue;
        }
        // Unknown child (<title>, <a> ...): ignore its subtree.
        if !t.self_close {
            skip_subtree(d, p, name);
        }
    }
    paint_text_run(out, w, h, &buf, len, &run, &cur, tint);
}

fn skip_children(name: &[u8]) -> bool {
    const SKIP: [&[u8]; 18] = [
        b"defs",
        b"clippath",
        b"mask",
        b"pattern",
        b"symbol",
        b"lineargradient",
        b"radialgradient",
        b"filter",
        b"style",
        b"title",
        b"desc",
        b"metadata",
        b"textpath",
        b"marker",
        b"switch",
        b"foreignobject",
        b"image",
        b"script",
    ];
    let mut i = 0;
    while i < SKIP.len() {
        if eq_ci(name, SKIP[i]) {
            return true;
        }
        i += 1;
    }
    false
}

fn view_matrix(
    minx: f32,
    miny: f32,
    vw: f32,
    vh: f32,
    par: &[u8],
    out_w: usize,
    out_h: usize,
) -> Mat {
    let w = out_w as f32;
    let h = out_h as f32;
    if vw <= 0.0 || vh <= 0.0 {
        return Mat::ID;
    }
    let mut sx = w / vw;
    let mut sy = h / vh;
    let mut align_x = 0.5f32;
    let mut align_y = 0.5f32;
    let mut slice = false;
    let mut none = false;
    let par = trim(par);
    if !par.is_empty() {
        if eq_ci(par, b"none") {
            none = true;
        } else {
            if par.len() >= 4 {
                if eq_ci(&par[..4], b"xMin") {
                    align_x = 0.0;
                } else if eq_ci(&par[..4], b"xMax") {
                    align_x = 1.0;
                }
            }
            let tail = trim(&par[4.min(par.len())..]);
            if tail.len() >= 4 {
                if eq_ci(&tail[..4], b"YMin") {
                    align_y = 0.0;
                } else if eq_ci(&tail[..4], b"YMax") {
                    align_y = 1.0;
                }
            }
            if par.len() >= 5 && eq_ci(&par[par.len() - 5..], b"slice") {
                slice = true;
            }
        }
    }
    if !none {
        let s = if slice {
            if sx > sy { sx } else { sy }
        } else if sx < sy {
            sx
        } else {
            sy
        };
        sx = s;
        sy = s;
    }
    let ox = (w - vw * sx) * align_x;
    let oy = (h - vh * sy) * align_y;
    Mat { a: sx, b: 0.0, c: 0.0, d: sy, e: ox - minx * sx, f: oy - miny * sy }
}

fn parse_viewbox(v: &[u8]) -> Option<(f32, f32, f32, f32)> {
    let mut p = 0usize;
    let minx = num(v, &mut p)?;
    let miny = num(v, &mut p)?;
    let w = num(v, &mut p)?;
    let h = num(v, &mut p)?;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some((minx, miny, w, h))
}

// ---------------------------------------------------------------------------
// Public entry points.
// ---------------------------------------------------------------------------

/// Natural size of a document in user units: the `width`/`height` attributes,
/// else the `viewBox` size, else the CSS default 300x150. Physical units are
/// converted at 96 dpi (Inkscape writes `width="540mm"` for an A4-ish page).
fn natural_size(d: &[u8], attrs: &[Attr], nattr: usize) -> (f32, f32) {
    let wa = attr_val(d, attrs, nattr, b"width").and_then(length_px);
    let ha = attr_val(d, attrs, nattr, b"height").and_then(length_px);
    let vb = attr_val(d, attrs, nattr, b"viewBox").and_then(parse_viewbox);
    let (mut w, mut h) = match (wa, ha, vb) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((_, _, vw, vh))) => (w, w * vh / vw),
        (None, Some(h), Some((_, _, vw, vh))) => (h * vw / vh, h),
        (None, None, Some((_, _, vw, vh))) => (vw, vh),
        (Some(w), None, None) => (w, 150.0),
        (None, Some(h), None) => (300.0, h),
        (None, None, None) => (300.0, 150.0),
    };
    if !(w > 0.0) || !(w < 1.0e9) {
        w = 1.0;
    }
    if !(h > 0.0) || !(h < 1.0e9) {
        h = 1.0;
    }
    (w, h)
}

/// Natural size of an SVG document, clamped so the decoder can store it.
///
/// A document that fits the image store is reported at its natural size, so
/// ordinary logos keep full resolution. One that does not fit -- Inkscape
/// artwork is commonly a physical page (`width="540mm"`, which is 2040x1536 px)
/// and the icons on www.debian.org are exactly that -- is reported at a reduced
/// size with the same aspect ratio; at natural size every one of them was
/// larger than the whole image store, so the decode was refused and the page
/// drew empty boxes.
pub fn intrinsic_size(d: &[u8]) -> Option<(u16, u16)> {
    let mut attrs = [ATTR_ZERO; MAX_ATTRS];
    let mut nattr = 0usize;
    let mut p = 0usize;
    if !find_root(d, &mut p, &mut attrs, &mut nattr) {
        return None;
    }
    let (mut w, mut h) = natural_size(d, &attrs, nattr);
    if w > MAX_DIM as f32 {
        w = MAX_DIM as f32;
    }
    if h > MAX_DIM as f32 {
        h = MAX_DIM as f32;
    }
    let area = w as f64 * h as f64;
    let store_cap = super::super::MAX_IMG_PX as f64;
    if area > store_cap {
        let s = fsqrt((INTRINSIC_PX_BUDGET as f64 / area) as f32);
        w *= s;
        h *= s;
    }
    if !(w >= 1.0) {
        w = 1.0;
    }
    if !(h >= 1.0) {
        h = 1.0;
    }
    let wi = (w + 0.5) as i32;
    let hi = (h + 0.5) as i32;
    if wi <= 0 || hi <= 0 {
        return None;
    }
    Some((wi as u16, hi as u16))
}

/// Rasterise `d` into `out` (0xRRGGBBAA, `w * h` pixels, row major).
///
/// `tint` replaces every painted colour with the given 0xRRGGBBAA colour,
/// which is what CSS mask images need. Returns false when the document is not
/// usable (no `<svg>`, oversized, too complex).
pub fn rasterize(d: &[u8], w: usize, h: usize, tint: Option<u32>, out: &mut [u32]) -> bool {
    if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM || out.len() < w * h {
        return false;
    }
    let mut i = 0usize;
    while i < w * h {
        out[i] = 0;
        i += 1;
    }
    let b = buf();
    let mut attrs = [ATTR_ZERO; MAX_ATTRS];
    let mut nattr = 0usize;
    let mut p = 0usize;
    if !find_root(d, &mut p, &mut attrs, &mut nattr) {
        return false;
    }
    let mut root = CTX_INIT;
    if let Some(t) = tint {
        root.color = t | 0xff;
    }
    root = style_element(&root, d, &attrs, nattr);
    let vb = attr_val(d, &attrs, nattr, b"viewBox").and_then(parse_viewbox);
    let par = attr_val(d, &attrs, nattr, b"preserveAspectRatio").unwrap_or(b"");
    let base = match vb {
        Some((minx, miny, vw, vh)) => view_matrix(minx, miny, vw, vh, par, w, h),
        None => {
            // No viewBox: the root user unit is one CSS pixel of the document's
            // own width/height, so the drawing must be fitted to the output box
            // the way a browser scales an <img>. Without this every Inkscape
            // file (540mm ~= 2040 user units) drew at 1:1 into a 64 px box and
            // only its top-left corner -- usually empty space -- survived.
            let (nw, nh) = natural_size(d, &attrs, nattr);
            view_matrix(0.0, 0.0, nw, nh, par, w, h)
        }
    };
    root.tf = base;
    // Percentage lengths inside the document resolve against the user-space
    // viewport: the viewBox size when there is one, else the natural size.
    let (rvw, rvh) = match vb {
        Some((_, _, vw, vh)) => (vw, vh),
        None => natural_size(d, &attrs, nattr),
    };
    root.vw = rvw;
    root.vh = rvh;
    root.tol = 0.3 / base.scale().max(0.02);
    if root.tol < 0.02 {
        root.tol = 0.02;
    }
    if root.tol > 4.0 {
        root.tol = 4.0;
    }
    // Collect the paint servers first: `Ctx` holds only id hashes, so the
    // gradient table must be complete before any shape is drawn.
    let draw_start = p;
    grad_collect(b, d, draw_start);
    p = draw_start;
    let mut ctx = root;
    let mut stack = [CTX_INIT; MAX_DEPTH];
    let mut depth = 0usize;
    let mut guard = 0usize;
    loop {
        let t = match read_tag(d, &mut p, &mut attrs) {
            Some(t) => t,
            None => break,
        };
        guard += 1;
        if guard > MAX_TAGS {
            return true;
        }
        let name = &d[t.name0..t.name1];
        if t.end {
            if eq_ci(name, b"svg") && depth == 0 {
                break;
            }
            if depth > 0 {
                depth -= 1;
                ctx = stack[depth];
            }
            continue;
        }
        if skip_children(name) {
            if !t.self_close {
                skip_subtree(d, &mut p, name);
            }
            continue;
        }
        let mut el = style_element(&ctx, d, &attrs, t.nattr);
        if let Some(tv) = attr_val(d, &attrs, t.nattr, b"transform") {
            let m = parse_transform(tv, &Mat::ID);
            el.tf = ctx.tf.mul(&m);
        }
        let sc = el.tf.scale().max(0.02);
        el.tol = 0.3 / sc;
        if el.tol < 0.02 {
            el.tol = 0.02;
        }
        if el.tol > 4.0 {
            el.tol = 4.0;
        }
        if eq_ci(name, b"g") || eq_ci(name, b"a") {
            if !t.self_close && depth < MAX_DEPTH {
                stack[depth] = ctx;
                depth += 1;
                ctx = el;
            }
            continue;
        }
        if eq_ci(name, b"text") {
            draw_text(out, w, h, d, &mut p, &attrs, t.nattr, &el, tint);
            continue;
        }
        if eq_ci(name, b"use") {
            // `<use href="#id">` draws a document element again (spinner.svg is
            // built entirely from rotated copies of one rect). Only local id
            // references are resolved; external documents are ignored.
            let href = attr_val(d, &attrs, t.nattr, b"xlink:href")
                .or_else(|| attr_val(d, &attrs, t.nattr, b"href"));
            if let Some(href) = href {
                if href.len() > 1 && href[0] == b'#' {
                    let mut uctx = el;
                    let x = attr_val(d, &attrs, t.nattr, b"x")
                        .and_then(length_px).unwrap_or(0.0);
                    let y = attr_val(d, &attrs, t.nattr, b"y")
                        .and_then(length_px).unwrap_or(0.0);
                    if x != 0.0 || y != 0.0 {
                        let m = Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: x, f: y };
                        uctx.tf = el.tf.mul(&m);
                    }
                    let uw = attr_val(d, &attrs, t.nattr, b"width")
                        .and_then(length_px).unwrap_or(0.0);
                    let uh = attr_val(d, &attrs, t.nattr, b"height")
                        .and_then(length_px).unwrap_or(0.0);
                    draw_ref(b, out, w, h, d, &href[1..], &uctx, tint, uw, uh, &[], 0);
                }
            }
            continue;
        }
        if eq_ci(name, b"svg") {
            // Nested <svg>: approximate with a translation, ignore its viewBox.
            if !t.self_close && depth < MAX_DEPTH {
                let x = attr_val(d, &attrs, t.nattr, b"x").and_then(length_px).unwrap_or(0.0);
                let y = attr_val(d, &attrs, t.nattr, b"y").and_then(length_px).unwrap_or(0.0);
                let m = Mat { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: x, f: y };
                el.tf = ctx.tf.mul(&m);
                stack[depth] = ctx;
                depth += 1;
                ctx = el;
            }
            continue;
        }
        draw_shape(b, out, w, h, name, d, &attrs, t.nattr, &el, tint);
    }
    b.ne = 0;
    b.np = 0;
    b.nsp = 0;
    true
}
/// Rasterise an SVG document straight into an [`ImageStore`] and return its
/// key. `w`/`h` are the target box; pass 0 for either axis to use the
/// intrinsic size (`intrinsic_size`). The box is fitted with the document's
/// `preserveAspectRatio`, so the stored bitmap always has exactly `w` x `h`
/// pixels and callers that scale it afterwards (CSS `background-size`) should
/// pass the natural size (0/0) and size it themselves.
///
/// This is the entry point for callers that already know the payload is SVG
/// (for example a stylesheet `url(...)` whose path ends in `.svg`); the shared
/// `image::decode` path sniffs the format itself and calls the same code.
pub fn rasterise(bytes: &[u8], w: i32, h: i32, store: &mut super::ImageStore) -> Option<u16> {
    let (iw, ih) = match intrinsic_size(bytes) {
        Some(v) => v,
        None => return None,
    };
    let tw = if w > 0 { w } else { iw as i32 };
    let th = if h > 0 { h } else { ih as i32 };
    if !super::dims_ok(tw as usize, th as usize) {
        return None;
    }
    match store.alloc(tw, th) {
        Some((id, off)) => {
            let n = (tw as usize) * (th as usize);
            let end = off as usize + n;
            if end > store.px.len() {
                store.used = off as usize;
                store.count = id as usize;
                return None;
            }
            if rasterize(bytes, tw as usize, th as usize, None, &mut store.px[off as usize..end]) {
                Some(id)
            } else {
                store.used = off as usize;
                store.count = id as usize;
                None
            }
        }
        None => None,
    }
}
