//! Image decoding for the browser: PNG, GIF, baseline JPEG and BMP.
//!
//! Contract:
//! `image::decode(bytes, store) -> Option<u16>` returns an index into
//! `store.items` whose `w`/`h` are the intrinsic size and whose pixels live in
//! `store.px[off .. off + px]` as `0xRRGGBBAA` (premultiplied is NOT required;
//! paint blends with straight alpha).
//!
//! `image::format(bytes) -> Format` sniffs the container so the engine can skip
//! unsupported payloads early. Decoders must tolerate truncated input, reject
//! absurd dimensions (`> 4096` either side, or more than `MAX_IMG_PX` total),
//! and never read out of bounds.
//!
//! On failure `decode` restores `store.used` / `store.count` so a failed image
//! never leaves a half-decoded entry behind.
//!
//! Supported:
//! - PNG: colour types 0/2/3/4/6, bit depth 1/2/4/8/16, filters 0-4, PLTE,
//!   tRNS (palette alpha and colour-key), Adam7 interlace, any number of IDAT
//!   chunks, optional/missing IEND. 16-bit samples keep the high byte.
//! - GIF87a/89a: LZW, global/local colour tables, Graphics Control extension
//!   transparency, interlace. Only the first frame is decoded (v1 behaviour).
//! - JPEG: SOF0/SOF1 (baseline, single interleaved scan) and SOF2
//!   (progressive, any number of scans, spectral selection and successive
//!   approximation, interleaved or one-component scans), 8-bit, 1 or 3
//!   components, sampling factors up to 4x4 (4:4:4, 4:2:0, 4:2:2, ...),
//!   integer IDCT, restart intervals, both Huffman table classes. Lossless,
//!   hierarchical and arithmetic-coded frames return `None`, as do 4-component
//!   (CMYK) files and 12/16-bit precision.
//!
//!   A progressive frame cannot be painted until its last scan, so its
//!   coefficients accumulate in the static arena described at `PROG_COEF`; a
//!   frame too large for that arena keeps the DC of each block only and paints
//!   8x8 block means, which is all a reduced decode needs anyway.
//! - BMP: "BM", BITMAPINFO header, 24/32 bpp, BI_RGB uncompressed, bottom-up
//!   or top-down.
//! - SVG: static subset rasterised by `svg` (see `svg.rs`); sizes come from
//!   width/height, then the viewBox, then the CSS default 300x150. Masks use
//!   `decode_tinted` so the painting colour can follow `background-color`.
//!
//! Everything lives in fixed static scratch (no heap, no allocator, no floats)
//! and every read is bounds checked.

use super::{ImageStore, MAX_IMG_PX};

/// SVG rasteriser, used for `<img src=x.svg>` and CSS mask images.
#[path = "svg.rs"]
pub mod svg;

/// Largest accepted width or height in pixels.
const MAX_DIM: usize = 4096;
/// Deflate history window.
const WIN: usize = 32768;
/// Widest raw PNG scanline: 4096 px * 4 samples * 2 bytes per sample.
const ROW_MAX: usize = MAX_DIM * 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Unknown,
    Png,
    Gif,
    Jpeg,
    Webp,
    Svg,
    Bmp,
    Ico,
    Cur,
}

/// Sniff the image container from its first bytes.
pub fn format(bytes: &[u8]) -> Format {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Format::Png;
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Format::Gif;
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Format::Jpeg;
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Format::Webp;
    }
    if bytes.len() >= 18 && &bytes[..2] == b"BM" {
        return Format::Bmp;
    }
    // ICO and CUR share the first ten header bytes; the type field tells them
    // apart (1 = icon, 2 = cursor).
    if bytes.len() >= 6 && bytes[0] == 0 && bytes[1] == 0 {
        if bytes[2] == 1 && bytes[3] == 0 && bytes[4] != 0 {
            return Format::Ico;
        }
        if bytes[2] == 2 && bytes[3] == 0 && bytes[4] != 0 {
            return Format::Cur;
        }
    }
    let mut i = 0;
    while i < bytes.len() && i < 64 && (bytes[i] == b' ' || bytes[i] == b'\n' || bytes[i] == b'\r' || bytes[i] == b'\t') {
        i += 1;
    }
    if svg_start(&bytes[i..]) {
        return Format::Svg;
    }
    Format::Unknown
}

/// True when `d` opens an SVG document, allowing the XML prolog, comments,
/// a doctype and a UTF-8 BOM before the `<svg>` element. Real Wikimedia
/// artwork starts with `<?xml version="1.0" encoding="UTF-8"?>`, while a
/// plain `<svg` start is what hand-written test files use.
fn svg_start(d: &[u8]) -> bool {
    let mut i = 0usize;
    if d.len() >= 3 && &d[..3] == b"\xef\xbb\xbf" {
        i = 3;
    }
    let mut guard = 0;
    while guard < 4 && i < d.len() {
        guard += 1;
        while i < d.len() && (d[i] == b' ' || d[i] == b'\n' || d[i] == b'\r' || d[i] == b'\t') {
            i += 1;
        }
        let rest = &d[i..];
        if rest.len() > 5 && rest[..4].eq_ignore_ascii_case(b"<svg") {
            return true;
        }
        if rest.starts_with(b"<?") {
            match rest.windows(2).position(|w| w == b"?>") {
                Some(k) => i += k + 2,
                None => return false,
            }
        } else if rest.starts_with(b"<!--") {
            match rest.windows(3).position(|w| w == b"-->") {
                Some(k) => i += k + 3,
                None => return false,
            }
        } else if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case(b"<!doctype") {
            match rest.iter().position(|&c| c == b'>') {
                Some(k) => i += k + 1,
                None => return false,
            }
        } else {
            return false;
        }
    }
    false
}

/// Decode `bytes` into `store`, returning the new image id.
pub fn decode(data: &[u8], store: &mut ImageStore) -> Option<u16> {
    decode_tinted(data, store, None)
}

/// Decode `bytes` and, for SVG sources, rasterise every painted pixel with
/// `tint` (0xRRGGBBAA) so CSS masks get the element's background colour.
pub fn decode_tinted(data: &[u8], store: &mut ImageStore, tint: Option<u32>) -> Option<u16> {
    let used0 = store.used;
    let count0 = store.count;
    // Inline `data:` URIs hold percent-encoded SVG in CSS and img attributes;
    // base64 payloads are not supported and decode to None.
    let is_data = data.len() > 5 && data[..5].eq_ignore_ascii_case(b"data:");
    let f = if is_data { Format::Svg } else { format(data) };
    let r = match f {
        Format::Png => png_decode(data, store),
        Format::Gif => gif_decode(data, store),
        Format::Jpeg => jpeg_decode(data, store),
        Format::Bmp => bmp_decode(data, store),
        Format::Ico | Format::Cur => ico_decode(data, store),
        Format::Webp => webp_decode(data, store),
        Format::Svg => svg_decode(data, store, tint),
        _ => None,
    };
    if r.is_none() {
        store.used = used0;
        store.count = count0;
    }
    r
}

/// Rasterise an SVG document into the image store at its intrinsic size.
/// Static buffer for a percent-decoded `data:` URI payload (CSS icons are
/// small; anything bigger is rejected rather than copied).
const SVG_DOC_MAX: usize = 65536;
static mut SVG_DOC: [u8; SVG_DOC_MAX] = [0; SVG_DOC_MAX];

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Expand a `data:image/svg+xml,...` payload (percent escapes decoded) into a
/// static buffer. Plain markup is returned as-is.
fn svg_payload<'a>(data: &'a [u8]) -> Option<&'a [u8]> {
    if data.len() < 5 || !data[..5].eq_ignore_ascii_case(b"data:") {
        return Some(data);
    }
    let mut comma = 0usize;
    while comma < data.len() && data[comma] != b',' {
        comma += 1;
    }
    if comma >= data.len() {
        return None;
    }
    // Reject base64 payloads: they would need a decoder we do not have.
    let meta = &data[5..comma];
    let mut i = 0usize;
    while i + 7 <= meta.len() {
        if meta[i..i + 7].eq_ignore_ascii_case(b";base64") {
            return None;
        }
        i += 1;
    }
    let payload = &data[comma + 1..];
    // SAFETY: single-threaded decoding, same contract as the scratch buffer.
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(SVG_DOC) };
    let mut n = 0usize;
    let mut i = 0usize;
    while i < payload.len() {
        if n >= buf.len() {
            return None;
        }
        let c = payload[i];
        if c == b'%' && i + 2 < payload.len() {
            let hi = hex_digit(payload[i + 1])?;
            let lo = hex_digit(payload[i + 2])?;
            buf[n] = hi * 16 + lo;
            i += 3;
        } else {
            buf[n] = c;
            i += 1;
        }
        n += 1;
    }
    let out: &'static [u8] = &buf[..n];
    Some(out)
}

fn svg_decode(data: &[u8], store: &mut ImageStore, tint: Option<u32>) -> Option<u16> {
    let data = svg_payload(data)?;
    let (w16, h16) = svg::intrinsic_size(data)?;
    let w = w16 as usize;
    let h = h16 as usize;
    if !dims_ok(w, h) {
        return None;
    }
    let (_, sw, sh) = scale_of(w, h);
    let (key, off) = store.alloc_scaled(w as i32, h as i32, sw as i32, sh as i32)?;
    let n = sw * sh;
    let off = off as usize;
    if off + n > store.px.len() {
        return None;
    }
    if !svg::rasterize(data, sw, sh, tint, &mut store.px[off..off + n]) {
        return None;
    }
    Some(key)
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

#[inline]
fn rgba(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32)
}

#[inline]
fn be16(d: &[u8], p: usize) -> u16 {
    ((d[p] as u16) << 8) | (d[p + 1] as u16)
}

#[inline]
fn be32(d: &[u8], p: usize) -> u32 {
    ((d[p] as u32) << 24) | ((d[p + 1] as u32) << 16) | ((d[p + 2] as u32) << 8) | (d[p + 3] as u32)
}

#[inline]
fn le16(d: &[u8], p: usize) -> u16 {
    (d[p] as u16) | ((d[p + 1] as u16) << 8)
}

#[inline]
fn le32(d: &[u8], p: usize) -> u32 {
    (d[p] as u32) | ((d[p + 1] as u32) << 8) | ((d[p + 2] as u32) << 16) | ((d[p + 3] as u32) << 24)
}

/// Both side limits and the shared pixel-arena budget.
fn dims_ok(w: usize, h: usize) -> bool {
    w > 0 && h > 0 && w <= MAX_DIM && h <= MAX_DIM
}

/// Largest bitmap kept for one picture after decode-time reduction. Eight of
/// these fit the arena, which is what lets a page of 1024x576 photographs
/// decode: each lands at 512x288 (147 Ki px) instead of 589 Ki px.
const IMG_ONE_CAP: usize = MAX_IMG_PX / 8;

/// Integer reduction factor for a `w`x`h` picture: the smallest power of two
/// (1, 2, 4 or 8) whose reduced bitmap fits `IMG_ONE_CAP`. Never upscales; at
/// the 4096 px side limit a factor of 8 always fits.
fn scale_div(w: usize, h: usize) -> usize {
    let mut d = 1usize;
    while d < 8 {
        let (sw, sh) = (w / d, h / d);
        if sw * sh <= IMG_ONE_CAP {
            break;
        }
        d <<= 1;
    }
    d
}

/// `(divisor, bitmap width, bitmap height)` for one picture.
fn scale_of(w: usize, h: usize) -> (usize, usize, usize) {
    let d = scale_div(w, h);
    let sw = if w / d > 0 { w / d } else { 1 };
    let sh = if h / d > 0 { h / d } else { 1 };
    (d, sw, sh)
}

/// Bounds-checked forward reader.
struct Rd<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    fn new(d: &'a [u8], p: usize) -> Self {
        Rd { d, p }
    }

    fn u8(&mut self) -> Option<u8> {
        if self.p >= self.d.len() {
            return None;
        }
        let v = self.d[self.p];
        self.p += 1;
        Some(v)
    }

    fn u16(&mut self) -> Option<u16> {
        if self.p + 2 > self.d.len() {
            return None;
        }
        let v = be16(self.d, self.p);
        self.p += 2;
        Some(v)
    }

    /// Little-endian 16-bit read (GIF framing).
    fn u16le(&mut self) -> Option<u16> {
        if self.p + 2 > self.d.len() {
            return None;
        }
        let v = le16(self.d, self.p);
        self.p += 2;
        Some(v)
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.p.checked_add(n)?;
        if end > self.d.len() {
            return None;
        }
        let s = &self.d[self.p..end];
        self.p = end;
        Some(s)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.take(n).map(|_| ())
    }
}

// ---------------------------------------------------------------------------
// Static scratch (single-threaded browser decode path)
// ---------------------------------------------------------------------------

struct Scratch {
    win: [u8; WIN],
    prev: [u8; ROW_MAX],
    cur: [u8; ROW_MAX],
}

struct ScratchCell(core::cell::UnsafeCell<Scratch>);

// SAFETY: the browser decodes images on one thread and never re-enters decode.
unsafe impl Sync for ScratchCell {}

static SCRATCH: ScratchCell = ScratchCell(core::cell::UnsafeCell::new(Scratch {
    win: [0u8; WIN],
    prev: [0u8; ROW_MAX],
    cur: [0u8; ROW_MAX],
}));

fn scratch() -> &'static mut Scratch {
    // SAFETY: see the Sync impl above; `scratch()` is only called once per decode.
    unsafe { &mut *SCRATCH.0.get() }
}

// ---------------------------------------------------------------------------
// PNG
// ---------------------------------------------------------------------------

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

// Adam7 pass geometry: start offsets and steps.
const PX0: [usize; 7] = [0, 4, 0, 2, 0, 1, 0];
const PY0: [usize; 7] = [0, 0, 4, 0, 2, 0, 1];
const PDX: [usize; 7] = [8, 8, 4, 4, 2, 2, 1];
const PDY: [usize; 7] = [8, 8, 8, 4, 4, 2, 2];

#[derive(Clone, Copy)]
struct PngHdr {
    w: usize,
    h: usize,
    depth: u8,
    ctype: u8,
    interlace: bool,
}

fn png_channels(ctype: u8) -> Option<usize> {
    Some(match ctype {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return None,
    })
}

fn png_hdr(b: &[u8]) -> Option<PngHdr> {
    if b.len() < 13 {
        return None;
    }
    let w = be32(b, 0) as usize;
    let h = be32(b, 4) as usize;
    let depth = b[8];
    let ctype = b[9];
    if b[10] != 0 || b[11] != 0 || b[12] > 1 {
        return None;
    }
    if !dims_ok(w, h) {
        return None;
    }
    let ok = match ctype {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        2 | 4 | 6 => depth == 8 || depth == 16,
        3 => matches!(depth, 1 | 2 | 4 | 8),
        _ => false,
    };
    if !ok {
        return None;
    }
    Some(PngHdr { w, h, depth, ctype, interlace: b[12] == 1 })
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i32 + b as i32 - c as i32;
    let pa = (p - a as i32).abs();
    let pb = (p - b as i32).abs();
    let pc = (p - c as i32).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn scale_grey(v: u8, depth: u8) -> u8 {
    match depth {
        1 => v.wrapping_mul(255),
        2 => v.wrapping_mul(85),
        4 => v.wrapping_mul(17),
        _ => v,
    }
}

/// Byte source over consecutive IDAT chunks, walking chunk framing as needed.
struct IdatSrc<'a> {
    d: &'a [u8],
    p: usize,
    end: usize,
    done: bool,
}

impl<'a> IdatSrc<'a> {
    fn new(d: &'a [u8], at: usize, len: usize) -> Self {
        let end = match at.checked_add(len) {
            Some(e) if e <= d.len() => e,
            _ => d.len(),
        };
        IdatSrc { d, p: at, end, done: false }
    }

    fn byte(&mut self) -> Option<u8> {
        loop {
            if self.p < self.end {
                let b = self.d[self.p];
                self.p += 1;
                return Some(b);
            }
            if self.done {
                return None;
            }
            // Skip this chunk's CRC, then read the next chunk header.
            let mut q = self.end + 4;
            if q + 8 > self.d.len() {
                self.done = true;
                return None;
            }
            let n = be32(self.d, q) as usize;
            if &self.d[q + 4..q + 8] != b"IDAT" {
                self.done = true;
                return None;
            }
            q += 8;
            let e = match q.checked_add(n) {
                Some(e) => e,
                None => {
                    self.done = true;
                    return None;
                }
            };
            self.p = q;
            self.end = if e > self.d.len() { self.d.len() } else { e };
            if self.p >= self.end {
                self.done = true;
                return None;
            }
        }
    }
}

/// LSB-first bit reader over the IDAT stream.
struct Bits<'a, 'b> {
    src: &'a mut IdatSrc<'b>,
    buf: u32,
    n: u32,
}

impl<'a, 'b> Bits<'a, 'b> {
    fn need(&mut self, n: u32) -> Option<u32> {
        while self.n < n {
            let b = self.src.byte()?;
            self.buf |= (b as u32) << self.n;
            self.n += 8;
        }
        let v = self.buf & ((1u32 << n) - 1);
        self.buf >>= n;
        self.n -= n;
        Some(v)
    }

    /// Drop buffered bits up to the next byte boundary (whole bytes are kept).
    fn align(&mut self) {
        let drop = self.n % 8;
        self.buf >>= drop;
        self.n -= drop;
    }
}

/// PNG row assembly: unfilters rows and emits RGBA pixels into the arena.
struct PngSink<'a> {
    scr: &'a mut Scratch,
    px: &'a mut [u32],
    pal: &'a [u8; 768],
    pal_n: usize,
    trns: &'a [u8; 256],
    trns_n: usize,
    key: [u16; 3],
    has_key: bool,
    w: usize,
    h: usize,
    depth: u8,
    ctype: u8,
    channels: usize,
    bpp: usize,
    interlace: bool,
    npass: usize,
    pass: usize,
    pw: usize,
    ph: usize,
    x0: usize,
    y0: usize,
    dx: usize,
    dy: usize,
    row_bytes: usize,
    row_len: usize,
    row_pos: usize,
    row_idx: usize,
    have_prev: bool,
    win_pos: usize,
    adler_a: u32,
    adler_b: u32,
    out_bytes: usize,
    max_out: usize,
    done: bool,
}

impl<'a> PngSink<'a> {
    fn new(
        scr: &'a mut Scratch,
        px: &'a mut [u32],
        pal: &'a [u8; 768],
        pal_n: usize,
        trns: &'a [u8; 256],
        trns_n: usize,
        key: [u16; 3],
        has_key: bool,
        hd: PngHdr,
    ) -> Self {
        let channels = png_channels(hd.ctype).unwrap_or(1);
        let bits = channels * hd.depth as usize;
        let bpp = if bits >= 8 { bits / 8 } else { 1 };
        let mut s = PngSink {
            scr,
            px,
            pal,
            pal_n,
            trns,
            trns_n,
            key,
            has_key,
            w: hd.w,
            h: hd.h,
            depth: hd.depth,
            ctype: hd.ctype,
            channels,
            bpp,
            interlace: hd.interlace,
            npass: if hd.interlace { 7 } else { 1 },
            pass: 0,
            pw: 0,
            ph: 0,
            x0: 0,
            y0: 0,
            dx: 1,
            dy: 1,
            row_bytes: 0,
            row_len: 1,
            row_pos: 0,
            row_idx: 0,
            have_prev: false,
            win_pos: 0,
            adler_a: 1,
            adler_b: 0,
            out_bytes: 0,
            max_out: hd.w * hd.h * 8 + 65536,
            done: false,
        };
        if !s.start_pass(0) {
            s.done = true;
        }
        s
    }

    /// Position on the next non-empty pass; returns false when all are done.
    fn start_pass(&mut self, mut p: usize) -> bool {
        while p < self.npass {
            let (x0, y0, dx, dy) = if self.interlace {
                (PX0[p], PY0[p], PDX[p], PDY[p])
            } else {
                (0, 0, 1, 1)
            };
            let pw = if self.w > x0 { (self.w - x0 + dx - 1) / dx } else { 0 };
            let ph = if self.h > y0 { (self.h - y0 + dy - 1) / dy } else { 0 };
            if pw > 0 && ph > 0 {
                let rb = (pw * self.channels * self.depth as usize + 7) / 8;
                if rb + 1 > ROW_MAX {
                    return false;
                }
                self.pass = p;
                self.pw = pw;
                self.ph = ph;
                self.x0 = x0;
                self.y0 = y0;
                self.dx = dx;
                self.dy = dy;
                self.row_bytes = rb;
                self.row_len = rb + 1;
                self.row_pos = 0;
                self.row_idx = 0;
                self.have_prev = false;
                return true;
            }
            p += 1;
        }
        false
    }

    fn adler(&self) -> u32 {
        (self.adler_b << 16) | self.adler_a
    }

    fn write(&mut self, b: u8) -> bool {
        self.adler_a += b as u32;
        if self.adler_a >= 65521 {
            self.adler_a -= 65521;
        }
        self.adler_b += self.adler_a;
        if self.adler_b >= 65521 {
            self.adler_b -= 65521;
        }
        self.out_bytes += 1;
        if self.out_bytes > self.max_out {
            return false;
        }
        if self.done {
            return true;
        }
        self.scr.win[self.win_pos & (WIN - 1)] = b;
        self.win_pos += 1;
        self.scr.cur[self.row_pos] = b;
        self.row_pos += 1;
        if self.row_pos >= self.row_len {
            return self.end_row();
        }
        true
    }

    fn copy_match(&mut self, dist: usize, len: usize) -> bool {
        if dist == 0 || dist > WIN || dist > self.win_pos {
            return false;
        }
        for _ in 0..len {
            let idx = (self.win_pos - dist) & (WIN - 1);
            let b = self.scr.win[idx];
            if !self.write(b) {
                return false;
            }
        }
        true
    }

    fn end_row(&mut self) -> bool {
        let rb = self.row_bytes;
        let bpp = self.bpp;
        let ft = self.scr.cur[0];
        if ft > 4 {
            return false;
        }
        let mut i = 0;
        while i < rb {
            let raw = self.scr.cur[1 + i];
            let left = if i >= bpp { self.scr.cur[1 + i - bpp] } else { 0 };
            let up = if self.have_prev { self.scr.prev[i] } else { 0 };
            let ul = if self.have_prev && i >= bpp { self.scr.prev[i - bpp] } else { 0 };
            let v = match ft {
                0 => raw,
                1 => raw.wrapping_add(left),
                2 => raw.wrapping_add(up),
                3 => raw.wrapping_add((((left as u32) + (up as u32)) >> 1) as u8),
                _ => raw.wrapping_add(paeth(left, up, ul)),
            };
            self.scr.cur[1 + i] = v;
            i += 1;
        }
        if !self.emit_row() {
            return false;
        }
        i = 0;
        while i < rb {
            self.scr.prev[i] = self.scr.cur[1 + i];
            i += 1;
        }
        self.have_prev = true;
        self.row_idx += 1;
        self.row_pos = 0;
        if self.row_idx >= self.ph {
            let nxt = self.pass + 1;
            if !self.start_pass(nxt) {
                self.done = true;
            }
        }
        true
    }

    fn emit_row(&mut self) -> bool {
        let pw = self.pw;
        let y = self.y0 + self.row_idx * self.dy;
        let x0 = self.x0;
        let dx = self.dx;
        let depth = self.depth as usize;
        let ctype = self.ctype;
        let npx = self.px.len();
        // Web images may be budgeted down by the page arena. A caller that
        // supplied a full-size destination (the shell wallpaper) needs every pixel.
        let d = if npx >= self.w * self.h { 1 } else { scale_div(self.w, self.h) };
        let sw = if d > 0 { self.w / d } else { self.w };
        let mut i = 0;
        while i < pw {
            let x = x0 + i * dx;
            let idx = y * self.w + x;
            if d == 1 && idx >= npx {
                return false;
            }
            let v = if ctype == 3 {
                let pi = if depth == 8 {
                    self.scr.cur[1 + i] as usize
                } else {
                    let bit = i * depth;
                    let byte = self.scr.cur[1 + bit / 8];
                    let shift = 8 - depth - (bit % 8);
                    ((byte >> shift) & (((1u16 << depth) - 1) as u8)) as usize
                };
                if pi * 3 + 2 >= self.pal_n {
                    return false;
                }
                let a = if pi < self.trns_n { self.trns[pi] } else { 255 };
                rgba(self.pal[pi * 3], self.pal[pi * 3 + 1], self.pal[pi * 3 + 2], a)
            } else if ctype == 0 {
                if depth == 16 {
                    let o = 1 + i * 2;
                    let raw = ((self.scr.cur[o] as u16) << 8) | self.scr.cur[o + 1] as u16;
                    let g = self.scr.cur[o];
                    let a = if self.has_key && raw == self.key[0] { 0 } else { 255 };
                    rgba(g, g, g, a)
                } else if depth == 8 {
                    let raw = self.scr.cur[1 + i] as u16;
                    let g = raw as u8;
                    let a = if self.has_key && raw == self.key[0] { 0 } else { 255 };
                    rgba(g, g, g, a)
                } else {
                    let bit = i * depth;
                    let byte = self.scr.cur[1 + bit / 8];
                    let shift = 8 - depth - (bit % 8);
                    let raw = ((byte >> shift) & (((1u16 << depth) - 1) as u8)) as u16;
                    let g = scale_grey(raw as u8, self.depth);
                    let a = if self.has_key && raw == self.key[0] { 0 } else { 255 };
                    rgba(g, g, g, a)
                }
            } else if ctype == 2 {
                if depth == 8 {
                    let o = 1 + i * 3;
                    let r = self.scr.cur[o];
                    let g = self.scr.cur[o + 1];
                    let b = self.scr.cur[o + 2];
                    let a = if self.has_key
                        && r as u16 == self.key[0]
                        && g as u16 == self.key[1]
                        && b as u16 == self.key[2]
                    {
                        0
                    } else {
                        255
                    };
                    rgba(r, g, b, a)
                } else {
                    let o = 1 + i * 6;
                    let rr = ((self.scr.cur[o] as u16) << 8) | self.scr.cur[o + 1] as u16;
                    let gg = ((self.scr.cur[o + 2] as u16) << 8) | self.scr.cur[o + 3] as u16;
                    let bb = ((self.scr.cur[o + 4] as u16) << 8) | self.scr.cur[o + 5] as u16;
                    let a = if self.has_key
                        && rr == self.key[0]
                        && gg == self.key[1]
                        && bb == self.key[2]
                    {
                        0
                    } else {
                        255
                    };
                    rgba(self.scr.cur[o], self.scr.cur[o + 2], self.scr.cur[o + 4], a)
                }
            } else if ctype == 4 {
                if depth == 8 {
                    let o = 1 + i * 2;
                    let g = self.scr.cur[o];
                    rgba(g, g, g, self.scr.cur[o + 1])
                } else {
                    let o = 1 + i * 4;
                    let g = self.scr.cur[o];
                    rgba(g, g, g, self.scr.cur[o + 2])
                }
            } else {
                if depth == 8 {
                    let o = 1 + i * 4;
                    rgba(
                        self.scr.cur[o],
                        self.scr.cur[o + 1],
                        self.scr.cur[o + 2],
                        self.scr.cur[o + 3],
                    )
                } else {
                    let o = 1 + i * 8;
                    rgba(
                        self.scr.cur[o],
                        self.scr.cur[o + 2],
                        self.scr.cur[o + 4],
                        self.scr.cur[o + 6],
                    )
                }
            };
            if d == 1 {
                self.px[idx] = v;
            } else if x % d == 0 && y % d == 0 {
                let o = (y / d) * sw + x / d;
                if o < npx {
                    self.px[o] = v;
                }
            }
            i += 1;
        }
        true
    }
}

// Deflate tables (RFC 1951).
const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

struct ZHuff {
    count: [u16; 16],
    sym: [u16; 288],
}

impl ZHuff {
    fn empty() -> Self {
        ZHuff { count: [0; 16], sym: [0; 288] }
    }

    fn build(&mut self, lens: &[u8]) -> bool {
        for c in self.count.iter_mut() {
            *c = 0;
        }
        if lens.len() > 288 {
            return false;
        }
        for &l in lens {
            if l > 15 {
                return false;
            }
            if l > 0 {
                self.count[l as usize] += 1;
            }
        }
        let mut left: i32 = 1;
        for l in 1..=15 {
            left <<= 1;
            left -= self.count[l] as i32;
            if left < 0 {
                return false;
            }
        }
        let mut k = 0usize;
        for l in 1..=15 {
            for (s, &sl) in lens.iter().enumerate() {
                if sl as usize == l {
                    self.sym[k] = s as u16;
                    k += 1;
                }
            }
        }
        true
    }

    fn build_fixed(&mut self) {
        let mut lens = [0u8; 288];
        let mut i = 0;
        while i < 288 {
            lens[i] = if i < 144 {
                8
            } else if i < 256 {
                9
            } else if i < 280 {
                7
            } else {
                8
            };
            i += 1;
        }
        let _ = self.build(&lens);
    }

    fn build_fixed_dist(&mut self) {
        let lens = [5u8; 32];
        let _ = self.build(&lens);
    }
}

fn zh_decode(h: &ZHuff, br: &mut Bits) -> Option<u16> {
    let mut code: i32 = 0;
    let mut first: i32 = 0;
    let mut index: i32 = 0;
    for l in 1..=15 {
        code |= br.need(1)? as i32;
        let cnt = h.count[l] as i32;
        if code - first < cnt {
            let idx = index + code - first;
            if idx < 0 || idx as usize >= h.sym.len() {
                return None;
            }
            return Some(h.sym[idx as usize]);
        }
        index += cnt;
        first = (first + cnt) << 1;
        code <<= 1;
    }
    None
}

fn inflate_stored(br: &mut Bits, sink: &mut PngSink) -> bool {
    br.align();
    let len = match br.need(16) {
        Some(v) => v,
        None => return false,
    };
    let nlen = match br.need(16) {
        Some(v) => v,
        None => return false,
    };
    if (len ^ 0xffff) != nlen {
        return false;
    }
    let mut left = len;
    while left > 0 {
        let b = match br.need(8) {
            Some(v) => v as u8,
            None => return false,
        };
        if !sink.write(b) {
            return false;
        }
        left -= 1;
    }
    true
}

fn inflate_coded(br: &mut Bits, lit: &ZHuff, dist: &ZHuff, sink: &mut PngSink) -> bool {
    let mut guard = 0usize;
    loop {
        guard += 1;
        if guard > 1 << 26 {
            return false;
        }
        let sym = match zh_decode(lit, br) {
            Some(s) => s as usize,
            None => return false,
        };
        if sym < 256 {
            if !sink.write(sym as u8) {
                return false;
            }
        } else if sym == 256 {
            return true;
        } else if sym <= 285 {
            let li = sym - 257;
            let len = LEN_BASE[li] as usize
                + match br.need(LEN_EXTRA[li] as u32) {
                    Some(v) => v as usize,
                    None => return false,
                };
            let dsym = match zh_decode(dist, br) {
                Some(s) => s as usize,
                None => return false,
            };
            if dsym > 29 {
                return false;
            }
            let d = DIST_BASE[dsym] as usize
                + match br.need(DIST_EXTRA[dsym] as u32) {
                    Some(v) => v as usize,
                    None => return false,
                };
            if !sink.copy_match(d, len) {
                return false;
            }
        } else {
            return false;
        }
    }
}

const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn inflate_dynamic(br: &mut Bits, lit: &mut ZHuff, dist: &mut ZHuff) -> bool {
    let hlit = match br.need(5) {
        Some(v) => v as usize + 257,
        None => return false,
    };
    let hdist = match br.need(5) {
        Some(v) => v as usize + 1,
        None => return false,
    };
    let hclen = match br.need(4) {
        Some(v) => v as usize + 4,
        None => return false,
    };
    if hlit > 286 || hdist > 30 {
        return false;
    }
    let mut clen = [0u8; 19];
    for i in 0..hclen {
        clen[CL_ORDER[i]] = match br.need(3) {
            Some(v) => v as u8,
            None => return false,
        };
    }
    let mut clh = ZHuff::empty();
    if !clh.build(&clen) {
        return false;
    }
    let total = hlit + hdist;
    // Largest legal code-length run: 286 literal/length codes + 30 distance
    // codes, so the scratch array needs 316 slots.
    let mut lens = [0u8; 320];
    let mut k = 0usize;
    while k < total {
        let s = match zh_decode(&clh, br) {
            Some(v) => v as usize,
            None => return false,
        };
        if s < 16 {
            lens[k] = s as u8;
            k += 1;
        } else {
            let (rep, val) = match s {
                16 => {
                    if k == 0 {
                        return false;
                    }
                    let r = match br.need(2) {
                        Some(v) => v as usize + 3,
                        None => return false,
                    };
                    (r, lens[k - 1])
                }
                17 => {
                    let r = match br.need(3) {
                        Some(v) => v as usize + 3,
                        None => return false,
                    };
                    (r, 0)
                }
                18 => {
                    let r = match br.need(7) {
                        Some(v) => v as usize + 11,
                        None => return false,
                    };
                    (r, 0)
                }
                _ => return false,
            };
            if k + rep > total {
                return false;
            }
            for _ in 0..rep {
                lens[k] = val;
                k += 1;
            }
        }
    }
    if !lit.build(&lens[..hlit]) {
        return false;
    }
    if !dist.build(&lens[hlit..total]) {
        return false;
    }
    true
}

fn inflate_raw(br: &mut Bits, sink: &mut PngSink) -> bool {
    let mut fixed_lit = ZHuff::empty();
    let mut fixed_dist = ZHuff::empty();
    let mut have_fixed = false;
    loop {
        let last = match br.need(1) {
            Some(v) => v,
            None => return false,
        };
        let btype = match br.need(2) {
            Some(v) => v,
            None => return false,
        };
        let ok = match btype {
            0 => inflate_stored(br, sink),
            1 => {
                if !have_fixed {
                    fixed_lit.build_fixed();
                    fixed_dist.build_fixed_dist();
                    have_fixed = true;
                }
                inflate_coded(br, &fixed_lit, &fixed_dist, sink)
            }
            2 => {
                let mut lit = ZHuff::empty();
                let mut dist = ZHuff::empty();
                if !inflate_dynamic(br, &mut lit, &mut dist) {
                    return false;
                }
                inflate_coded(br, &lit, &dist, sink)
            }
            _ => false,
        };
        if !ok {
            return false;
        }
        if last == 1 {
            return true;
        }
    }
}

fn png_zlib(src: &mut IdatSrc, sink: &mut PngSink) -> bool {
    let cmf = match src.byte() {
        Some(v) => v,
        None => return false,
    };
    let flg = match src.byte() {
        Some(v) => v,
        None => return false,
    };
    if cmf & 0x0f != 8 {
        return false;
    }
    if ((cmf as u32) * 256 + flg as u32) % 31 != 0 {
        return false;
    }
    if flg & 0x20 != 0 {
        return false;
    }
    let mut br = Bits { src, buf: 0, n: 0 };
    if !inflate_raw(&mut br, sink) {
        return false;
    }
    br.align();
    let mut want: u32 = 0;
    let mut got = true;
    for _ in 0..4 {
        match br.need(8) {
            Some(v) => want = (want << 8) | v,
            None => {
                got = false;
                break;
            }
        }
    }
    if got && want != sink.adler() {
        return false;
    }
    true
}

fn png_decode(d: &[u8], store: &mut ImageStore) -> Option<u16> {
    let mut id = 0;
    png_into(d, |w, h| {
        let (_, sw, sh) = scale_of(w, h);
        let (slot, off) = store.alloc_scaled(w as i32, h as i32, sw as i32, sh as i32)?;
        id = slot;
        Some(&mut store.px[off as usize..off as usize + sw * sh])
    })?;
    Some(id)
}

/// Decode directly into a caller-owned buffer without evicting web content or
/// applying the page thumbnail budget. Each pixel is a 0xRRGGBBAA word.
pub(crate) fn full_png(d: &[u8], out: &mut [u32]) -> Option<(usize, usize)> {
    png_into(d, |w, h| out.get_mut(..w.checked_mul(h)?))
}

fn png_into<'a>(d: &[u8], allocate: impl FnOnce(usize, usize) -> Option<&'a mut [u32]>)
    -> Option<(usize, usize)>
{
    if d.len() < 8 || &d[..8] != PNG_SIG {
        return None;
    }
    let mut pal = [0u8; 768];
    let mut pal_n = 0usize;
    let mut have_plte = false;
    let mut trns = [0u8; 256];
    let mut trns_n = 0usize;
    let mut key = [0u16; 3];
    let mut has_key = false;
    let mut hdr: Option<PngHdr> = None;
    let mut idat_at = 0usize;
    let mut idat_len = 0usize;
    let mut saw_idat = false;
    let mut p = 8usize;
    loop {
        if p + 8 > d.len() {
            break;
        }
        let len = be32(d, p) as usize;
        let ty: [u8; 4] = [d[p + 4], d[p + 5], d[p + 6], d[p + 7]];
        let body = p + 8;
        if body.checked_add(len)? > d.len() {
            return None;
        }
        let data = &d[body..body + len];
        match &ty {
            b"IHDR" => {
                if hdr.is_some() {
                    return None;
                }
                hdr = Some(png_hdr(data)?);
            }
            b"PLTE" => {
                if len == 0 || len > 768 || len % 3 != 0 {
                    return None;
                }
                let mut i = 0;
                while i < len {
                    pal[i] = data[i];
                    i += 1;
                }
                pal_n = len;
                have_plte = true;
            }
            b"tRNS" => {
                let hd = hdr?;
                match hd.ctype {
                    3 => {
                        if len > 256 {
                            return None;
                        }
                        let mut i = 0;
                        while i < len {
                            trns[i] = data[i];
                            i += 1;
                        }
                        trns_n = len;
                    }
                    0 => {
                        if len < 2 {
                            return None;
                        }
                        key[0] = be16(data, 0);
                        has_key = true;
                    }
                    2 => {
                        if len < 6 {
                            return None;
                        }
                        key[0] = be16(data, 0);
                        key[1] = be16(data, 2);
                        key[2] = be16(data, 4);
                        has_key = true;
                    }
                    _ => {}
                }
            }
            b"IDAT" => {
                if !saw_idat {
                    idat_at = body;
                    idat_len = len;
                    saw_idat = true;
                }
            }
            b"IEND" => break,
            _ => {}
        }
        p = body + len + 4;
    }
    let hd = hdr?;
    if !saw_idat {
        return None;
    }
    if hd.ctype == 3 && !have_plte {
        return None;
    }
    let px = allocate(hd.w, hd.h)?;
    let mut sink = PngSink::new(
        scratch(),
        px,
        &pal,
        pal_n,
        &trns,
        trns_n,
        key,
        has_key,
        hd,
    );
    let mut src = IdatSrc::new(d, idat_at, idat_len);
    if !png_zlib(&mut src, &mut sink) {
        return None;
    }
    if !sink.done {
        return None;
    }
    Some((hd.w, hd.h))
}

// ---------------------------------------------------------------------------
// GIF
// ---------------------------------------------------------------------------

/// Column/row walker for GIF's 4-pass interlace order.
struct GifRows {
    pass: usize,
    row: usize,
    h: usize,
}

impl GifRows {
    fn new(h: usize) -> Self {
        GifRows { pass: 0, row: 0, h }
    }

    fn next(&mut self) -> Option<usize> {
        const START: [usize; 4] = [0, 4, 2, 1];
        const STEP: [usize; 4] = [8, 8, 4, 2];
        while self.pass < 4 {
            if self.row < self.h {
                let r = self.row;
                self.row += STEP[self.pass];
                return Some(r);
            }
            self.pass += 1;
            if self.pass < 4 {
                self.row = START[self.pass];
            }
        }
        None
    }
}

/// Destination cursor for decoded GIF palette indices.
struct GifOut<'a> {
    px: &'a mut [u32],
    cw: usize,
    ch: usize,
    /// Decode-time reduction factor and reduced bitmap stride.
    d: usize,
    sw: usize,
    x0: usize,
    y0: usize,
    fw: usize,
    fh: usize,
    col: usize,
    interlace: bool,
    rows: GifRows,
    row: usize,
    rows_done: usize,
}

impl<'a> GifOut<'a> {
    fn push(&mut self, idx: u8, pal: &[u8], pal_n: usize, transparent: i32) -> bool {
        if self.rows_done >= self.fh {
            return true;
        }
        let gx = self.x0 + self.col;
        let gy = self.y0 + self.row;
        if gx < self.cw && gy < self.ch {
            if gx % self.d == 0 && gy % self.d == 0 {
                let o = (gy / self.d) * self.sw + gx / self.d;
                if o >= self.px.len() {
                    return false;
                }
                let pi = idx as usize;
                if pi * 3 + 2 >= pal_n {
                    return false;
                }
                let a = if transparent >= 0 && idx as i32 == transparent { 0 } else { 255 };
                self.px[o] = rgba(pal[pi * 3], pal[pi * 3 + 1], pal[pi * 3 + 2], a);
            }
        }
        self.col += 1;
        if self.col >= self.fw {
            self.col = 0;
            self.rows_done += 1;
            if self.interlace {
                self.row = match self.rows.next() {
                    Some(r) => r,
                    None => self.fh,
                };
            } else {
                self.row = self.rows_done;
            }
        }
        true
    }
}

fn gif_skip_blocks(r: &mut Rd) -> Option<()> {
    loop {
        let n = r.u8()? as usize;
        if n == 0 {
            return Some(());
        }
        r.skip(n)?;
    }
}

fn gif_lzw_decode(d: &[u8], at: usize, min: u8, out: &mut GifOut, pal: &[u8], pal_n: usize, transparent: i32) -> bool {
    if min < 1 || min > 11 {
        return false;
    }
    let clear = 1u16 << min;
    let end = clear + 1;
    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    let mut code_size = min as u32 + 1;
    let mut avail = clear + 2;
    let mut old: i32 = -1;
    let mut first_byte: u8 = 0;
    let mut stack = [0u8; 4096];
    let mut p = at;
    let mut sub_end = 0usize;
    let mut bitbuf: u32 = 0;
    let mut nbits: u32 = 0;

    // Fetch one raw byte of LZW payload across GIF sub-blocks.
    macro_rules! raw_byte {
        () => {{
            loop {
                if p < sub_end {
                    let b = d[p];
                    p += 1;
                    break Some(b);
                }
                if p >= d.len() {
                    break None;
                }
                let n = d[p] as usize;
                p += 1;
                if n == 0 {
                    break None;
                }
                sub_end = p + n;
                if sub_end > d.len() {
                    sub_end = d.len();
                }
            }
        }};
    }

    let mut emitted = 0usize;
    let max_out = out.fh * out.fw + 64;
    loop {
        if emitted > max_out {
            return false;
        }
        while nbits < code_size {
            let b = match raw_byte!() {
                Some(v) => v,
                None => return false,
            };
            bitbuf |= (b as u32) << nbits;
            nbits += 8;
        }
        let code = (bitbuf & ((1u32 << code_size) - 1)) as u16;
        bitbuf >>= code_size;
        nbits -= code_size;
        if code == clear {
            code_size = min as u32 + 1;
            avail = clear + 2;
            old = -1;
            continue;
        }
        if code == end {
            return out.rows_done >= out.fh;
        }
        if old < 0 {
            if code >= clear {
                return false;
            }
            if !out.push(code as u8, pal, pal_n, transparent) {
                return false;
            }
            emitted += 1;
            first_byte = code as u8;
            old = code as i32;
            continue;
        }
        let mut c = code as usize;
        let mut sp = 0usize;
        if code as usize == avail as usize {
            stack[sp] = first_byte;
            sp += 1;
            c = old as usize;
        } else if code as usize > avail as usize {
            return false;
        }
        loop {
            if sp >= stack.len() {
                return false;
            }
            if c < clear as usize {
                stack[sp] = c as u8;
                sp += 1;
                break;
            }
            if c >= avail as usize {
                return false;
            }
            stack[sp] = suffix[c];
            sp += 1;
            c = prefix[c] as usize;
        }
        first_byte = stack[sp - 1];
        for i in (0..sp).rev() {
            if !out.push(stack[i], pal, pal_n, transparent) {
                return false;
            }
            emitted += 1;
        }
        if avail < 4096 {
            prefix[avail as usize] = old as u16;
            suffix[avail as usize] = first_byte;
            avail += 1;
            if avail == (1u16 << code_size) && code_size < 12 {
                code_size += 1;
            }
        }
        old = code as i32;
        if out.rows_done >= out.fh {
            return true;
        }
    }
}

fn gif_decode(d: &[u8], store: &mut ImageStore) -> Option<u16> {
    if d.len() < 13 {
        return None;
    }
    if &d[..6] != b"GIF87a" && &d[..6] != b"GIF89a" {
        return None;
    }
    let mut r = Rd::new(d, 6);
    let w = r.u16le()? as usize;
    let h = r.u16le()? as usize;
    let packed = r.u8()?;
    let _bg = r.u8()?;
    let _aspect = r.u8()?;
    if !dims_ok(w, h) {
        return None;
    }
    let mut pal = [0u8; 768];
    let mut pal_n = 0usize;
    if packed & 0x80 != 0 {
        let n = 1usize << ((packed & 7) + 1);
        let bytes = r.take(n * 3)?;
        let mut i = 0;
        while i < n * 3 {
            pal[i] = bytes[i];
            i += 1;
        }
        pal_n = n * 3;
    }
    let mut transparent: i32 = -1;
    let mut guard = 0usize;
    loop {
        guard += 1;
        if guard > 4096 {
            return None;
        }
        let b = r.u8()?;
        match b {
            0x21 => {
                let label = r.u8()?;
                if label == 0xF9 {
                    // Graphic Control Extension: [0xF9] [size] [packed] [delay
                    // lo] [delay hi] [transparent index] [0].
                    let n = r.u8()? as usize;
                    if n < 4 {
                        return None;
                    }
                    let block = r.take(4)?;
                    if block[0] & 1 != 0 {
                        transparent = block[3] as i32;
                    }
                    if n > 4 {
                        r.skip(n - 4)?;
                    }
                    gif_skip_blocks(&mut r)?;
                } else {
                    gif_skip_blocks(&mut r)?;
                }
            }
            0x2C => {
                let left = r.u16le()? as usize;
                let top = r.u16le()? as usize;
                let fw = r.u16le()? as usize;
                let fh = r.u16le()? as usize;
                let ip = r.u8()?;
                if fw == 0 || fh == 0 || fw > MAX_DIM || fh > MAX_DIM {
                    return None;
                }
                let mut fpal = pal;
                let mut fpal_n = pal_n;
                if ip & 0x80 != 0 {
                    let n = 1usize << ((ip & 7) + 1);
                    let bytes = r.take(n * 3)?;
                    let mut i = 0;
                    while i < n * 3 {
                        fpal[i] = bytes[i];
                        i += 1;
                    }
                    fpal_n = n * 3;
                }
                if fpal_n == 0 {
                    return None;
                }
                let interlace = ip & 0x40 != 0;
                let min = match r.u8() {
                    Some(v) => v,
                    None => return None,
                };
                let (gd, gsw, gsh) = scale_of(w, h);
                let (id, off) = store.alloc_scaled(w as i32, h as i32, gsw as i32, gsh as i32)?;
                let off = off as usize;
                let n = gsw * gsh;
                let px = &mut store.px[off..off + n];
                for v in px.iter_mut() {
                    *v = 0;
                }
                let mut out = GifOut {
                    px,
                    cw: w,
                    ch: h,
                    d: gd,
                    sw: gsw,
                    x0: left,
                    y0: top,
                    fw,
                    fh,
                    col: 0,
                    interlace,
                    rows: GifRows::new(fh),
                    row: 0,
                    rows_done: 0,
                };
                if interlace {
                    out.row = match out.rows.next() {
                        Some(v) => v,
                        None => fh,
                    };
                }
                let at = r.p;
                if !gif_lzw_decode(d, at, min, &mut out, &fpal, fpal_n, transparent) {
                    return None;
                }
                return Some(id);
            }
            0x3B => return None,
            _ => return None,
        }
    }
}

// ---------------------------------------------------------------------------
// JPEG (baseline SOF0/SOF1, progressive SOF2)

// ---------------------------------------------------------------------------

/// Zig-zag position -> natural (raster) coefficient index.
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27,
    20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// 8x8 IDCT basis: C(u) * cos((2x+1)*u*pi/16), fixed point 2^14.
const IDCT_A: [i32; 64] = [
    11585, 11585, 11585, 11585, 11585, 11585, 11585, 11585, 16069, 13623, 9102, 3196, -3196,
    -9102, -13623, -16069, 15137, 6270, -6270, -15137, -15137, -6270, 6270, 15137, 13623,
    -3196, -16069, -9102, 9102, 16069, 3196, -13623, 11585, -11585, -11585, 11585, 11585,
    -11585, -11585, 11585, 9102, -16069, 3196, 13623, -13623, -3196, 16069, -9102, 6270,
    -15137, 15137, -6270, -6270, 15137, -15137, 6270, 3196, -9102, 13623, -16069, 16069,
    -13623, 9102, -3196,
];

/// Progressive (`SOF2`) frames send their coefficients in several scans, so a
/// frame has to be accumulated in a static arena between scans. Two layouts:
///
/// * a frame with at most `PROG_FULL_BLOCKS` blocks keeps all 64 quantised
///   coefficients of every block. Every frame that can be drawn full size fits
///   here: the widest case is three 4:4:4 components at `IMG_ONE_CAP` pixels,
///   which is 24 576 blocks plus at most a row and column of block rounding.
///   The rest of the room covers three 4:4:4 components up to 1024x1024 (49 152
///   blocks), so a 4:4:4 photo that only fits the screen at half size keeps its
///   detail instead of painting a block mean.
/// * a bigger frame is only ever drawn reduced (`scale_div` > 1), where one DC
///   coefficient decides each output pixel, so it keeps an i16 DC and a 63-bit
///   "coefficient is nonzero" map per block. The map is what an AC refinement
///   scan needs: it must read one correction bit for every coefficient that is
///   already nonzero, and no other AC value is used.
///
/// Both are `.bss` and only the frame's own block count is touched. The last
/// slot of each layout is the scratch block for an MCU's padding blocks, which
/// are decoded (to consume their bits) but lie outside the image.
const PROG_FULL_BLOCKS: usize = 49_152;
const PROG_RED_BLOCKS: usize = 262_144;
const PROG_FULL_LEN: usize = PROG_FULL_BLOCKS * 64 + 64;

static mut PROG_COEF: [i16; PROG_FULL_LEN] = [0; PROG_FULL_LEN];
static mut PROG_DC: [i16; PROG_RED_BLOCKS + 1] = [0; PROG_RED_BLOCKS + 1];
static mut PROG_SIG: [u64; PROG_RED_BLOCKS + 1] = [0; PROG_RED_BLOCKS + 1];

/// Quantised coefficient `k` of block `b`; AC values read as 0 in the reduced
/// layout, which keeps none.
fn pc_get(full: bool, b: usize, k: usize) -> i32 {
    unsafe {
        if full {
            (*core::ptr::addr_of!(PROG_COEF))[b * 64 + k] as i32
        } else if k == 0 {
            (*core::ptr::addr_of!(PROG_DC))[b] as i32
        } else {
            0
        }
    }
}

/// Store a coefficient sent by an AC first scan, or just mark it nonzero when
/// the layout keeps no AC values.
fn pc_put(full: bool, b: usize, k: usize, v: i32) {
    unsafe {
        if full {
            let a = &mut *core::ptr::addr_of_mut!(PROG_COEF);
            a[b * 64 + k] = v as i16;
        } else if k > 0 {
            let s = &mut *core::ptr::addr_of_mut!(PROG_SIG);
            s[b] |= 1u64 << (k - 1);
        }
    }
}

fn pc_set_dc(full: bool, b: usize, v: i32) {
    unsafe {
        if full {
            let a = &mut *core::ptr::addr_of_mut!(PROG_COEF);
            a[b * 64] = v as i16;
        } else {
            let a = &mut *core::ptr::addr_of_mut!(PROG_DC);
            a[b] = v as i16;
        }
    }
}

fn pc_sig(full: bool, b: usize, k: usize) -> bool {
    unsafe {
        if full {
            (*core::ptr::addr_of!(PROG_COEF))[b * 64 + k] != 0
        } else if k > 0 {
            (*core::ptr::addr_of!(PROG_SIG))[b] & (1u64 << (k - 1)) != 0
        } else {
            true
        }
    }
}

/// Add one refinement bit to an already-nonzero AC coefficient; a no-op in the
/// reduced layout, which keeps no AC values.
fn pc_refine(full: bool, b: usize, k: usize, p1: i32) {
    if !full {
        return;
    }
    unsafe {
        let a = &mut *core::ptr::addr_of_mut!(PROG_COEF);
        let i = b * 64 + k;
        let v = a[i] as i32;
        if (v & p1) == 0 {
            a[i] = (if v >= 0 { v + p1 } else { v - p1 }) as i16;
        }
    }
}

#[derive(Clone, Copy)]
struct JComp {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    td: usize,
    ta: usize,
}

const JCOMP_EMPTY: JComp = JComp { id: 0, h: 1, v: 1, tq: 0, td: 0, ta: 0 };

struct JHuff {
    mincode: [i32; 17],
    maxcode: [i32; 17],
    valptr: [i32; 17],
    sym: [u8; 256],
    valid: bool,
}

impl JHuff {
    fn empty() -> Self {
        JHuff {
            mincode: [-1; 17],
            maxcode: [-1; 17],
            valptr: [0; 17],
            sym: [0; 256],
            valid: false,
        }
    }

    fn build(&mut self, counts: &[u8], syms: &[u8]) -> bool {
        if counts.len() < 16 {
            return false;
        }
        let mut total = 0usize;
        for i in 0..16 {
            total += counts[i] as usize;
        }
        if total == 0 || total > 256 || syms.len() < total {
            return false;
        }
        let mut code: i32 = 0;
        let mut k: usize = 0;
        for l in 1..=16 {
            self.valptr[l] = k as i32;
            self.mincode[l] = code;
            code += counts[l - 1] as i32;
            k += counts[l - 1] as usize;
            self.maxcode[l] = code - 1;
            code <<= 1;
        }
        let mut i = 0;
        while i < total {
            self.sym[i] = syms[i];
            i += 1;
        }
        self.valid = true;
        true
    }
}

/// Entropy-coded segment reader with 0xFF00 unstuffing.
struct Ent<'a> {
    d: &'a [u8],
    p: usize,
    buf: u32,
    n: u32,
}

impl<'a> Ent<'a> {
    fn new(d: &'a [u8], p: usize) -> Self {
        Ent { d, p, buf: 0, n: 0 }
    }

    fn next_byte(&mut self) -> Option<u8> {
        if self.p >= self.d.len() {
            return None;
        }
        let b = self.d[self.p];
        if b == 0xff {
            if self.p + 1 >= self.d.len() {
                return None;
            }
            if self.d[self.p + 1] == 0x00 {
                self.p += 2;
                return Some(0xff);
            }
            // A real marker: leave p on the 0xFF and report end of entropy data.
            return None;
        }
        self.p += 1;
        Some(b)
    }

    fn bit(&mut self) -> Option<u32> {
        if self.n == 0 {
            let b = self.next_byte()?;
            self.buf = b as u32;
            self.n = 8;
        }
        self.n -= 1;
        Some((self.buf >> self.n) & 1)
    }

    fn receive(&mut self, s: u32) -> Option<i32> {
        let mut v: i32 = 0;
        for _ in 0..s {
            v = (v << 1) | self.bit()? as i32;
        }
        Some(v)
    }

    fn receive_extend(&mut self, s: u32) -> Option<i32> {
        if s == 0 {
            return Some(0);
        }
        let v = self.receive(s)?;
        if v < (1 << (s - 1)) {
            Some(v - (1 << s) + 1)
        } else {
            Some(v)
        }
    }

    fn align(&mut self) {
        self.buf = 0;
        self.n = 0;
    }

    /// Consume an RSTn marker after a restart interval.
    fn restart(&mut self) -> bool {
        if self.p >= self.d.len() || self.d[self.p] != 0xff {
            return false;
        }
        let mut q = self.p + 1;
        while q < self.d.len() && self.d[q] == 0xff {
            q += 1;
        }
        if q >= self.d.len() {
            return false;
        }
        let m = self.d[q];
        if m >= 0xd0 && m <= 0xd7 {
            self.p = q + 1;
            return true;
        }
        false
    }
}

fn jh_decode(h: &JHuff, ent: &mut Ent) -> Option<u16> {
    let mut code: i32 = 0;
    for l in 1..=16 {
        code = (code << 1) | ent.bit()? as i32;
        if code >= h.mincode[l] {
            if code <= h.maxcode[l] {
                let idx = (h.valptr[l] + code - h.mincode[l]) as usize;
                if idx >= 256 {
                    return None;
                }
                return Some(h.sym[idx] as u16);
            }
        } else {
            return None;
        }
    }
    None
}

fn idct(coef: &[i32; 64], out: &mut [u8; 64]) {
    let mut tmp = [0i64; 64];
    for u in 0..8 {
        for y in 0..8 {
            let mut s: i64 = 0;
            for v in 0..8 {
                s += coef[u * 8 + v] as i64 * IDCT_A[v * 8 + y] as i64;
            }
            tmp[u * 8 + y] = s;
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            let mut s: i64 = 0;
            for u in 0..8 {
                s += tmp[u * 8 + x] * IDCT_A[u * 8 + y] as i64;
            }
            let v = ((s + (1 << 29)) >> 30) + 128;
            out[y * 8 + x] = if v < 0 {
                0
            } else if v > 255 {
                255
            } else {
                v as u8
            };
        }
    }
}

fn jpeg_block(
    ent: &mut Ent,
    dc: &JHuff,
    ac: &JHuff,
    qt: &[u16; 64],
    pred: &mut i32,
    out: &mut [u8; 64],
) -> bool {
    let mut coef = [0i32; 64];
    let s = match jh_decode(dc, ent) {
        Some(v) => v as u32,
        None => return false,
    };
    if s > 16 {
        return false;
    }
    let diff = if s > 0 {
        match ent.receive_extend(s) {
            Some(v) => v,
            None => return false,
        }
    } else {
        0
    };
    *pred += diff;
    coef[0] = *pred * qt[0] as i32;
    let mut k = 1usize;
    while k < 64 {
        let rs = match jh_decode(ac, ent) {
            Some(v) => v as u32,
            None => return false,
        };
        let r = (rs >> 4) as usize;
        let sz = rs & 15;
        if sz == 0 {
            if r == 15 {
                k += 16;
                continue;
            }
            break;
        }
        k += r;
        if k > 63 {
            return false;
        }
        let v = match ent.receive_extend(sz) {
            Some(v) => v,
            None => return false,
        };
        coef[ZIGZAG[k]] = v * qt[ZIGZAG[k]] as i32;
        k += 1;
    }
    idct(&coef, out);
    true
}

#[inline]
fn clip_u8(v: i32) -> u8 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v as u8
    }
}

fn ycbcr(y: u8, cb: u8, cr: u8) -> u32 {
    let y = y as i32;
    let cb = cb as i32 - 128;
    let cr = cr as i32 - 128;
    let r = y + ((91881 * cr + 32768) >> 16);
    let g = y - ((22554 * cb + 46802 * cr + 32768) >> 16);
    let b = y + ((116130 * cb + 32768) >> 16);
    rgba(clip_u8(r), clip_u8(g), clip_u8(b), 255)
}

/// One SOS header, plus the byte offset where its entropy-coded data starts.
///
/// A baseline file has exactly one scan of all components covering every
/// coefficient; a progressive file has one scan per component band and
/// successive-approximation step, and the frame is only complete at EOI.
struct Scan {
    order: [usize; 3],
    ns: usize,
    ss: usize,
    se: usize,
    ah: u32,
    al: u32,
    start: usize,
}

struct JpegDec<'a> {
    d: &'a [u8],
    qt: [[u16; 64]; 4],
    qt_ok: [bool; 4],
    hdc: [JHuff; 4],
    hac: [JHuff; 4],
    w: usize,
    h: usize,
    ncomp: usize,
    hmax: usize,
    vmax: usize,
    comps: [JComp; 3],
    rgb: bool,
    have_frame: bool,
    dri: usize,
    // Progressive (SOF2) frame state; all zero for a baseline frame.
    prog: bool,
    p_full: bool,
    p_n: usize,
    p_bw: [usize; 3],
    p_bh: [usize; 3],
    p_off: [usize; 3],
    scans: usize,
}

impl<'a> JpegDec<'a> {
    fn new(d: &'a [u8]) -> Self {
        JpegDec {
            d,
            qt: [[0u16; 64]; 4],
            qt_ok: [false; 4],
            hdc: [JHuff::empty(), JHuff::empty(), JHuff::empty(), JHuff::empty()],
            hac: [JHuff::empty(), JHuff::empty(), JHuff::empty(), JHuff::empty()],
            w: 0,
            h: 0,
            ncomp: 0,
            hmax: 1,
            vmax: 1,
            comps: [JCOMP_EMPTY; 3],
            rgb: false,
            have_frame: false,
            dri: 0,
            prog: false,
            p_full: false,
            p_n: 0,
            p_bw: [0; 3],
            p_bh: [0; 3],
            p_off: [0; 3],
            scans: 0,
        }
    }

    fn dqt(&mut self, b: &[u8]) -> bool {
        let mut p = 0usize;
        while p < b.len() {
            let pq = b[p] >> 4;
            let tq = (b[p] & 15) as usize;
            p += 1;
            if tq > 3 {
                return false;
            }
            if pq == 0 {
                if p + 64 > b.len() {
                    return false;
                }
                for i in 0..64 {
                    self.qt[tq][ZIGZAG[i]] = b[p + i] as u16;
                }
                p += 64;
            } else if pq == 1 {
                if p + 128 > b.len() {
                    return false;
                }
                for i in 0..64 {
                    self.qt[tq][ZIGZAG[i]] = be16(b, p + i * 2);
                }
                p += 128;
            } else {
                return false;
            }
            self.qt_ok[tq] = true;
        }
        true
    }

    fn dht(&mut self, b: &[u8]) -> bool {
        let mut p = 0usize;
        while p < b.len() {
            let tc = b[p] >> 4;
            let th = (b[p] & 15) as usize;
            p += 1;
            if tc > 1 || th > 3 || p + 16 > b.len() {
                return false;
            }
            let counts = &b[p..p + 16];
            p += 16;
            let mut total = 0usize;
            for i in 0..16 {
                total += counts[i] as usize;
            }
            if p + total > b.len() {
                return false;
            }
            let syms = &b[p..p + total];
            p += total;
            let ok = if tc == 0 {
                self.hdc[th].build(counts, syms)
            } else {
                self.hac[th].build(counts, syms)
            };
            if !ok {
                return false;
            }
        }
        true
    }

    fn sof(&mut self, b: &[u8], prog: bool) -> bool {
        if self.have_frame || b.len() < 6 {
            return false;
        }
        if b[0] != 8 {
            return false;
        }
        let h = be16(b, 1) as usize;
        let w = be16(b, 3) as usize;
        let nc = b[5] as usize;
        if nc != 1 && nc != 3 {
            return false;
        }
        if !dims_ok(w, h) {
            return false;
        }
        if b.len() < 6 + nc * 3 {
            return false;
        }
        let mut comps = [JCOMP_EMPTY; 3];
        let mut hmax = 1usize;
        let mut vmax = 1usize;
        for i in 0..nc {
            let o = 6 + i * 3;
            let id = b[o];
            let hv = b[o + 1];
            let ch = (hv >> 4) as usize;
            let cv = (hv & 15) as usize;
            let tq = b[o + 2] as usize;
            if ch < 1 || ch > 4 || cv < 1 || cv > 4 || tq > 3 {
                return false;
            }
            if ch > hmax {
                hmax = ch;
            }
            if cv > vmax {
                vmax = cv;
            }
            comps[i] = JComp { id, h: ch, v: cv, tq, td: 0, ta: 0 };
        }
        for i in 0..nc {
            if hmax % comps[i].h != 0 || vmax % comps[i].v != 0 {
                return false;
            }
        }
        let mut rgb = false;
        if nc == 3 && comps[0].id == b'R' && comps[1].id == b'G' && comps[2].id == b'B' {
            rgb = true;
        }
        // Progressive frames need a coefficient arena; size it now, from the
        // frame's own block grid, and clear what this frame will write. A
        // refinement scan reads coefficients earlier scans stored, so nothing
        // of a previous decode may survive.
        let mut p_full = false;
        let mut p_bw = [0usize; 3];
        let mut p_bh = [0usize; 3];
        let mut p_off = [0usize; 3];
        let mut p_n = 0usize;
        if prog {
            let mut total = 0usize;
            for i in 0..nc {
                let c = comps[i];
                let cw = (w * c.h + hmax - 1) / hmax;
                let ch = (h * c.v + vmax - 1) / vmax;
                p_bw[i] = (cw + 7) / 8;
                p_bh[i] = (ch + 7) / 8;
                total += p_bw[i] * p_bh[i];
            }
            if total == 0 {
                return false;
            }
            p_full = total <= PROG_FULL_BLOCKS;
            if !p_full && total > PROG_RED_BLOCKS {
                return false;
            }
            let mut acc = 0usize;
            for i in 0..nc {
                p_off[i] = acc;
                acc += p_bw[i] * p_bh[i];
            }
            p_n = total;
            if p_full {
                unsafe {
                    let a = &mut *core::ptr::addr_of_mut!(PROG_COEF);
                    for i in 0..(total + 1) * 64 {
                        a[i] = 0;
                    }
                }
            } else {
                unsafe {
                    let a = &mut *core::ptr::addr_of_mut!(PROG_DC);
                    let s = &mut *core::ptr::addr_of_mut!(PROG_SIG);
                    for i in 0..total + 1 {
                        a[i] = 0;
                        s[i] = 0;
                    }
                }
            }
        }
        self.w = w;
        self.h = h;
        self.ncomp = nc;
        self.hmax = hmax;
        self.vmax = vmax;
        self.comps = comps;
        self.rgb = rgb;
        self.have_frame = true;
        self.prog = prog;
        self.p_full = p_full;
        self.p_n = p_n;
        self.p_bw = p_bw;
        self.p_bh = p_bh;
        self.p_off = p_off;
        true
    }

    fn dri(&mut self, b: &[u8]) -> bool {
        if b.len() < 2 {
            return false;
        }
        self.dri = be16(b, 0) as usize;
        true
    }

    /// Parse SOS; returns the scan header and the entropy offset.
    fn sos(&mut self, b: &[u8], start: usize) -> Option<Scan> {
        if !self.have_frame || b.len() < 1 {
            return None;
        }
        let ns = b[0] as usize;
        if ns < 1 || ns > self.ncomp || ns > 3 {
            return None;
        }
        if b.len() < 1 + ns * 2 + 3 {
            return None;
        }
        let mut order = [0usize; 3];
        let mut seen = [false; 3];
        for i in 0..ns {
            let id = b[1 + i * 2];
            let sel = b[2 + i * 2];
            let mut found = None;
            for j in 0..self.ncomp {
                if self.comps[j].id == id {
                    found = Some(j);
                    break;
                }
            }
            let ci = found?;
            if seen[ci] {
                return None;
            }
            seen[ci] = true;
            order[i] = ci;
            self.comps[ci].td = (sel >> 4) as usize;
            self.comps[ci].ta = (sel & 15) as usize;
            if self.comps[ci].td > 3 || self.comps[ci].ta > 3 {
                return None;
            }
        }
        let o = 1 + ns * 2;
        let ss = b[o] as usize;
        let se = b[o + 1] as usize;
        let ah = (b[o + 2] >> 4) as u32;
        let al = (b[o + 2] & 15) as u32;
        if ss > se || se > 63 || al > 13 {
            return None;
        }
        // A refinement scan sends the bits just below the previous one.
        if ah != 0 && al + 1 != ah {
            return None;
        }
        Some(Scan { order, ns, ss, se, ah, al, start })
    }

    fn scan(&self, start: usize, order: &[usize; 3], px: &mut [u32]) -> bool {
        let w = self.w;
        let h = self.h;
        let (sd, ssw, ssh) = if px.len() == w * h { (1, w, h) } else { scale_of(w, h) };
        let hmax = self.hmax;
        let vmax = self.vmax;
        let mw = 8 * hmax;
        let mh = 8 * vmax;
        let mcux = (w + mw - 1) / mw;
        let mcuy = (h + mh - 1) / mh;
        let mut ent = Ent::new(self.d, start);
        let mut preds = [0i32; 3];
        let mut blocks = [[[0u8; 64]; 16]; 3];
        let mut mcu = 0usize;
        for my in 0..mcuy {
            for mx in 0..mcux {
                if self.dri > 0 && mcu > 0 && mcu % self.dri == 0 {
                    ent.align();
                    if !ent.restart() {
                        return false;
                    }
                    preds = [0i32; 3];
                }
                for k in 0..self.ncomp {
                    let ci = order[k];
                    let c = self.comps[ci];
                    if !self.qt_ok[c.tq] || !self.hdc[c.td].valid || !self.hac[c.ta].valid {
                        return false;
                    }
                    for by in 0..c.v {
                        for bx in 0..c.h {
                            let bi = by * c.h + bx;
                            if bi >= 16 {
                                return false;
                            }
                            if !jpeg_block(
                                &mut ent,
                                &self.hdc[c.td],
                                &self.hac[c.ta],
                                &self.qt[c.tq],
                                &mut preds[ci],
                                &mut blocks[ci][bi],
                            ) {
                                return false;
                            }
                        }
                    }
                }
                for py in 0..mh {
                    let y = my * mh + py;
                    if y >= h {
                        continue;
                    }
                    for px_ in 0..mw {
                        let x = mx * mw + px_;
                        if x >= w {
                            continue;
                        }
                        let mut s = [0u8; 3];
                        for ci in 0..self.ncomp {
                            let c = self.comps[ci];
                            let sx = px_ * c.h / hmax;
                            let sy = py * c.v / vmax;
                            let bi = (sy / 8) * c.h + sx / 8;
                            if bi >= 16 {
                                return false;
                            }
                            s[ci] = blocks[ci][bi][(sy % 8) * 8 + (sx % 8)];
                        }
                        let v = if self.ncomp == 1 {
                            rgba(s[0], s[0], s[0], 255)
                        } else if self.rgb {
                            rgba(s[0], s[1], s[2], 255)
                        } else {
                            ycbcr(s[0], s[1], s[2])
                        };
                        if sd == 1 {
                            px[y * w + x] = v;
                        } else if y % sd == 0 && x % sd == 0 {
                            // The reduced bitmap is `ssw x ssh` = floor(w/d) x
                            // floor(h/d); the sample loop runs over the full
                            // image, so the last partial strip lands outside it.
                            let (rx, ry) = (x / sd, y / sd);
                            if rx < ssw && ry < ssh {
                                px[ry * ssw + rx] = v;
                            }
                        }
                    }
                }
                mcu += 1;
            }
        }
        true
    }

    /// Decode one progressive scan into the coefficient arena.
    ///
    /// An interleaved scan (more than one component, only legal for DC) walks
    /// the frame's MCU grid, decoding every component block in the MCU; a
    /// single-component scan walks that component's own block grid. Blocks in
    /// the padding fringe of an MCU are decoded into the scratch slot so the
    /// bitstream stays in step even though they are not part of the image.
    fn pscan(&mut self, sc: &Scan) -> Option<usize> {
        let hmax = self.hmax;
        let vmax = self.vmax;
        let (mcux, mcuy) = if sc.ns > 1 {
            ((self.w + 8 * hmax - 1) / (8 * hmax), (self.h + 8 * vmax - 1) / (8 * vmax))
        } else {
            let ci = sc.order[0];
            (self.p_bw[ci], self.p_bh[ci])
        };
        let mut ent = Ent::new(self.d, sc.start);
        let mut preds = [0i32; 3];
        let mut eobrun: u32 = 0;
        let mut mcu = 0usize;
        for my in 0..mcuy {
            for mx in 0..mcux {
                if self.dri > 0 && mcu > 0 && mcu % self.dri == 0 {
                    ent.align();
                    if !ent.restart() {
                        return None;
                    }
                    preds = [0i32; 3];
                    eobrun = 0;
                }
                if sc.ns > 1 {
                    for k in 0..sc.ns {
                        let ci = sc.order[k];
                        let c = self.comps[ci];
                        for by in 0..c.v {
                            for bx in 0..c.h {
                                let bx = mx * c.h + bx;
                                let by = my * c.v + by;
                                let b = if bx < self.p_bw[ci] && by < self.p_bh[ci] {
                                    self.p_off[ci] + by * self.p_bw[ci] + bx
                                } else {
                                    self.p_n
                                };
                                if !self.pblock(&mut ent, ci, b, &mut preds[ci], &mut eobrun, sc) {
                                    return None;
                                }
                            }
                        }
                    }
                } else {
                    let ci = sc.order[0];
                    let b = self.p_off[ci] + my * self.p_bw[ci] + mx;
                    if !self.pblock(&mut ent, ci, b, &mut preds[ci], &mut eobrun, sc) {
                        return None;
                    }
                }
                mcu += 1;
            }
        }
        // The marker loop resumes where the entropy data ended.
        Some(ent.p)
    }

    /// One block of one progressive scan: the DC band, the DC refinement band,
    /// or an AC band at either approximation level.
    fn pblock(
        &mut self,
        ent: &mut Ent,
        ci: usize,
        b: usize,
        pred: &mut i32,
        eobrun: &mut u32,
        sc: &Scan,
    ) -> bool {
        let c = self.comps[ci];
        let full = self.p_full;
        if sc.ss == 0 {
            if sc.ah == 0 {
                if !self.hdc[c.td].valid {
                    return false;
                }
                let s = match jh_decode(&self.hdc[c.td], ent) {
                    Some(v) => v as u32,
                    None => return false,
                };
                if s > 16 {
                    return false;
                }
                let diff = if s > 0 {
                    match ent.receive_extend(s) {
                        Some(v) => v,
                        None => return false,
                    }
                } else {
                    0
                };
                *pred += diff;
                // 8-bit coefficients fit i16 with room to spare; anything
                // beyond this is a corrupt stream, not a coefficient.
                if *pred < -32767 || *pred > 32767 {
                    return false;
                }
                let v = *pred << sc.al;
                if v < -32768 || v > 32767 {
                    return false;
                }
                pc_set_dc(full, b, v);
                true
            } else {
                // DC refinement sends the next bit of the two's-complement
                // value, so OR-ing it into place is the decode.
                let bit = match ent.bit() {
                    Some(v) => v,
                    None => return false,
                };
                if bit != 0 {
                    let v = pc_get(full, b, 0) | (1 << sc.al);
                    pc_set_dc(full, b, v);
                }
                true
            }
        } else if sc.ah == 0 {
            if !self.hac[c.ta].valid {
                return false;
            }
            // A block inside an end-of-band run carries no symbols at all.
            if *eobrun > 0 {
                *eobrun -= 1;
                return true;
            }
            let mut k = sc.ss;
            while k <= sc.se {
                let rs = match jh_decode(&self.hac[c.ta], ent) {
                    Some(v) => v,
                    None => return false,
                };
                let r = (rs >> 4) as usize;
                let s = rs & 15;
                if s != 0 {
                    k += r;
                    if k > sc.se {
                        return false;
                    }
                    let v = match ent.receive_extend(s as u32) {
                        Some(v) => v,
                        None => return false,
                    };
                    let v = v << sc.al;
                    if v < -32768 || v > 32767 {
                        return false;
                    }
                    pc_put(full, b, k, v);
                    k += 1;
                } else if r == 15 {
                    k += 16;
                } else {
                    // End of band: this block and the next (1 << r) + bits - 1
                    // ones are all zero from here on.
                    *eobrun = 1u32 << r;
                    if r > 0 {
                        let extra = match ent.receive(r as u32) {
                            Some(v) => v,
                            None => return false,
                        };
                        *eobrun += extra as u32;
                    }
                    *eobrun -= 1;
                    break;
                }
            }
            true
        } else {
            if !self.hac[c.ta].valid {
                return false;
            }
            pac_refine(ent, &self.hac[c.ta], full, b, sc, eobrun)
        }
    }

    /// Paint a progressive frame; called at EOI, after every scan has written
    /// its coefficients.
    fn prender(&self, sd: usize, ssw: usize, ssh: usize, px: &mut [u32]) -> bool {
        let w = self.w;
        let h = self.h;
        let hmax = self.hmax;
        let vmax = self.vmax;
        let mw = 8 * hmax;
        let mh = 8 * vmax;
        let mcux = (w + mw - 1) / mw;
        let mcuy = (h + mh - 1) / mh;
        for ci in 0..self.ncomp {
            if !self.qt_ok[self.comps[ci].tq] {
                return false;
            }
        }
        let mut blocks = [[[0u8; 64]; 16]; 3];
        for my in 0..mcuy {
            for mx in 0..mcux {
                for ci in 0..self.ncomp {
                    let c = self.comps[ci];
                    let qt = &self.qt[c.tq];
                    let nk = if self.p_full { 64 } else { 1 };
                    for by in 0..c.v {
                        for bx in 0..c.h {
                            let bi = by * c.h + bx;
                            if bi >= 16 {
                                return false;
                            }
                            let bxx = mx * c.h + bx;
                            let byy = my * c.v + by;
                            let b = if bxx < self.p_bw[ci] && byy < self.p_bh[ci] {
                                self.p_off[ci] + byy * self.p_bw[ci] + bxx
                            } else {
                                self.p_n
                            };
                            let mut coef = [0i32; 64];
                            for k in 0..nk {
                                // The scan index is in zigzag order; quantisation
                                // tables are stored in natural order.
                                coef[ZIGZAG[k]] = pc_get(self.p_full, b, k) * qt[ZIGZAG[k]] as i32;
                            }
                            idct(&coef, &mut blocks[ci][bi]);
                        }
                    }
                }
                for py in 0..mh {
                    let y = my * mh + py;
                    if y >= h {
                        continue;
                    }
                    for pxx in 0..mw {
                        let x = mx * mw + pxx;
                        if x >= w {
                            continue;
                        }
                        let mut s = [0u8; 3];
                        for ci in 0..self.ncomp {
                            let c = self.comps[ci];
                            let sx = pxx * c.h / hmax;
                            let sy = py * c.v / vmax;
                            let bi = (sy / 8) * c.h + sx / 8;
                            if bi >= 16 {
                                return false;
                            }
                            s[ci] = blocks[ci][bi][(sy % 8) * 8 + (sx % 8)];
                        }
                        let v = if self.ncomp == 1 {
                            rgba(s[0], s[0], s[0], 255)
                        } else if self.rgb {
                            rgba(s[0], s[1], s[2], 255)
                        } else {
                            ycbcr(s[0], s[1], s[2])
                        };
                        if sd == 1 {
                            px[y * w + x] = v;
                        } else if y % sd == 0 && x % sd == 0 {
                            let (rx, ry) = (x / sd, y / sd);
                            if rx < ssw && ry < ssh {
                                px[ry * ssw + rx] = v;
                            }
                        }
                    }
                }
            }
        }
        true
    }
}

/// One block of an AC successive-approximation refinement scan.
///
/// The scan repeats the previous one one bit lower: every coefficient that is
/// already nonzero takes one correction bit, and the run-length symbols skip
/// over them. Parsing therefore needs the set of already-nonzero coefficients,
/// which is all the reduced layout stores.
fn pac_refine(
    ent: &mut Ent,
    ac: &JHuff,
    full: bool,
    b: usize,
    sc: &Scan,
    eobrun: &mut u32,
) -> bool {
    let p1: i32 = 1 << sc.al;
    let mut k = sc.ss;
    if *eobrun == 0 {
        while k <= sc.se {
            let rs = match jh_decode(ac, ent) {
                Some(v) => v,
                None => return false,
            };
            let mut r = (rs >> 4) as i32;
            let s = rs & 15;
            let mut newv = 0i32;
            if s != 0 {
                // The size is one in a refinement scan; the next bit is the
                // sign of the newly nonzero coefficient.
                let bit = match ent.bit() {
                    Some(v) => v,
                    None => return false,
                };
                newv = if bit != 0 { p1 } else { -p1 };
            } else if r != 15 {
                *eobrun = 1u32 << r;
                if r > 0 {
                    let extra = match ent.receive(r as u32) {
                        Some(v) => v,
                        None => return false,
                    };
                    *eobrun += extra as u32;
                }
                break;
            }
            // Walk to the target, handing each already-nonzero coefficient its
            // correction bit and counting off `r` still-zero positions.
            while k <= sc.se {
                if pc_sig(full, b, k) {
                    let bit = match ent.bit() {
                        Some(v) => v,
                        None => return false,
                    };
                    if bit != 0 {
                        pc_refine(full, b, k, p1);
                    }
                } else {
                    r -= 1;
                    if r < 0 {
                        break;
                    }
                }
                k += 1;
            }
            // A run that leaves the band is tolerated the way libjpeg tolerates
            // it: the new coefficient would land past `se`, so drop it.
            if s != 0 && k <= sc.se {
                pc_put(full, b, k, newv);
            }
            k += 1;
        }
    }
    if *eobrun > 0 {
        while k <= sc.se {
            if pc_sig(full, b, k) {
                let bit = match ent.bit() {
                    Some(v) => v,
                    None => return false,
                };
                if bit != 0 {
                    pc_refine(full, b, k, p1);
                }
            }
            k += 1;
        }
        *eobrun -= 1;
    }
    true
}

fn jpeg_marker(d: &[u8], p: &mut usize) -> Option<u8> {
    while *p < d.len() {
        if d[*p] == 0xff {
            let mut q = *p + 1;
            while q < d.len() && d[q] == 0xff {
                q += 1;
            }
            if q >= d.len() {
                return None;
            }
            let m = d[q];
            *p = q + 1;
            if m == 0 {
                continue;
            }
            return Some(m);
        }
        *p += 1;
    }
    None
}

fn jpeg_seg<'a>(d: &'a [u8], p: &mut usize) -> Option<&'a [u8]> {
    if *p + 2 > d.len() {
        return None;
    }
    let len = ((d[*p] as usize) << 8) | d[*p + 1] as usize;
    if len < 2 || *p + len > d.len() {
        return None;
    }
    let body = &d[*p + 2..*p + len];
    *p += len;
    Some(body)
}

fn jpeg_decode(d: &[u8], store: &mut ImageStore) -> Option<u16> {
    let mut id = 0;
    jpeg_into(d, false, |w, h, sw, sh| {
        let (slot, off) = store.alloc_scaled(w as i32, h as i32, sw as i32, sh as i32)?;
        id = slot;
        store.px.get_mut(off as usize..off as usize + sw * sh)
    })?;
    Some(id)
}

/// Use the caller's native-resolution backplate for wallpaper photos.
pub(crate) fn full_art(d: &[u8], out: &mut [u32]) -> Option<(usize, usize)> {
    if d.starts_with(&PNG_SIG) { return full_png(d, out); }
    jpeg_into(d, true, |w,h,_,_| out.get_mut(..w.checked_mul(h)?))
}

fn jpeg_into<'a>(d: &[u8], full: bool,
    allocate: impl FnOnce(usize,usize,usize,usize) -> Option<&'a mut [u32]>
) -> Option<(usize,usize)> {
    if d.len() < 4 || d[0] != 0xff || d[1] != 0xd8 {
        return None;
    }
    let mut jd = JpegDec::new(d);
    let mut p = 2usize;
    loop {
        let m = jpeg_marker(d, &mut p)?;
        match m {
            0xd8 | 0x01 | 0xd0..=0xd7 => {}
            0xd9 => {
                // A progressive frame is only complete at EOI: every scan adds
                // coefficients to the same blocks, and the picture is painted
                // from the arena once, here.
                if !jd.prog || jd.scans == 0 {
                    return None;
                }
                let (sd, ssw, ssh) = if full { (1,jd.w,jd.h) } else { scale_of(jd.w, jd.h) };
                let px = allocate(jd.w, jd.h, ssw, ssh)?;
                if !jd.prender(sd, ssw, ssh, px) {
                    return None;
                }
                return Some((jd.w,jd.h));
            }
            0xdb => {
                let b = jpeg_seg(d, &mut p)?;
                if !jd.dqt(b) {
                    return None;
                }
            }
            0xc0 | 0xc1 => {
                let b = jpeg_seg(d, &mut p)?;
                if !jd.sof(b, false) {
                    return None;
                }
            }
            0xc2 => {
                let b = jpeg_seg(d, &mut p)?;
                if !jd.sof(b, true) {
                    return None;
                }
            }
            // Lossless, hierarchical and arithmetic frames.
            0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf => {
                return None
            }
            0xc4 => {
                let b = jpeg_seg(d, &mut p)?;
                if !jd.dht(b) {
                    return None;
                }
            }
            0xdd => {
                let b = jpeg_seg(d, &mut p)?;
                if !jd.dri(b) {
                    return None;
                }
            }
            0xda => {
                let b = jpeg_seg(d, &mut p)?;
                let start = p;
                let sc = match jd.sos(b, start) {
                    Some(v) => v,
                    None => {
                        return None;
                    }
                };
                if !jd.have_frame {
                    return None;
                }
                if jd.prog {
                    p = match jd.pscan(&sc) {
                        Some(np) => np,
                        None => {
                            return None;
                        }
                    };
                    jd.scans += 1;
                } else {
                    // Baseline carries one interleaved scan of the whole frame.
                    if sc.ns != jd.ncomp || sc.ss != 0 || sc.se != 63 || sc.ah != 0 || sc.al != 0 {
                        return None;
                    }
                    let (_, sw, sh) = if full { (1,jd.w,jd.h) } else { scale_of(jd.w, jd.h) };
                    let px = allocate(jd.w,jd.h,sw,sh)?;
                    if !jd.scan(start, &sc.order, px) {
                        return None;
                    }
                    return Some((jd.w,jd.h));
                }
            }
            _ => {
                let _ = jpeg_seg(d, &mut p)?;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// BMP
// ---------------------------------------------------------------------------

fn bmp_decode(d: &[u8], store: &mut ImageStore) -> Option<u16> {
    if d.len() < 54 || &d[..2] != b"BM" {
        return None;
    }
    let data_off = le32(d, 10) as usize;
    let hdr_size = le32(d, 14) as usize;
    if hdr_size < 40 || 14usize.checked_add(hdr_size)? > d.len() {
        return None;
    }
    let w = le32(d, 18) as i32;
    let h_raw = le32(d, 22) as i32;
    let bpp = le16(d, 28) as usize;
    let compression = le32(d, 30);
    if compression != 0 {
        return None;
    }
    if bpp != 24 && bpp != 32 {
        return None;
    }
    if w <= 0 || h_raw == 0 || h_raw == i32::MIN {
        return None;
    }
    let top_down = h_raw < 0;
    let w = w as usize;
    let h = if top_down { (-h_raw) as usize } else { h_raw as usize };
    if !dims_ok(w, h) {
        return None;
    }
    let stride = (w * bpp / 8 + 3) & !3usize;
    let need = stride.checked_mul(h)?;
    if data_off < 14 + hdr_size || data_off.checked_add(need)? > d.len() {
        return None;
    }
    // 32 bpp BMPs often leave the alpha byte at zero; treat an all-zero alpha
    // channel as opaque rather than a fully transparent image.
    let mut use_alpha = false;
    if bpp == 32 {
        let mut y = 0usize;
        while y < h && !use_alpha {
            let row = data_off + y * stride;
            let mut x = 0usize;
            while x < w {
                if d[row + x * 4 + 3] != 0 {
                    use_alpha = true;
                    break;
                }
                x += 1;
            }
            y += 1;
        }
    }
    let (bd, bsw, bsh) = scale_of(w, h);
    let n = bsw * bsh;
    let (id, off) = store.alloc_scaled(w as i32, h as i32, bsw as i32, bsh as i32)?;
    let off = off as usize;
    let px = &mut store.px[off..off + n];
    for y in 0..h {
        let src_y = if top_down { y } else { h - 1 - y };
        let row = data_off + src_y * stride;
        for x in 0..w {
            if x % bd != 0 || y % bd != 0 {
                continue;
            }
            let o2 = (y / bd) * bsw + x / bd;
            if o2 >= n {
                continue;
            }
            if bpp == 24 {
                let o = row + x * 3;
                px[o2] = rgba(d[o + 2], d[o + 1], d[o], 255);
            } else {
                let o = row + x * 4;
                let a = if use_alpha { d[o + 3] } else { 255 };
                px[o2] = rgba(d[o + 2], d[o + 1], d[o], a);
            }
        }
    }
    Some(id)
}

// ---------------------------------------------------------------------------
// Gradients.
//
// CSS `linear-gradient()` / `radial-gradient()` and SVG `<linearGradient>` /
// `<radialGradient>` all reduce to the same little structure: a colour ramp
// sampled along a line (linear) or an ellipse (radial). The SVG parser in
// `svg.rs` fills a `GradSpec` directly from markup; the CSS parser below turns
// the raw `background-image` value text into one. Sampling is plain f32
// arithmetic with hand written rounding, so the output is deterministic for
// the host harness.
// ---------------------------------------------------------------------------

/// Maximum colour stops in one gradient.
pub const GRAD_MAX_STOPS: usize = 8;

#[derive(Clone, Copy)]
pub struct GradStop {
    /// Position along the ramp, 0.0..=1.0 after spreading.
    pub off: f32,
    /// Stop colour, 0xRRGGBBAA.
    pub color: u32,
}

impl GradStop {
    pub const ZERO: GradStop = GradStop { off: 0.0, color: 0 };
}

/// One gradient in device pixel space.
#[derive(Clone, Copy)]
pub struct GradSpec {
    /// 0 = linear, 1 = radial.
    pub kind: u8,
    /// 0 = pad (clamp), 1 = reflect, 2 = repeat.
    pub spread: u8,
    /// Repeating-gradient period (0 = a plain single ramp).
    pub period: f32,
    pub n: u8,
    /// Linear start/end points.
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    /// Radial centre and radii.
    pub cx: f32,
    pub cy: f32,
    pub rx: f32,
    pub ry: f32,
    pub stops: [GradStop; GRAD_MAX_STOPS],
}

pub const GRAD_EMPTY: GradSpec = GradSpec {
    kind: 0,
    spread: 0,
    period: 0.0,
    n: 0,
    x1: 0.0,
    y1: 0.0,
    x2: 1.0,
    y2: 0.0,
    cx: 0.5,
    cy: 0.5,
    rx: 0.5,
    ry: 0.5,
    stops: [GradStop::ZERO; GRAD_MAX_STOPS],
};

fn grad_abs(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

fn grad_floor(x: f32) -> f32 {
    let t = x as i64 as f32;
    if t > x {
        t - 1.0
    } else {
        t
    }
}

fn grad_fract(x: f32) -> f32 {
    x - grad_floor(x)
}

/// Small square root (no libm in the kernel): bit-hack seed plus Newton steps.
fn grad_sqrt(x: f32) -> f32 {
    if !(x > 0.0) {
        return 0.0;
    }
    if !x.is_finite() {
        return 0.0;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1fc0_0000);
    let mut i = 0;
    while i < 3 {
        y = 0.5 * (y + x / y);
        i += 1;
    }
    y
}

const GRAD_PI: f32 = 3.14159265358979;

fn grad_sin(x: f32) -> f32 {
    let mut a = x - grad_floor(x / (2.0 * GRAD_PI)) * 2.0 * GRAD_PI;
    if a > GRAD_PI {
        a -= 2.0 * GRAD_PI;
    }
    let a2 = a * a;
    a * (1.0 - a2 / 6.0 * (1.0 - a2 / 20.0 * (1.0 - a2 / 42.0 * (1.0 - a2 / 72.0))))
}

fn grad_cos(x: f32) -> f32 {
    grad_sin(x + GRAD_PI * 0.5)
}

fn grad_channel(v: u32, sh: usize) -> f32 {
    ((v >> sh) & 0xff) as f32
}

fn grad_lerp(a: u32, b: u32, u: f32) -> u32 {
    let mut out = 0u32;
    let mut i = 0usize;
    while i < 4 {
        let sh = 24 - 8 * i;
        let ca = grad_channel(a, sh);
        let cb = grad_channel(b, sh);
        let v = (ca + (cb - ca) * u + 0.5) as u32;
        out |= (v & 0xff) << sh;
        i += 1;
    }
    out
}

impl GradSpec {
    pub fn new() -> GradSpec {
        GRAD_EMPTY
    }

    /// Append a stop; extra stops past `GRAD_MAX_STOPS` are dropped.
    pub fn add_stop(&mut self, off: f32, color: u32) {
        if (self.n as usize) < GRAD_MAX_STOPS {
            self.stops[self.n as usize] = GradStop { off, color };
            self.n += 1;
        }
    }

    fn spread_t(&self, mut t: f32) -> f32 {
        if self.period > 0.0 {
            t = grad_fract(t / self.period) * self.period;
        }
        match self.spread {
            1 => {
                let mut m = grad_fract(t * 0.5) * 2.0;
                if m > 1.0 {
                    m = 2.0 - m;
                }
                m
            }
            2 => grad_fract(t),
            _ => {
                if t < 0.0 {
                    0.0
                } else if t > 1.0 {
                    1.0
                } else {
                    t
                }
            }
        }
    }

    /// Gradient parameter at a device-space point (0..1 is the ramp).
    pub fn param(&self, x: f32, y: f32) -> f32 {
        if self.n == 0 {
            return 0.0;
        }
        if self.kind == 0 {
            let dx = self.x2 - self.x1;
            let dy = self.y2 - self.y1;
            let len2 = dx * dx + dy * dy;
            if grad_abs(len2) < 1e-7 {
                return 0.0;
            }
            ((x - self.x1) * dx + (y - self.y1) * dy) / len2
        } else {
            let ex = if grad_abs(self.rx) < 1e-6 { 0.0 } else { (x - self.cx) / self.rx };
            let ey = if grad_abs(self.ry) < 1e-6 { 0.0 } else { (y - self.cy) / self.ry };
            grad_sqrt(ex * ex + ey * ey)
        }
    }

    /// Colour at ramp position `t` (spreading applied).
    pub fn color_at(&self, t: f32) -> u32 {
        let n = self.n as usize;
        if n == 0 {
            return 0;
        }
        let t = self.spread_t(t);
        if t <= self.stops[0].off {
            return self.stops[0].color;
        }
        let mut i = 0usize;
        while i + 1 < n {
            let a = self.stops[i];
            let b = self.stops[i + 1];
            if t <= b.off {
                let span = b.off - a.off;
                let u = if span <= 1e-6 { 1.0 } else { (t - a.off) / span };
                return grad_lerp(a.color, b.color, u);
            }
            i += 1;
        }
        self.stops[n - 1].color
    }

    pub fn sample(&self, x: f32, y: f32) -> u32 {
        self.color_at(self.param(x, y))
    }
}

/// Fill `w * h` pixels with a gradient (row major, 0xRRGGBBAA).
pub fn grad_fill(spec: &GradSpec, w: usize, h: usize, out: &mut [u32]) {
    if w == 0 || h == 0 || spec.n == 0 || out.len() < w * h {
        return;
    }
    let mut y = 0usize;
    while y < h {
        let fy = y as f32 + 0.5;
        let row = y * w;
        let mut x = 0usize;
        while x < w {
            out[row + x] = spec.sample(x as f32 + 0.5, fy);
            x += 1;
        }
        y += 1;
    }
}

/// Rasterise a gradient straight into the image store (budget checked by
/// `ImageStore::alloc`). Returns the image key, or `None` when the size is
/// outside the arena budget.
pub fn gradient_image(store: &mut ImageStore, spec: &GradSpec, w: i32, h: i32) -> Option<u16> {
    if w <= 0 || h <= 0 || !dims_ok(w as usize, h as usize) {
        return None;
    }
    let (id, off) = store.alloc(w, h)?;
    let n = (w as usize) * (h as usize);
    let off = off as usize;
    if off + n > store.px.len() {
        store.used -= n;
        store.count -= 1;
        return None;
    }
    grad_fill(spec, w as usize, h as usize, &mut store.px[off..off + n]);
    Some(id)
}

// ---------------------------------------------------------------------------
// WebP: RIFF container plus the VP8L (lossless) bitstream. The lossy VP8 key
// frame payload is detected and rejected with None instead of being decoded;
// animated files (ANIM/ANMF) are rejected as well. Alpha is decoded because it
// lives inside VP8L, so `<img>` alpha and CSS masks work.
// ---------------------------------------------------------------------------

/// Largest transform or entropy map: one entry per 4x4 block.
const VP8L_MAP_MAX: usize = 32768;
/// Prefix code groups per image (spatially variant entropy codes).
const VP8L_GROUP_MAX: usize = 8;
/// Largest prefix code alphabet (green code incl. colour cache).
const VL_SYM_MAX: usize = 2400;
/// Color cache entries.
const VP8L_CACHE_MAX: usize = 2048;


/// LSB-first bit reader used by the VP8L bitstream.
struct VBit<'a> {
    d: &'a [u8],
    pos: usize,
}

impl<'a> VBit<'a> {
    fn new(d: &'a [u8]) -> VBit<'a> {
        VBit { d, pos: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = self.pos >> 3;
        if byte >= self.d.len() {
            return None;
        }
        let v = (self.d[byte] >> (self.pos & 7)) & 1;
        self.pos += 1;
        Some(v as u32)
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        if n > 24 {
            return None;
        }
        let mut v = 0u32;
        let mut i = 0u32;
        while i < n {
            v |= self.bit()? << i;
            i += 1;
        }
        Some(v)
    }
}

/// Canonical prefix code, decoded most significant bit first (the bitstream
/// stores the shortest codes first, so a plain bit-by-bit walk is enough).
#[derive(Clone, Copy)]
struct VHuff {
    count: [u16; 16],
    first: [u16; 16],
    valptr: [u16; 16],
    sym: [u16; VL_SYM_MAX],
    ok: bool,
    single: i32,
}

const VHUFF_NEW: VHuff = VHuff {
    count: [0; 16],
    first: [0; 16],
    valptr: [0; 16],
    sym: [0; VL_SYM_MAX],
    ok: false,
    single: -1,
};

fn vh_build(counts: &[u8], h: &mut VHuff) {
    *h = VHUFF_NEW;
    let mut total = 0usize;
    let mut single = -1i32;
    let mut i = 0usize;
    while i < counts.len() && i < VL_SYM_MAX {
        let c = counts[i] as usize;
        if c > 15 {
            return;
        }
        if c > 0 {
            h.count[c] += 1;
            total += 1;
            single = i as i32;
        }
        i += 1;
    }
    if total == 0 {
        return;
    }
    if total == 1 {
        // A single leaf consumes no bits at all.
        h.ok = true;
        h.single = single;
        return;
    }
    let mut code = 0u32;
    let mut l = 1usize;
    while l < 16 {
        code = (code + h.count[l - 1] as u32) << 1;
        h.first[l] = code as u16;
        if code > 0xffff {
            return;
        }
        l += 1;
    }
    let mut vp = 0u16;
    let mut l = 1usize;
    while l < 16 {
        h.valptr[l] = vp;
        vp += h.count[l];
        l += 1;
    }
    let mut idx = [0u16; 16];
    l = 1;
    while l < 16 {
        idx[l] = h.valptr[l];
        l += 1;
    }
    i = 0;
    while i < counts.len() && i < VL_SYM_MAX {
        let c = counts[i] as usize;
        if c > 0 {
            h.sym[idx[c] as usize] = i as u16;
            idx[c] += 1;
        }
        i += 1;
    }
    h.ok = true;
}

fn vh_read(h: &VHuff, b: &mut VBit) -> Option<u16> {
    if h.single >= 0 {
        return Some(h.single as u16);
    }
    if !h.ok {
        return None;
    }
    let mut code = 0u32;
    let mut l = 1usize;
    while l < 16 {
        code = (code << 1) | b.bit()?;
        let first = h.first[l] as u32;
        let cnt = h.count[l] as u32;
        if cnt != 0 && code >= first && code < first + cnt {
            let i = h.valptr[l] as u32 + (code - first);
            return h.sym.get(i as usize).copied();
        }
        l += 1;
    }
    None
}

/// One prefix code group: green/length/cache, red, blue, alpha, distance.
#[derive(Clone, Copy)]
struct VGroup {
    g: VHuff,
    r: VHuff,
    bl: VHuff,
    a: VHuff,
    d: VHuff,
}

const VGROUP_NEW: VGroup = VGroup {
    g: VHUFF_NEW,
    r: VHUFF_NEW,
    bl: VHUFF_NEW,
    a: VHUFF_NEW,
    d: VHUFF_NEW,
};

/// One transform read from the bitstream header.
#[derive(Clone, Copy)]
struct VTr {
    kind: u8,
    bits: u32,
    cw: usize,
    ch: usize,
    after: usize,
    wbits: u32,
}

const VTR_NEW: VTr = VTr {
    kind: 0,
    bits: 0,
    cw: 0,
    ch: 0,
    after: 0,
    wbits: 0,
};

static mut VP8L_GROUPS: [VGroup; VP8L_GROUP_MAX] = [VGROUP_NEW; VP8L_GROUP_MAX];
static mut VP8L_PRED: [u8; VP8L_MAP_MAX] = [0; VP8L_MAP_MAX];
static mut VP8L_ENT: [u8; VP8L_MAP_MAX] = [0; VP8L_MAP_MAX];
static mut VP8L_CROSS: [u32; VP8L_MAP_MAX] = [0; VP8L_MAP_MAX];
static mut VP8L_SCRATCH: [u32; VP8L_MAP_MAX] = [0; VP8L_MAP_MAX];
static mut VP8L_CACHE: [u32; VP8L_CACHE_MAX] = [0; VP8L_CACHE_MAX];
static mut VP8L_PAL: [u32; 256] = [0; 256];

fn vl_groups() -> &'static mut [VGroup; VP8L_GROUP_MAX] {
    unsafe { &mut *core::ptr::addr_of_mut!(VP8L_GROUPS) }
}

fn vl_pred() -> &'static mut [u8; VP8L_MAP_MAX] {
    unsafe { &mut *core::ptr::addr_of_mut!(VP8L_PRED) }
}

fn vl_ent() -> &'static mut [u8; VP8L_MAP_MAX] {
    unsafe { &mut *core::ptr::addr_of_mut!(VP8L_ENT) }
}

fn vl_cross() -> &'static mut [u32; VP8L_MAP_MAX] {
    unsafe { &mut *core::ptr::addr_of_mut!(VP8L_CROSS) }
}

fn vl_scratch() -> &'static mut [u32; VP8L_MAP_MAX] {
    unsafe { &mut *core::ptr::addr_of_mut!(VP8L_SCRATCH) }
}

fn vl_cache() -> &'static mut [u32; VP8L_CACHE_MAX] {
    unsafe { &mut *core::ptr::addr_of_mut!(VP8L_CACHE) }
}

fn vl_pal() -> &'static mut [u32; 256] {
    unsafe { &mut *core::ptr::addr_of_mut!(VP8L_PAL) }
}

/// Value from a length or distance prefix code (RFC 9649, 3.6.2.2).
fn vl_prefix(b: &mut VBit, code: usize) -> Option<usize> {
    if code < 4 {
        return Some(code + 1);
    }
    let extra = (code - 2) >> 1;
    let off = (2 + (code & 1)) << extra;
    let v = b.bits(extra as u32)? as usize;
    Some(off + v + 1)
}

/// Distance code to pixel distance. Codes 1..120 address a fixed neighbourhood,
/// larger codes are scan-order distances offset by 120.
fn vl_distance(b: &mut VBit, w: usize, code: usize) -> Option<usize> {
    let v = vl_prefix(b, code)?;
    if v > 120 {
        return Some(v - 120);
    }
    let k = v - 1;
    if k >= 120 {
        return None;
    }
    let d = VL_DXI[k] + VL_DYI[k] * w as i32;
    if d < 1 {
        Some(1)
    } else {
        Some(d as usize)
    }
}

fn vl_cache_put(cache: &mut [u32], bits: u32, color: u32) {
    if bits == 0 {
        return;
    }
    let idx = (0x1e35a7bdu32.wrapping_mul(color) >> (32 - bits)) as usize;
    if idx < cache.len() {
        cache[idx] = color;
    }
}

/// Read one prefix code (simple or normal code length code).
fn vl_read_code(b: &mut VBit, alphabet: usize, h: &mut VHuff) -> bool {
        let simple = match b.bit() {
        Some(v) => v == 1,
        None => return false,
    };
    if simple {
        let nsym = match b.bits(1) {
            Some(v) => v as usize + 1,
            None => return false,
        };
        let first8 = match b.bits(1) {
            Some(v) => v as u32,
            None => return false,
        };
        let s0 = match b.bits(1 + 7 * first8) {
            Some(v) => v as usize,
            None => return false,
        };
        let mut counts = [0u8; VL_SYM_MAX];
        if s0 >= alphabet || s0 >= VL_SYM_MAX {
            return false;
        }
        counts[s0] = 1;
        if nsym == 2 {
            let s1 = match b.bits(8) {
                Some(v) => v as usize,
                None => return false,
            };
            if s1 >= alphabet || s1 >= VL_SYM_MAX || s1 == s0 {
                return false;
            }
            counts[s1] = 1;
        }
        vh_build(&counts[..alphabet.min(VL_SYM_MAX)], h);
        return h.ok;
    }
    let ncl = match b.bits(4) {
        Some(v) => 4 + v as usize,
        None => return false,
    };
    const CL_ORDER: [usize; 19] = [
        17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
    ];
    let mut cl = [0u8; 19];
    let mut i = 0usize;
    while i < ncl && i < 19 {
        let v = match b.bits(3) {
            Some(v) => v as u8,
            None => return false,
        };
        cl[CL_ORDER[i]] = v;
        i += 1;
    }
        let mut clh = VHUFF_NEW;
    vh_build(&cl, &mut clh);
    if !clh.ok {
        return false;
    }
    let max_symbol = if b.bit() == Some(0) {
        alphabet
    } else {
        let nbits = match b.bits(3) {
            Some(v) => 2 + 2 * v,
            None => return false,
        };
        match b.bits(nbits) {
            Some(v) => 2 + v as usize,
            None => return false,
        }
    };
    if max_symbol > alphabet || max_symbol > VL_SYM_MAX {
        return false;
    }
        // `max_symbol` limits the number of code-length *symbols read* from the
    // code-length code, not the number of lengths written into the table: a
    // repeat code (16/17/18) counts as one symbol even though it emits
    // several lengths. The reference decoder keeps reading until that budget
    // is spent, so a repeat may carry the written index past `max_symbol`
    // while the remaining budget still consumes bits. Treating `max_symbol`
    // as the length count instead stops early and misaligns the next code.
    let mut counts = [0u8; VL_SYM_MAX];
    let mut prev = 8u8;
    let total = alphabet.min(VL_SYM_MAX);
    i = 0;
    let mut nread = 0usize;
    while i < total && nread < max_symbol {
        nread += 1;
        let sym = match vh_read(&clh, b) {
            Some(v) => v,
            None => return false,
        };
        let rep = if sym < 16 {
                        if sym != 0 {
                prev = sym as u8;
            }
            counts[i] = sym as u8;
            1usize
        } else if sym == 16 {
                        match b.bits(2) {
                Some(v) => 3 + v as usize,
                None => return false,
            }
        } else if sym == 17 {
                        match b.bits(3) {
                Some(v) => 3 + v as usize,
                None => return false,
            }
        } else {
                        match b.bits(7) {
                Some(v) => 11 + v as usize,
                None => return false,
            }
        };
        if sym < 16 {
            i += rep;
            continue;
        }
        // A repeat must fit inside the alphabet; an overshoot is a bitstream
        // error in the reference decoder. A repeat of 16 before any explicit
        // length repeats the initial code length 8.
        if i + rep > total {
                        return false;
        }
        let val = if sym == 16 { prev } else { 0 };
        let mut k = 0usize;
        while k < rep {
            counts[i + k] = val;
            k += 1;
        }
        i += rep;
    }
    vh_build(&counts[..alphabet.min(VL_SYM_MAX)], h);
        h.ok
}

/// Read the five prefix codes of one group.
fn vl_read_group(b: &mut VBit, cache_bits: u32, g: &mut VGroup) -> bool {
        let mut alph = 256 + 24;
    if cache_bits > 0 {
        alph += 1 << cache_bits;
    }
    if !vl_read_code(b, alph, &mut g.g) {
        return false;
    }
    if !vl_read_code(b, 256, &mut g.r) {
        return false;
    }
    if !vl_read_code(b, 256, &mut g.bl) {
        return false;
    }
    if !vl_read_code(b, 256, &mut g.a) {
        return false;
    }
    vl_read_code(b, 40, &mut g.d)
}

/// Decode entropy-coded pixels (one prefix code group, optional colour cache).
fn vl_data(
    b: &mut VBit,
    w: usize,
    h: usize,
    out: &mut [u32],
    groups: &[VGroup],
    cache_bits: u32,
    ent: Option<(&[u8], usize, u32)>,
) -> bool {
    let n = match w.checked_mul(h) {
        Some(v) => v,
        None => return false,
    };
    if out.len() < n {
        return false;
    }
    let cache = vl_cache();
    let csize = if cache_bits > 0 {
        1usize << cache_bits
    } else {
        0
    };
    let mut i = 0usize;
        while i < n {
        let mut gi = 0usize;
        if let Some((em, mw, pb)) = ent {
            let x = i % w;
            let y = i / w;
            let idx = (y >> pb) * mw + (x >> pb);
            if idx >= em.len() {
                return false;
            }
            gi = em[idx] as usize;
            if gi >= groups.len() {
                return false;
            }
        }
        let g = &groups[gi];
        let sym = match vh_read(&g.g, b) {
            Some(v) => v as usize,
            None => { return false; }
        };
        if sym < 256 {
            let r = match vh_read(&g.r, b) {
                Some(v) => v as u32,
                None => return false,
            };
            let bl = match vh_read(&g.bl, b) {
                Some(v) => v as u32,
                None => return false,
            };
            let a = match vh_read(&g.a, b) {
                Some(v) => v as u32,
                None => return false,
            };
            let color = (a << 24) | (r << 16) | ((sym as u32) << 8) | bl;
            out[i] = color;
            vl_cache_put(cache, cache_bits, color);
            i += 1;
        } else if sym < 256 + 24 {
            let len = match vl_prefix(b, sym - 256) {
                Some(v) => v,
                None => { return false; }
            };
            let dsym = match vh_read(&g.d, b) {
                Some(v) => v as usize,
                None => return false,
            };
            let dist = match vl_distance(b, w, dsym) {
                Some(v) => v,
                None => return false,
            };
            // A backward reference may not reach further back than the pixels
            // produced so far: libwebp treats that as a corrupt stream.
            if dist == 0 || dist > i || i + len > n {
                return false;
            }
            let mut k = 0usize;
            while k < len {
                let c = out[i + k - dist];
                out[i + k] = c;
                vl_cache_put(cache, cache_bits, c);
                k += 1;
            }
            i += len;
        } else {
            let ci = sym - 280;
            if ci >= csize {
                return false;
            }
            let c = cache[ci];
            out[i] = c;
            vl_cache_put(cache, cache_bits, c);
            i += 1;
        }
    }
        true
}

/// Decode a self-contained entropy-coded image (colour cache info, then data).
fn vl_decode_plain(b: &mut VBit, w: usize, h: usize, out: &mut [u32]) -> bool {
    let cache_bits = match b.bit() {
        Some(0) => 0u32,
        Some(_) => match b.bits(4) {
            Some(v) if v >= 1 && v <= 11 => v,
            _ => return false,
        },
        None => return false,
    };
    let mut g = VGROUP_NEW;
    if !vl_read_group(b, cache_bits, &mut g) {
                return false;
    }
        let ok = vl_data(b, w, h, out, &[g], cache_bits, None);
    ok
}

/// Channel helpers for the predictor transform.
fn ch(p: u32, sh: u32) -> i32 {
    ((p >> sh) & 0xff) as i32
}

fn pack_ch(a: i32, r: i32, g: i32, b: i32) -> u32 {
    (((a & 0xff) as u32) << 24)
        | (((r & 0xff) as u32) << 16)
        | (((g & 0xff) as u32) << 8)
        | ((b & 0xff) as u32)
}

fn vclamp(v: i32) -> i32 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v
    }
}

/// Per-channel average, truncating like the reference decoder.
fn vavg(a: u32, b: u32) -> u32 {
    pack_ch(
        (ch(a, 24) + ch(b, 24)) >> 1,
        (ch(a, 16) + ch(b, 16)) >> 1,
        (ch(a, 8) + ch(b, 8)) >> 1,
        (ch(a, 0) + ch(b, 0)) >> 1,
    )
}

/// Per-channel prediction for one of the 14 modes.
fn vpredict(mode: u8, l: u32, t: u32, tr: u32, tl: u32) -> u32 {
    match mode {
        0 => 0xff00_0000,
        1 => l,
        2 => t,
        3 => tr,
        4 => tl,
        5 => vavg(vavg(l, tr), t),
        6 => vavg(l, tl),
        7 => vavg(l, t),
        8 => vavg(tl, t),
        9 => vavg(t, tr),
        10 => vavg(vavg(l, tl), vavg(t, tr)),
        11 => {
            let pa = ch(l, 24) + ch(t, 24) - ch(tl, 24);
            let pr = ch(l, 16) + ch(t, 16) - ch(tl, 16);
            let pg = ch(l, 8) + ch(t, 8) - ch(tl, 8);
            let pb = ch(l, 0) + ch(t, 0) - ch(tl, 0);
            let pl = (pa - ch(l, 24)).abs()
                + (pr - ch(l, 16)).abs()
                + (pg - ch(l, 8)).abs()
                + (pb - ch(l, 0)).abs();
            let pt = (pa - ch(t, 24)).abs()
                + (pr - ch(t, 16)).abs()
                + (pg - ch(t, 8)).abs()
                + (pb - ch(t, 0)).abs();
            if pl < pt {
                l
            } else {
                t
            }
        }
        12 => pack_ch(
            vclamp(ch(l, 24) + ch(t, 24) - ch(tl, 24)),
            vclamp(ch(l, 16) + ch(t, 16) - ch(tl, 16)),
            vclamp(ch(l, 8) + ch(t, 8) - ch(tl, 8)),
            vclamp(ch(l, 0) + ch(t, 0) - ch(tl, 0)),
        ),
        _ => {
            let a = vavg(l, t);
            pack_ch(
                vclamp(ch(a, 24) + (ch(a, 24) - ch(tl, 24)) / 2),
                vclamp(ch(a, 16) + (ch(a, 16) - ch(tl, 16)) / 2),
                vclamp(ch(a, 8) + (ch(a, 8) - ch(tl, 8)) / 2),
                vclamp(ch(a, 0) + (ch(a, 0) - ch(tl, 0)) / 2),
            )
        }
    }
}

/// Inverse predictor transform, in place.
fn vl_inv_pred(px: &mut [u32], w: usize, h: usize, map: &[u8], mw: usize, bits: u32) {
    if w == 0 || h == 0 || mw == 0 {
        return;
    }
    let mut y = 0usize;
    while y < h {
        let by = y >> bits;
        let mut x = 0usize;
        while x < w {
            let bi = by * mw + (x >> bits);
            if bi >= map.len() {
                return;
            }
            let mode = map[bi] % 14;
            let i = y * w + x;
            let mut pred;
            if y == 0 {
                if x == 0 {
                    pred = 0xff00_0000;
                } else {
                    pred = px[i - 1];
                }
            } else if x == 0 {
                pred = px[i - w];
            } else {
                let l = px[i - 1];
                let t = px[i - w];
                let tl = px[i - w - 1];
                let tr = if x + 1 < w {
                    px[i - w + 1]
                } else {
                    px[i - x]
                };
                pred = vpredict(mode, l, t, tr, tl);
            }
            if mode == 0 && y == 0 && x == 0 {
                pred = 0xff00_0000;
            }
            let r = px[i];
            px[i] = pack_ch(
                ch(r, 24) + ch(pred, 24),
                ch(r, 16) + ch(pred, 16),
                ch(r, 8) + ch(pred, 8),
                ch(r, 0) + ch(pred, 0),
            );
            x += 1;
        }
        y += 1;
    }
}

/// Signed 8-bit multiply used by the colour transform, 3.5 fixed point.
fn cdelta(t: u32, c: u32) -> i32 {
    let t = (t & 0xff) as u8 as i8 as i32;
    let c = (c & 0xff) as u8 as i8 as i32;
    (t * c) >> 5
}

/// Inverse colour (cross-channel) transform, in place.
fn vl_inv_cross(px: &mut [u32], w: usize, h: usize, map: &[u32], mw: usize, bits: u32) {
    if w == 0 || h == 0 || mw == 0 {
        return;
    }
    let mut y = 0usize;
    while y < h {
        let by = y >> bits;
        let mut x = 0usize;
        while x < w {
            let bi = by * mw + (x >> bits);
            if bi >= map.len() {
                return;
            }
            let cte = map[bi];
            let g2b = cte >> 8;
            let r2b = cte >> 16;
            let g2r = cte & 0xff;
            let i = y * w + x;
            let p = px[i];
            let g = (p >> 8) & 0xff;
            let mut r = ((p >> 16) & 0xff) as i32 + cdelta(g2r, g);
            r &= 0xff;
            let mut bl = (p & 0xff) as i32 + cdelta(g2b, g);
            bl += cdelta(r2b, r as u32);
            bl &= 0xff;
            px[i] = (p & 0xff00_ff00) | ((r as u32) << 16) | (bl as u32);
            x += 1;
        }
        y += 1;
    }
}

/// Inverse "add green to red and blue" transform, in place.
fn vl_inv_subgreen(px: &mut [u32], n: usize) {
    let mut i = 0usize;
    while i < n {
        let p = px[i];
        let g = (p >> 8) & 0xff;
        let r = ((p >> 16) & 0xff).wrapping_add(g) & 0xff;
        let bl = (p & 0xff).wrapping_add(g) & 0xff;
        px[i] = (p & 0xff00_ff00) | (r << 16) | bl;
        i += 1;
    }
}

/// Inverse colour-index transform: expand packed palette indices in place.
/// `in_w` is the subsampled width, `w` the original width, `bits` the bundling.
fn vl_inv_pal(px: &mut [u32], w: usize, in_w: usize, h: usize, bits: u32, pal_n: usize) {
    if bits == 0 {
        let pal = vl_pal();
        let n = in_w * h;
        let mut i = 0usize;
        while i < n {
            let gi = ((px[i] >> 8) & 0xff) as usize;
            px[i] = if gi < pal_n { pal[gi] } else { 0 };
            i += 1;
        }
        return;
    }
    let per = 8u32 >> bits;
    let mask = (1u32 << per) - 1;
    let pal = vl_pal();
    let n = in_w * h;
    let mut i = n;
    while i > 0 {
        i -= 1;
        let v = (px[i] >> 8) & 0xff;
        let base = i << bits;
        let mut k = 0u32;
        while k < (1u32 << bits) {
            let idx = ((v >> (k * per)) & mask) as usize;
            let o = base + k as usize;
            if o < w * h {
                px[o] = if idx < pal_n { pal[idx] } else { 0 };
            }
            k += 1;
        }
    }
}

/// Pick the VP8L payload out of a RIFF container. Lossy VP8 and animations are
/// rejected; unknown chunks are skipped.
fn webp_payload(d: &[u8]) -> Option<&[u8]> {
    if d.len() < 12 || &d[..4] != b"RIFF" || &d[8..12] != b"WEBP" {
        return None;
    }
    let mut p = 12usize;
    while p + 8 <= d.len() {
        let four = &d[p..p + 4];
        let size = le32(d, p + 4) as usize;
        let start = p + 8;
        let end = match start.checked_add(size) {
            Some(v) => v,
            None => return None,
        };
        if end > d.len() {
            return None;
        }
        if four == b"VP8L" {
            return Some(&d[start..end]);
        }
        if four == b"VP8 " || four == b"ANIM" || four == b"ANMF" {
            return None;
        }
        p = end + (size & 1);
    }
    None
}

/// Decode a lossless WebP image.
fn webp_decode(d: &[u8], store: &mut ImageStore) -> Option<u16> {
    let payload = webp_payload(d)?;
    let mut b = VBit::new(payload);
    if b.bits(8)? != 0x2f {
        return None;
    }
    let w = b.bits(14)? as usize + 1;
    let h = b.bits(14)? as usize + 1;
    let _alpha_used = b.bit()?;
    if b.bits(3)? != 0 {
        return None;
    }
    if !dims_ok(w, h) {
        return None;
    }
    // The colour cache is a cross-pixel table for this image only; a previous
    // lossless decode must not leave entries behind for this one.
    {
        let cache = vl_cache();
        let mut k = 0usize;
        while k < cache.len() {
            cache[k] = 0;
            k += 1;
        }
    }
    let mut trs = [VTR_NEW; 8];
    let mut ntr = 0usize;
    let mut cw = w;
    let mut ch = h;
    loop {
        match b.bit()? {
            0 => break,
            _ => {}
        }
        if ntr >= trs.len() {
            return None;
        }
        let kind = b.bits(2)? as u8;
                let mut tr = VTR_NEW;
        tr.kind = kind;
        tr.cw = cw;
        tr.ch = ch;
        match kind {
            0 | 1 => {
                let bits = b.bits(3)? + 2;
                let mw = (cw + (1 << bits) - 1) >> bits;
                let mh = (ch + (1 << bits) - 1) >> bits;
                if mw == 0 || mh == 0 || mw * mh > VP8L_MAP_MAX {
                    return None;
                }
                let scr = vl_scratch();
                if !vl_decode_plain(&mut b, mw, mh, &mut scr[..mw * mh]) {
                    return None;
                }
                if kind == 0 {
                                    let pred = vl_pred();
                    let mut k = 0usize;
                    while k < mw * mh {
                        pred[k] = ((scr[k] >> 8) & 0xff) as u8;
                        k += 1;
                    }
                } else {
                    let cross = vl_cross();
                    let mut k = 0usize;
                    while k < mw * mh {
                        cross[k] = scr[k];
                        k += 1;
                    }
                }
                tr.bits = bits;
            }
            2 => {}
            _ => {
                let n = b.bits(8)? as usize + 1;
                let scr = vl_scratch();
                if !vl_decode_plain(&mut b, n, 1, &mut scr[..n]) {
                    return None;
                }
                let pal = vl_pal();
                let mut prev = 0u32;
                let mut k = 0usize;
                while k < n {
                    let dv = scr[k];
                    let a = ((prev >> 24) + (dv >> 24)) & 0xff;
                    let r = (((prev >> 16) & 0xff) + ((dv >> 16) & 0xff)) & 0xff;
                    let g = (((prev >> 8) & 0xff) + ((dv >> 8) & 0xff)) & 0xff;
                    let bl = ((prev & 0xff) + (dv & 0xff)) & 0xff;
                    prev = (a << 24) | (r << 16) | (g << 8) | bl;
                    pal[k] = prev;
                    k += 1;
                }
                // Entries past the palette count are not part of this stream.
                // Clear them so a later image cannot pick up stale colours.
                while k < pal.len() {
                    pal[k] = 0;
                    k += 1;
                }
                let wbits = if n <= 2 {
                    3
                } else if n <= 4 {
                    2
                } else if n <= 16 {
                    1
                } else {
                    0
                };
                tr.wbits = wbits;
                cw = (cw + (1 << wbits) - 1) >> wbits;
            }
        }
        tr.after = cw;
        trs[ntr] = tr;
        ntr += 1;
    }
        let cache_bits = match b.bit()? {
        0 => 0u32,
        _ => match b.bits(4)? {
            v if v >= 1 && v <= 11 => v,
            _ => return None,
        },
    };
    let mut ngroups = 1usize;
    let mut pb = 0u32;
    let mut mw = 0usize;
    let mut use_ent = false;
    if b.bit()? == 1 {
        pb = b.bits(3)? + 2;
        mw = (cw + (1 << pb) - 1) >> pb;
        let mh = (ch + (1 << pb) - 1) >> pb;
        if mw == 0 || mh == 0 || mw * mh > VP8L_MAP_MAX {
            return None;
        }
                let scr = vl_scratch();
        if !vl_decode_plain(&mut b, mw, mh, &mut scr[..mw * mh]) {
            return None;
        }
        let mut maxg = 0usize;
        let mut k = 0usize;
        while k < mw * mh {
            let gi = ((scr[k] >> 8) & 0xffff) as usize;
            if gi > maxg {
                maxg = gi;
            }
            k += 1;
        }
        ngroups = maxg + 1;
                if ngroups > VP8L_GROUP_MAX {
            return None;
        }
        let ent = vl_ent();
        let mut k = 0usize;
        while k < mw * mh {
            ent[k] = ((scr[k] >> 8) & 0xffff) as u8;
            k += 1;
        }
        use_ent = true;
    }
        let groups = vl_groups();
    let mut gi = 0usize;
    while gi < ngroups {
        if !vl_read_group(&mut b, cache_bits, &mut groups[gi]) {
            return None;
        }
        gi += 1;
    }
    let (id, off) = store.alloc(w as i32, h as i32)?;
    let n = w * h;
    let off = off as usize;
    if off + n > store.px.len() {
        return None;
    }
    let px = &mut store.px[off..off + n];
    let cnt = cw * ch;
    {
        let mh = (ch + (1usize << pb) - 1) >> pb;
        let ent_opt = if use_ent {
            Some((&vl_ent()[..mw * mh], mw, pb))
        } else {
            None
        };
        let groups_slice = &vl_groups()[..ngroups];
        if !vl_data(&mut b, cw, ch, &mut px[..cnt], groups_slice, cache_bits, ent_opt) {
            return None;
        }
    }
    let mut t = ntr;
    while t > 0 {
        t -= 1;
        let tr = trs[t];
        match tr.kind {
            0 => {
                let bits = tr.bits;
                let mw = (tr.cw + (1 << bits) - 1) >> bits;
                vl_inv_pred(px, tr.cw, tr.ch, &vl_pred()[..], mw, bits);
            }
            1 => {
                let bits = tr.bits;
                let mw = (tr.cw + (1 << bits) - 1) >> bits;
                vl_inv_cross(px, tr.cw, tr.ch, &vl_cross()[..], mw, bits);
            }
            2 => vl_inv_subgreen(px, tr.cw * tr.ch),
            _ => {
                // Palette: `tr.cw` is the width before subsampling, `tr.after`
                // the width after it.
                vl_inv_pal(px, tr.cw, tr.after, tr.ch, tr.wbits, 256);
            }
        }
    }
    // The transforms work in the spec's ARGB word order (0xAARRGGBB), but the
    // image store keeps pixels as 0xRRGGBBAA, so rotate every word left by 8
    // bits (BBAA -> RGBA byte order).
    let mut k = 0usize;
    while k < n {
        px[k] = px[k].rotate_left(8);
        k += 1;
    }
    // Lossless WebP decodes into the whole plane because its predictors read
    // neighbours; reduce afterwards, in place, and hand the arena back the
    // pixels the reduced bitmap does not need.
    let (wd, wsw, wsh) = scale_of(w, h);
    if wd > 1 {
        let mut y = 0usize;
        while y < wsh {
            let mut x = 0usize;
            while x < wsw {
                px[y * wsw + x] = px[(y * wd) * w + x * wd];
                x += 1;
            }
            y += 1;
        }
        let sn = wsw * wsh;
        let item = &mut store.items[id as usize];
        item.src_w = wsw as i32;
        item.src_h = wsh as i32;
        item.px = sn as u32;
        store.used = off + sn;
    }
    Some(id)
}

/// Distance code neighbourhood mapping from RFC 9649, Figure 20.
const VL_DXI: [i32; 120] = [
    0, 1, 1, -1, 0, 2, 1, -1, 2, -2, 2, -2,
    0, 3, 1, -1, 3, -3, 2, -2, 3, -3, 0, 4,
    1, -1, 4, -4, 3, -3, 2, -2, 4, -4, 0, 3,
    -3, 4, -4, 5, 1, -1, 5, -5, 2, -2, 5, -5,
    4, -4, 3, -3, 5, -5, 0, 6, 1, -1, 6, -6,
    2, -2, 6, -6, 4, -4, 5, -5, 3, -3, 6, -6,
    0, 7, 1, -1, 5, -5, 7, -7, 4, -4, 6, -6,
    2, -2, 7, -7, 3, -3, 7, -7, 5, -5, 6, -6,
    8, 4, -4, 7, -7, 8, 8, 6, -6, 8, 5, -5,
    7, -7, 8, 6, -6, 7, -7, 8, 7, -7, 8, 8,
];
const VL_DYI: [i32; 120] = [
    1, 0, 1, 1, 2, 0, 2, 2, 1, 1, 2, 2,
    3, 0, 3, 3, 1, 1, 3, 3, 2, 2, 4, 0,
    4, 4, 1, 1, 3, 3, 4, 4, 2, 2, 5, 4,
    4, 3, 3, 0, 5, 5, 1, 1, 5, 5, 2, 2,
    4, 4, 5, 5, 3, 3, 6, 0, 6, 6, 1, 1,
    6, 6, 2, 2, 5, 5, 4, 4, 6, 6, 3, 3,
    7, 0, 7, 7, 5, 5, 1, 1, 6, 6, 4, 4,
    7, 7, 2, 2, 7, 7, 3, 3, 6, 6, 5, 5,
    0, 7, 7, 4, 4, 1, 2, 6, 6, 3, 7, 7,
    5, 5, 4, 7, 7, 6, 6, 5, 7, 7, 6, 7,
];


// ---------------------------------------------------------------------------
// CSS gradient value parsing.
// ---------------------------------------------------------------------------

fn grad_trim(s: &[u8]) -> &[u8] {
    let mut a = 0usize;
    let mut b = s.len();
    while a < b {
        let c = s[a];
        if c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' || c == 12 {
            a += 1;
        } else {
            break;
        }
    }
    while b > a {
        let c = s[b - 1];
        if c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' || c == 12 {
            b -= 1;
        } else {
            break;
        }
    }
    &s[a..b]
}

fn grad_lower(c: u8) -> u8 {
    if c >= b'A' && c <= b'Z' {
        c + 32
    } else {
        c
    }
}

fn grad_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0usize;
    while i < a.len() {
        if grad_lower(a[i]) != grad_lower(b[i]) {
            return false;
        }
        i += 1;
    }
    true
}

fn grad_starts(a: &[u8], b: &[u8]) -> bool {
    a.len() >= b.len() && grad_eq(&a[..b.len()], b)
}

fn grad_find(s: &[u8], c: u8) -> Option<usize> {
    let mut i = 0usize;
    while i < s.len() {
        if s[i] == c {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn grad_rfind(s: &[u8], c: u8) -> Option<usize> {
    let mut i = s.len();
    while i > 0 {
        i -= 1;
        if s[i] == c {
            return Some(i);
        }
    }
    None
}

fn grad_hex_digit(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 255,
    }
}

fn grad_hex_color(h: &[u8]) -> Option<u32> {
    let n = h.len();
    if n != 3 && n != 4 && n != 6 && n != 8 {
        return None;
    }
    let mut v = [0u8; 8];
    let mut i = 0usize;
    while i < n {
        let d = grad_hex_digit(h[i]);
        if d > 15 {
            return None;
        }
        v[i] = d;
        i += 1;
    }
    match n {
        3 => Some(rgba(v[0] * 17, v[1] * 17, v[2] * 17, 255)),
        4 => Some(rgba(v[0] * 17, v[1] * 17, v[2] * 17, v[3] * 17)),
        6 => Some(rgba(v[0] * 16 + v[1], v[2] * 16 + v[3], v[4] * 16 + v[5], 255)),
        _ => Some(rgba(
            v[0] * 16 + v[1],
            v[2] * 16 + v[3],
            v[4] * 16 + v[5],
            v[6] * 16 + v[7],
        )),
    }
}

/// Parse one plain CSS number, optionally with a `%` suffix.
fn grad_num(tok: &[u8]) -> Option<(f32, bool)> {
    let mut i = 0usize;
    let mut neg = false;
    if i < tok.len() && (tok[i] == b'+' || tok[i] == b'-') {
        neg = tok[i] == b'-';
        i += 1;
    }
    let mut v = 0f32;
    let mut any = false;
    let mut frac = 0.1f32;
    let mut dot = false;
    while i < tok.len() {
        let c = tok[i];
        if c >= b'0' && c <= b'9' {
            if dot {
                v += (c - b'0') as f32 * frac;
                frac *= 0.1;
            } else {
                v = v * 10.0 + (c - b'0') as f32;
            }
            any = true;
            i += 1;
        } else if c == b'.' && !dot {
            dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if !any {
        return None;
    }
    let pct = i < tok.len() && tok[i] == b'%';
    Some((if neg { -v } else { v }, pct))
}

fn grad_clip_u8(v: f32) -> u8 {
    if v <= 0.0 {
        0
    } else if v >= 255.0 {
        255
    } else {
        (v + 0.5) as u8
    }
}

fn grad_named(s: &[u8]) -> Option<u32> {
    const NAMES: [(&[u8], u32); 22] = [
        (b"transparent", 0x00000000),
        (b"black", 0x000000ff),
        (b"white", 0xffffffff),
        (b"red", 0xff0000ff),
        (b"green", 0x008000ff),
        (b"blue", 0x0000ffff),
        (b"gray", 0x808080ff),
        (b"grey", 0x808080ff),
        (b"silver", 0xc0c0c0ff),
        (b"maroon", 0x800000ff),
        (b"olive", 0x808000ff),
        (b"lime", 0x00ff00ff),
        (b"aqua", 0x00ffffff),
        (b"cyan", 0x00ffffff),
        (b"teal", 0x008080ff),
        (b"navy", 0x000080ff),
        (b"fuchsia", 0xff00ffff),
        (b"magenta", 0xff00ffff),
        (b"purple", 0x800080ff),
        (b"yellow", 0xffff00ff),
        (b"orange", 0xffa500ff),
        (b"darkgray", 0xa9a9a9ff),
    ];
    let mut i = 0usize;
    while i < NAMES.len() {
        if grad_eq(s, NAMES[i].0) {
            return Some(NAMES[i].1);
        }
        i += 1;
    }
    None
}

fn grad_rgb_color(s: &[u8]) -> Option<u32> {
    let open = grad_find(s, b'(')?;
    let close = grad_rfind(s, b')')?;
    if close <= open {
        return None;
    }
    let inner = &s[open + 1..close];
    let mut vals = [0f32; 4];
    let mut n = 0usize;
    let mut i = 0usize;
    while i < inner.len() && n < 4 {
        while i < inner.len() {
            let c = inner[i];
            if c == b',' || c == b' ' || c == b'\t' || c == b'/' {
                i += 1;
            } else {
                break;
            }
        }
        if i >= inner.len() {
            break;
        }
        let start = i;
        while i < inner.len() {
            let c = inner[i];
            if c == b',' || c == b' ' || c == b'\t' || c == b'/' {
                break;
            }
            i += 1;
        }
        let tok = &inner[start..i];
        if tok.is_empty() {
            i += 1;
            continue;
        }
        let (num, pct) = grad_num(tok)?;
        if n < 3 {
            vals[n] = if pct { num * 255.0 / 100.0 } else { num };
        } else {
            vals[n] = if pct { num / 100.0 } else { num };
        }
        n += 1;
    }
    if n < 3 {
        return None;
    }
    let a = if n >= 4 {
        if vals[3] <= 1.0 {
            vals[3] * 255.0
        } else {
            vals[3]
        }
    } else {
        255.0
    };
    Some(rgba(
        grad_clip_u8(vals[0]),
        grad_clip_u8(vals[1]),
        grad_clip_u8(vals[2]),
        grad_clip_u8(a),
    ))
}

fn grad_color(s: &[u8]) -> Option<u32> {
    let s = grad_trim(s);
    if s.is_empty() {
        return None;
    }
    if s[0] == b'#' {
        return grad_hex_color(&s[1..]);
    }
    if grad_starts(s, b"rgb(") || grad_starts(s, b"rgba(") || grad_starts(s, b"hsl(") {
        if grad_starts(s, b"hsl(") {
            return None;
        }
        return grad_rgb_color(s);
    }
    grad_named(s)
}

/// Parse the first `<number>deg` / `to <side>` direction of a linear gradient.
fn grad_linear_angle(part: &[u8]) -> Option<f32> {
    let p = grad_trim(part);
    if grad_starts(p, b"to") {
        let tail = grad_trim(&p[2..]);
        let mut horizontal = 0i32;
        let mut vertical = 0i32;
        let mut i = 0usize;
        while i < tail.len() {
            while i < tail.len() && (tail[i] == b' ' || tail[i] == b'\t') {
                i += 1;
            }
            let st = i;
            while i < tail.len() && tail[i] != b' ' && tail[i] != b'\t' {
                i += 1;
            }
            let w = &tail[st..i];
            if grad_eq(w, b"left") {
                horizontal = -1;
            } else if grad_eq(w, b"right") {
                horizontal = 1;
            } else if grad_eq(w, b"top") {
                vertical = -1;
            } else if grad_eq(w, b"bottom") {
                vertical = 1;
            } else {
                return None;
            }
        }
        // 0deg points up; CSS measures clockwise from up.
        let mut deg = 180.0f32;
        if horizontal == 0 && vertical < 0 {
            deg = 0.0;
        } else if horizontal == 0 && vertical > 0 {
            deg = 180.0;
        } else if horizontal > 0 && vertical == 0 {
            deg = 90.0;
        } else if horizontal < 0 && vertical == 0 {
            deg = 270.0;
        } else if horizontal > 0 && vertical < 0 {
            deg = 45.0;
        } else if horizontal > 0 && vertical > 0 {
            deg = 135.0;
        } else if horizontal < 0 && vertical > 0 {
            deg = 225.0;
        } else if horizontal < 0 && vertical < 0 {
            deg = 315.0;
        }
        return Some(deg);
    }
    if p.len() >= 3 && grad_eq(&p[p.len() - 3..], b"deg") {
        let (n, _) = grad_num(&p[..p.len() - 3])?;
        return Some(n);
    }
    None
}

/// Split `args` on top-level commas, filling (start, len) pairs.
fn grad_split_commas(args: &[u8], starts: &mut [usize], lens: &mut [usize], cap: usize) -> usize {
    let mut n = 0usize;
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut i = 0usize;
    while i <= args.len() {
        let c = if i < args.len() { args[i] } else { b',' };
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            if depth > 0 {
                depth -= 1;
            }
        } else if c == b',' && depth == 0 {
            if n < cap {
                starts[n] = start;
                lens[n] = i - start;
                n += 1;
            }
            start = i + 1;
        }
        i += 1;
    }
    n
}

/// Split a single gradient argument on top-level spaces (colour function
/// tokens such as `rgb(1, 2, 3)` stay in one piece).
fn grad_split_spaces(part: &[u8], starts: &mut [usize], lens: &mut [usize], cap: usize) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < part.len() {
        while i < part.len() {
            let c = part[i];
            if c == b' ' || c == b'\t' {
                i += 1;
            } else {
                break;
            }
        }
        if i >= part.len() {
            break;
        }
        let start = i;
        while i < part.len() {
            let c = part[i];
            if c == b'(' {
                depth += 1;
            } else if c == b')' {
                if depth > 0 {
                    depth -= 1;
                }
            } else if (c == b' ' || c == b'\t') && depth == 0 {
                break;
            }
            i += 1;
        }
        if n < cap {
            starts[n] = start;
            lens[n] = i - start;
            n += 1;
        }
        while i < part.len() && (part[i] == b' ' || part[i] == b'\t') {
            i += 1;
        }
    }
    n
}

/// Parse a CSS `linear-gradient()` / `radial-gradient()` value for a box of
/// `w` x `h` pixels. Unsupported syntax (colour hints, conic gradients, hsl
/// colours, two-position stops) makes this return false so callers can fall
/// back to the flat background colour.
pub fn css_gradient(text: &[u8], w: usize, h: usize, spec: &mut GradSpec) -> bool {
    if w == 0 || h == 0 {
        return false;
    }
    let t = grad_trim(text);
    let open = match grad_find(t, b'(') {
        Some(p) => p,
        None => return false,
    };
    let name = grad_trim(&t[..open]);
    let kind: u8;
    let mut repeating = false;
    if grad_eq(name, b"linear-gradient") {
        kind = 0;
    } else if grad_eq(name, b"repeating-linear-gradient") {
        kind = 0;
        repeating = true;
    } else if grad_eq(name, b"radial-gradient") {
        kind = 1;
    } else if grad_eq(name, b"repeating-radial-gradient") {
        kind = 1;
        repeating = true;
    } else {
        return false;
    }
    // Find the matching close paren.
    let mut depth = 0i32;
    let mut close = t.len();
    let mut i = open;
    while i < t.len() {
        if t[i] == b'(' {
            depth += 1;
        } else if t[i] == b')' {
            depth -= 1;
            if depth == 0 {
                close = i;
                break;
            }
        }
        i += 1;
    }
    if close <= open + 1 {
        return false;
    }
    let args = &t[open + 1..close];
    let mut starts = [0usize; 16];
    let mut lens = [0usize; 16];
    let np = grad_split_commas(args, &mut starts, &mut lens, 16);
    if np == 0 {
        return false;
    }

    let mut out = GRAD_EMPTY;
    let mut first_stop = 0usize;
    let wf = w as f32;
    let hf = h as f32;

    if kind == 0 {
        let p0 = grad_trim(&args[starts[0]..starts[0] + lens[0]]);
        if grad_color(p0).is_none() {
            let deg = match grad_linear_angle(p0) {
                Some(d) => d,
                None => return false,
            };
            let ang = deg * GRAD_PI / 180.0;
            let sa = grad_sin(ang);
            let ca = grad_cos(ang);
            let len = grad_abs(wf * sa) + grad_abs(hf * ca);
            let dx = sa;
            let dy = -ca;
            out.kind = 0;
            out.x1 = wf * 0.5 - dx * len * 0.5;
            out.y1 = hf * 0.5 - dy * len * 0.5;
            out.x2 = wf * 0.5 + dx * len * 0.5;
            out.y2 = hf * 0.5 + dy * len * 0.5;
            first_stop = 1;
        } else {
            out.kind = 0;
            out.x1 = 0.0;
            out.y1 = hf * 0.5;
            out.x2 = wf;
            out.y2 = hf * 0.5;
        }
    } else {
        out.kind = 1;
        let mut cx = wf * 0.5;
        let mut cy = hf * 0.5;
        let mut rad: f32 = -1.0;
        let p0 = grad_trim(&args[starts[0]..starts[0] + lens[0]]);
        if grad_color(p0).is_none() {
            let low = p0;
            // Optional shape/size words before `at <position>`.
            let at = grad_find_lower(low, b"at");
            let head = match at {
                Some(a) => grad_trim(&low[..a]),
                None => low,
            };
            let mut hs = [0usize; 6];
            let mut hl = [0usize; 6];
            let hn = grad_split_spaces(head, &mut hs, &mut hl, 6);
            let mut k = 0usize;
            while k < hn {
                let wd = &head[hs[k]..hs[k] + hl[k]];
                if grad_eq(wd, b"closest-side") {
                    let dx = if cx < wf - cx { cx } else { wf - cx };
                    let dy = if cy < hf - cy { cy } else { hf - cy };
                    rad = if dx < dy { dx } else { dy };
                } else if grad_eq(wd, b"farthest-corner") {
                    let dx = if cx < wf - cx { wf - cx } else { cx };
                    let dy = if cy < hf - cy { hf - cy } else { cy };
                    rad = grad_sqrt(dx * dx + dy * dy);
                } else if grad_eq(wd, b"closest-corner") {
                    let dx = if cx < wf - cx { cx } else { wf - cx };
                    let dy = if cy < hf - cy { cy } else { hf - cy };
                    rad = grad_sqrt(dx * dx + dy * dy);
                } else if wd.len() > 0 {
                    if let Some((n, pct)) = grad_num(wd) {
                        rad = if pct { n * 0.01 * grad_sqrt(wf * wf + hf * hf) * 0.5 } else { n };
                    }
                }
                k += 1;
            }
            if let Some(a) = at {
                let pos = grad_trim(&low[a + 2..]);
                let mut px = [0usize; 2];
                let mut pl = [0usize; 2];
                let pn = grad_split_spaces(pos, &mut px, &mut pl, 2);
                if pn >= 1 {
                    cx = grad_pos_value(&pos[px[0]..px[0] + pl[0]], wf, 0.5);
                }
                if pn >= 2 {
                    cy = grad_pos_value(&pos[px[1]..px[1] + pl[1]], hf, 0.5);
                }
            }
            if rad <= 0.0 {
                let dx = if cx < wf - cx { wf - cx } else { cx };
                let dy = if cy < hf - cy { hf - cy } else { cy };
                rad = grad_sqrt(dx * dx + dy * dy);
            }
            first_stop = 1;
        } else {
            let half = grad_sqrt(wf * wf + hf * hf) * 0.5;
            rad = half;
        }
        out.cx = cx;
        out.cy = cy;
        out.rx = rad;
        out.ry = rad;
    }
    let ramp_len = if kind == 0 {
        let dx = out.x2 - out.x1;
        let dy = out.y2 - out.y1;
        grad_sqrt(dx * dx + dy * dy)
    } else {
        out.rx
    };
    if !(ramp_len > 0.0) {
        return false;
    }

    let mut cols = [0u32; GRAD_MAX_STOPS];
    let mut pos = [0f32; GRAD_MAX_STOPS];
    let mut has = [false; GRAD_MAX_STOPS];
    let mut ns = 0usize;
    let mut pi = first_stop;
    while pi < np && ns < GRAD_MAX_STOPS {
        let part = &args[starts[pi]..starts[pi] + lens[pi]];
        let mut ts = [0usize; 4];
        let mut tl = [0usize; 4];
        let tn = grad_split_spaces(part, &mut ts, &mut tl, 4);
        if tn == 0 {
            return false;
        }
        let col = match grad_color(&part[ts[0]..ts[0] + tl[0]]) {
            Some(c) => c,
            None => return false,
        };
        cols[ns] = col;
        if tn >= 2 {
            let pv = &part[ts[1]..ts[1] + tl[1]];
            if let Some((n, pct)) = grad_num(pv) {
                pos[ns] = if pct { n * 0.01 } else { n / ramp_len };
                has[ns] = true;
            } else {
                return false;
            }
        }
        ns += 1;
        pi += 1;
    }
    if ns == 0 {
        return false;
    }
    if ns == 1 {
        out.add_stop(0.0, cols[0]);
        out.add_stop(1.0, cols[0]);
        *spec = out;
        return true;
    }
    if !has[0] {
        pos[0] = 0.0;
    }
    if !has[ns - 1] {
        pos[ns - 1] = 1.0;
    }
    let mut i2 = 0usize;
    while i2 < ns {
        if !has[i2] {
            let mut k = i2;
            while k < ns && !has[k] {
                k += 1;
            }
            let a = if i2 == 0 { 0.0 } else { pos[i2 - 1] };
            let b = if k < ns { pos[k] } else { 1.0 };
            let steps = (k - i2 + 1) as f32;
            let mut m = i2;
            while m < k {
                pos[m] = a + (b - a) * ((m - i2 + 1) as f32) / steps;
                has[m] = true;
                m += 1;
            }
            i2 = k;
        } else {
            i2 += 1;
        }
    }
    let mut prev = 0.0f32;
    let mut j = 0usize;
    while j < ns {
        if pos[j] < prev {
            pos[j] = prev;
        }
        prev = pos[j];
        j += 1;
    }
    if repeating && pos[ns - 1] > 0.01 {
        out.period = pos[ns - 1];
    }
    let mut j2 = 0usize;
    while j2 < ns {
        out.add_stop(pos[j2], cols[j2]);
        j2 += 1;
    }
    *spec = out;
    true
}

fn grad_find_lower(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let mut i = 0usize;
    while i + needle.len() <= hay.len() {
        if grad_eq(&hay[i..i + needle.len()], needle) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Resolve one `background-position` component (`px`, `%`, or a side keyword).
fn grad_pos_value(tok: &[u8], limit: f32, def: f32) -> f32 {
    let t = grad_trim(tok);
    if grad_eq(t, b"left") || grad_eq(t, b"top") {
        return 0.0;
    }
    if grad_eq(t, b"right") || grad_eq(t, b"bottom") {
        return limit;
    }
    if grad_eq(t, b"center") {
        return limit * 0.5;
    }
    if let Some((n, pct)) = grad_num(t) {
        return if pct { n * 0.01 * limit } else { n };
    }
    def
}


// ---------------------------------------------------------------
// ICO / CUR: a directory of BMP or PNG payloads.
// ---------------------------------------------------------------

/// One directory entry, in source order, with the payload already validated.
struct IconEntry {
    off: usize,
    len: usize,
    w: usize,
    h: usize,
    bpp: u16,
}

fn ico_decode(d: &[u8], store: &mut ImageStore) -> Option<u16> {
    if d.len() < 6 {
        return None;
    }
    let kind = le16(d, 2);
    if kind != 1 && kind != 2 {
        return None;
    }
    let count = le16(d, 4) as usize;
    if count == 0 || count > 64 {
        return None;
    }
    let mut best: Option<IconEntry> = None;
    let mut i = 0usize;
    while i < count {
        let at = 6 + i * 16;
        if at + 16 > d.len() {
            return None;
        }
        let w = match d[at] {
            0 => 256,
            v => v as usize,
        };
        let h = match d[at + 1] {
            0 => 256,
            v => v as usize,
        };
        let bpp = le16(d, at + 6);
        let len = le32(d, at + 8) as usize;
        let off = le32(d, at + 12) as usize;
        i += 1;
        if w == 0 || h == 0 || w > 256 || h > 256 || len == 0 {
            continue;
        }
        if off >= d.len() || off + len > d.len() {
            continue;
        }
        let better = match &best {
            None => true,
            Some(b) => {
                w * h > b.w * b.h || (w * h == b.w * b.h && bpp > b.bpp)
            }
        };
        if better {
            best = Some(IconEntry { off, len, w, h, bpp });
        }
    }
    let e = best?;
    let payload = &d[e.off..e.off + e.len];
    if payload.len() >= 8 && &payload[..8] == b"\x89PNG\r\n\x1a\n" {
        // Vista-style PNG entry: decode it like any other PNG. Its own IHDR
        // carries the real size, which may differ from the directory entry on
        // purpose for 256 px icons.
        return png_decode(payload, store);
    }
    ico_dib(payload, e.w, e.h, store)
}

/// Decode one DIB payload (a BMP without the 14-byte file header).
fn ico_dib(p: &[u8], w: usize, h: usize, store: &mut ImageStore) -> Option<u16> {
    if p.len() < 44 {
        return None;
    }
    let hdr = le32(p, 0) as usize;
    if hdr < 40 || hdr > p.len() {
        return None;
    }
    let bpp = le16(p, 14);
    let compression = le32(p, 16);
    if compression != 0 {
        return None; // BI_RGB only, no RLE / bitfields
    }
    let bih = le32(p, 8) as usize;
    if bih != 2 * h && bih != h {
        return None;
    }
    let clr_used = le32(p, 32) as usize;
    let mut pal = [0u32; 256];
    let mut pal_n = 0usize;
    if bpp <= 8 {
        pal_n = if clr_used == 0 { 1usize << bpp } else { clr_used };
        if pal_n == 0 || pal_n > 256 || hdr + pal_n * 4 > p.len() {
            return None;
        }
        let mut i = 0usize;
        while i < pal_n {
            let b = hdr + i * 4;
            pal[i] = rgba(p[b + 2], p[b + 1], p[b], 255);
            i += 1;
        }
    } else if bpp != 24 && bpp != 32 {
        return None;
    }
    let stride = ((w * bpp as usize / 8) + 3) & !3;
    let px_off = hdr + pal_n * 4;
    let xor_bytes = stride.checked_mul(h)?;
    if px_off + xor_bytes > p.len() {
        return None;
    }
    let mask_stride = ((w + 31) / 32) * 4;
    let mask_off = px_off + xor_bytes;
    let has_mask = mask_stride
        .checked_mul(h)
        .map_or(false, |n| mask_off + n <= p.len());
    // A 32 bpp icon whose alpha plane is entirely zero is opaque: many old
    // editors wrote BGR0 there and the icon must not vanish.
    let mut opaque = true;
    if bpp == 32 {
        let mut k = 0usize;
        while k < w * h {
            let row = px_off + (h - 1 - (k / w)) * stride;
            if p[row + (k % w) * 4 + 3] != 0 {
                opaque = false;
                break;
            }
            k += 1;
        }
    }
    let (d, sw, sh) = scale_of(w, h);
    let (id, off) = store.alloc_scaled(w as i32, h as i32, sw as i32, sh as i32)?;
    let n = sw * sh;
    let off = off as usize;
    if off + n > store.px.len() {
        return None;
    }
    let mut y = 0usize;
    while y < sh {
        let sy = y * d;
        let row = px_off + (h - 1 - sy) * stride;
        let mrow = mask_off + (h - 1 - sy) * mask_stride;
        let mut x = 0usize;
        while x < sw {
            let sx = x * d;
            let mut c = match bpp {
                32 => {
                    let q = row + sx * 4;
                    let a = if opaque { 255 } else { p[q + 3] };
                    rgba(p[q + 2], p[q + 1], p[q], a)
                }
                24 => {
                    let q = row + sx * 3;
                    rgba(p[q + 2], p[q + 1], p[q], 255)
                }
                8 => pal[(p[row + sx] as usize).min(255)],
                4 => {
                    let q = row + sx / 2;
                    let v = if sx & 1 == 0 { p[q] >> 4 } else { p[q] & 0x0f };
                    pal[v as usize]
                }
                _ => {
                    let q = row + sx / 8;
                    let v = (p[q] >> (7 - (sx & 7))) & 1;
                    pal[v as usize]
                }
            };
            // The AND mask says "transparent" with a 1 bit. Colour entries
            // keep their own alpha when the mask is absent.
            if has_mask && bpp <= 24 {
                let v = (p[mrow + sx / 8] >> (7 - (sx & 7))) & 1;
                if v != 0 {
                    c &= 0x00ff_ffff;
                }
            }
            store.px[off + y * sw + x] = c;
            x += 1;
        }
        y += 1;
    }
    Some(id)
}

// ---------------------------------------------------------------
// `<img srcset>` / `sizes` candidate selection.
//
// The engine hands in the attribute bytes, the laid-out box width in CSS px
// and the viewport width (everything assumes DPR 1). The chosen URL is
// copied into `out` so the caller can resolve it without allocating.
// ---------------------------------------------------------------

/// Result of `pick_srcset`: length of the URL copied into the caller's
/// buffer and the width descriptor that was picked (0 when the candidate had
/// only an `x` descriptor and no `sizes` hint).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SrcPick {
    pub len: usize,
    pub width: u32,
}

fn ss_ws(c: u8) -> bool {
    c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' || c == 0x0c
}

/// Parse `[0-9]+(\.[0-9]+)?` at `p`.
fn ss_number(t: &[u8], p: usize) -> Option<(u32, usize)> {
    let mut i = p;
    let mut whole: u32 = 0;
    let mut any = false;
    while i < t.len() && t[i].is_ascii_digit() {
        whole = whole.saturating_mul(10).saturating_add((t[i] - b'0') as u32);
        any = true;
        i += 1;
    }
    if !any {
        return None;
    }
    if i < t.len() && t[i] == b'.' {
        i += 1;
        let mut frac: u32 = 0;
        let mut scale = 1u32;
        while i < t.len() && t[i].is_ascii_digit() {
            if scale <= 1000 {
                frac = frac * 10 + (t[i] - b'0') as u32;
                scale *= 10;
            }
            i += 1;
        }
        if scale > 1 {
            whole = whole.saturating_add(frac / scale);
        }
    }
    Some((whole, i))
}

/// Length token: `Npx` or `Nvw` (`N` may be fractional).
fn ss_length(t: &[u8], p: usize, viewport_w: u32) -> Option<(u32, usize)> {
    let (n, i) = ss_number(t, p)?;
    if i + 2 <= t.len() {
        let unit = &t[i..i + 2];
        if unit.eq_ignore_ascii_case(b"vw") {
            return Some(((n as u64 * viewport_w as u64 / 100) as u32, i + 2));
        }
        if unit.eq_ignore_ascii_case(b"px") {
            return Some((n, i + 2));
        }
    }
    None
}

/// Media condition support for `sizes`: an empty entry, `all`, and the
/// `(min-width: Npx)` / `(max-width: Npx)` / `(width)` forms. Anything else
/// (orientation, resolution, `and` chains) does not match.
fn ss_media(t: &[u8], viewport_w: u32) -> bool {
    // A `sizes` entry without a condition ("50vw") reaches us as whitespace.
    if t.iter().all(|&c| ss_ws(c)) {
        return true;
    }
    let mut i = 0usize;
    let mut saw_any = false;
    while i < t.len() {
        if t[i] != b'(' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < t.len() && t[j] != b')' {
            j += 1;
        }
        if j >= t.len() {
            return false;
        }
        let inner = &t[i + 1..j];
        i = j + 1;
        saw_any = true;
        let mut p = 0usize;
        while p < inner.len() && ss_ws(inner[p]) {
            p += 1;
        }
        let n0 = p;
        while p < inner.len() && (inner[p] == b'-' || inner[p].is_ascii_alphanumeric()) {
            p += 1;
        }
        let name = &inner[n0..p];
        while p < inner.len() && ss_ws(inner[p]) {
            p += 1;
        }
        let ok = if p < inner.len() && inner[p] == b':' {
            p += 1;
            while p < inner.len() && ss_ws(inner[p]) {
                p += 1;
            }
            match ss_length(inner, p, viewport_w) {
                Some((v, _)) => {
                    if name.eq_ignore_ascii_case(b"min-width") {
                        viewport_w >= v
                    } else if name.eq_ignore_ascii_case(b"max-width") {
                        viewport_w <= v
                    } else {
                        false
                    }
                }
                None => false,
            }
        } else {
            name.eq_ignore_ascii_case(b"width")
        };
        if !ok {
            return false;
        }
    }
    saw_any || t.is_empty()
}

/// Effective width requested by a `sizes` attribute, or 0 when there is no
/// usable hint.
pub fn sizes_width(sizes: &[u8], viewport_w: u32) -> u32 {
    let mut i = 0usize;
    let mut best = 0u32;
    while i < sizes.len() {
        // One comma-separated entry.
        let start = i;
        let mut depth = 0i32;
        while i < sizes.len() {
            let c = sizes[i];
            if c == b'(' {
                depth += 1;
            } else if c == b')' && depth > 0 {
                depth -= 1;
            } else if c == b',' && depth == 0 {
                break;
            }
            i += 1;
        }
        let entry = &sizes[start..i];
        if i < sizes.len() {
            i += 1;
        }
        // The value is the last length token in the entry.
        let mut v = 0u32;
        let mut p = 0usize;
        while p < entry.len() {
            if entry[p].is_ascii_digit() {
                if let Some((n, q)) = ss_length(entry, p, viewport_w) {
                    v = n;
                    p = q;
                    continue;
                }
            }
            p += 1;
        }
        if v == 0 {
            continue;
        }
        // Everything before the last token is the media condition; strip the
        // token itself by checking the condition on the entry head.
        let mut end = entry.len();
        while end > 0 && ss_ws(entry[end - 1]) {
            end -= 1;
        }
        let mut tok = end;
        while tok > 0 && !ss_ws(entry[tok - 1]) {
            tok -= 1;
        }
        let cond = &entry[..tok];
        if ss_media(cond, viewport_w) {
            best = v;
            break;
        }
    }
    best
}

/// Host-harness entry point for `pick_srcset` (`tools/host/harness_srcset.c`).
/// Returns the chosen width descriptor, or -1 when no candidate was found or
/// the buffer is too small. The C side passes raw attribute bytes.
///
/// # Safety
/// The pointers must be valid for the given lengths; `out` is written with at
/// most `out_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn kimi_test_srcset(
    srcset: *const u8,
    srcset_len: usize,
    sizes: *const u8,
    sizes_len: usize,
    box_w: u32,
    viewport_w: u32,
    out: *mut u8,
    out_len: usize,
) -> i32 {
    if srcset.is_null() || sizes.is_null() || out.is_null() {
        return -1;
    }
    let ss = core::slice::from_raw_parts(srcset, srcset_len);
    let sz = core::slice::from_raw_parts(sizes, sizes_len);
    let dst = core::slice::from_raw_parts_mut(out, out_len);
    match pick_srcset(ss, sz, box_w, viewport_w, dst) {
        Some(p) => p.width as i32,
        None => -1,
    }
}

/// Pick a `srcset` candidate for a box of `box_w` CSS px on a viewport of
/// `viewport_w` CSS px (DPR 1, which is what the engine renders).
///
/// Rules, in order: candidates with a `w` descriptor get that width; an `x`
/// descriptor means `box_w * x`; no descriptor means `box_w`. The target is
/// the `sizes` width (or `box_w`): the smallest candidate at least that wide
/// wins, and when none is that wide the widest one is used. Ties keep the
/// first candidate, as browsers do.
pub fn pick_srcset(
    srcset: &[u8],
    sizes: &[u8],
    box_w: u32,
    viewport_w: u32,
    out: &mut [u8],
) -> Option<SrcPick> {
    let target = {
        let s = sizes_width(sizes, viewport_w);
        if s != 0 {
            s
        } else {
            box_w.max(1)
        }
    };
    // Candidate table. 32 entries is well past every real-world srcset and
    // keeps the function allocation free.
    let mut offs = [0u32; 32];
    let mut lens = [0u32; 32];
    let mut width = [0u32; 32];
    let mut n = 0usize;
    let mut i = 0usize;
    while i < srcset.len() && n < 32 {
        while i < srcset.len() && (ss_ws(srcset[i]) || srcset[i] == b',') {
            i += 1;
        }
        if i >= srcset.len() {
            break;
        }
        let start = i;
        while i < srcset.len() && !ss_ws(srcset[i]) {
            i += 1;
        }
        let mut end = i;
        // A URL may be immediately followed by a comma instead of a space.
        while end > start && srcset[end - 1] == b',' {
            end -= 1;
        }
        if end > start {
            let mut w = box_w.max(1);
            let mut has_w = false;
            while i < srcset.len() && srcset[i] != b',' {
                while i < srcset.len() && ss_ws(srcset[i]) {
                    i += 1;
                }
                if i >= srcset.len() || srcset[i] == b',' {
                    break;
                }
                let tok = i;
                while i < srcset.len() && !ss_ws(srcset[i]) && srcset[i] != b',' {
                    i += 1;
                }
                let d = &srcset[tok..i];
                if let Some((num, at)) = ss_number(d, 0) {
                    if at + 1 <= d.len() {
                        match d[at] | 0x20 {
                            b'w' => {
                                w = num.max(1);
                                has_w = true;
                            }
                            b'x' => {
                                w = box_w.saturating_mul(num.max(1)).max(1);
                                has_w = true;
                            }
                            _ => {}
                        }
                    }
                }
            }
            let _ = has_w;
            offs[n] = start as u32;
            lens[n] = (end - start) as u32;
            width[n] = w;
            n += 1;
        }
        if i < srcset.len() && srcset[i] == b',' {
            i += 1;
        }
    }
    if n == 0 {
        return None;
    }
    let mut best = 0usize;
    let mut best_w = u32::MAX;
    let mut any_cover = false;
    let mut k = 0usize;
    while k < n {
        if width[k] >= target && width[k] < best_w {
            best_w = width[k];
            best = k;
            any_cover = true;
        }
        k += 1;
    }
    if !any_cover {
        best = 0;
        let mut k = 0usize;
        while k < n {
            if width[k] > width[best] {
                best = k;
            }
            k += 1;
        }
    }
    let len = lens[best] as usize;
    if len > out.len() {
        return None;
    }
    out[..len].copy_from_slice(&srcset[offs[best] as usize..offs[best] as usize + len]);
    Some(SrcPick {
        len,
        width: width[best],
    })
}

/// Decode `data` and box-downsample it into `out` (`ow` x `oh`, row-major,
/// `0xRRGGBBAA`), in one call.
///
/// Callers outside `web` (the Avatars tab's thumbnail ring) need the pixels but
/// not the arena, and the arena holds one decoded page image at a time anyway,
/// so this keeps `ImageStore`'s fields private and always leaves the store
/// empty on the way out. Returns false when the bytes are not an image this
/// decoder supports, or when the decoded bitmap is too broken to carry an
/// offset.
pub fn decode_downsampled(
    data: &[u8],
    store: &mut ImageStore,
    out: &mut [u32],
    ow: usize,
    oh: usize,
) -> bool {
    if ow == 0 || oh == 0 || out.len() < ow * oh {
        return false;
    }
    store.clear();
    let id = match decode(data, store) {
        Some(v) => v,
        None => {
            store.clear();
            return false;
        }
    };
    // Copy the geometry out so the immutable borrow of the arena below does not
    // conflict with the mutable `out`.
    let (sw, sh, off) = match store.get(id) {
        Some(i) => (i.src_w.max(1) as usize, i.src_h.max(1) as usize, i.off as usize),
        None => {
            store.clear();
            return false;
        }
    };
    let n = match sw.checked_mul(sh) {
        Some(n) => n,
        None => {
            store.clear();
            return false;
        }
    };
    if off >= store.px.len() || n > store.px.len() - off {
        store.clear();
        return false;
    }
    let src = &store.px[off..off + n];
    for oy in 0..oh {
        let y0 = oy * sh / oh;
        let y1 = (((oy + 1) * sh + oh - 1) / oh).max(y0 + 1).min(sh);
        for ox in 0..ow {
            let x0 = ox * sw / ow;
            let x1 = (((ox + 1) * sw + ow - 1) / ow).max(x0 + 1).min(sw);
            let (mut r, mut g, mut b, mut a, mut c) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for y in y0..y1 {
                let row = y * sw;
                for x in x0..x1 {
                    let p = src[row + x];
                    r += (p >> 24) & 0xFF;
                    g += (p >> 16) & 0xFF;
                    b += (p >> 8) & 0xFF;
                    a += p & 0xFF;
                    c += 1;
                }
            }
            if c == 0 {
                continue;
            }
            out[oy * ow + ox] = ((r / c) << 24) | ((g / c) << 16) | ((b / c) << 8) | (a / c);
        }
    }
    store.clear();
    true
}
