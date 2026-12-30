//! Runtime appearance: theme palette + UI font selection.
//!
//! The GUI's colours used to be hardcoded constants duplicated across modules.
//! They are now read from a global atomic palette (`BLACK()`, `SURFACE()`,
//! `TEXT()`, `RED()`, …) so a theme can be applied at runtime — from the
//! Marketplace app or Settings — and persisted to `/disk/config.cfg`. The
//! default pairs a dark blue-violet palette with a seaside wallpaper.
//! Existing preset IDs stay stable so old config files keep their appearance.

#![allow(non_snake_case)]

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};

use crate::font_data::{self, Font};
use libkimi as k;

struct Pal {
    black: AtomicU32,
    surface: AtomicU32,
    surface_hi: AtomicU32,
    surface_max: AtomicU32,
    outline: AtomicU32,
    text: AtomicU32,
    muted: AtomicU32,
    accent: AtomicU32,
    accent_dim: AtomicU32,
    green: AtomicU32,
    panel: AtomicU32,
    /// Interactive accent (switches, selection, active indicators). The
    /// cheip-os palette makes this the lime that carries every "on" state.
    primary: AtomicU32,
    /// One step darker than `primary`, for tracks and pressed states.
    primary_dim: AtomicU32,
    /// Label colour on top of a `primary` fill.
    on_primary: AtomicU32,
    /// Dock plate: one step darker than the icon tiles it holds.
    dock: AtomicU32,
}

static P: Pal = Pal {
    black: AtomicU32::new(0x111329),
    surface: AtomicU32::new(0x1e223e),
    surface_hi: AtomicU32::new(0x2a3050),
    surface_max: AtomicU32::new(0x393f64),
    outline: AtomicU32::new(0x383f61),
    text: AtomicU32::new(0xf8f7ff),
    muted: AtomicU32::new(0xb5bbdb),
    accent: AtomicU32::new(0xff92ac),
    accent_dim: AtomicU32::new(0x522a45),
    green: AtomicU32::new(0x73e3c6),
    panel: AtomicU32::new(0x151931),
    primary: AtomicU32::new(0xbeb5ff),
    primary_dim: AtomicU32::new(0x39365f),
    on_primary: AtomicU32::new(0x221b49),
    dock: AtomicU32::new(0x1e223e),
};

pub const TWILIGHT: usize = 8;
pub const BLOSSOM: usize = 9;
pub const MOONRISE: u8 = 5;
pub const SPRING: u8 = 6;
pub const SUNSET: u8 = 7;
pub const LANTERN: u8 = 8;
pub const SNOWFALL: u8 = 9;
pub const RAINY: u8 = 10;
pub const IMPORTED: u8 = 11;
pub const MAX_WALLPAPER: u8 = IMPORTED;
static ASSET_SLOT: AtomicU8 = AtomicU8::new(0);
static LOCK_STYLE: AtomicU8 = AtomicU8::new(0);

pub fn asset_slot() -> u8 { ASSET_SLOT.load(Ordering::Relaxed) }
pub fn set_asset_slot(slot:u8) { ASSET_SLOT.store(slot.min(2),Ordering::Relaxed); }
pub fn lock_style() -> u8 { LOCK_STYLE.load(Ordering::Relaxed) }
pub fn set_lock_style(style:u8) { LOCK_STYLE.store(style.min(2),Ordering::Relaxed); }

pub fn set_primary(primary: u32, dim: u32, ink: u32) {
    P.primary.store(primary, Ordering::Relaxed);
    P.primary_dim.store(dim, Ordering::Relaxed);
    P.on_primary.store(ink, Ordering::Relaxed);
}

pub fn colors() -> [u32;11] {
    [BLACK(),SURFACE(),SURFACE_HI(),SURFACE_MAX(),OUTLINE(),TEXT(),MUTED(),RED(),RED_DIM(),GREEN(),PANEL()]
}

static THEME: AtomicUsize = AtomicUsize::new(TWILIGHT);
static FONT: AtomicUsize = AtomicUsize::new(0);
static PET_SIZE: AtomicUsize = AtomicUsize::new(100);
static CUSTOM: AtomicUsize = AtomicUsize::new(0);
static mut CUSTOM_NAME: [u8; 24] = [0; 24];
static mut CUSTOM_NAME_LEN: usize = 0;

pub fn BLACK() -> u32 { P.black.load(Ordering::Relaxed) }
pub fn SURFACE() -> u32 { P.surface.load(Ordering::Relaxed) }
pub fn SURFACE_HI() -> u32 { P.surface_hi.load(Ordering::Relaxed) }
pub fn SURFACE_MAX() -> u32 { P.surface_max.load(Ordering::Relaxed) }
pub fn OUTLINE() -> u32 { P.outline.load(Ordering::Relaxed) }
pub fn TEXT() -> u32 { P.text.load(Ordering::Relaxed) }
pub fn MUTED() -> u32 { P.muted.load(Ordering::Relaxed) }
pub fn RED() -> u32 { P.accent.load(Ordering::Relaxed) }
pub fn RED_DIM() -> u32 { P.accent_dim.load(Ordering::Relaxed) }
pub fn GREEN() -> u32 { P.green.load(Ordering::Relaxed) }

/// Interactive accent: switches, selection rings, active indicators. RED()
/// stays the brand and destructive colour, so a column of "on" switches must
/// not read as a column of warnings.
pub fn ACCENT() -> u32 { P.primary.load(Ordering::Relaxed) }

/// Track colour under an on switch, one step darker than ACCENT().
pub fn ACCENT_DIM() -> u32 { P.primary_dim.load(Ordering::Relaxed) }

/// Label colour drawn on top of an ACCENT() fill.
pub fn ON_ACCENT() -> u32 { P.on_primary.load(Ordering::Relaxed) }
/// Dock plate colour: darker than the tiles it holds (cheip #111111).
pub fn DOCK() -> u32 { P.dock.load(Ordering::Relaxed) }
pub fn PANEL() -> u32 { P.panel.load(Ordering::Relaxed) }

/// A built-in theme preset (also the layout used by downloadable theme files).
pub struct ThemeDef {
    pub name: &'static str,
    pub black: u32,
    pub surface: u32,
    pub surface_hi: u32,
    pub surface_max: u32,
    pub outline: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_dim: u32,
    pub green: u32,
    pub panel: u32,
}

pub static THEMES: &[ThemeDef] = &[
    ThemeDef { name: "Cheip", black: 0x000000, surface: 0x1a1a1a, surface_hi: 0x242424, surface_max: 0x2a2a2a, outline: 0x2a2a2a, text: 0xffffff, muted: 0x9a9a9a, accent: 0xff453a, accent_dim: 0x4a1512, green: 0xc6ff3d, panel: 0x000000 },
    ThemeDef { name: "Graphite Light", black: 0xfafafa, surface: 0xf0f0f4, surface_hi: 0xe4e4ea, surface_max: 0xd6d6de, outline: 0xbcbcc8, text: 0x16161c, muted: 0x5e5e6a, accent: 0xe0352b, accent_dim: 0xf3cfcb, green: 0x1f8a4c, panel: 0xe8e8ee },
    ThemeDef { name: "Ocean", black: 0x0a1018, surface: 0x101c28, surface_hi: 0x182838, surface_max: 0x203448, outline: 0x2e4458, text: 0xeef4fa, muted: 0x8aa0b4, accent: 0x2b8fe0, accent_dim: 0x143a5c, green: 0x35c1a0, panel: 0x081018 },
    ThemeDef { name: "Forest", black: 0x0a120a, surface: 0x121e12, surface_hi: 0x1a2a1a, surface_max: 0x223622, outline: 0x304830, text: 0xeef6ee, muted: 0x8aa88a, accent: 0x46b060, accent_dim: 0x1c4024, green: 0x7ad08a, panel: 0x081008 },
    ThemeDef { name: "Sunset", black: 0x140e08, surface: 0x201610, surface_hi: 0x2c2018, surface_max: 0x382a20, outline: 0x4c3a2c, text: 0xfaf2ea, muted: 0xb49a86, accent: 0xe07b2b, accent_dim: 0x5c3414, green: 0xd0a035, panel: 0x100a06 },
    ThemeDef { name: "Lavender", black: 0x100e18, surface: 0x181428, surface_hi: 0x221c38, surface_max: 0x2c2448, outline: 0x3e3458, text: 0xf2eefa, muted: 0xa094b4, accent: 0x9b6de0, accent_dim: 0x3a285c, green: 0x6d9be0, panel: 0x0c0a14 },
    ThemeDef { name: "Mono", black: 0x080808, surface: 0x121212, surface_hi: 0x1c1c1c, surface_max: 0x262626, outline: 0x3a3a3a, text: 0xf0f0f0, muted: 0x8a8a8a, accent: 0xf0f0f0, accent_dim: 0x404040, green: 0xc0c0c0, panel: 0x0a0a0a },
    ThemeDef { name: "Nothing Dark", black: 0x00000000, surface: 0x141419, surface_hi: 0x1e1e25, surface_max: 0x27272f, outline: 0x353540, text: 0xf2f2f6, muted: 0x9393a0, accent: 0xe0352b, accent_dim: 0x5c1a16, green: 0x60d18a, panel: 0x0a0a0f },
    ThemeDef { name: "Twilight", black: 0x111329, surface: 0x1e223e, surface_hi: 0x2a3050, surface_max: 0x393f64, outline: 0x383f61, text: 0xf8f7ff, muted: 0xb5bbdb, accent: 0xff92ac, accent_dim: 0x522a45, green: 0x73e3c6, panel: 0x151931 },
    ThemeDef { name: "Blossom", black: 0xf4f3fc, surface: 0xffffff, surface_hi: 0xe8e7f9, surface_max: 0xdbdaf0, outline: 0xd9d7ec, text: 0x221f42, muted: 0x615f7b, accent: 0xb93361, accent_dim: 0xfbd9e8, green: 0x086b5c, panel: 0xebeafa },
];

pub fn is_light() -> bool {
    let c = BLACK();
    ((c >> 16 & 255) * 3 + (c >> 8 & 255) * 6 + (c & 255)) > 1280
}

pub fn mix(a: u32, b: u32, percent: u32) -> u32 {
    let t = percent.min(100);
    let channel = |shift: u32| (((a >> shift & 255) * (100 - t)
        + (b >> shift & 255) * t + 50) / 100) << shift;
    channel(16) | channel(8) | channel(0)
}

/// Interactive, tinted and foreground colours for a preset.
pub fn preset_primary(i: usize) -> (u32, u32, u32) {
    match i {
        TWILIGHT => (0xbeb5ff, 0x39365f, 0x221b49),
        BLOSSOM => (0x6252c6, 0xe6e1ff, 0xffffff),
        0 => (0xc6ff3d, 0x2a3a0e, 0),
        1 => (0x2959bc, 0xdbe6ff, 0xffffff),
        _ => (0x91baff, 0x233e6a, 0x101b30),
    }
}

pub fn theme_count() -> usize { THEMES.len() }
pub fn theme_name(i: usize) -> &'static str { THEMES[i].name }
pub fn active_theme() -> usize { THEME.load(Ordering::Relaxed) }

pub fn apply_theme(i: usize) {
    let i = if i < THEMES.len() { i } else { TWILIGHT };
    let t = &THEMES[i];
    P.black.store(t.black, Ordering::Relaxed);
    P.surface.store(t.surface, Ordering::Relaxed);
    P.surface_hi.store(t.surface_hi, Ordering::Relaxed);
    P.surface_max.store(t.surface_max, Ordering::Relaxed);
    P.outline.store(t.outline, Ordering::Relaxed);
    P.text.store(t.text, Ordering::Relaxed);
    P.muted.store(t.muted, Ordering::Relaxed);
    P.accent.store(t.accent, Ordering::Relaxed);
    P.accent_dim.store(t.accent_dim, Ordering::Relaxed);
    P.green.store(t.green, Ordering::Relaxed);
    P.panel.store(t.panel, Ordering::Relaxed);
    let (primary, primary_dim, on_primary) = preset_primary(i.min(THEMES.len() - 1));
    P.primary.store(primary, Ordering::Relaxed);
    P.primary_dim.store(primary_dim, Ordering::Relaxed);
    P.on_primary.store(on_primary, Ordering::Relaxed);
    P.dock.store(if i == 0 { 0x0011_1111 } else { t.surface }, Ordering::Relaxed);
    THEME.store(i, Ordering::Relaxed);
    CUSTOM.store(0, Ordering::Relaxed);
}

pub fn is_custom() -> bool { CUSTOM.load(Ordering::Relaxed) == 1 }

pub fn custom_name() -> &'static str {
    unsafe { core::str::from_utf8(&CUSTOM_NAME[..CUSTOM_NAME_LEN]).unwrap_or("Custom") }
}

/// Apply a palette parsed from a downloaded theme file (11 hex colours).
pub fn apply_custom(v: &[u32; 11], name: &str) {
    P.black.store(v[0], Ordering::Relaxed);
    P.surface.store(v[1], Ordering::Relaxed);
    P.surface_hi.store(v[2], Ordering::Relaxed);
    P.surface_max.store(v[3], Ordering::Relaxed);
    P.outline.store(v[4], Ordering::Relaxed);
    P.text.store(v[5], Ordering::Relaxed);
    P.muted.store(v[6], Ordering::Relaxed);
    P.accent.store(v[7], Ordering::Relaxed);
    P.accent_dim.store(v[8], Ordering::Relaxed);
    P.green.store(v[9], Ordering::Relaxed);
    P.panel.store(v[10], Ordering::Relaxed);
    P.primary.store(0x004f_8dff, Ordering::Relaxed);
    P.primary_dim.store(0x0023_4c8f, Ordering::Relaxed);
    P.on_primary.store(0x00ff_ffff, Ordering::Relaxed);
    P.dock.store(v[1], Ordering::Relaxed);
    unsafe {
        let nb = name.as_bytes();
        CUSTOM_NAME_LEN = nb.len().min(CUSTOM_NAME.len());
        CUSTOM_NAME[..CUSTOM_NAME_LEN].copy_from_slice(&nb[..CUSTOM_NAME_LEN]);
    }
    CUSTOM.store(1, Ordering::Relaxed);
    THEME.store(usize::MAX, Ordering::Relaxed);
}

/// Load a `.theme` file: 11 hex colours (RRGGBB), one per line, in palette order
/// black, surface, surface_hi, surface_max, outline, text, muted, accent,
/// accent_dim, green, panel. Applies it as a custom theme named `label`.
pub fn load_theme_file(path: &str, label: &str) -> bool {
    let Some((_, size)) = k::stat(path) else { return false };
    let Some(h) = k::open(path) else { return false };
    let mut buf = [0u8; 256];
    let want = (size as usize).min(buf.len());
    let n = k::read_file(h, 0, &mut buf[..want]);
    k::close(h);
    let mut v = [0u32; 11];
    let mut idx = 0usize;
    let mut cur = [0u8; 6];
    let mut cn = 0usize;
    let mut started = false;
    for &b in &buf[..n] {
        let hex = matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F');
        if hex {
            if cn < 6 { cur[cn] = b; cn += 1; }
            started = true;
        } else if started {
            if cn == 6 && idx < 11 { v[idx] = hex6(&cur); idx += 1; }
            cn = 0; started = false;
            if idx >= 11 { break; }
        }
    }
    if started && cn == 6 && idx < 11 { v[idx] = hex6(&cur); idx += 1; }
    if idx < 11 { return false; }
    apply_custom(&v, label);
    true
}

fn hex6(b: &[u8; 6]) -> u32 {
    let mut v = 0u32;
    for &c in b.iter() {
        let d = match c { b'0'..=b'9' => c - b'0', b'a'..=b'f' => c - b'a' + 10, b'A'..=b'F' => c - b'A' + 10, _ => 0 };
        v = (v << 4) | d as u32;
    }
    v
}

// ---- UI font selection -----------------------------------------------------

pub fn font_count() -> usize { 5 }
pub fn font_name(i: usize) -> &'static str {
    match i {
        1 => "Ndot-55",
        2 => "NType82 Mono",
        3 => "Pixel 8x8",
        4 => crate::font_store::name(),
        _ => "Nunito",
    }
}
pub fn active_font() -> usize { FONT.load(Ordering::Relaxed) }
pub fn apply_font(i: usize) { FONT.store(i.min(4), Ordering::Relaxed); }

/// Desktop pet size as a percentage of the pack's authored scale (50..=250).
pub fn pet_size() -> usize {
    PET_SIZE.load(Ordering::Relaxed).clamp(MIN_PET_SIZE, MAX_PET_SIZE)
}

/// Set the pet size, clamped, and persist it.
pub fn set_pet_size(pct: usize) {
    PET_SIZE.store(pct.clamp(MIN_PET_SIZE, MAX_PET_SIZE), Ordering::Relaxed);
    save();
}

pub const MIN_PET_SIZE: usize = 50;
/// The pet is anchored in a corner and clamped to stay on screen, so a large
/// ceiling is safe: 800% is roughly a quarter of the screen width on a 1080p
/// phone.
pub const MAX_PET_SIZE: usize = 800;
const PET_SIZE_STEP: usize = 25;

/// Next size up/down, in fixed steps within the allowed range.
pub fn pet_size_step(up: bool) -> usize {
    let cur = pet_size();
    if up {
        (cur + PET_SIZE_STEP).min(MAX_PET_SIZE)
    } else {
        cur.saturating_sub(PET_SIZE_STEP).max(MIN_PET_SIZE)
    }
}

/// The font used for proportional UI text (`Screen::text`).
///
/// A separate high-resolution face keeps shell changes independent of browser
/// layout and its CSS family metrics.
pub fn ui_font() -> &'static Font {
    match FONT.load(Ordering::Relaxed) {
        1 => &font_data::DOT,
        2 => &font_data::MONO,
        3 => &font_data::PIXEL,
        4 => crate::font_store::font().unwrap_or(&font_data::SANS),
        _ => match crate::font_store::shell() {
            Some(f) => f,
            None => &font_data::SANS,
        },
    }
}

// ---- persistence (/disk/config.cfg: "theme=N font=M") ----------------------

const CFG: &str = "/disk/config.cfg";
const CUSTOM_CFG: &str = "/disk/theme_custom.cfg";

/// The first five styles keep their original IDs.
pub static WALLPAPER: AtomicU8 = AtomicU8::new(MOONRISE);

/// Whether scene changes animate. Persisted for the same reason.
pub static ANIMATIONS: AtomicBool = AtomicBool::new(true);

pub fn wallpaper() -> u8 {
    WALLPAPER.load(Ordering::Relaxed)
}

pub fn set_wallpaper(style: u8) {
    WALLPAPER.store(style.min(MAX_WALLPAPER), Ordering::Relaxed);
}

pub fn animations() -> bool {
    ANIMATIONS.load(Ordering::Relaxed)
}

pub fn set_animations(on: bool) {
    ANIMATIONS.store(on, Ordering::Relaxed);
}

pub fn save() { let _ = try_save(); }

pub fn try_save() -> bool {
    let mut buf = [0u8; 192];
    let mut n = 0usize;
    n = put(&mut buf, n, b"theme=");
    if is_custom() {
        if !save_custom_palette() {return false;}
        n = put_dec(&mut buf, n, 99); // custom-theme sentinel
    } else {
        n = put_dec(&mut buf, n, THEME.load(Ordering::Relaxed));
    }
    n = put(&mut buf, n, b"\nfont=");
    n = put_dec(&mut buf, n, FONT.load(Ordering::Relaxed));
    n = put(&mut buf, n, b"\npetsize=");
    n = put_dec(&mut buf, n, pet_size());
    n = put(&mut buf, n, b"\nwallpaper=");
    n = put_dec(&mut buf, n, wallpaper() as usize);
    n = put(&mut buf, n, b"\nanimations=");
    n = put_dec(&mut buf, n, if animations() { 1 } else { 0 });
    for (field, value) in [
        ("assets",asset_slot() as usize), ("lock",lock_style() as usize),
        ("primary",ACCENT() as usize), ("dim",ACCENT_DIM() as usize), ("ink",ON_ACCENT() as usize),
    ] {
        n = put(&mut buf,n,b"\n");
        n = put(&mut buf,n,field.as_bytes());
        n = put(&mut buf,n,b"=");
        n = put_dec(&mut buf,n,value);
    }
    n = put(&mut buf, n, b"\n");
    replace("/disk/config.new",CFG,&buf[..n])
}

fn replace(temp:&str, dest:&str, data:&[u8]) -> bool {
    let Some(h) = k::create(temp) else {return false};
    let ok = k::write_file(h,0,data) == data.len();
    k::close(h);
    if ok && k::rename(temp,dest) {return true;}
    let _ = k::unlink(temp);
    false
}

pub fn color_file(cols:[u32;11]) -> [u8;77] {
    let mut out = [b'\n';77];
    for (i,v) in cols.iter().enumerate() {
        put_hex6(&mut out,i*7,*v);
    }
    out
}

fn save_custom_palette() -> bool {
    replace("/disk/theme_custom.new",CUSTOM_CFG,&color_file(colors()))
}

fn put_hex6(buf: &mut [u8], n: usize, v: u32) -> usize {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut tmp = [0u8; 6];
    for i in 0..6 {
        tmp[5 - i] = HEX[((v >> (i * 4)) & 0xf) as usize];
    }
    put(buf, n, &tmp)
}

fn put(buf: &mut [u8], n: usize, s: &[u8]) -> usize {
    let take = s.len().min(buf.len() - n);
    buf[n..n + take].copy_from_slice(&s[..take]);
    n + take
}

fn put_dec(buf: &mut [u8], n: usize, mut v: usize) -> usize {
    let mut tmp = [0u8; 20];
    let mut i = tmp.len();
    loop { i -= 1; tmp[i] = b'0' + (v % 10) as u8; v /= 10; if v == 0 { break; } }
    put(buf, n, &tmp[i..])
}

pub fn load() {
    apply_theme(TWILIGHT);
    set_asset_slot(0);
    set_lock_style(0);
    let Some((_, size)) = k::stat(CFG) else { return };
    let Some(h) = k::open(CFG) else { return };
    let mut buf = [0u8; 192];
    let want = (size as usize).min(buf.len());
    let n = k::read_file(h, 0, &mut buf[..want]);
    k::close(h);
    let data = &buf[..n];
    if let Some(t) = field(data, b"theme=") {
        if t == 99 {
            load_theme_file(CUSTOM_CFG, "Custom");
        } else {
            apply_theme(t);
        }
    }
    if let Some(f) = field(data, b"font=") { apply_font(f); }
    if let Some(s) = field(data, b"petsize=") {
        PET_SIZE.store(s.clamp(MIN_PET_SIZE, MAX_PET_SIZE), Ordering::Relaxed);
    }
    if let Some(w) = field(data, b"wallpaper=") {
        WALLPAPER.store(w.min(MAX_WALLPAPER as usize) as u8, Ordering::Relaxed);
    }
    set_asset_slot(field(data,b"assets=").unwrap_or(0).min(2) as u8);
    set_lock_style(field(data,b"lock=").unwrap_or(0).min(2) as u8);
    if let (Some(a),Some(d),Some(i)) = (field(data,b"primary="),field(data,b"dim="),field(data,b"ink=")) {
        if (a|d|i) <= 0xffffff { set_primary(a as u32,d as u32,i as u32); }
    }
    if let Some(a) = field(data, b"animations=") {
        ANIMATIONS.store(a != 0, Ordering::Relaxed);
    }
}

fn field(data: &[u8], key: &[u8]) -> Option<usize> {
    let pos = data.windows(key.len()).position(|w| w == key)?;
    let mut v = 0usize;
    let mut digits = 0;
    for &b in &data[pos + key.len()..] {
        if b < b'0' || b > b'9' { break; }
        v = v * 10 + (b - b'0') as usize;
        digits += 1;
        if digits > 8 { return None; }
    }
    if digits == 0 { None } else { Some(v) }
}
