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
mod web {
    pub const MAX_IMAGES: usize = 24;
    pub const MAX_IMG_PX: usize = 512 * 1024;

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
        pub off: u32,
        pub px: u32,
    }

    impl Image {
        pub const EMPTY: Image = Image {
            key: Str::EMPTY,
            w: 0,
            h: 0,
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
            if w <= 0 || h <= 0 {
                return None;
            }
            let n = (w as usize).checked_mul(h as usize)?;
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
                off,
                px: n as u32,
            };
            Some((id, off))
        }
    }

    #[path = "../../../../user/kimi-gui/src/web/image.rs"]
    pub mod image;
}

use web::image::{decode, format, Format};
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
    // One fresh store per case: the arena is only 512K pixels in total, which
    // is far less than the sum of all fixtures.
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
    let (w, h, off, n) = match store.get(id) {
        Some(img) => (img.w as usize, img.h as usize, img.off as usize, img.px as usize),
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
    if n != w * h || off + n > store.px.len() {
        st.bad(label, "pixel arena range is inconsistent");
        return;
    }
    let px = &store.px[off..off + n];
    let hash = fnv(px);
    let sum = px_sum(px);
    if c.hash == 0 {
        st.ok(&format!("{}  {}x{} sum={}  (dims only)", label, w, h, sum));
        return;
    }
    if c.tol == 0 {
        if hash == c.hash && sum == c.sum {
            st.ok(&format!("{}  {}x{} hash={:016x} sum={}", label, w, h, hash, sum));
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
    expect_none(&mut st, &mut store, &fake_png(1024, 600, 8, 0), "reject 614400 px > budget");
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
        expect_none(&mut st, &mut store, &prog, "progressive JPEG returns None");
    }

    // Exact budget: 512x512 twice fills MAX_IMG_PX exactly, a third fails.
    println!("== budget / arena limits ==");
    let big = fs::read(format!("{}{}", dir, "big512.png")).unwrap_or_default();
    let mut store3 = Box::new(ImageStore::new());
    let store3 = &mut *store3;
    let a = decode(&big, store3);
    let b = decode(&big, store3);
    st.expect(
        a.is_some() && b.is_some(),
        "512x512 decodes twice (262144 px each)",
        "one of the two decodes failed",
    );
    st.expect(
        store3.used == 512 * 1024,
        &format!("arena exactly full ({})", store3.used),
        "arena accounting differs",
    );
    expect_none(&mut st, store3, &big, "third 512x512 rejected when arena is full");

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

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    // The faithful fixed-size ImageStore is 2 MiB; give the test thread room.
    let handle = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            if args.len() >= 4 && args[1] == "dump" {
                dump(&args[2], &args[3])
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
