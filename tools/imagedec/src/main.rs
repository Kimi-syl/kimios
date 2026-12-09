//! Stand-alone validation harness for the browser image decoders.
//!
//! The real decoder lives at user/kimi-gui/src/web/image.rs and is compiled
//! here through a faithful shim of the `web` module (`ImageStore`, `Image`,
//! `Str`, `MAX_IMAGES`, `MAX_IMG_PX`) so no_std/allocator-free constraints of
//! the shipped file can be tested on the host.
//!
//! Usage:  cargo run --release [-- <filters-dir>]
//! Exits non-zero on any mismatch.

use std::fs;
use std::process::ExitCode;

mod expected;

#[allow(dead_code)]
#[path = "../../../user/kimi-gui/src/font_data.rs"]
mod font_data;

/// The harness has no font store: SVG text falls back to the built-in atlas.
#[allow(dead_code)]
mod font_store {
    use crate::font_data::Font;

    pub fn font() -> Option<&'static Font> {
        None
    }

    pub fn cjk() -> Option<&'static Font> {
        None
    }
}

#[allow(dead_code)]
mod web {
    pub const MAX_IMAGES: usize = 24;
    // Mirrors `web/mod.rs` (`MAX_IMG_PX = 4 * 1024 * 1024` since 89049c9).
    // Keep it in step: `image.rs` derives `IMG_ONE_CAP` from this, so a
    // fixture decodes at the reduction the shipped library would pick.
    pub const MAX_IMG_PX: usize = 4 * 1024 * 1024;

    #[derive(Clone, Copy)]
    pub struct Str {
        pub off: u32,
        pub len: u32,
    }

    impl Str {
        pub const EMPTY: Str = Str { off: 0, len: 0 };
    }

    #[derive(Clone, Copy)]
    pub struct Image {
        pub key: Str,
        pub w: i32,
        pub h: i32,
        pub src_w: i32,
        pub src_h: i32,
        pub off: u32,
        pub px: u32,
    }

    impl Image {
        pub const EMPTY: Image = Image {
            key: Str::EMPTY,
            w: 0,
            h: 0,
            src_w: 0,
            src_h: 0,
            off: 0,
            px: 0,
        };
    }

    /// Mirrors `web::mod.rs`: one fixed pixel arena, bump allocation, same
    /// failure rules. Rejection happens before any decode work.
    pub struct ImageStore {
        pub items: [Image; MAX_IMAGES],
        pub count: usize,
        pub px: [u32; MAX_IMG_PX],
        pub used: usize,
    }

    impl ImageStore {
        pub fn new() -> Self {
            ImageStore {
                items: [Image::EMPTY; MAX_IMAGES],
                count: 0,
                px: [0u32; MAX_IMG_PX],
                used: 0,
            }
        }

        pub fn get(&self, id: u16) -> Option<&Image> {
            if (id as usize) < self.count {
                Some(&self.items[id as usize])
            } else {
                None
            }
        }

        pub fn alloc(&mut self, w: i32, h: i32) -> Option<(u16, u32)> {
            self.alloc_scaled(w, h, w, h)
        }

        /// `w/h` are the intrinsic (layout) size, `sw/sh` the decoded bitmap.
        pub fn alloc_scaled(&mut self, w: i32, h: i32, sw: i32, sh: i32) -> Option<(u16, u32)> {
            if w <= 0 || h <= 0 || sw <= 0 || sh <= 0 {
                return None;
            }
            let n = (sw as usize).checked_mul(sh as usize)?;
            if n == 0 || self.used + n > MAX_IMG_PX || self.count >= MAX_IMAGES {
                return None;
            }
            let off = self.used as u32;
            self.used += n;
            let id = self.count as u16;
            self.count += 1;
            self.items[id as usize] = Image {
                key: Str::EMPTY,
                w,
                h,
                src_w: sw,
                src_h: sh,
                off,
                px: n as u32,
            };
            Some((id, off))
        }
    }

    #[path = "../../../../user/kimi-gui/src/web/image.rs"]
    pub mod image;
}

use web::image::{decode, decode_tinted, format, Format};
use web::ImageStore;

const FNV_OFFSET: u64 = 1469598103934665603;
const FNV_PRIME: u64 = 1099511628211;

fn fnv(px: &[u32]) -> u64 {
    let mut h = FNV_OFFSET;
    for &p in px {
        h ^= p as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

fn px_sum(px: &[u32]) -> u64 {
    let mut s = 0u64;
    for &p in px {
        s += p as u64;
    }
    s
}

fn fmt_name(f: Format) -> &'static str {
    match f {
        Format::Unknown => "unknown",
        Format::Png => "png",
        Format::Gif => "gif",
        Format::Jpeg => "jpeg",
        Format::Webp => "webp",
        Format::Svg => "svg",
        Format::Bmp => "bmp",
        Format::Ico => "ico",
        Format::Cur => "cur",
    }
}

struct Stats {
    pass: usize,
    fail: usize,
    tolerant_max: Vec<(String, u32, u64)>,
}

impl Stats {
    fn ok(&mut self, what: &str) {
        self.pass += 1;
        println!("PASS  {}", what);
    }

    fn bad(&mut self, what: &str, why: &str) {
        self.fail += 1;
        println!("FAIL  {}  ({})", what, why);
    }

    fn expect(&mut self, cond: bool, what: &str, why: &str) {
        if cond {
            self.ok(what);
        } else {
            self.bad(what, why);
        }
    }
}

/// Same rule as `image.rs`: the smallest power of two that brings the
/// decoded bitmap under `MAX_IMG_PX / 8`, never below 1.
fn scale_div(w: usize, h: usize) -> (usize, usize, usize) {
    let cap = (web::MAX_IMG_PX / 8).max(1);
    let mut d = 1usize;
    while (w / d).saturating_mul(h / d) > cap && d < 8 {
        d *= 2;
    }
    (d, w / d, h / d)
}

/// Decode one file and compare its pixels. `tol == 0` means exact checksum,
/// `hash == 0` means only dimensions are checked (no pixel reference),
/// otherwise the `.rgba` sidecar is compared channel by channel.
fn check_pixels(st: &mut Stats, c: &expected::Case, label: &str) {
    let data = match fs::read(c.path) {
        Ok(d) => d,
        Err(e) => {
            st.bad(label, &format!("read error: {}", e));
            return;
        }
    };
    // One fresh store per case: the arena is 4 Mi px in total, which is far
    // less than the sum of all fixtures.
    let mut store = Box::new(ImageStore::new());
    let store = &mut *store;
    let used0 = store.used;
    let count0 = store.count;
    let id = match decode(&data, store) {
        Some(id) => id,
        None => {
            st.bad(label, "decode returned None");
            if store.used != used0 || store.count != count0 {
                st.bad(label, "store was not rolled back after failure");
            }
            return;
        }
    };
    let (w, h, sw, sh, off, n) = match store.get(id) {
        Some(img) => (
            img.w as usize,
            img.h as usize,
            img.src_w as usize,
            img.src_h as usize,
            img.off as usize,
            img.px as usize,
        ),
        None => {
            st.bad(label, "store.get(id) returned None");
            return;
        }
    };
    if w != c.w as usize || h != c.h as usize {
        st.bad(
            label,
            &format!("dimensions {}x{} expected {}x{}", w, h, c.w, c.h),
        );
        return;
    }
    let (want_d, want_sw, want_sh) = scale_div(c.w as usize, c.h as usize);
    if sw != want_sw || sh != want_sh {
        st.bad(
            label,
            &format!(
                "decoded bitmap {}x{} expected {}x{} (div {})",
                sw, sh, want_sw, want_sh, want_d
            ),
        );
        return;
    }
    if n != sw * sh || off + n > store.px.len() {
        st.bad(label, "pixel arena range is inconsistent");
        return;
    }
    let px = &store.px[off..off + n];
    let hash = fnv(px);
    let sum = px_sum(px);
    if c.hash == 0 {
        st.ok(&format!(
            "{}  {}x{} bitmap {}x{} sum={}  (dims only)",
            label, w, h, sw, sh, sum
        ));
        return;
    }
    if c.tol == 0 {
        if hash == c.hash && sum == c.sum {
            st.ok(&format!(
                "{}  {}x{} bitmap {}x{} hash={:016x} sum={}",
                label, w, h, sw, sh, hash, sum
            ));
        } else {
            st.bad(
                label,
                &format!(
                    "hash={:016x} sum={} expected hash={:016x} sum={}",
                    hash, sum, c.hash, c.sum
                ),
            );
        }
        return;
    }
    // Tolerant comparison against the reference decode.
    let want = match fs::read(c.sidecar) {
        Ok(v) => v,
        Err(e) => {
            st.bad(label, &format!("sidecar read error: {}", e));
            return;
        }
    };
    if want.len() != n * 4 {
        st.bad(label, "sidecar size mismatch");
        return;
    }
    let mut maxdiff = 0i32;
    let mut sumdiff = 0u64;
    let mut over = 0usize;
    for i in 0..n {
        let got = px[i];
        let g = [
            (got >> 24) as u8,
            (got >> 16) as u8,
            (got >> 8) as u8,
            got as u8,
        ];
        for k in 0..4 {
            let d = (g[k] as i32 - want[i * 4 + k] as i32).abs();
            if d > maxdiff {
                maxdiff = d;
            }
            sumdiff += d as u64;
            if d > c.tol as i32 {
                over += 1;
            }
        }
    }
    let mean = sumdiff / (n as u64 * 4);
    let mean_limit = c.tol as u64 / 8 + 2;
    st.tolerant_max
        .push((label.to_string(), maxdiff as u32, mean));
    if over > 0 || mean > mean_limit {
        st.bad(
            label,
            &format!(
                "tolerance: maxdiff={} (limit {}) mean={} (limit {}) channels-over={}",
                maxdiff, c.tol, mean, mean_limit, over
            ),
        );
    } else {
        st.ok(&format!(
            "{}  {}x{} maxdiff={} mean={}  (tol {})",
            label, w, h, maxdiff, mean, c.tol
        ));
    }
}

/// Minimal solid-colour PNG (stored deflate blocks) so the reduced path can
/// be exercised at sizes no checked-in fixture ships.
fn solid_png(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(ty);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0, 0, 0, 0]);
    }
    let mut raw = Vec::new();
    for _ in 0..h {
        raw.push(0);
        for _ in 0..w {
            raw.extend_from_slice(&px);
        }
    }
    let mut adler_a: u32 = 1;
    let mut adler_b: u32 = 0;
    for &b in raw.iter() {
        adler_a = (adler_a + b as u32) % 65521;
        adler_b = (adler_b + adler_a) % 65521;
    }
    let mut z = vec![0x78u8, 0x01];
    let mut i = 0usize;
    while i < raw.len() {
        let n = (raw.len() - i).min(65535);
        let last = i + n == raw.len();
        z.push(if last { 1 } else { 0 });
        z.extend_from_slice(&(n as u16).to_le_bytes());
        z.extend_from_slice(&(!(n as u16)).to_le_bytes());
        z.extend_from_slice(&raw[i..i + n]);
        i += n;
    }
    z.extend_from_slice(&((adler_b << 16) | adler_a).to_be_bytes());
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut v, b"IHDR", &ihdr);
    chunk(&mut v, b"IDAT", &z);
    chunk(&mut v, b"IEND", &[]);
    v
}

fn fake_png(w: u32, h: u32, depth: u8, ctype: u8) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(ty);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0, 0, 0, 0]); // CRC is ignored by the decoder
    }
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[depth, ctype, 0, 0, 0]);
    chunk(&mut v, b"IHDR", &ihdr);
    chunk(&mut v, b"IDAT", &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    chunk(&mut v, b"IEND", &[]);
    v
}

fn expect_none(st: &mut Stats, store: &mut ImageStore, data: &[u8], what: &str) {
    let used0 = store.used;
    let count0 = store.count;
    let got = decode(data, store);
    if got.is_some() {
        st.bad(what, "expected None, got Some");
        return;
    }
    if store.used != used0 || store.count != count0 {
        st.bad(what, "store was not rolled back after failure");
        return;
    }
    st.ok(what);
}

/// Decode a file into its own pixel vector. Used to verify that the decoder's
/// static tables (palette, colour cache) do not leak between images.
fn decode_pixels(data: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    let mut store = Box::new(ImageStore::new());
    let key = decode(data, &mut store);
    let img = store.get(key?)?;
    let off = img.off as usize;
    let n = img.px as usize;
    Some((img.w as usize, img.h as usize, store.px[off..off + n].to_vec()))
}

fn run() -> bool {
    let mut st = Stats {
        pass: 0,
        fail: 0,
        tolerant_max: Vec::new(),
    };
    let mut store = Box::new(ImageStore::new());

    println!("== sniffing ==");
    let sniff: &[(&[u8], Format)] = &[
        (b"\x89PNG\r\n\x1a\n\x00\x00\x00\x00", Format::Png),
        (b"GIF87a\x00\x00", Format::Gif),
        (b"GIF89a\x00\x00", Format::Gif),
        (b"\xff\xd8\xff\xe0\x00\x10JFIF", Format::Jpeg),
        (b"RIFF\x00\x00\x00\x00WEBPVP8 ", Format::Webp),
        (b"BM\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00", Format::Bmp),
        (b"   <svg xmlns=\"http://www.w3.org/2000/svg\"></svg>", Format::Svg),
        (b"", Format::Unknown),
        (b"hello world", Format::Unknown),
    ];
    for (data, want) in sniff {
        st.expect(
            format(data) == *want,
            &format!("format({:?}) == {}", String::from_utf8_lossy(&data[..data.len().min(12)]), fmt_name(*want)),
            "wrong format",
        );
    }

    println!("== fixtures (exact + tolerant) ==");
    for c in expected::CASES {
        check_pixels(&mut st, c, c.name);
    }

    println!("== real files ==");
    for c in expected::REAL {
        check_pixels(&mut st, c, &format!("{}", c.name));
    }

    println!("== webp state reuse ==");
    let fdir = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/");
    let pal = fs::read(format!("{}lossless_pal.webp", fdir)).unwrap_or_default();
    let cache = fs::read(format!("{}lossless_cache.webp", fdir)).unwrap_or_default();
    let first = decode_pixels(&pal);
    let middle = decode_pixels(&cache);
    let again = decode_pixels(&pal);
    match (first, middle, again) {
        (Some(a), Some(_), Some(b)) => st.expect(
            a.0 == b.0 && a.1 == b.1 && a.2 == b.2,
            "webp palette decode stable across another image",
            "same file decoded differently after another lossless image",
        ),
        _ => st.bad(
            "webp palette decode stable across another image",
            "one of the three decodes failed",
        ),
    }

    println!("== error handling ==");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/");
    let png = fs::read(format!("{}{}", dir, "rgb64.png")).unwrap_or_default();
    for cut in [4usize, 8, 20, 33, 40, 60, 120, 200] {
        if cut < png.len() {
            let part = &png[..cut];
            let label = format!("truncated rgb64.png at {} of {} bytes", cut, png.len());
            expect_none(&mut st, &mut store, part, &label);
        }
    }
    let mid = png.len() / 2;
    expect_none(
        &mut st,
        &mut store,
        &png[..mid],
        &format!("truncated rgb64.png at midpoint ({})", mid),
    );
    // Cutting only the IEND chunk must still decode: IEND is optional here.
    let mut no_iend = png.clone();
    if no_iend.len() > 12 {
        let n = no_iend.len();
        no_iend.truncate(n - 12);
    }
    match decode(&no_iend, &mut store) {
        Some(_) => st.ok("PNG without IEND still decodes"),
        None => st.bad("PNG without IEND still decodes", "returned None"),
    }

    expect_none(&mut st, &mut store, &fake_png(5000, 10, 8, 0), "reject width 5000");
    expect_none(&mut st, &mut store, &fake_png(10, 5000, 8, 0), "reject height 5000");
    expect_none(&mut st, &mut store, &fake_png(0, 4, 8, 0), "reject width 0");
    expect_none(&mut st, &mut store, &fake_png(4, 4, 4, 0), "reject depth 4 without palette");
    expect_none(&mut st, &mut store, b"\x89PNG\r\n\x1a\n", "PNG signature only");
    expect_none(&mut st, &mut store, b"\xff\xd8", "SOI only");
    expect_none(&mut st, &mut store, b"GIF89a", "GIF header only");
    expect_none(&mut st, &mut store, b"BM\x00\x00\x00\x00", "BMP stub");
    expect_none(&mut st, &mut store, b"", "empty input");
    let mut junk = vec![0u8; 4096];
    for (i, b) in junk.iter_mut().enumerate() {
        *b = (i * 37 + 11) as u8;
    }
    expect_none(&mut st, &mut store, &junk, "random junk");

    let prog = fs::read(format!("{}{}", dir, "progressive.jpg")).unwrap_or_default();
    if prog.is_empty() {
        st.bad("progressive.jpg", "fixture missing");
    } else {
        match decode_pixels(&prog) {
            Some((w, h, px)) => {
                st.ok("progressive JPEG decodes");
                if (w, h) == (96, 64) {
                    st.ok("progressive JPEG keeps its stated size");
                } else {
                    st.bad(
                        "progressive JPEG keeps its stated size",
                        &format!("got {}x{}, want 96x64", w, h),
                    );
                }
                if px.windows(2).any(|q| q[0] != q[1]) {
                    st.ok("progressive JPEG paints more than one colour");
                } else {
                    st.bad("progressive JPEG paints more than one colour", "flat");
                }
                // The coefficient arena is static: a second decode must not see
                // anything the first one left behind.
                match decode_pixels(&prog) {
                    Some((w2, h2, px2)) if (w2, h2, &px2) == (w, h, &px) => {
                        st.ok("progressive JPEG decodes identically twice");
                    }
                    _ => st.bad("progressive JPEG decodes identically twice", "pixels differ"),
                }
            }
            None => st.bad("progressive JPEG decodes", "returned None"),
        }
        // A scan header with no scan data behind it must not paint.
        expect_none(
            &mut st,
            &mut store,
            &prog[..prog.len() / 4],
            "progressive JPEG with no complete scan",
        );
        expect_none(
            &mut st,
            &mut store,
            &prog[..prog.len() / 2],
            "progressive JPEG truncated mid-frame",
        );
    }

    // Exact budget: 512x512 is exactly MAX_IMG_PX / 16, so the arena fills
    // exactly and one more 512x512 is rejected.
    println!("== budget / arena limits ==");
    let big = fs::read(format!("{}{}", dir, "big512.png")).unwrap_or_default();
    let mut store3 = Box::new(ImageStore::new());
    let store3 = &mut *store3;
    let fits = web::MAX_IMG_PX / (512 * 512);
    let mut eight = 0;
    while eight < fits {
        if decode(&big, store3).is_some() {
            eight += 1;
        } else {
            break;
        }
    }
    st.expect(
        eight == fits,
        &format!("512x512 decodes {} times (262144 px each)", fits),
        &format!("only {} decodes fitted", eight),
    );
    st.expect(
        store3.used == web::MAX_IMG_PX,
        &format!("arena exactly full ({})", store3.used),
        "arena accounting differs",
    );
    expect_none(&mut st, store3, &big, "ninth 512x512 rejected when arena is full");

    let mut store2 = Box::new(ImageStore::new());
    let tiny = fs::read(format!("{}{}", dir, "rgba64.png")).unwrap_or_default();
    let mut ids = Vec::new();
    for _ in 0..web::MAX_IMAGES {
        ids.push(decode(&tiny, &mut store2));
    }
    st.expect(
        ids.iter().all(|v| v.is_some()),
        "MAX_IMAGES images accepted",
        "early failure before MAX_IMAGES",
    );
    expect_none(&mut st, &mut store2, &tiny, "image rejected past MAX_IMAGES");

    // == downscaled decode ==========================================
    println!("== downscaled decode ==");
    {
        let solid = solid_png(1024, 600, [10, 20, 30, 255]);
        let mut ds = Box::new(ImageStore::new());
        match decode(&solid, &mut ds) {
            Some(id) => match ds.get(id) {
                Some(img)
                    if img.w == 1024
                        && img.h == 600
                        && img.src_w == 512
                        && img.src_h == 300 =>
                {
                    let base = img.off as usize;
                    let n = (img.px as usize).min(ds.px.len() - base);
                    let all = ds.px[base..base + n].iter().all(|p| *p == 0x0A14_1EFF);
                    st.expect(
                        all,
                        "1024x600 solid PNG decodes at 512x300 with its colour",
                        "reduced pixels differ",
                    );
                    st.expect(
                        ds.used == 512 * 300,
                        "downscaled PNG uses 153600 px",
                        "arena accounting differs",
                    );
                }
                _ => st.bad(
                    "1024x600 solid PNG decodes at 512x300",
                    "bitmap dimensions differ",
                ),
            },
            None => st.bad("1024x600 solid PNG decodes at 512x300", "decode returned None"),
        }
    }

    srcset_tests(&mut st);
    ico_tests(&mut st, dir);
    svg_tests(&mut st);
    grad_tests(&mut st);

    println!();
    println!(
        "summary: {} passed, {} failed, {} tolerant comparisons",
        st.pass,
        st.fail,
        st.tolerant_max.len()
    );
    for (name, maxdiff, mean) in &st.tolerant_max {
        println!("  tolerance {}: maxdiff={} mean={}", name, maxdiff, mean);
    }
    st.fail == 0
}

/// A decoded picture copied out of the store so tests can drop the store.
struct Shot {
    w: usize,
    h: usize,
    px: Vec<u32>,
}

impl Shot {
    fn at(&self, x: usize, y: usize) -> u32 {
        self.px[y * self.w + x]
    }

    fn alpha(&self, x: usize, y: usize) -> u32 {
        self.at(x, y) & 0xff
    }

    /// Sum of all alpha bytes: an anti-aliased proxy for covered area.
    fn area(&self) -> u64 {
        self.px.iter().map(|p| (p & 0xff) as u64).sum()
    }

    /// Number of pixels with any coverage.
    fn lit(&self) -> usize {
        self.px.iter().filter(|p| (**p & 0xff) != 0).count()
    }

    /// Sum of alpha over one row.
    fn row_area(&self, y: usize) -> u64 {
        (0..self.w).map(|x| self.alpha(x, y) as u64).sum()
    }
}

fn svg_shot(src: &str) -> Option<Shot> {
    svg_shot_tinted(src, None)
}

fn svg_shot_tinted(src: &str, tint: Option<u32>) -> Option<Shot> {
    let mut store = Box::new(ImageStore::new());
    let id = web::image::decode_tinted(src.as_bytes(), &mut store, tint)?;
    let img = *store.get(id)?;
    let w = img.w as usize;
    let h = img.h as usize;
    let off = img.off as usize;
    let mut px = Vec::with_capacity(w * h);
    for i in 0..w * h {
        px.push(*store.px.get(off + i)?);
    }
    Some(Shot { w, h, px })
}

fn near(a: u64, b: u64, tol: u64) -> bool {
    if a > b { a - b <= tol } else { b - a <= tol }
}

fn svg_tests(st: &mut Stats) {
    println!();
    println!("== svg raster ==");

    // A plain rect: the top-left quadrant must be solid, the rest empty.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 10 10\">\
             <rect x=\"0\" y=\"0\" width=\"5\" height=\"5\"/></svg>";
    match svg_shot(s) {
        Some(shot) => {
            st.expect(shot.w == 24 && shot.h == 24, "svg rect size 24x24", "wrong dimensions");
            st.expect(shot.alpha(11, 11) >= 250, "svg rect inside opaque", "quadrant not filled");
            st.expect(shot.alpha(20, 20) == 0, "svg rect outside empty", "leaked outside rect");
            st.expect(shot.alpha(3, 3) == 0x000000ff, "svg rect default fill black", "wrong fill");
            st.expect(near(shot.area(), 12 * 12 * 255, 2 * 12 * 255), "svg rect area", "wrong area");
        }
        None => st.bad("svg rect", "decode failed"),
    }

    // Circle: analytic area for r = 8 is about 201 pixels.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"32\"><circle cx=\"16\" cy=\"16\" r=\"8\"/></svg>";
    match svg_shot(s) {
        Some(shot) => {
            st.expect(shot.alpha(16, 16) == 255, "svg circle centre opaque", "hole in circle");
            st.expect(shot.alpha(16, 22) == 255, "svg circle near edge inside", "gap near edge");
            // The bottom-most pixel is about 98% covered (sampled sub-rows).
            st.expect(shot.alpha(16, 23) >= 240, "svg circle boundary coverage", "bad antialias");
            st.expect(shot.alpha(16, 25) == 0, "svg circle outside", "bleed outside circle");
            st.expect(shot.alpha(0, 0) == 0, "svg circle corner empty", "bleed into corner");
            let want = 201 * 255;
            st.expect(near(shot.area(), want, want / 20), "svg circle area ~ r^2 pi", "area off by >5%");
        }
        None => st.bad("svg circle", "decode failed"),
    }

    // Even-odd hole vs non-zero solid centre.
    let eo = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"40\">\
              <path fill-rule=\"evenodd\" d=\"M0 0H40V40H0Z M10 10H30V30H10Z\"/></svg>";
    match svg_shot(eo) {
        Some(shot) => {
            st.expect(shot.alpha(20, 20) == 0, "svg evenodd hole", "hole not punched");
            st.expect(shot.alpha(5, 20) == 255, "svg evenodd ring filled", "ring missing");
        }
        None => st.bad("svg evenodd", "decode failed"),
    }
    let nz = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"40\">\
              <path d=\"M0 0H40V40H0Z M10 10H30V30H10Z\"/></svg>";
    match svg_shot(nz) {
        Some(shot) => {
            st.expect(shot.alpha(20, 20) == 255, "svg nonzero centre filled", "winding rule wrong");
        }
        None => st.bad("svg nonzero", "decode failed"),
    }

    // Stroke: 4 px wide line centred on y = 10 in a 40x20 canvas.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"20\">\
             <line x1=\"0\" y1=\"10\" x2=\"40\" y2=\"10\" stroke=\"#000\" stroke-width=\"4\"/></svg>";
    match svg_shot(s) {
        Some(shot) => {
            st.expect(shot.alpha(20, 9) == 255 && shot.alpha(20, 10) == 255, "svg stroke band", "band missing");
            st.expect(shot.alpha(20, 7) == 0 && shot.alpha(20, 13) == 0, "svg stroke thin", "band too wide");
            st.expect(near(shot.area(), 40 * 4 * 255, 40 * 255), "svg stroke area", "stroke area off");
        }
        None => st.bad("svg stroke", "decode failed"),
    }

    // Group transform: translate(8,8) then a solid 8x8 rect.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\">\
             <g transform=\"translate(8,8)\"><rect width=\"8\" height=\"8\"/></g></svg>";
    match svg_shot(s) {
        Some(shot) => {
            st.expect(shot.alpha(9, 9) == 255, "svg translate inside", "group transform ignored");
            st.expect(shot.alpha(7, 7) == 0, "svg translate outside", "group transform leaked");
            st.expect(shot.alpha(15, 15) == 255, "svg translate far corner", "rect clipped early");
        }
        None => st.bad("svg translate", "decode failed"),
    }

    // translate followed by scale, and inheritance of fill from the group.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\">\
             <g transform=\"translate(4,0) scale(2)\" fill=\"#ff0000\"><rect width=\"4\" height=\"4\"/></g></svg>";
    match svg_shot(s) {
        Some(shot) => {
            st.expect(shot.at(5, 1) == 0xff0000ff, "svg scale+tint colour", "fill inheritance/scale wrong");
            st.expect(shot.alpha(13, 1) == 0, "svg scale extent", "scale wrong");
        }
        None => st.bad("svg scale", "decode failed"),
    }

    // preserveAspectRatio meet: 10x10 viewBox in a 40x20 canvas -> scale 2,
    // centred horizontally at x = 10.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"20\" viewBox=\"0 0 10 10\">\
             <rect width=\"10\" height=\"10\"/></svg>";
    match svg_shot(s) {
        Some(shot) => {
            st.expect(shot.alpha(10, 10) == 255, "svg meet left edge", "letterbox missing");
            st.expect(shot.alpha(5, 10) == 0, "svg meet letterbox empty", "no letterbox");
            st.expect(shot.alpha(29, 10) == 255, "svg meet right edge", "meet width wrong");
        }
        None => st.bad("svg meet", "decode failed"),
    }

    // Arc: from (2,18) to (18,18) with sweep=1 bulges upward through (10,10).
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"32\">\
             <path d=\"M2 18 A8 8 0 0 1 18 18\" fill=\"none\" stroke=\"#000\" stroke-width=\"2\"/></svg>";
    match svg_shot(s) {
        Some(shot) => {
            let top: u64 = (8..13).map(|y| shot.row_area(y)).sum();
            let bottom: u64 = (24..27).map(|y| shot.row_area(y)).sum();
            st.expect(top > 0, "svg arc bulges up for sweep=1", "arc not drawn");
            st.expect(bottom == 0, "svg arc does not bulge down", "sweep direction wrong");
        }
        None => st.bad("svg arc", "decode failed"),
    }

    // Relative path commands and rounded rect radius.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\">\
             <path d=\"m 4 4 h 8 v 8 h -8 z\"/></svg>";
    match svg_shot(s) {
        Some(shot) => {
            st.expect(shot.alpha(6, 6) == 255, "svg relative path inside", "relative h/v broken");
            st.expect(shot.alpha(2, 2) == 0, "svg relative path outside", "relative path leaked");
        }
        None => st.bad("svg relative path", "decode failed"),
    }

    // Mask style tint: painted pixels take the tint colour, everything else
    // stays fully transparent.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"20\"><circle cx=\"10\" cy=\"10\" r=\"8\"/></svg>";
    match svg_shot_tinted(s, Some(0x3366ccff)) {
        Some(shot) => {
            st.expect(shot.at(10, 10) == 0x3366ccff, "svg tint colour", "tint ignored");
            st.expect(shot.alpha(0, 0) == 0, "svg tint clear outside", "tint leaked");
        }
        None => st.bad("svg tint", "decode failed"),
    }

    // currentColor from a colour attribute.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">\
             <rect width=\"10\" height=\"10\" color=\"#123456\" style=\"fill:currentColor\"/></svg>";
    match svg_shot(s) {
        Some(shot) => {
            st.expect(shot.at(5, 5) == 0x123456ff, "svg currentColor", "currentColor not resolved");
        }
        None => st.bad("svg currentColor", "decode failed"),
    }

    // <defs> content is not painted.
    let s = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\">\
             <defs><rect width=\"16\" height=\"16\"/></defs></svg>";
    match svg_shot(s) {
        Some(shot) => {
            st.expect(shot.lit() == 0, "svg defs ignored", "defs painted");
        }
        None => st.bad("svg defs", "decode failed"),
    }

    // Intrinsic size rules: attributes, viewBox, CSS default.
    let cases: [(&str, Option<(u16, u16)>); 4] = [
        ("<svg width=\"200\" height=\"120\"><rect width=\"1\" height=\"1\"/></svg>", Some((200, 120))),
        ("<svg viewBox=\"0 0 20 10\"><rect width=\"1\" height=\"1\"/></svg>", Some((20, 10))),
        ("<svg><rect width=\"1\" height=\"1\"/></svg>", Some((300, 150))),
        ("<svg width=\"200\" viewBox=\"0 0 40 20\"></svg>", Some((200, 100))),
    ];
    for (src, want) in cases {
        let got = web::image::svg::intrinsic_size(src.as_bytes());
        st.expect(
            got == want,
            "svg intrinsic size",
            &format!("wanted {:?} got {:?}", want, got),
        );
    }

    // Inline percent-encoded data URI (the form CSS masks use on real pages).
    let du = "data:image/svg+xml;utf8,%3Csvg xmlns='http://www.w3.org/2000/svg' width='8' height='8'%3E%3Crect width='8' height='8'/%3E%3C/svg%3E";
    match svg_shot(du) {
        Some(shot) => {
            st.expect(shot.w == 8 && shot.h == 8, "svg data uri size", "wrong size");
            st.expect(shot.alpha(4, 4) == 255, "svg data uri painted", "data uri not decoded");
        }
        None => st.bad("svg data uri", "decode failed"),
    }

    // Oversized SVGs are downscaled (4096/8 = 512), not rejected.
    let huge = "<svg width=\"4096\" height=\"4096\" viewBox=\"0 0 1 1\"><rect width=\"1\" height=\"1\"/></svg>";
    {
        let mut store = Box::new(ImageStore::new());
        match decode(huge.as_bytes(), &mut store) {
            Some(id) => match store.get(id) {
                Some(img)
                    if img.w == 4096
                        && img.h == 4096
                        && img.src_w == 512
                        && img.src_h == 512 =>
                {
                    st.ok("svg 4096x4096 decodes at 512x512")
                }
                Some(img) => st.bad(
                    "svg 4096x4096 decodes at 512x512",
                    &format!(
                        "intrinsic {}x{} bitmap {}x{}",
                        img.w, img.h, img.src_w, img.src_h
                    ),
                ),
                None => st.bad("svg 4096x4096 decodes at 512x512", "store.get failed"),
            },
            None => st.bad("svg 4096x4096 decodes at 512x512", "decode returned None"),
        }
        st.expect(
            store.used == 512 * 512,
            "svg oversize uses one capped bitmap",
            "arena accounting differs",
        );
    }

    // Malformed paths must not panic and must leave the picture intact.
    let weird = "<svg width=\"16\" height=\"16\"><path d=\"M0 0 L\"/><path d=\"bogus\"/><rect width=\"16\" height=\"16\"/></svg>";
    match svg_shot(weird) {
        Some(shot) => {
            st.expect(shot.alpha(8, 8) == 255, "svg survives malformed paths", "valid rect lost");
        }
        None => st.bad("svg malformed paths", "decode failed"),
    }

    // Non-SVG payloads and an empty document.
    {
        let mut store = Box::new(ImageStore::new());
        st.expect(decode(b"<html>hi</html>", &mut store).is_none(), "svg without svg element rejected", "accepted");
        st.expect(decode(b"", &mut store).is_none(), "empty svg rejected", "accepted");
    }

    // CSS mask case: the engine rasterises a mask glyph with the element's
    // background colour as tint and then stencils that colour through the
    // glyph's alpha (paint.rs mask branch).  Only the covered area paints.
    let mask = "<svg width=\"20\" height=\"20\" viewBox=\"0 0 20 20\"><path d=\"M4 4h12v12H4z\"/></svg>";
    match svg_shot_tinted(mask, Some(0x3366ccff)) {
        Some(shot) => {
            st.expect(shot.w == 20 && shot.h == 20, "svg mask size", "wrong size");
            st.expect(shot.px[10 * 20 + 10] == 0x3366ccff, "svg mask tinted glyph", "centre not tinted");
            st.expect(shot.px[20 + 1] == 0, "svg mask outside transparent", "stencil leaked");
            st.expect(shot.lit() == 144, "svg mask stencil area", "12x12 glyph not exact");
            st.expect(shot.px[4 * 20 + 4] == 0x3366ccff, "svg mask edge", "edge not covered");
        }
        None => st.bad("svg mask tint", "decode failed"),
    }

    // A page repeats the same icon: every decode allocates its own arena slice
    // and must produce identical pixels (the engine's fragment cache relies on
    // keys being distinct but the pixels being the same).
    {
        let mut store = Box::new(ImageStore::new());
        let tint = Some(0xd73333ff);
        let k1 = decode_tinted(mask.as_bytes(), &mut store, tint);
        let k2 = decode_tinted(mask.as_bytes(), &mut store, tint);
        match (k1, k2) {
            (Some(a), Some(b)) => {
                st.expect(a != b, "svg mask decoded twice", "same key returned twice");
                let ia = store.get(a).unwrap();
                let ib = store.get(b).unwrap();
                let pa = &store.px[ia.off as usize..ia.off as usize + ia.px as usize];
                let pb = &store.px[ib.off as usize..ib.off as usize + ib.px as usize];
                st.expect(pa == pb, "svg mask repeat identical", "second decode differs");
                st.expect(pa[210] == 0xd73333ff, "svg mask repeat tint", "tint lost on repeat");
            }
            _ => st.bad("svg mask repeat", "second decode failed"),
        }
    }

    // Real asset: the glyph file the icon snapshot writes and the page loads.
    let glyph_path = "../host/kimiroot/static/images/icons/language.svg";
    if let Ok(doc) = fs::read(glyph_path) {
        let mut store = Box::new(ImageStore::new());
        match decode_tinted(&doc, &mut store, Some(0x14866dff)) {
            Some(key) => {
                let im = store.get(key).unwrap();
                st.expect(im.w == 20 && im.h == 20, "snapshot glyph size", "wrong intrinsic size");
                let px = &store.px[im.off as usize..im.off as usize + im.px as usize];
                let mut lit = 0usize;
                let mut wrong = 0usize;
                for &p in px {
                    if p & 0xff != 0 {
                        lit += 1;
                        // Overlapping antialiased edges can shift a channel by one
                        // unit through src-over rounding; the alpha is what the
                        // stencil uses, so allow +-2 on colour only.
                        let (r, g, b) = ((p >> 24) & 0xff, (p >> 16) & 0xff, (p >> 8) & 0xff);
                        if r.abs_diff(0x14) > 2 || g.abs_diff(0x86) > 2 || b.abs_diff(0x6d) > 2 {
                            wrong += 1;
                        }
                    }
                }
                st.expect(lit > 20, "snapshot glyph painted", "no tinted pixels");
                st.expect(wrong == 0, "snapshot glyph tint", "mask pixels not tinted");
                st.expect(px[0] == 0, "snapshot glyph corner", "corner painted");
            }
            None => st.bad("snapshot glyph", "failed to decode a real icon asset"),
        }
    } else {
        println!("  skip snapshot glyph (run tools/host/snapshot_icons.py first)");
    }

    // Real Wikimedia art starts with an XML prolog before <svg>, which used to
    // sniff as Unknown: the wordmark and every load.php icon are shaped that
    // way, so this pins the prolog/doctype path of the sniffer.
    let prolog = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                  <!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \
                  \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\
                  <svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" \
                  viewBox=\"0 0 16 16\"><rect width=\"16\" height=\"16\"/></svg>";
    st.expect(format(prolog.as_bytes()) == Format::Svg,
              "svg xml prolog sniffs", "prolog before <svg> was not detected");
    match svg_shot(prolog) {
        Some(shot) => {
            st.expect(shot.w == 16 && shot.h == 16, "svg xml prolog size", "wrong size");
            st.expect(shot.alpha(8, 8) == 255, "svg xml prolog paints", "blank body");
        }
        None => st.bad("svg xml prolog paints", "decode failed"),
    }

    // <use href="#id">: MediaWiki's spinner is one rect plus eleven rotated
    // copies, so a document that silently drops <use> paints 1/12 of it.
    let one = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"40\" \
               viewBox=\"0 0 40 40\"><rect id=\"r\" x=\"4\" y=\"2\" width=\"32\" \
               height=\"6\"/></svg>";
    let copies = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                  xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"40\" height=\"40\" \
                  viewBox=\"0 0 40 40\"><rect id=\"r\" x=\"4\" y=\"2\" width=\"32\" \
                  height=\"6\"/><use xlink:href=\"#r\" transform=\"rotate(60 20 20)\"/>\
                  <use xlink:href=\"#r\" transform=\"rotate(120 20 20)\"/></svg>";
    match (svg_shot(one), svg_shot(copies)) {
        (Some(a), Some(b)) => {
            st.expect(a.lit() > 100, "svg use reference base", "single rect not painted");
            st.expect(b.lit() > a.lit() * 2, "svg use reference copies",
                      "rotated <use> copies were dropped");
        }
        _ => st.bad("svg use reference copies", "decode failed"),
    }

    // Real wordmark: the text-outline artwork the snapshot downloads, in its
    // link blue inside a clip-path group (clip paths are ignored, not errors).
    let wm = "../host/kimiroot/static/images/icons/wikipedia-wordmark-en-25.svg";
    if let Ok(doc) = fs::read(wm) {
        let mut store = Box::new(ImageStore::new());
        match decode(&doc, &mut store) {
            Some(key) => {
                let im = store.get(key).unwrap();
                st.expect(im.w == 140 && im.h == 22, "wordmark size", "wrong intrinsic size");
                let px = &store.px[im.off as usize..im.off as usize + im.px as usize];
                let mut lit = 0usize;
                let mut blue = 0usize;
                for &p in px {
                    if p & 0xff != 0 {
                        lit += 1;
                        if (p >> 8) & 0xffffff == 0x0e65c0 {
                            blue += 1;
                        }
                    }
                }
                st.expect(lit > 500, "wordmark painted", "logo outlines missing");
                st.expect(blue > 20, "wordmark colour", "link blue fill missing");
            }
            None => st.bad("wordmark painted", "real wordmark failed to decode"),
        }
    } else {
        println!("  skip wordmark (run tools/host/snapshot_icons.py first)");
    }

    // <defs><linearGradient> reached through fill="url(#g)": the rasteriser
    // must expand the stops into a real ramp, first stop on the left.
    let grad_doc = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="8">
      <defs>
        <linearGradient id="g" x1="0" y1="0" x2="1" y2="0">
          <stop offset="0" stop-color="#ff0000"/>
          <stop offset="1" stop-color="#0000ff"/>
        </linearGradient>
      </defs>
      <rect x="0" y="0" width="32" height="8" fill="url(#g)"/>
    </svg>"##;
    let red = |p: u32| (p >> 24) & 0xff;
    let blue = |p: u32| (p >> 8) & 0xff;
    match svg_shot(grad_doc) {
        Some(s) => {
            let l = s.at(1, 4);
            let r = s.at(30, 4);
            st.expect(l | r >= 1 && (l & 0xff) > 128 && (r & 0xff) > 128,
                      "svg linear gradient painted", "gradient rect not painted");
            st.expect(red(l) > red(r), "svg linear gradient red end", "left end lost the first stop");
            st.expect(blue(r) > blue(l), "svg linear gradient blue end", "right end lost the last stop");
        }
        None => st.bad("svg linear gradient painted", "gradient document failed to decode"),
    }

    // Radial gradient whose last stop is transparent: centre opaque, corner clear.
    let rad_doc = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">
      <defs>
        <radialGradient id="rg">
          <stop offset="0" stop-color="#00ff00"/>
          <stop offset="1" stop-color="#00ff00" stop-opacity="0"/>
        </radialGradient>
      </defs>
      <rect x="0" y="0" width="32" height="32" fill="url(#rg)"/>
    </svg>"##;
    match svg_shot(rad_doc) {
        Some(s) => {
            let c = s.at(16, 16) & 0xff;
            let e = s.at(31, 31) & 0xff;
            st.expect(c > 200, "svg radial gradient centre", "gradient centre is not opaque");
            st.expect(e < 40, "svg radial gradient fade", "gradient corner is not transparent");
        }
        None => st.bad("svg radial gradient centre", "radial gradient document failed to decode"),
    }

    // A reference to an unknown id must paint nothing instead of falling back
    // to black (SVG paints nothing when the paint server is missing).
    let missing_doc = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">
      <defs>
        <linearGradient id="a"><stop offset="0" stop-color="#000000"/><stop offset="1" stop-color="#ffffff"/></linearGradient>
      </defs>
      <rect x="0" y="0" width="16" height="16" fill="url(#nope)"/>
    </svg>"##;
    match svg_shot(missing_doc) {
        Some(s) => st.expect(s.lit() == 0, "svg gradient unknown id",
                             "shape painted even though its gradient is missing"),
        None => st.bad("svg gradient unknown id", "document failed to decode"),
    }

    // Gradient stroke: fill:none, stroke:url(#g) across the same horizontal ramp.
    let stroke_doc = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
      <defs>
        <linearGradient id="sg" x1="0" y1="0" x2="1" y2="0">
          <stop offset="0" stop-color="#ff0000"/>
          <stop offset="1" stop-color="#0000ff"/>
        </linearGradient>
      </defs>
      <rect x="2" y="2" width="16" height="16" fill="none" stroke="url(#sg)" stroke-width="4"/>
    </svg>"##;
    match svg_shot(stroke_doc) {
        Some(s) => {
            let l = s.at(2, 10);
            let r = s.at(17, 10);
            st.expect((l & 0xff) > 128 && (r & 0xff) > 128, "svg gradient stroke painted",
                      "stroke band missing");
            st.expect(red(l) > red(r), "svg gradient stroke direction",
                      "stroke gradient lost its direction");
        }
        None => st.bad("svg gradient stroke painted", "stroke gradient document failed to decode"),
    }
}

/// `imagedec dump <image> <out.rgba>`: write the decoded pixels as raw RGBA
/// bytes so other tools (Pillow) can diff them against a reference decode.
fn dump(path: &str, out: &str) -> bool {
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("read {}: {}", path, e);
            return false;
        }
    };
    let mut store = Box::new(ImageStore::new());
    let store = &mut *store;
    let id = match decode(&data, store) {
        Some(id) => id,
        None => {
            eprintln!("{}: decode returned None (format {})", path, fmt_name(format(&data)));
            return false;
        }
    };
    let (w, h, off, n) = match store.get(id) {
        Some(img) => (img.w as usize, img.h as usize, img.off as usize, img.px as usize),
        None => {
            eprintln!("{}: no image entry", path);
            return false;
        }
    };
    let mut buf = Vec::with_capacity(n * 4);
    for i in 0..n {
        let p = store.px[off + i];
        buf.push((p >> 24) as u8);
        buf.push((p >> 16) as u8);
        buf.push((p >> 8) as u8);
        buf.push(p as u8);
    }
    if let Err(e) = fs::write(out, &buf) {
        eprintln!("write {}: {}", out, e);
        return false;
    }
    println!("{} {}x{} -> {}", path, w, h, out);
    true
}

/// `imagedec ink <image>...`: decode each file and report how many pixels got
/// painted, so a blank rasteriser result is caught without writing dumps.
fn ink(paths: &[String]) -> bool {
    let mut ok = true;
    for path in paths {
        let data = match fs::read(path) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("read {}: {}", path, e);
                ok = false;
                continue;
            }
        };
        let mut store = Box::new(ImageStore::new());
        let store = &mut *store;
        let id = match decode(&data, store) {
            Some(id) => id,
            None => {
                eprintln!("{}: decode returned None (format {})",
                          path, fmt_name(format(&data)));
                ok = false;
                continue;
            }
        };
        let (w, h, off, n) = match store.get(id) {
            Some(img) => (img.w as usize, img.h as usize, img.off as usize, img.px as usize),
            None => {
                eprintln!("{}: no image entry", path);
                ok = false;
                continue;
            }
        };
        let mut lit = 0usize;
        let mut rgb = 0u32;
        for i in 0..n {
            let p = store.px[off + i];
            if p & 0xff != 0 {
                lit += 1;
                rgb = p >> 8;
            }
        }
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        println!("{}: {}x{} lit={} ({:.1}%) ink=#{:06x}",
                 name, w, h, lit, 100.0 * lit as f64 / (w * h) as f64, rgb & 0xffffff);
        if lit == 0 {
            println!("  BLANK: nothing painted");
            ok = false;
        }
    }
    ok
}

fn grad_tests(st: &mut Stats) {
    println!();
    println!("== gradients ==");

    // Two-stop horizontal ramp, sampled at three x positions.
    let mut spec = web::image::GradSpec::new();
    let ok = web::image::css_gradient(
        b"linear-gradient(to right, #000000 0%, #ffffff 100%)",
        3,
        1,
        &mut spec,
    );
    st.expect(ok, "css linear gradient parses", "parser rejected a plain 2-stop ramp");
    st.expect(
        spec.n == 2 && spec.kind == 0,
        "css linear gradient stops",
        "wrong stop count or kind",
    );
    let red = |c: u32| (c >> 24) & 0xff;
    let pl = spec.sample(0.5, 0.5);
    let pm = spec.sample(1.5, 0.5);
    let pr = spec.sample(2.5, 0.5);
    st.expect(red(pl) < 70, "css gradient left dark", "left end is not dark");
    st.expect(red(pr) > 185, "css gradient right light", "right end is not light");
    st.expect(
        red(pl) < red(pm) && red(pm) < red(pr),
        "css gradient monotonic",
        "ramp is not monotonic",
    );

    // Radial ramp with a transparent end stop: centre opaque, corner clear.
    let mut rs = web::image::GradSpec::new();
    let ok = web::image::css_gradient(
        b"radial-gradient(circle at 50% 50%, rgba(255,0,0,1) 0%, rgba(255,0,0,0) 100%)",
        32,
        32,
        &mut rs,
    );
    st.expect(ok, "css radial gradient parses", "parser rejected a radial ramp");
    st.expect(rs.kind == 1, "css radial gradient kind", "wrong kind");
    let centre = rs.sample(16.0, 16.0);
    let corner = rs.sample(0.5, 0.5);
    st.expect((centre & 0xff) > 200, "radial gradient centre opaque", "centre is not opaque");
    st.expect((corner & 0xff) < 30, "radial gradient edge transparent", "edge is not transparent");
    st.expect(
        ((centre >> 24) & 0xff) > 200,
        "radial gradient centre colour",
        "centre lost its colour",
    );

    // Allocate through the image store: an 8x8 vertical ramp.
    let mut gs = web::ImageStore::new();
    let mut v = web::image::GradSpec::new();
    let _ = web::image::css_gradient(b"linear-gradient(#000000, #ffffff)", 8, 8, &mut v);
    let key = web::image::gradient_image(&mut gs, &v, 8, 8);
    st.expect(key.is_some(), "gradient image allocates", "gradient_image returned None");
    if let Some(k) = key {
        if let Some(im) = gs.get(k) {
            let off = im.off as usize;
            let top = gs.px[off];
            let bottom = gs.px[off + 7 * 8 + 7];
            st.expect(
                red(top) < red(bottom),
                "gradient image ramps down",
                "stored gradient does not ramp",
            );
            st.expect(
                (top & 0xff) == 255 && (bottom & 0xff) == 255,
                "gradient image opaque",
                "stored gradient lost its alpha",
            );
        } else {
            st.bad("gradient image key resolves", "store lost the gradient");
        }
    }

    // Rejected sizes must not consume the arena budget.
    let used = gs.used;
    st.expect(
        web::image::gradient_image(&mut gs, &v, 5000, 10).is_none(),
        "gradient rejects oversized width",
        "5000 px wide gradient was accepted",
    );
    let mut gs2 = Box::new(ImageStore::new());
    st.expect(
        web::image::gradient_image(&mut gs2, &v, 1024, 513).is_some(),
        "gradient accepts 1024x513 (within the 4 Mi px arena)",
        "a 525312 px gradient was rejected",
    );
    st.expect(
        gs2.used == 1024 * 513,
        "gradient uses exactly its pixels",
        "gradient arena accounting differs",
    );
    let _ = used;

    // Deterministic output: two fills of the same spec are byte identical.
    let mut a = [0u32; 16];
    let mut b2 = [0u32; 16];
    web::image::grad_fill(&v, 4, 4, &mut a);
    web::image::grad_fill(&v, 4, 4, &mut b2);
    st.expect(a == b2, "gradient output deterministic", "two fills differ");
}

/// `cssgrad <gradient-text-with-underscores-for-spaces> <w> <h>`:
/// parse a CSS gradient with the image decoder's own parser and print the
/// stops plus a few sampled colours. Used to check gradient parsing without
/// the css cascade in the loop.
fn cssgrad(text: &str, w: &str, h: &str) -> bool {
    let (w, h): (usize, usize) = match (w.parse(), h.parse()) {
        (Ok(a), Ok(b)) => (a, b),
        _ => return false,
    };
    let bytes: Vec<u8> = text
        .bytes()
        .map(|c| if c == b'_' { b' ' } else { c })
        .collect();
    let mut spec = web::image::GRAD_EMPTY;
    let ok = web::image::css_gradient(&bytes, w, h, &mut spec);
    println!(
        "cssgrad {:?} {}x{} ok={} kind={} stops={}",
        text, w, h, ok, spec.kind, spec.n
    );
    if !ok {
        return false;
    }
    let mut i = 0;
    while i < spec.n as usize {
        let s = spec.stops[i];
        println!("  stop {} off={:.3} color={:#010x}", i, s.off, s.color);
        i += 1;
    }
    let mut out = vec![0u32; w * h];
    web::image::grad_fill(&spec, w, h, &mut out);
    for frac in [0usize, 1, 2, 4] {
        let x = (w * frac / 8).min(w - 1);
        let y = h / 2;
        println!("  sample x={} -> {:#010x}", x, out[y * w + x]);
    }
    true
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    // The faithful fixed-size ImageStore is 16 MiB and every `ImageStore::new()`
    // passes through a stack temporary before landing in its Box; give the test
    // thread room for several of those at once.
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(move || {
            if args.len() >= 4 && args[1] == "dump" {
                dump(&args[2], &args[3])
            } else if args.len() >= 3 && args[1] == "ink" {
                ink(&args[2..])
            } else if args.len() == 5 && args[1] == "cssgrad" {
                cssgrad(&args[2], &args[3], &args[4])
            } else {
                run()
            }
        })
        .expect("spawn test thread");
    let ok = handle.join().unwrap_or(false);
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}


/// `<img srcset>` / `sizes` selection: pure function, exact expectations.
fn srcset_tests(st: &mut Stats) {
    println!("== srcset / sizes ==");
    let mut url = [0u8; 256];
    // Two candidates, box covers the 320 px one.
    let r = web::image::pick_srcset(
        b"small.jpg 320w, big.jpg 640w",
        b"",
        300,
        480,
        &mut url,
    );
    match r {
        Some(p) => {
            st.expect(p.width == 320, "srcset picks 320w for a 300px box", "wrong width");
            st.expect(
                &url[..p.len] == b"small.jpg",
                "srcset copies the chosen URL",
                "wrong URL bytes",
            );
        }
        None => st.bad("srcset picks 320w for a 300px box", "no candidate"),
    }
    // Nothing covers the box: widest wins.
    let r = web::image::pick_srcset(b"a.jpg 100w, b.jpg 200w", b"", 400, 480, &mut url);
    st.expect(
        r.map(|p| p.width) == Some(200),
        "srcset falls back to the widest candidate",
        "fallback wrong",
    );
    // `sizes` overrides the box: 50vw of 800 = 400 -> 480w candidate.
    let r = web::image::pick_srcset(
        b"a.jpg 320w, b.jpg 480w, c.jpg 800w",
        b"(max-width: 600px) 100vw, 50vw",
        200,
        800,
        &mut url,
    );
    st.expect(
        r.map(|p| p.width) == Some(480),
        "sizes 50vw of 800px picks 480w",
        "sizes evaluation wrong",
    );
    // Media condition matches the narrow viewport first: 200px, not 50vw.
    let r = web::image::pick_srcset(
        b"a.jpg 320w, b.jpg 640w",
        b"(max-width: 600px) 200px, 50vw",
        200,
        480,
        &mut url,
    );
    st.expect(
        r.map(|p| p.width) == Some(320),
        "sizes max-width branch picks 320w",
        "media condition wrong",
    );
    st.expect(
        web::image::sizes_width(b"100vw", 480) == 480,
        "sizes 100vw equals the viewport",
        "vw maths wrong",
    );
    // `x` descriptors: DPR 1 means box_w * x.
    let r = web::image::pick_srcset(b"a.jpg 1x, b.jpg 2x", b"", 150, 480, &mut url);
    st.expect(
        r.map(|p| p.width) == Some(150),
        "srcset 1x picks the CSS width",
        "x descriptor wrong",
    );
    // URL with a comma inside, comma separator without spaces.
    let r = web::image::pick_srcset(
        b"https://cdn/x,a.jpg 200w,https://cdn/y.jpg 400w",
        b"",
        300,
        480,
        &mut url,
    );
    match r {
        Some(p) => st.expect(
            p.width == 400 && &url[..p.len] == b"https://cdn/y.jpg",
            "srcset keeps URLs containing commas",
            "comma splitting wrong",
        ),
        None => st.bad("srcset keeps URLs containing commas", "no candidate"),
    }
    // Empty attribute: no candidate, caller falls back to `src`.
    st.expect(
        web::image::pick_srcset(b"   ", b"", 100, 480, &mut url).is_none(),
        "empty srcset selects nothing",
        "empty srcset returned a candidate",
    );
}

/// ICO: PNG entries and BMP entries (with and without the AND mask).
fn ico_tests(st: &mut Stats, dir: &str) {
    println!("== ico ==");
    for (name, want_fmt) in [
        ("icon_png.ico", Format::Ico),
        ("icon_bmp32.ico", Format::Ico),
        ("icon_bmp8.ico", Format::Ico),
        ("icon_cursor.cur", Format::Cur),
    ] {
        let path = format!("{}{}", dir, name);
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(e) => {
                st.bad(name, &format!("read error: {}", e));
                continue;
            }
        };
        st.expect(
            format(&data) == want_fmt,
            &format!("{} sniffs as {}", name, fmt_name(want_fmt)),
            "format sniff failed",
        );
        let mut store = Box::new(ImageStore::new());
        match decode(&data, &mut store) {
            Some(id) => {
                let img = store.get(id).copied().expect("image present");
                st.expect(
                    img.w > 0 && img.h > 0 && img.src_w == img.w && img.src_h == img.h,
                    &format!("{} decodes {}x{}", name, img.w, img.h),
                    "unexpected dimensions",
                );
                let base = img.off as usize;
                let n = img.px as usize;
                let opaque = store.px[base..base + n].iter().any(|p| (*p & 0xff) == 0xff);
                st.expect(opaque, &format!("{} has opaque pixels", name), "all transparent");
            }
            None => st.bad(name, "decode returned None"),
        }
    }
}
