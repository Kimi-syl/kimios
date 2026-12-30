//! Storage for an installed font (the Marketplace "Custom" font slot).
//!
//! Supports two compact bitmap formats, small enough to live in fixed static
//! buffers without an allocator:
//!
//! - `.kfont` v1 ("KFONT001"): em + 95 ASCII glyph records + 8-bit alpha atlas.
//! - `.kfont` v2 ("KFONT002"): em + ascent/descent + arbitrary Unicode glyphs
//!   referenced by a sorted (codepoint -> index) cmap + a larger alpha atlas.
//!   Produced from real outline fonts (TTF/OTF) by `tools/kfont_convert.py`.
//!
//! The built-in atlas typefaces (NType82 / Ndot / Mono / Pixel) stay in
//! `font_data`; this holds the most recently applied downloaded font.

use crate::font_data::{CmapEntry, Font, Glyph};
use libkimi as k;

const ZERO: Glyph = Glyph { advance: 0, x0: 0, y0: 0, w: 0, h: 0, offset: 0 };
const MAX_GLYPHS: usize = 512;
const ALPHA_CAP: usize = 131072;
const META_CAP: usize = 16384;

static mut GLYPHS: [Glyph; MAX_GLYPHS] = [ZERO; MAX_GLYPHS];
static mut CMAP: [CmapEntry; MAX_GLYPHS] = [CmapEntry { cp: 0, glyph: 0 }; MAX_GLYPHS];
static mut ALPHA: [u8; ALPHA_CAP] = [0; ALPHA_CAP];
static mut META: [u8; META_CAP] = [0; META_CAP];
static mut GLYPH_COUNT: usize = 0;
static mut CMAP_COUNT: usize = 0;
static mut ALPHA_LEN: usize = 0;
static mut VALID: bool = false;
static mut NAME: [u8; 24] = [0; 24];
static mut NAME_LEN: usize = 0;
static mut FONT: Font = Font {
    em: 8,
    ascent: 8,
    descent: 0,
    glyphs: &[],
    cmap: &[],
    alpha: &[],
};

pub fn valid() -> bool { unsafe { VALID } }

pub fn name() -> &'static str {
    unsafe { core::str::from_utf8(&NAME[..NAME_LEN]).unwrap_or("Custom") }
}

pub fn font() -> Option<&'static Font> {
    unsafe { if VALID { Some(&*core::ptr::addr_of!(FONT)) } else { None } }
}

fn rd_u16(d: &[u8], o: usize) -> u16 { u16::from_le_bytes([d[o], d[o + 1]]) }
fn rd_i16(d: &[u8], o: usize) -> i16 { i16::from_le_bytes([d[o], d[o + 1]]) }
fn rd_u32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

/// Validate an incoming pack before changing any live font storage.
pub(crate) fn check(data: &[u8]) -> bool {
    if data.len() < 32 || !(1..=256).contains(&rd_u16(data,8)) {return false;}
    let (base, gc, cc, alen) = match &data[..8] {
        b"KFONT002" => (32,rd_u16(data,16) as usize,rd_u16(data,18) as usize,rd_u32(data,24) as usize),
        b"KFONT001" if rd_u16(data,10)==95 => (12,95,0,data.len().saturating_sub(12+95*16)),
        _=>return false,
    };
    let off = base + gc * 16;
    if gc==0 || gc>MAX_GLYPHS || cc>MAX_GLYPHS || alen==0 || alen>ALPHA_CAP
        || off+cc*8+alen!=data.len() {return false;}
    for i in 0..gc {
        let at=base+i*16;
        let (w,h)=(rd_u16(data,at+6) as usize,rd_u16(data,at+8) as usize);
        if w>512 || h>512 || rd_u16(data,at)>1024 || rd_u32(data,at+10) as usize+w*h>alen {return false;}
    }
    for i in 0..cc {
        let at=off+i*8;
        let cp=rd_u32(data,at);
        if char::from_u32(cp).is_none() || (i>0 && rd_u32(data,at-8)>=cp) || rd_u16(data,at+4) as usize>=gc {return false;}
    }
    true
}

/// Reconstruct the selected custom font, including a v2 Unicode map.
pub(crate) fn export_bytes(out: &mut [u8]) -> Option<usize> {
    if !valid() {return None;}
    unsafe {
        let meta=&*core::ptr::addr_of!(META);
        let n=if &meta[..8]==b"KFONT002" {32+GLYPH_COUNT*16+CMAP_COUNT*8} else {12+95*16};
        let size=n+ALPHA_LEN;
        out.get_mut(..n)?.copy_from_slice(&meta[..n]);
        out.get_mut(n..size)?.copy_from_slice(&(&*core::ptr::addr_of!(ALPHA))[..ALPHA_LEN]);
        check(&out[..size]).then_some(size)
    }
}

/// Load a KFONT v1 or v2 file into the custom slot.
pub fn load(path: &str, label: &str) -> bool {
    let Some((_, size)) = k::stat(path) else { return false };
    let size = size as usize;
    if size < 32 { return false; }
    let Some(h) = k::open(path) else { return false };

    // Read the header first to size the metadata region.
    let mut hdr = [0u8; 32];
    if k::read_file(h, 0, &mut hdr) < 32 { k::close(h); return false; }
    let v2 = &hdr[..8] == b"KFONT002";
    let v1 = &hdr[..8] == b"KFONT001";
    if !v1 && !v2 { k::close(h); return false; }

    let (em, ascent, descent, gc, cc, meta_len, atlas_len) = if v2 {
        let em = rd_u16(&hdr, 8);
        let ascent = rd_i16(&hdr, 10);
        let descent = rd_i16(&hdr, 12);
        let gc = rd_u16(&hdr, 16) as usize;
        let cc = rd_u16(&hdr, 18) as usize;
        let alen = rd_u32(&hdr, 24) as usize;
        let ml = 32 + gc * 16 + cc * 8;
        if em == 0 || gc == 0 || gc > MAX_GLYPHS || cc > MAX_GLYPHS || ml > META_CAP {
            k::close(h); return false;
        }
        (em, ascent, descent, gc, cc, ml, alen)
    } else {
        let em = rd_u16(&hdr, 8);
        let count = rd_u16(&hdr, 10) as usize;
        if em == 0 || count != 95 { k::close(h); return false; }
        let ml = 12 + 95 * 16;
        (em, em as i16, 0i16, 95, 0, ml, size.saturating_sub(ml))
    };

    if meta_len + atlas_len > size || atlas_len > ALPHA_CAP { k::close(h); return false; }

    // Read metadata (glyph records + cmap) into BSS, then the atlas into BSS.
    let meta = unsafe { &mut *core::ptr::addr_of_mut!(META) };
    if k::read_file(h, 0, &mut meta[..meta_len]) < meta_len { k::close(h); return false; }
    let alen = atlas_len.min(ALPHA_CAP);
    let alpha = unsafe { &mut *core::ptr::addr_of_mut!(ALPHA) };
    let got = k::read_file(h, meta_len, &mut alpha[..alen]);
    k::close(h);
    if got < alen { return false; }

    unsafe {
        let glyphs = &mut *core::ptr::addr_of_mut!(GLYPHS);
        let cmap = &mut *core::ptr::addr_of_mut!(CMAP);
        let goff = if v2 { 32 } else { 12 };
        for i in 0..gc {
            let o = goff + i * 16;
            glyphs[i] = Glyph {
                advance: rd_u16(meta, o),
                x0: rd_i16(meta, o + 2),
                y0: rd_i16(meta, o + 4),
                w: rd_u16(meta, o + 6),
                h: rd_u16(meta, o + 8),
                offset: rd_u32(meta, o + 10),
            };
            let g = &glyphs[i];
            if g.w > 0 && g.h > 0 && (g.offset as usize + g.w as usize * g.h as usize) > alen {
                return false;
            }
        }
        if v2 {
            let coff = 32 + gc * 16;
            for i in 0..cc {
                let o = coff + i * 8;
                cmap[i] = CmapEntry { cp: rd_u32(meta, o), glyph: rd_u16(meta, o + 4) };
                if cmap[i].glyph as usize >= gc { return false; }
            }
        }
        GLYPH_COUNT = gc;
        CMAP_COUNT = cc;
        ALPHA_LEN = alen;
        FONT.em = em;
        FONT.ascent = ascent;
        FONT.descent = descent;
        FONT.glyphs = core::slice::from_raw_parts(glyphs.as_ptr(), gc);
        FONT.cmap = core::slice::from_raw_parts(cmap.as_ptr(), cc);
        FONT.alpha = core::slice::from_raw_parts(alpha.as_ptr(), alen);
        let lb = label.as_bytes();
        NAME_LEN = lb.len().min(NAME.len());
        NAME[..NAME_LEN].copy_from_slice(&lb[..NAME_LEN]);
        VALID = true;
    }
    true
}

/// Write the built-in Pixel font out as a `.kfont` v1 (seeds the repo asset).
pub fn export_pixel(path: &str) -> bool {
    let src = &crate::font_data::PIXEL;
    let mut buf = [0u8; 12 + 95 * 16 + 6080];
    buf[..8].copy_from_slice(b"KFONT001");
    buf[8..10].copy_from_slice(&src.em.to_le_bytes());
    buf[10..12].copy_from_slice(&95u16.to_le_bytes());
    for i in 0..95 {
        let g = &src.glyphs[i];
        let o = 12 + i * 16;
        buf[o..o + 2].copy_from_slice(&g.advance.to_le_bytes());
        buf[o + 2..o + 4].copy_from_slice(&g.x0.to_le_bytes());
        buf[o + 4..o + 6].copy_from_slice(&g.y0.to_le_bytes());
        buf[o + 6..o + 8].copy_from_slice(&g.w.to_le_bytes());
        buf[o + 8..o + 10].copy_from_slice(&g.h.to_le_bytes());
        buf[o + 10..o + 14].copy_from_slice(&g.offset.to_le_bytes());
    }
    let alen = src.alpha.len().min(6080);
    buf[12 + 95 * 16..12 + 95 * 16 + alen].copy_from_slice(&src.alpha[..alen]);
    let total = 12 + 95 * 16 + alen;
    let Some(h) = k::create(path) else { return false };
    let w = k::write_file(h, 0, &buf[..total]);
    k::close(h);
    w == total
}

// --- CJK fallback ---------------------------------------------------------
//
// The built-in typefaces and the downloaded `.kfont` slot are ASCII-only, so
// Japanese VRoid Hub model names rendered as blank rows. A CJK atlas generated
// by `tools/make_cjk_font.py` (JIS X 0208 level-1 kanji + kana + punctuation)
// ships in `.rodata` and is used as a per-glyph fallback.
//
// The blob is laid out exactly as `KFONT003`, and its glyph/cmap records are
// byte-compatible with `Glyph` and `(u32, u16)`, so the font borrows the bytes
// instead of copying them into BSS.

/// Byte size of `assets/cjk.kfont`; the compile fails if it is regenerated at a
/// different size (re-run the tool, then update this constant).
const CJK_BLOB_LEN: usize = 3205767;

#[repr(align(16))]
struct Blob([u8; CJK_BLOB_LEN]);

static CJK_BLOB: Blob = Blob(*include_bytes!("../assets/cjk.kfont"));

static mut CJK_FONT: Font = Font {
    em: 12,
    ascent: 11,
    descent: 2,
    glyphs: &[],
    cmap: &[],
    alpha: &[],
};
static mut CJK_VALID: bool = false;

/// The CJK fallback font, if it initialised.
pub fn cjk() -> Option<&'static Font> {
    // Lazy: the app boot path calls `init_cjk`, but harness/render entry points
    // do not, and a fallback that silently vanishes there hides font bugs.
    if unsafe { !CJK_VALID } {
        let _ = init_cjk();
    }
    unsafe {
        if CJK_VALID {
            Some(&*core::ptr::addr_of!(CJK_FONT))
        } else {
            None
        }
    }
}

/// Point the fallback slot at the bundled atlas. Safe to call more than once.
pub fn init_cjk() -> bool {
    if unsafe { CJK_VALID } {
        return true;
    }
    let b: &'static [u8] = unsafe { &(*core::ptr::addr_of!(CJK_BLOB)).0 };
    if b.len() < 32 || &b[..8] != b"KFONT003" {
        return false;
    }
    let em = rd_u16(b, 8);
    let ascent = rd_i16(b, 10);
    let descent = rd_i16(b, 12);
    let gc = rd_u16(b, 16) as usize;
    let cc = rd_u16(b, 18) as usize;
    let alen = rd_u32(b, 24) as usize;
    let cmap_off = 32 + gc * 16;
    let atlas_off = cmap_off + cc * 8;
    if em == 0 || gc == 0 || cc != gc || atlas_off + alen != b.len() {
        return false;
    }
    unsafe {
        let f = &mut *core::ptr::addr_of_mut!(CJK_FONT);
        f.em = em;
        f.ascent = ascent;
        f.descent = descent;
        f.glyphs = core::slice::from_raw_parts(b.as_ptr().add(32) as *const Glyph, gc);
        f.cmap = core::slice::from_raw_parts(b.as_ptr().add(cmap_off) as *const CmapEntry, cc);
        f.alpha = core::slice::from_raw_parts(b.as_ptr().add(atlas_off), alen);
        // Reject a blob whose records do not fit the atlas.
        for g in f.glyphs.iter() {
            if g.w > 0 && g.h > 0 && g.offset as usize + g.w as usize * g.h as usize > alen {
                CJK_VALID = false;
                return false;
            }
        }
        CJK_VALID = true;
    }
    true
}

// --- Family atlases -------------------------------------------------------
//
// A browser picks a face from `font-family`; the UI font is a serif, so every
// page came out in the wrong face. These two atlases are generated by
// `tools/make_latin_font.py` from Arial and Consolas at the same 12 px em as the
// CJK fallback, which lets the painter switch per style with no scaling maths.

const SANS_BLOB_LEN: usize = 32110;
const MONO_BLOB_LEN: usize = 29733;

#[repr(align(16))]
struct FamilyBlob<const N: usize>([u8; N]);

static SANS_BLOB: FamilyBlob<SANS_BLOB_LEN> = FamilyBlob(*include_bytes!("../assets/sans.kfont"));
static MONO_BLOB: FamilyBlob<MONO_BLOB_LEN> = FamilyBlob(*include_bytes!("../assets/mono.kfont"));

static mut SANS_FONT: Font = Font {
    em: 12,
    ascent: 11,
    descent: 3,
    glyphs: &[],
    cmap: &[],
    alpha: &[],
};
static mut SANS_VALID: bool = false;
static mut MONO_FONT: Font = Font {
    em: 12,
    ascent: 9,
    descent: 4,
    glyphs: &[],
    cmap: &[],
    alpha: &[],
};
static mut MONO_VALID: bool = false;

/// Borrow a `KFONT003` blob's records, rejecting a record that would read past
/// the atlas. Returns false and leaves the slot alone when the blob is bad.
fn attach(b: &'static [u8], f: *mut Font) -> bool {
    if b.len() < 32 || &b[..8] != b"KFONT003" {
        return false;
    }
    let em = rd_u16(b, 8);
    let ascent = rd_i16(b, 10);
    let descent = rd_i16(b, 12);
    let gc = rd_u16(b, 16) as usize;
    let cc = rd_u16(b, 18) as usize;
    let alen = rd_u32(b, 24) as usize;
    let cmap_off = 32 + gc * 16;
    let atlas_off = cmap_off + cc * 8;
    if em == 0 || gc == 0 || cc != gc || atlas_off + alen != b.len() {
        return false;
    }
    unsafe {
        let font = &mut *f;
        font.em = em;
        font.ascent = ascent;
        font.descent = descent;
        font.glyphs = core::slice::from_raw_parts(b.as_ptr().add(32) as *const Glyph, gc);
        font.cmap = core::slice::from_raw_parts(b.as_ptr().add(cmap_off) as *const CmapEntry, cc);
        font.alpha = core::slice::from_raw_parts(b.as_ptr().add(atlas_off), alen);
        for g in font.glyphs.iter() {
            if g.w > 0 && g.h > 0 && g.offset as usize + g.w as usize * g.h as usize > alen {
                return false;
            }
        }
    }
    true
}

/// The sans-serif page font, if it initialised.
pub fn sans() -> Option<&'static Font> {
    if unsafe { !SANS_VALID } {
        let _ = init_families();
    }
    unsafe {
        if SANS_VALID {
            Some(&*core::ptr::addr_of!(SANS_FONT))
        } else {
            None
        }
    }
}

/// The monospace page font, if it initialised.
pub fn mono() -> Option<&'static Font> {
    if unsafe { !MONO_VALID } {
        let _ = init_families();
    }
    unsafe {
        if MONO_VALID {
            Some(&*core::ptr::addr_of!(MONO_FONT))
        } else {
            None
        }
    }
}

/// `kind` 1 is sans, 2 is monospace, anything else is the caller's default.
pub fn family(kind: u8) -> Option<&'static Font> {
    match kind {
        1 => sans(),
        2 => mono(),
        _ => None,
    }
}

/// The face page text is laid out and painted in. Layout measures with the same
/// face the painter draws with, otherwise a line wraps at a different column
/// than the one it renders at. Falls back to the UI face if the atlas failed.
pub fn page_font() -> &'static Font {
    if unsafe { !SANS_VALID } {
        let _ = init_families();
    }
    unsafe {
        if SANS_VALID {
            &*core::ptr::addr_of!(SANS_FONT)
        } else {
            crate::theme::ui_font()
        }
    }
}

/// Point both family slots at the bundled atlases. Safe to call more than once.
pub fn init_families() -> bool {
    unsafe {
        if !SANS_VALID {
            let b: &'static [u8] = &(*core::ptr::addr_of!(SANS_BLOB)).0;
            SANS_VALID = attach(b, core::ptr::addr_of_mut!(SANS_FONT));
        }
        if !MONO_VALID {
            let b: &'static [u8] = &(*core::ptr::addr_of!(MONO_BLOB)).0;
            MONO_VALID = attach(b, core::ptr::addr_of_mut!(MONO_FONT));
        }
        SANS_VALID && MONO_VALID
    }
}

// The shell is laid out at 480 logical pixels, but typically paints at 2.25x.
// Keep the glyph masks in read-only storage and borrow the aligned records.
// Only the GUI thread initialises these slots, as for the family atlases above.
macro_rules! bundled_face {
    ($get:ident, $path:literal) => {
        pub fn $get() -> Option<&'static Font> {
            static BLOB: FamilyBlob<{ include_bytes!($path).len() }> =
                FamilyBlob(*include_bytes!($path));
            static mut FACE: Font = Font {
                em: 0, ascent: 0, descent: 0, glyphs: &[], cmap: &[], alpha: &[],
            };
            static mut VALID: bool = false;
            unsafe {
                if !VALID {
                    VALID = attach(&BLOB.0, core::ptr::addr_of_mut!(FACE));
                }
                if VALID { Some(&*core::ptr::addr_of!(FACE)) } else { None }
            }
        }
    };
}
bundled_face!(shell, "../assets/nunito.kfont");
bundled_face!(clock, "../assets/clock.kfont");

// --- 24 px title atlas ----------------------------------------------------
//
// Every built-in atlas is rasterised at a 12 px em and the renderer upscales it,
// so a scale-3 title is a blown-up bitmap with uneven stems. `tools/make_ui_font.py`
// bakes the Latin/punctuation/arrow set at 24 px; `draw::font_text` picks it
// when the requested em is 20 px or larger and draws it near 1:1.

/// Byte size of `assets/ui24.kfont`; the compile fails if it changes size (re-run
/// `python tools/make_ui_font.py`, then update this constant).
const UI24_BLOB_LEN: usize = 87972;

static UI24_BLOB: FamilyBlob<UI24_BLOB_LEN> = FamilyBlob(*include_bytes!("../assets/ui24.kfont"));

static mut UI24_FONT: Font = Font {
    em: 24,
    // The generator reports the glyphs already shifted so the baseline sits
    // one em below the draw top, matching the 11 px UI atlas.
    ascent: 24,
    descent: 6,
    glyphs: &[],
    cmap: &[],
    alpha: &[],
};
static mut UI24_VALID: bool = false;

/// The 24 px title atlas, if it initialised.
pub fn ui24() -> Option<&'static Font> {
    if unsafe { !UI24_VALID } {
        let _ = init_ui24();
    }
    unsafe {
        if UI24_VALID {
            Some(&*core::ptr::addr_of!(UI24_FONT))
        } else {
            None
        }
    }
}

/// Point the 24 px slot at the bundled atlas. Safe to call more than once.
pub fn init_ui24() -> bool {
    if unsafe { UI24_VALID } {
        return true;
    }
    let b: &'static [u8] = unsafe { &(*core::ptr::addr_of!(UI24_BLOB)).0 };
    let ok = attach(b, core::ptr::addr_of_mut!(UI24_FONT));
    unsafe {
        UI24_VALID = ok;
    }
    ok
}

// ---------------------------------------------------------------------------
// 48 px display atlas
// ---------------------------------------------------------------------------
//
// The lock-screen and Home-header clocks draw at scale 4-5, i.e. 44-55 px, and
// upscaling the 24 px atlas to twice its size puts the same uneven stems back
// that the title atlas removed. `tools/make_ui_font.py --size 48` bakes the
// display coverage (printable ASCII plus the dash/quote block) so the clock is
// rasterised near 1:1; `draw::resolve_glyph` picks it from 44 px up.

/// Byte size of `assets/ui48.kfont`; the compile fails if it changes size
/// (re-run `python tools/make_ui_font.py --size 48`, then update this
/// constant).
const UI48_BLOB_LEN: usize = 114485;

static UI48_BLOB: FamilyBlob<UI48_BLOB_LEN> = FamilyBlob(*include_bytes!("../assets/ui48.kfont"));

static mut UI48_FONT: Font = Font {
    em: 48,
    // The generator reports the glyphs already shifted so the baseline sits
    // one em below the draw top, matching the smaller UI atlases.
    ascent: 48,
    descent: 12,
    glyphs: &[],
    cmap: &[],
    alpha: &[],
};
static mut UI48_VALID: bool = false;

/// The 48 px display atlas, if it initialised.
pub fn ui48() -> Option<&'static Font> {
    if unsafe { !UI48_VALID } {
        let _ = init_ui48();
    }
    unsafe {
        if UI48_VALID {
            Some(&*core::ptr::addr_of!(UI48_FONT))
        } else {
            None
        }
    }
}

/// Point the 48 px slot at the bundled atlas. Safe to call more than once.
pub fn init_ui48() -> bool {
    if unsafe { UI48_VALID } {
        return true;
    }
    let b: &'static [u8] = unsafe { &(*core::ptr::addr_of!(UI48_BLOB)).0 };
    let ok = attach(b, core::ptr::addr_of_mut!(UI48_FONT));
    unsafe {
        UI48_VALID = ok;
    }
    ok
}

/// Append `v` in decimal to `buf` at `at`, returning the new offset.
fn diag_u32(buf: &mut [u8], at: usize, v: u32) -> usize {
    let mut tmp = [0u8; 10];
    let mut n = 0;
    let mut x = v;
    loop {
        tmp[n] = b'0' + (x % 10) as u8;
        x /= 10;
        n += 1;
        if x == 0 {
            break;
        }
    }
    let mut i = at;
    while n > 0 {
        n -= 1;
        if i < buf.len() {
            buf[i] = tmp[n];
            i += 1;
        }
    }
    i
}

/// Append `v` as four lowercase hex digits (codepoints are <= 0xFFFF here).
fn diag_hex4(buf: &mut [u8], at: usize, v: u32) -> usize {
    const DIG: &[u8; 16] = b"0123456789abcdef";
    let mut i = at;
    let mut sh = 12;
    loop {
        if i < buf.len() {
            buf[i] = DIG[((v >> sh) & 0xF) as usize];
            i += 1;
        }
        if sh == 0 {
            break;
        }
        sh -= 4;
    }
    i
}

fn diag_lit(buf: &mut [u8], at: usize, s: &[u8]) -> usize {
    let mut i = at;
    let mut j = 0;
    while j < s.len() && i < buf.len() {
        buf[i] = s[j];
        i += 1;
        j += 1;
    }
    i
}

/// Write a one-line-per-codepoint report of what the bundled fallback atlas
/// resolves `cps` to, plus the ink count of the stored bitmap. Used from the
/// GUI boot path to tell a bad atlas from a bad draw path on a real device,
/// where no debugger or print path is available.
pub fn diag(path: &str, cps: &[u32]) {
    let mut buf = [b' '; 1024];
    let mut at = 0usize;
    let (valid, gc, alen) = unsafe {
        let b: &'static [u8] = &(*core::ptr::addr_of!(CJK_BLOB)).0;
        (CJK_VALID, rd_u16(b, 16) as u32, rd_u32(b, 24))
    };
    at = diag_lit(&mut buf, at, b"valid=");
    at = diag_u32(&mut buf, at, valid as u32);
    at = diag_lit(&mut buf, at, b" gc=");
    at = diag_u32(&mut buf, at, gc);
    at = diag_lit(&mut buf, at, b" alen=");
    at = diag_u32(&mut buf, at, alen);
    buf[at] = b'\n';
    at += 1;
    for &cp in cps {
        let mut glyph = None;
        if let Some(f) = cjk() {
            glyph = f.glyph_for(cp);
        }
        at = diag_lit(&mut buf, at, b"cp=");
        at = diag_hex4(&mut buf, at, cp);
        match glyph {
            Some(g) => {
                at = diag_lit(&mut buf, at, b" g=");
                at = diag_u32(&mut buf, at, g.w as u32);
                at = diag_lit(&mut buf, at, b"x");
                at = diag_u32(&mut buf, at, g.h as u32);
                at = diag_lit(&mut buf, at, b" off=");
                at = diag_u32(&mut buf, at, g.offset);
                let mut ink = 0u32;
                if let Some(f) = cjk() {
                    let n = g.w as usize * g.h as usize;
                    let base = g.offset as usize;
                    if base + n <= f.alpha.len() {
                        let mut i = 0;
                        while i < n {
                            if f.alpha[base + i] > 128 {
                                ink += 1;
                            }
                            i += 1;
                        }
                    }
                }
                at = diag_lit(&mut buf, at, b" ink=");
                at = diag_u32(&mut buf, at, ink);
            }
            None => {
                at = diag_lit(&mut buf, at, b" missing");
            }
        }
        buf[at] = b'\n';
        at += 1;
    }
    if let Some(h) = crate::k::create(path) {
        let _ = crate::k::write_file(h, 0, &buf[..at]);
        crate::k::close(h);
    }
}
