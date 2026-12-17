//! 2D affine transforms in 16.16 fixed point.
//!
//! One matrix type shared by the browser (`web::css` parses `transform`, the
//! painter applies it, hit testing inverts it) and by the shell, which can use
//! the same maths for scene transitions. No allocation and no floating point:
//! every entry is an `i32` holding 16 fractional bits, which covers a 480x800
//! shell and a 980x1633 page with room to spare (65536x the pixel range).
//!
//! The layout matches CSS `matrix(a, b, c, d, e, f)`:
//!
//! ```text
//! | a c e |
//! | b d f |
//! | 0 0 1 |
//! ```
//!
//! so `apply` maps `(x, y)` to `(a*x + c*y + e, b*x + d*y + f)`. Because the
//! GUI's y axis points down, a positive `rotate` turns clockwise, exactly like
//! CSS.

use crate::web::Rect;

/// One unit in 16.16 fixed point.
pub const ONE: i32 = 1 << 16;

/// The identity transform.
pub const IDENTITY: Xform = Xform {
    m: [ONE, 0, 0, ONE, 0, 0],
};

/// An affine matrix: `a, b, c, d, e, f` as in CSS `matrix()`.
#[derive(Clone, Copy)]
pub struct Xform {
    pub m: [i32; 6],
}

/// Multiply two 16.16 fixed-point values, rounding to nearest.
fn fmul(x: i32, y: i32) -> i32 {
    ((x as i64 * y as i64 + (ONE as i64 / 2)) >> 16) as i32
}

impl Xform {
    /// The identity transform (`translate(0, 0)`).
    pub const fn identity() -> Xform {
        IDENTITY
    }

    /// Translate by `tx, ty` pixels.
    pub fn translate(tx: i32, ty: i32) -> Xform {
        Xform {
            m: [
                ONE,
                0,
                0,
                ONE,
                tx.saturating_mul(ONE),
                ty.saturating_mul(ONE),
            ],
        }
    }

    /// Scale by `sx, sy` given in 16.16 (`ONE` = a factor of one).
    pub fn scale(sx: i32, sy: i32) -> Xform {
        Xform {
            m: [sx, 0, 0, sy, 0, 0],
        }
    }

    /// Rotate clockwise by `millideg` thousandths of a degree (90deg = 90000).
    pub fn rotate(millideg: i32) -> Xform {
        let (s, c) = sin_cos(millideg);
        Xform {
            m: [c, s, -s, c, 0, 0],
        }
    }

    /// `self * other`: the transform that applies `other` first, then `self`.
    pub fn mul(self, other: Xform) -> Xform {
        let a = self.m;
        let b = other.m;
        Xform {
            m: [
                fmul(a[0], b[0]).saturating_add(fmul(a[2], b[1])),
                fmul(a[1], b[0]).saturating_add(fmul(a[3], b[1])),
                fmul(a[0], b[2]).saturating_add(fmul(a[2], b[3])),
                fmul(a[1], b[2]).saturating_add(fmul(a[3], b[3])),
                fmul(a[0], b[4])
                    .saturating_add(fmul(a[2], b[5]))
                    .saturating_add(a[4]),
                fmul(a[1], b[4])
                    .saturating_add(fmul(a[3], b[5]))
                    .saturating_add(a[5]),
            ],
        }
    }

    /// Map a point, rounding to the nearest pixel.
    pub fn apply(self, x: i32, y: i32) -> (i32, i32) {
        let m = self.m;
        let px = (m[0] as i64 * x as i64 + m[2] as i64 * y as i64 + m[4] as i64 + 32768) >> 16;
        let py = (m[1] as i64 * x as i64 + m[3] as i64 * y as i64 + m[5] as i64 + 32768) >> 16;
        (px as i32, py as i32)
    }

    /// Axis-aligned bounding box of the transformed rectangle.
    pub fn apply_rect(self, rect: Rect) -> Rect {
        let (x0, y0) = self.apply(rect.x, rect.y);
        let (x1, y1) = self.apply(rect.x + rect.w, rect.y);
        let (x2, y2) = self.apply(rect.x, rect.y + rect.h);
        let (x3, y3) = self.apply(rect.x + rect.w, rect.y + rect.h);
        let minx = x0.min(x1).min(x2).min(x3);
        let maxx = x0.max(x1).max(x2).max(x3);
        let miny = y0.min(y1).min(y2).min(y3);
        let maxy = y0.max(y1).max(y2).max(y3);
        Rect {
            x: minx,
            y: miny,
            w: maxx - minx,
            h: maxy - miny,
        }
    }

    /// The inverse transform, or `None` when the determinant is zero (the
    /// matrix collapses the plane and has no unique pre-image).
    pub fn invert(self) -> Option<Xform> {
        let m = self.m;
        // Determinant in 16.16: (a*d - b*c) >> 16.
        let det = ((m[0] as i64 * m[3] as i64 - m[1] as i64 * m[2] as i64) >> 16) as i32;
        if det == 0 {
            return None;
        }
        let ia = ((m[3] as i64) << 16) / det as i64;
        let ib = -((m[1] as i64) << 16) / det as i64;
        let ic = -((m[2] as i64) << 16) / det as i64;
        let id = ((m[0] as i64) << 16) / det as i64;
        let ia = ia.clamp(-0x7fff_0000, 0x7fff_0000) as i32;
        let ib = ib.clamp(-0x7fff_0000, 0x7fff_0000) as i32;
        let ic = ic.clamp(-0x7fff_0000, 0x7fff_0000) as i32;
        let id = id.clamp(-0x7fff_0000, 0x7fff_0000) as i32;
        // Translation: -A^-1 * t.
        let ie = -(((ia as i64 * m[4] as i64 + ic as i64 * m[5] as i64) >> 16) as i32);
        let if_ = -(((ib as i64 * m[4] as i64 + id as i64 * m[5] as i64) >> 16) as i32);
        Some(Xform {
            m: [ia, ib, ic, id, ie, if_],
        })
    }
}

// ---------------------------------------------------------------------------
// Fixed-point trigonometry for `rotate`
// ---------------------------------------------------------------------------

/// Pi in 16.16 (3.14159265 * 65536 = 205887.4).
const PI_FX: i32 = 205887;
const HALF_PI_FX: i32 = 102944;
const TWO_PI_FX: i32 = 411774;
/// sin(45deg) in 16.16 (0.70710678 * 65536 = 46340.95).
const SIN45_FX: i32 = 46341;

/// Sine and cosine of `millideg` (degrees * 1000), each in 16.16.
///
/// Quadrant multiples are exact, which keeps `rotate(90deg)` and the common
/// `rotate(45deg)` free of rounding drift; everything else is reduced to
/// `[-pi/4, pi/4]` and evaluated with the Taylor series. The largest term is
/// far below 2^63, so the i64 intermediates cannot overflow.
fn sin_cos(millideg: i32) -> (i32, i32) {
    let mut a = millideg % 360_000;
    if a < 0 {
        a += 360_000;
    }
    // Exact values on the sixteen compass points.
    if a % 45_000 == 0 {
        let s = match a / 45_000 {
            0 => 0,
            1 => SIN45_FX,
            2 => ONE,
            3 => SIN45_FX,
            4 => 0,
            5 => -SIN45_FX,
            6 => -ONE,
            7 => -SIN45_FX,
            _ => 0,
        };
        let c = match a / 45_000 {
            0 => ONE,
            1 => SIN45_FX,
            2 => 0,
            3 => -SIN45_FX,
            4 => -ONE,
            5 => -SIN45_FX,
            6 => 0,
            7 => SIN45_FX,
            _ => ONE,
        };
        return (s, c);
    }
    // Radians in 16.16, mapped to (-pi, pi].
    let mut x = (a as i64 * TWO_PI_FX as i64 / 360_000) as i32;
    if x > PI_FX {
        x -= TWO_PI_FX;
    }
    // Fold into [-pi/2, pi/2]: sin(pi - x) = sin(x), cos(pi - x) = -cos(x).
    let mut flip_cos = false;
    if x > HALF_PI_FX {
        x = PI_FX - x;
        flip_cos = true;
    } else if x < -HALF_PI_FX {
        x = -PI_FX - x;
        flip_cos = true;
    }
    // Fold into [-pi/4, pi/4]: sin(pi/2 - x) = cos(x), cos(pi/2 - x) = sin(x).
    let mut swap = false;
    if x > HALF_PI_FX / 2 {
        x = HALF_PI_FX - x;
        swap = true;
    } else if x < -(HALF_PI_FX / 2) {
        x = -HALF_PI_FX - x;
        swap = true;
    }
    let (mut s, mut c) = series(x);
    if swap {
        core::mem::swap(&mut s, &mut c);
    }
    if flip_cos {
        c = -c;
    }
    (s, c)
}

/// Taylor series for sin and cos of `x` in 16.16, `|x| <= pi/4`.
fn series(x: i32) -> (i32, i32) {
    let x2 = fmul(x, x);
    // sin x = x - x^3/6 + x^5/120 - x^7/5040 + x^9/362880 - x^11/39916800
    let mut s: i64 = x as i64;
    let mut term: i64 = x as i64;
    let mut k: i64 = 1;
    while k <= 5 {
        // term *= -x^2 / ((2k)(2k+1))
        term = -((term * x2 as i64) >> 16) / ((2 * k) * (2 * k + 1));
        s += term;
        k += 1;
    }
    // cos x = 1 - x^2/2 + x^4/24 - x^6/720 + x^8/40320 - x^10/3628800
    let mut c: i64 = ONE as i64;
    let mut cterm: i64 = ONE as i64;
    let mut j: i64 = 1;
    while j <= 5 {
        // cterm *= -x^2 / ((2j-1)(2j))
        cterm = -((cterm * x2 as i64) >> 16) / ((2 * j - 1) * 2 * j);
        c += cterm;
        j += 1;
    }
    (s.clamp(i32::MIN as i64, i32::MAX as i64) as i32, c.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}

/// Trim ASCII whitespace from both ends.
fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let mut s = 0usize;
    let mut e = bytes.len();
    while s < e && bytes[s].is_ascii_whitespace() {
        s += 1;
    }
    while e > s && bytes[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    &bytes[s..e]
}

/// Whether `bytes` ends with `suffix`, ignoring ASCII case.
fn ends_with_ci(bytes: &[u8], suffix: &[u8]) -> bool {
    if bytes.len() < suffix.len() {
        return false;
    }
    let tail = &bytes[bytes.len() - suffix.len()..];
    tail.eq_ignore_ascii_case(suffix)
}

/// Parse a CSS number into thousandths (1/1000), e.g. "-1.5" -> -1500.
fn parse_milli(bytes: &[u8]) -> Option<i64> {
    let t = trim_ascii(bytes);
    if t.is_empty() {
        return None;
    }
    let mut i = 0usize;
    let mut neg = false;
    if t[0] == b'+' || t[0] == b'-' {
        neg = t[0] == b'-';
        i = 1;
    }
    let mut whole: i64 = 0;
    let mut any = false;
    while i < t.len() && t[i].is_ascii_digit() {
        whole = whole.checked_mul(10)?.checked_add((t[i] - b'0') as i64)?;
        any = true;
        i += 1;
    }
    let mut frac: i64 = 0;
    let mut digits = 0u32;
    if i < t.len() && t[i] == b'.' {
        i += 1;
        while i < t.len() && t[i].is_ascii_digit() {
            if digits < 3 {
                frac = frac * 10 + (t[i] - b'0') as i64;
                digits += 1;
            }
            any = true;
            i += 1;
        }
    }
    if i != t.len() || !any {
        return None;
    }
    while digits < 3 {
        frac *= 10;
        digits += 1;
    }
    let v = whole.checked_mul(1000)?.checked_add(frac)?;
    Some(if neg { -v } else { v })
}

/// Parse a CSS `<angle>` body (`90deg`, `0.5turn`, `1rad`, `100grad`, bare
/// numbers as degrees) into thousandths of a degree.
pub fn parse_angle_millideg(text: &[u8]) -> Option<i32> {
    let s = trim_ascii(text);
    let milli = if ends_with_ci(s, b"deg") {
        parse_milli(&s[..s.len() - 3])?
    } else if ends_with_ci(s, b"grad") {
        parse_milli(&s[..s.len() - 4])?.checked_mul(9)? / 10
    } else if ends_with_ci(s, b"turn") {
        // 1 turn = 360 degrees = 360000 millideg; the value is in 1/1000.
        parse_milli(&s[..s.len() - 4])?.checked_mul(360)?
    } else if ends_with_ci(s, b"rad") {
        // 1 rad = 57295.78 millideg.
        parse_milli(&s[..s.len() - 3])?.checked_mul(57_296)? / 1000
    } else {
        parse_milli(s)?
    };
    Some(milli.clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32)
}

/// Parse a CSS `<number>` into 16.16 (`scale()` factors).
pub fn parse_factor_16_16(text: &[u8]) -> Option<i32> {
    let milli = parse_milli(text)?;
    let v = milli.checked_mul(ONE as i64)? / 1000;
    Some(v.clamp(i32::MIN as i64 + 1, i32::MAX as i64) as i32)
}

// ---------------------------------------------------------------------------
// Host probe
// ---------------------------------------------------------------------------

/// Host-only self test: returns a bit per check, `0xff` when everything maps
/// the way CSS would. Run by `tools/host/harness_xform.c`.
#[no_mangle]
pub extern "C" fn kimi_test_xform() -> u64 {
    let mut bits: u64 = 0;

    // 0: identity.
    let (x, y) = IDENTITY.apply(100, 200);
    if x == 100 && y == 200 {
        bits |= 1;
    }

    // 1: translate.
    let t = Xform::translate(30, -20);
    let (x, y) = t.apply(100, 200);
    if x == 130 && y == 180 {
        bits |= 1 << 1;
    }

    // 2: scale (2x in 16.16).
    let s = Xform::scale(2 * ONE, 2 * ONE);
    let (x, y) = s.apply(10, 20);
    if x == 20 && y == 40 {
        bits |= 1 << 2;
    }

    // 3: composition order. T*S applied to (10,10) scales first: (20,20)+t.
    // S*T applied to (10,10) translates first: (110,10)*2 = (220,20).
    let t2 = Xform::translate(100, 0);
    let ts = t2.mul(s);
    let st = s.mul(t2);
    let (x1, y1) = ts.apply(10, 10);
    let (x2, y2) = st.apply(10, 10);
    if x1 == 120 && y1 == 20 && x2 == 220 && y2 == 20 {
        bits |= 1 << 3;
    }

    // 4: rotate 90 degrees: (100,0) -> (0,100).
    let r90 = Xform::rotate(90_000);
    let (x, y) = r90.apply(100, 0);
    if x == 0 && y == 100 {
        bits |= 1 << 4;
    }

    // 5: rotate -90 degrees: (100,0) -> (0,-100).
    let rn90 = Xform::rotate(-90_000);
    let (x, y) = rn90.apply(100, 0);
    if x == 0 && y == -100 {
        bits |= 1 << 5;
    }

    // 6: inverse round trip over a sweep of composed transforms, <= 1 px.
    let mut ok = true;
    let angles = [0, 17_000, 45_000, 90_000, 133_000, 271_000, -60_000];
    let mut ai = 0;
    while ai < angles.len() {
        let tf = Xform::translate(40, -25)
            .mul(Xform::scale(3 * ONE / 2, 5 * ONE / 4))
            .mul(Xform::rotate(angles[ai]));
        if let Some(inv) = tf.invert() {
            let mut gy = -300;
            while gy <= 300 {
                let (px, py) = tf.apply(120, gy);
                let (bx, by) = inv.apply(px, py);
                if (bx - 120).abs() > 1 || (by - gy).abs() > 1 {
                    ok = false;
                }
                gy += 60;
            }
        } else {
            ok = false;
        }
        ai += 1;
    }
    if ok {
        bits |= 1 << 6;
    }

    // 7: degenerate inverse is rejected.
    if Xform::scale(0, ONE).invert().is_none() {
        bits |= 1 << 7;
    }

    // 8: bounding box of a 45-degree rotated horizontal segment is a square.
    let rr = Xform::rotate(45_000);
    let box_ = rr.apply_rect(Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 0,
    });
    if box_.w >= 70 && box_.w <= 72 && box_.h >= 70 && box_.h <= 72 {
        bits |= 1 << 8;
    }

    bits
}