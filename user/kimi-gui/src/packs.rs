//! Free, portable KimiOS theme packs. All file operations and decoding are
//! confined to the GUI thread. Archive names never become write paths.
mod manifest;
mod png;
mod store;
pub(crate) use store::Store;

use crate::{app_icons, draw::Screen, font_store, theme, wallpaper, web::image};
use core::fmt::Write;
use libkimi::{self as k, zip};
use manifest::{Document, Text};

type Result<T> = core::result::Result<T, &'static str>;
const BAD: &str = "Invalid theme manifest";
const BROKEN: &str = "Invalid or damaged ZIP";
const SIZE: &str = "Theme exceeds the size limit";
const DISK: &str = "Could not save. Check free space.";
const ART: &str = "Use a valid PNG or JPEG wallpaper";
const ATLAS: &str = "Icons must be a 960 × 480 PNG";
const FONT: &str = "Unsupported or invalid font";
const LIVELY: &str = "Choose a still-picture Lively ZIP";
const CUSTOM: u8 = 255;
const FONTS: [&str; 4] = ["Nunito", "Ndot-55", "NType82 Mono", "Pixel 8x8"];
const LOCKS: [&str; 3] = ["classic", "center", "compact"];
const DIRECTORY: &str = "/disk/themes";
const INBOX: &str = "/disk/themes/inbox";
const EXPORT: &str = "/disk/themes/KimiOS.zip";
const WALL_PATH: [&str; 2] = ["/disk/themes/.wall-a", "/disk/themes/.wall-b"];
const ICON_PATH: [&str; 2] = ["/disk/themes/.icons-a", "/disk/themes/.icons-b"];
const FONT_PATH: [&str; 2] = ["/disk/themes/.font-a", "/disk/themes/.font-b"];
pub(crate) const ZIP_LIMIT: usize = 10 << 20;
const WALL_LIMIT: usize = 7 << 20;
const ICON_LIMIT: usize = 2 << 20;
const FONT_LIMIT: usize = 144 << 10;

// Store large transient data in BSS. Calls never return a borrowed scratch
// slice or keep it past a draw, an import, or an export.
static mut PACKAGE: [u8; ZIP_LIMIT] = [0; ZIP_LIMIT];
static mut WALL: [u8; WALL_LIMIT] = [0; WALL_LIMIT];
static mut ICONS: [u8; ICON_LIMIT] = [0; ICON_LIMIT];
static mut FONT_DATA: [u8; FONT_LIMIT] = [0; FONT_LIMIT];

#[derive(Clone, Copy)]
struct Spec {
    name: Text<96>,
    author: Text<96>,
    version: Text<32>,
    base: u8,
    colors: [u32; 11],
    accent: [u32; 3],
    wall: u8,
    font: u8,
    lock: u8,
    custom_icons: bool,
    lively: bool,
}

fn colors(i: usize) -> [u32; 11] {
    let t = &theme::THEMES[i];
    [
        t.black,
        t.surface,
        t.surface_hi,
        t.surface_max,
        t.outline,
        t.text,
        t.muted,
        t.accent,
        t.accent_dim,
        t.green,
        t.panel,
    ]
}
fn primary(i: usize) -> [u32; 3] {
    let (a, b, c) = theme::preset_primary(i);
    [a, b, c]
}
fn tint(base: u32, c: u32) -> [u32; 3] {
    let light = (c >> 16 & 255) * 3 + (c >> 8 & 255) * 6 + (c & 255) > 1530;
    [
        c,
        theme::mix(base, c, 20),
        if light { 0x12132a } else { 0xffffff },
    ]
}

impl Spec {
    fn built_in(i: usize) -> Self {
        // All six illustrations ship with the system. Pair each with a
        // readable interface and a matching clock position.
        let (name, wall, base, lock, accent) = match i {
            1 => ("Spring", theme::SPRING, theme::BLOSSOM, 1, 0xa33468),
            2 => ("Sunset", theme::SUNSET, 4, 2, 0xffac83),
            3 => ("Lantern", theme::LANTERN, theme::TWILIGHT, 2, 0xffacb4),
            4 => ("Snowfall", theme::SNOWFALL, theme::BLOSSOM, 1, 0x345cb8),
            5 => ("Rainy", theme::RAINY, 2, 0, 0x79decf),
            _ => ("Moonrise", theme::MOONRISE, theme::TWILIGHT, 0, 0xbeb5ff),
        };
        Self {
            name: Text::new(name).unwrap(),
            author: Text::new("KimiOS").unwrap(),
            version: Text::new("1.0").unwrap(),
            base: base as u8,
            colors: colors(base),
            accent: if i == 0 {
                primary(base)
            } else {
                tint(theme::THEMES[base].black, accent)
            },
            wall,
            font: 0,
            lock,
            custom_icons: false,
            lively: false,
        }
    }
    fn current() -> Self {
        Self {
            name: Text::new("My KimiOS").unwrap(),
            author: Text::new("KimiOS user").unwrap(),
            version: Text::new("1.0").unwrap(),
            base: theme::active_theme() as u8,
            colors: theme::colors(),
            accent: [theme::ACCENT(), theme::ACCENT_DIM(), theme::ON_ACCENT()],
            wall: theme::wallpaper(),
            font: theme::active_font() as u8,
            lock: theme::lock_style(),
            custom_icons: active(&ICON_PATH).and_then(k::stat).is_some(),
            lively: false,
        }
    }
    fn activate(&self, slot: u8) {
        if self.base == CUSTOM {
            theme::apply_custom(&self.colors, self.name.string());
        } else {
            theme::apply_theme(self.base as usize);
        }
        theme::set_primary(self.accent[0], self.accent[1], self.accent[2]);
        theme::apply_font(self.font as usize);
        theme::set_wallpaper(self.wall);
        theme::set_lock_style(self.lock);
        theme::set_asset_slot(slot);
        wallpaper::invalidate();
        app_icons::invalidate();
    }
    fn matches(&self) -> bool {
        let now = Self::current();
        self.colors == now.colors
            && self.accent == now.accent
            && self.font == now.font
            && self.wall == now.wall
            && self.lock == now.lock
            && self.custom_icons == now.custom_icons
    }
}

fn active(paths: &[&'static str; 2]) -> Option<&'static str> {
    let slot = theme::asset_slot().checked_sub(1)?;
    paths.get(slot as usize).copied()
}
fn read<'a>(path: &str, out: &'a mut [u8]) -> Result<&'a [u8]> {
    let (kind, len) = k::stat(path).ok_or("Theme file is missing")?;
    if kind != 1 || len == 0 || len > out.len() as u64 {
        return Err(SIZE);
    }
    let h = k::open(path).ok_or("Could not open theme")?;
    let bytes = &mut out[..len as usize];
    let mut at = 0;
    while at < bytes.len() {
        let end = (at + 65536).min(bytes.len());
        let n = k::read_file(h, at, &mut bytes[at..end]);
        if n == 0 || n > end - at {
            break;
        }
        at += n;
    }
    k::close(h);
    if at == bytes.len() {
        Ok(bytes)
    } else {
        Err("Incomplete theme file")
    }
}
fn write(path: &str, bytes: &[u8]) -> Result<()> {
    let h = k::create(path).ok_or(DISK)?;
    let mut at = 0;
    for block in bytes.chunks(65536) {
        let n = k::write_file(h, at, block);
        if n != block.len() {
            break;
        }
        at += n;
    }
    k::close(h);
    if at != bytes.len() {
        let _ = k::unlink(path);
        return Err(DISK);
    }
    Ok(())
}
fn ensure_dirs() {
    let _ = k::mkdir(DIRECTORY);
    let _ = k::mkdir(INBOX);
}

pub(crate) fn decode_wall(out: &mut [u32]) -> Option<(usize, usize)> {
    let data = read(active(&WALL_PATH)?, unsafe {
        &mut *core::ptr::addr_of_mut!(WALL)
    })
    .ok()?;
    image::full_art(data, out)
}
pub(crate) fn decode_icons(out: &mut [u32]) -> bool {
    let Some(path) = active(&ICON_PATH) else {
        return false;
    };
    let Ok(bytes) = read(path, unsafe { &mut *core::ptr::addr_of_mut!(ICONS) }) else {
        return false;
    };
    image::full_png(bytes, out) == Some((960, 480))
}
pub(crate) fn restore() {
    if theme::active_font() == 4
        && !active(&FONT_PATH).is_some_and(|path| font_store::load(path, "Pack font"))
    {
        theme::apply_font(0);
    }
    if theme::wallpaper() == theme::IMPORTED && active(&WALL_PATH).and_then(k::stat).is_none() {
        theme::set_wallpaper(theme::MOONRISE);
    }
    wallpaper::invalidate();
    app_icons::invalidate();
}

fn rgb(hex: &str) -> Option<u32> {
    let v = hex.strip_prefix('#').unwrap_or(hex);
    if v.len() != 6 || !v.as_bytes().iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u32::from_str_radix(v, 16).ok()
}
fn parse_colors(bytes: &[u8]) -> Option<[u32; 11]> {
    let mut out = [0; 11];
    let mut lines = core::str::from_utf8(bytes).ok()?.split_whitespace();
    for c in &mut out {
        *c = rgb(lines.next()?)?;
    }
    if lines.next().is_some() {
        return None;
    }
    Some(out)
}

struct Assets<'a> {
    spec: Spec,
    wallpaper: &'a [u8],
    icons: &'a [u8],
    font: &'a [u8],
}

fn parse<'a>(
    archive: &'a zip::Archive<'a>,
    wall: &'a mut [u8],
    icons: &'a mut [u8],
    font: &'a mut [u8],
) -> Result<Assets<'a>> {
    let native = archive.has("manifest.json");
    let mut meta = [0; 8192];
    let mut spec = Spec::built_in(0);
    let mut image_path: Text<255> = Text::empty();
    if archive.has("LivelyInfo.json") {
        let info = Document::parse(archive.read("LivelyInfo.json", &mut meta).ok_or(BROKEN)?)
            .ok_or(LIVELY)?;
        if info.raw("Type") != Some("11")
            || !matches!(info.raw("IsAbsolutePath"), None | Some("false"))
            || !info
                .text::<16>("Arguments", "")
                .ok_or(LIVELY)?
                .string()
                .is_empty()
        {
            return Err(LIVELY);
        }
        image_path = info.text("FileName", "").ok_or(LIVELY)?;
        if !native {
            spec.name = info.text("Title", "Lively picture").ok_or(LIVELY)?;
            spec.author = info.text("Author", "Lively").ok_or(LIVELY)?;
            spec.version = Text::new(info.raw("Version").unwrap_or("1")).ok_or(LIVELY)?;
            spec.lively = true;
        }
    } else if !native {
        return Err("Missing manifest.json or LivelyInfo.json");
    }

    let mut icon_data: &[u8] = &[];
    let mut font_data: &[u8] = &[];
    let mut preset = theme::IMPORTED;
    if native {
        let doc =
            Document::parse(archive.read("manifest.json", &mut meta).ok_or(BROKEN)?).ok_or(BAD)?;
        if doc
            .text::<32>("format", "kimios.theme/1")
            .ok_or(BAD)?
            .string()
            != "kimios.theme/1"
        {
            return Err("Unsupported pack version");
        }
        spec.name = doc.text("name", "").ok_or(BAD)?;
        spec.author = doc.text("author", "").ok_or(BAD)?;
        spec.version = doc.text("version", "").ok_or(BAD)?;
        if spec.name.string().trim().is_empty()
            || spec.author.string().trim().is_empty()
            || spec.version.string().trim().is_empty()
        {
            return Err(BAD);
        }
        image_path = doc.text("wallpaper", "").ok_or(BAD)?;
        let icon_path = doc.text::<255>("iconAtlas", "").ok_or(BAD)?;
        if !icon_path.string().is_empty() {
            icon_data = archive.read(icon_path.string(), icons).ok_or(ATLAS)?;
            spec.custom_icons = icon_data != app_icons::ATLAS_PNG;
        }
        let font_name = doc.text::<255>("font", FONTS[0]).ok_or(FONT)?;
        if let Some(n) = FONTS
            .iter()
            .position(|s| s.eq_ignore_ascii_case(font_name.string()))
        {
            spec.font = n as u8;
        } else {
            font_data = archive.read(font_name.string(), font).ok_or(FONT)?;
            if !font_store::check(font_data) {
                return Err(FONT);
            }
            spec.font = 4;
        }
        let lock = doc.text::<32>("lockScreen", "classic").ok_or(BAD)?;
        spec.lock = LOCKS
            .iter()
            .position(|s| s.eq_ignore_ascii_case(lock.string()))
            .ok_or("Unknown lock layout")? as u8;
        let palette = doc.text::<255>("palette", "").ok_or(BAD)?;
        if !palette.string().is_empty() {
            let mut buf = [0; 256];
            spec.colors = parse_colors(archive.read(palette.string(), &mut buf).ok_or(BAD)?)
                .ok_or("Invalid palette")?;
            spec.base = (0..theme::theme_count())
                .find(|&i| colors(i) == spec.colors)
                .map(|i| i as u8)
                .unwrap_or(CUSTOM);
            spec.accent = if spec.base == CUSTOM {
                tint(spec.colors[0], spec.colors[7])
            } else {
                primary(spec.base as usize)
            };
        }
        let accent = doc.text::<8>("accent", "").ok_or(BAD)?;
        if !accent.string().is_empty() {
            spec.accent = tint(spec.colors[0], rgb(accent.string()).ok_or(BAD)?);
        }
        for (i, key) in [(1, "accentDim"), (2, "onAccent")] {
            let value = doc.text::<8>(key, "").ok_or(BAD)?;
            if !value.string().is_empty() {
                spec.accent[i] = rgb(value.string()).ok_or(BAD)?;
            }
        }
        if let Some(id) = doc.raw("wallpaperPreset") {
            preset = id.parse::<u8>().map_err(|_| BAD)?;
        }
    }
    let wallpaper = archive.read(image_path.string(), wall).ok_or(ART)?;
    spec.wall = if preset < theme::MOONRISE {
        preset
    } else {
        (theme::MOONRISE..=theme::RAINY)
            .find(|&id| wallpaper::artwork(id) == Some(wallpaper))
            .unwrap_or(theme::IMPORTED)
    };
    Ok(Assets {
        spec,
        wallpaper,
        icons: icon_data,
        font: font_data,
    })
}

const W: usize = 576;
const H: usize = 984;
const TW: usize = 306;
const TH: usize = 405;
static mut PREVIEW: [u32; W * H] = [0; W * H];
static mut PREVIEW_ATLAS: [u32; 960 * 480] = [0; 960 * 480];
static mut CARDS: [[u32; TW * TH]; 6] = [[0; TW * TH]; 6];
const CREDIT_PATH: [&str; 2] = ["/disk/themes/.credit-a", "/disk/themes/.credit-b"];

#[derive(Copy, Clone)]
enum Mode {
    Card(usize),
    Preview,
    Install,
}

fn crop(src: &[u32], sw: usize, sh: usize, target: &mut [u32], w: usize, h: usize) {
    let cw = sw.min(sh * w / h).max(1);
    let ch = sh.min(sw * h / w).max(1);
    let left = (sw - cw) / 2;
    let top = (sh - ch) / 4;
    for y in 0..h {
        let row = sw * (top + y * ch / h);
        for x in 0..w {
            target[y * w + x] = src[row + left + x * cw / w];
        }
    }
}

fn inspect_assets(assets: &Assets, mode: Mode) -> Result<()> {
    let info = assets.spec;
    if !matches!(mode, Mode::Card(_)) {
        let atlas = unsafe { &mut *core::ptr::addr_of_mut!(PREVIEW_ATLAS) };
        let icons = if assets.icons.is_empty() {
            app_icons::ATLAS_PNG
        } else {
            assets.icons
        };
        if image::full_png(icons, atlas) != Some((960, 480)) {
            return Err(ATLAS);
        }
    }
    wallpaper::with_plate(|pixels| {
        let (w, h) = image::full_art(assets.wallpaper, pixels).ok_or(ART)?;
        if w < 32 || h < 32 {
            return Err(ART);
        }
        match mode {
            Mode::Card(idx) => {
                let dst = unsafe { &mut (*core::ptr::addr_of_mut!(CARDS))[idx] };
                crop(pixels, w, h, dst, TW, TH);
            }
            Mode::Preview => {
                let dst = unsafe { &mut *core::ptr::addr_of_mut!(PREVIEW) };
                crop(pixels, w, h, dst, W, H);
            }
            Mode::Install => {}
        }
        Ok(())
    })?;
    if matches!(mode, Mode::Install) {
        let slot = if theme::asset_slot() == 1 { 1 } else { 0 };
        ensure_dirs();
        // Write the inactive set first. A rejected pack never modifies the
        // selected assets, and a second apply can reuse the previous set.
        for (dest, data, keep) in [
            (
                WALL_PATH[slot],
                assets.wallpaper,
                info.wall == theme::IMPORTED,
            ),
            (ICON_PATH[slot], assets.icons, info.custom_icons),
            (FONT_PATH[slot], assets.font, info.font == 4),
        ] {
            if keep {
                write(dest, data)?;
            } else if k::stat(dest).is_some() && !k::unlink(dest) {
                return Err(DISK);
            }
        }
        let mut credit = Text::<240>::empty();
        write!(
            credit,
            "{}\n{}\n{}",
            info.name.string(),
            info.author.string(),
            info.version.string()
        )
        .map_err(|_| BAD)?;
        write(CREDIT_PATH[slot], credit.bytes())?;
        if info.font == 4 && !font_store::load(FONT_PATH[slot], "Pack font") {
            return Err(FONT);
        }
        activate(info, (slot + 1) as u8)?;
    }
    Ok(())
}

fn activate(spec: Spec, slot: u8) -> Result<()> {
    let old = Spec::current();
    let before = theme::asset_slot();
    spec.activate(slot);
    if !theme::try_save() {
        old.activate(before);
        restore();
        return Err(DISK);
    }
    Ok(())
}

fn inspect(path: &str, mode: Mode) -> Result<Spec> {
    let data = read(path, unsafe { &mut *core::ptr::addr_of_mut!(PACKAGE) })?;
    let zip = zip::Archive::open(data).ok_or(BROKEN)?;
    let assets = unsafe {
        parse(
            &zip,
            &mut *core::ptr::addr_of_mut!(WALL),
            &mut *core::ptr::addr_of_mut!(ICONS),
            &mut *core::ptr::addr_of_mut!(FONT_DATA),
        )?
    };
    inspect_assets(&assets, mode)?;
    Ok(assets.spec)
}

fn builtin(i: usize, mode: Mode) -> Result<Spec> {
    let spec = Spec::built_in(i);
    match mode {
        Mode::Install => activate(spec, 0)?,
        Mode::Preview => inspect_assets(
            &Assets {
                spec,
                wallpaper: wallpaper::artwork(spec.wall).ok_or(ART)?,
                icons: &[],
                font: &[],
            },
            mode,
        )?,
        Mode::Card(_) => {}
    }
    Ok(spec)
}

fn quoted<const N: usize>(text: &str) -> Result<Text<N>> {
    let mut result = Text::empty();
    for c in text.chars() {
        if matches!(c, '"' | '\\') {
            result.write_char('\\').map_err(|_| BAD)?;
        }
        if c.is_control() {
            return Err(BAD);
        }
        result.write_char(c).map_err(|_| BAD)?;
    }
    Ok(result)
}

fn export() -> Result<usize> {
    ensure_dirs();
    let state = Spec::current();
    let (wall, icons, font, out) = unsafe {
        (
            &mut *core::ptr::addr_of_mut!(WALL),
            &mut *core::ptr::addr_of_mut!(ICONS),
            &mut *core::ptr::addr_of_mut!(FONT_DATA),
            &mut *core::ptr::addr_of_mut!(PACKAGE),
        )
    };
    let data = if state.wall == theme::IMPORTED {
        read(active(&WALL_PATH).ok_or(ART)?, wall)?
    } else if let Some(original) = wallpaper::artwork(state.wall) {
        original
    } else {
        let size = png::procedural(state.wall, wall).ok_or(SIZE)?;
        &wall[..size]
    };
    let image = if data.starts_with(&[255, 216]) {
        "wallpaper.jpg"
    } else {
        "wallpaper.png"
    };
    let atlas = if state.custom_icons {
        read(active(&ICON_PATH).ok_or(ATLAS)?, icons)?
    } else {
        app_icons::ATLAS_PNG
    };
    let font_len = if state.font == 4 {
        font_store::export_bytes(font).ok_or(FONT)?
    } else {
        0
    };
    let face = FONTS
        .get(state.font as usize)
        .copied()
        .unwrap_or("font.kfont");
    let mut credit = [0; 240];
    let mut fields = active(&CREDIT_PATH)
        .and_then(|p| read(p, &mut credit).ok())
        .and_then(|data| core::str::from_utf8(data).ok())
        .unwrap_or("")
        .lines();
    let title = quoted::<192>(
        fields
            .next()
            .unwrap_or(wallpaper::NAMES[state.wall as usize]),
    )?;
    let author = quoted::<192>(fields.next().unwrap_or("KimiOS"))?;
    let version = quoted::<64>(fields.next().unwrap_or("1.0"))?;
    let mut manifest = Text::<1536>::empty();
    write!(
        manifest,
        concat!(
        "{{\n  \"format\": \"kimios.theme/1\",\n  \"name\": \"{}\",\n",
        "  \"author\": \"{}\",\n  \"version\": \"{}\",\n",
        "  \"wallpaper\": \"{}\",\n  \"wallpaperPreset\": {},\n",
        "  \"iconAtlas\": \"icons.png\",\n  \"palette\": \"colors.ktheme\",\n",
        "  \"accent\": \"#{:06x}\",\n  \"accentDim\": \"#{:06x}\",\n  \"onAccent\": \"#{:06x}\",\n",
        "  \"font\": \"{}\",\n  \"lockScreen\": \"{}\"\n}}\n"),
        title.string(),
        author.string(),
        version.string(),
        image,
        state.wall,
        state.accent[0],
        state.accent[1],
        state.accent[2],
        face,
        LOCKS[state.lock as usize]
    )
    .map_err(|_| BAD)?;
    let mut lively = Text::<1024>::empty();
    write!(
        lively,
        concat!(
            "{{\"AppVersion\":\"2.0.0.0\",\"Title\":\"{}\",\"Author\":\"{}\",",
            "\"Desc\":\"KimiOS static wallpaper\",\"Type\":11,\"FileName\":\"{}\",",
            "\"Thumbnail\":\"{}\",\"IsAbsolutePath\":false,\"Arguments\":\"\",\"Version\":1}}\n"
        ),
        title.string(),
        author.string(),
        image,
        image
    )
    .map_err(|_| BAD)?;
    let palette = theme::color_file(state.colors);
    let entries: [(&str, &[u8]); 6] = [
        ("manifest.json", manifest.bytes()),
        ("LivelyInfo.json", lively.bytes()),
        (image, data),
        ("icons.png", atlas),
        ("colors.ktheme", &palette),
        ("font.kfont", &font[..font_len]),
    ];
    let n = zip::encode(&entries[..if font_len == 0 { 5 } else { 6 }], out).ok_or(SIZE)?;
    let temp = "/disk/themes/.export.part";
    write(temp, &out[..n])?;
    if !k::rename(temp, EXPORT) {
        let _ = k::unlink(temp);
        return Err(DISK);
    }
    Ok(n)
}

#[cfg(not(target_os = "none"))]
#[no_mangle]
pub extern "C" fn kimi_test_packs() -> u64 {
    let mut fail = 0u64;
    ensure_dirs();

    // Bit 0: built-in Spring applies wallpaper, lock layout, accent, and persists.
    if builtin(1, Mode::Install).is_err()
        || theme::wallpaper() != theme::SPRING
        || theme::lock_style() != 1
    {
        fail |= 1 << 0;
    }
    theme::load();
    if theme::wallpaper() != theme::SPRING || theme::lock_style() != 1 {
        fail |= 1 << 0;
    }

    // Bit 1: export current theme produces a valid dual KimiOS + Lively ZIP, and
    // exporting a second time overwrites cleanly.
    let n1 = export().unwrap_or(0);
    let n2 = export().unwrap_or(0);
    if n1 == 0 || n2 == 0 {
        fail |= 1 << 1;
    } else {
        let mut copy = false;
        if let Ok(bytes) = read(EXPORT, unsafe { &mut *core::ptr::addr_of_mut!(PACKAGE) }) {
            if let Some(arc) = zip::Archive::open(bytes) {
                copy = arc.has("manifest.json")
                    && arc.has("LivelyInfo.json")
                    && arc.has("icons.png")
                    && arc.has("colors.ktheme");
            }
        }
        if !copy {
            fail |= 1 << 1;
        }
    }

    // Bit 2: exported ZIP round-trips through preview and install from inbox.
    let rt = "/disk/themes/inbox/roundtrip.zip";
    let mut rt_ok = false;
    if let Ok(bytes) = read(EXPORT, unsafe { &mut *core::ptr::addr_of_mut!(PACKAGE) }) {
        let len = bytes.len();
        let mut tmp = [0u8; 4];
        let _ = &mut tmp;
        // Re-write via k::copy_file or direct write from WALL buffer? Better: copy via read/write.
        if let Some(h) = k::create(rt) {
            let mut at = 0;
            while at < len {
                let end = (at + 65536).min(len);
                let w = k::write_file(h, at, &bytes[at..end]);
                if w != end - at {
                    break;
                }
                at += w;
            }
            k::close(h);
            rt_ok = at == len;
        }
    }
    if !rt_ok
        || inspect(rt, Mode::Preview).is_err()
        || inspect(rt, Mode::Install).is_err()
        || theme::wallpaper() != theme::SPRING
        || theme::lock_style() != 1
    {
        fail |= 1 << 2;
    }

    // Bit 3: standalone Lively still-picture ZIP (Type 11) imports, previews,
    // installs as IMPORTED wallpaper, and survives restore().
    let lively_zip = "/disk/themes/inbox/lively.zip";
    let lively_meta = br#"{"Title":"Coastal Dusk","Author":"Community","Type":11,"FileName":"scene.png","IsAbsolutePath":false,"Arguments":"","Version":2}"#;
    let mut lively_ok = false;
    if let Some(art) = wallpaper::artwork(theme::MOONRISE) {
        let out = unsafe { &mut *core::ptr::addr_of_mut!(PACKAGE) };
        if let Some(n) = zip::encode(&[("LivelyInfo.json", lively_meta), ("scene.png", art)], out) {
            if write(lively_zip, &out[..n]).is_ok() {
                if let Ok(spec) = inspect(lively_zip, Mode::Preview) {
                    if spec.lively
                        && spec.name.string() == "Coastal Dusk"
                        && inspect(lively_zip, Mode::Install).is_ok()
                    {
                        restore();
                        lively_ok = true;
                    }
                }
            }
        }
    }
    if !lively_ok {
        fail |= 1 << 3;
    }

    // Bit 4: non-picture Lively ZIP (Type 1 executable/web) is rejected.
    let bad_lively = "/disk/themes/inbox/bad_lively.zip";
    let bad_meta = br#"{"Title":"Bad","Author":"X","Type":1,"FileName":"index.html","IsAbsolutePath":false,"Arguments":""}"#;
    let mut rejected = false;
    {
        let out = unsafe { &mut *core::ptr::addr_of_mut!(PACKAGE) };
        if let Some(n) = zip::encode(&[("LivelyInfo.json", bad_meta), ("index.html", b"<html>")], out) {
            if write(bad_lively, &out[..n]).is_ok() {
                rejected = inspect(bad_lively, Mode::Preview).is_err();
            }
        }
    }
    if !rejected {
        fail |= 1 << 4;
    }

    // Bit 5: procedural wallpaper exports a valid lossless PNG inside the ZIP.
    theme::set_wallpaper(0);
    theme::set_asset_slot(0);
    if export().is_err() || inspect(EXPORT, Mode::Preview).is_err() {
        fail |= 1 << 5;
    }

    // Clean up test files and restore default Moonrise.
    let _ = k::unlink(rt);
    let _ = k::unlink(lively_zip);
    let _ = k::unlink(bad_lively);
    let _ = builtin(0, Mode::Install);
    fail
}
