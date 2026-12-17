#![no_std]
#![no_main]

//! KimiOS phone shell with a Nothing OS / Material 3 inspired look:
//! monochrome surfaces, dot-matrix clock, red accent, tonal cards, and a
//! Quick Settings shade. Runs entirely in user space.

mod apps;
mod draw;
mod font_data;
mod keyboard;
mod theme;
mod ui_splash;
mod font_store;
mod vt;
mod ai;
mod chat;
mod opencode;
mod pet;
mod k3d;
mod hub;
mod oauth;
mod oauthflow;
mod pet3d;
mod sha256;
mod vroid_dl;
mod web;
mod mb;
mod xform;
mod icons;
mod wallpaper;
mod maps;
mod photos;
mod files_app;
mod weather_app;
mod notes_app;
mod recents_thumb;
mod settings;
mod settings_pages;

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use draw::Screen;
use libkimi as k;
use crate::theme::{BLACK, SURFACE, SURFACE_HI, SURFACE_MAX, OUTLINE, TEXT, MUTED, RED, RED_DIM, GREEN, ACCENT, ON_ACCENT};

/// User VA of the latency mailbox (0 = unavailable). Stages are written here so
/// the Android frontend can read them out of shared guest RAM.
static INSTR: AtomicU64 = AtomicU64::new(0);
static REQUEST_APP: AtomicU64 = AtomicU64::new(0);
/// A URL handed to the GUI by the frontend (`am start --es url ...`). Held as a
/// fixed buffer instead of a heap string because the setter runs on the JNI
/// thread while the GUI loop is drawing.
static mut REQUEST_URL: [u8; 512] = [0; 512];
static REQUEST_URL_LEN: AtomicU64 = AtomicU64::new(0);
/// The Android back key, forwarded by the activity. The guest owns what "back"
/// means (keyboard, page history, app history, home), so the key must not
/// finish the activity the way it would in a normal app.
static REQUEST_BACK: AtomicU64 = AtomicU64::new(0);

fn appkind_from_u64(v: u64) -> Option<AppKind> {
    Some(match v {
        0 => AppKind::Music, 1 => AppKind::Clock, 2 => AppKind::Settings,
        3 => AppKind::Calculator, 4 => AppKind::Notes, 5 => AppKind::Maps,
        6 => AppKind::Photos, 7 => AppKind::Files, 8 => AppKind::Weather,
        9 => AppKind::Terminal, 10 => AppKind::Browser, 11 => AppKind::Apk,
        12 => AppKind::Dvm, 13 => AppKind::Market, 14 => AppKind::Monitor,
        15 => AppKind::Plugins, 16 => AppKind::AiStudio, 17 => AppKind::OpenCode,
        18 => AppKind::Pet,
        _ => return None,
    })
}

fn istamp(idx: usize, val: u64) {
    let base = INSTR.load(Ordering::Relaxed);
    if base != 0 {
        unsafe {
            *(base as *mut u64).add(idx) = val;
        }
    }
}

fn ibump_seq() {
    let base = INSTR.load(Ordering::Relaxed);
    if base != 0 {
        unsafe {
            let slot = (base as *mut u64).add(k::IBOX_SEQ);
            *slot += 1;
        }
    }
}


const CLOCK_X: [i64; 60] = [
    0, 107, 213, 316, 416, 512, 602, 685, 761, 828, 887, 935, 974, 1002, 1018,
    1024, 1018, 1002, 974, 935, 887, 828, 761, 685, 602, 512, 416, 316, 213,
    107, 0, -107, -213, -316, -416, -512, -602, -685, -761, -828, -887, -935,
    -974, -1002, -1018, -1024, -1018, -1002, -974, -935, -887, -828, -761,
    -685, -602, -512, -416, -316, -213, -107,
];
const CLOCK_Y: [i64; 60] = [
    -1024, -1018, -1002, -974, -935, -887, -828, -761, -685, -602, -512, -416,
    -316, -213, -107, 0, 107, 213, 316, 416, 512, 602, 685, 761, 828, 887,
    935, 974, 1002, 1018, 1024, 1018, 1002, 974, 935, 887, 828, 761, 685,
    602, 512, 416, 316, 213, 107, 0, -107, -213, -316, -416, -512, -602,
    -685, -761, -828, -887, -935, -974, -1002, -1018,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppKind {
    Music,
    Clock,
    Settings,
    Calculator,
    Notes,
    Maps,
    Photos,
    Files,
    Weather,
    Terminal,
    Browser,
    Apk,
    Dvm,
    Market,
    Monitor,
    Plugins,
    AiStudio,
    OpenCode,
    Pet,
}

impl AppKind {
    fn index(self) -> usize {
        self as usize
    }

    fn from_index(i: usize) -> Option<AppKind> {
        Some(match i {
            0 => AppKind::Music,
            1 => AppKind::Clock,
            2 => AppKind::Settings,
            3 => AppKind::Calculator,
            4 => AppKind::Notes,
            5 => AppKind::Maps,
            6 => AppKind::Photos,
            7 => AppKind::Files,
            8 => AppKind::Weather,
            9 => AppKind::Terminal,
            10 => AppKind::Browser,
            11 => AppKind::Apk,
            12 => AppKind::Dvm,
            13 => AppKind::Market,
            14 => AppKind::Monitor,
            15 => AppKind::Plugins,
            16 => AppKind::AiStudio,
            17 => AppKind::OpenCode,
            18 => AppKind::Pet,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Empty,
    App(AppKind),
    Folder(u8),
}

#[derive(Clone, Copy)]
struct Folder {
    name: [u8; 24],
    name_len: usize,
    members: [AppKind; 6],
    count: usize,
}

impl Folder {
    const fn new() -> Self {
        Self {
            name: [0; 24],
            name_len: 0,
            members: [AppKind::Music; 6],
            count: 0,
        }
    }

    fn name_str(&self) -> &str {
        str_of(&self.name[..self.name_len])
    }

    fn contains(&self, app: AppKind) -> bool {
        self.members[..self.count].contains(&app)
    }
}

#[derive(Clone, Copy)]
struct Layout {
    grid: [Slot; 9],
    grid2: [Slot; 8],
    dock: [Slot; 4],
    folders: [Folder; 4],
    folder_count: usize,
}

impl Layout {
    fn default() -> Self {
        Self {
            grid: [
                Slot::App(AppKind::Music),
                Slot::App(AppKind::Clock),
                Slot::App(AppKind::Calculator),
                Slot::App(AppKind::Notes),
                Slot::App(AppKind::Maps),
                Slot::App(AppKind::Photos),
                Slot::App(AppKind::Files),
                Slot::App(AppKind::Weather),
                Slot::App(AppKind::Terminal),
            ],
            grid2: [
                Slot::App(AppKind::Browser),
                Slot::App(AppKind::OpenCode),
                Slot::App(AppKind::AiStudio),
                Slot::App(AppKind::Market),
                Slot::App(AppKind::Monitor),
                Slot::App(AppKind::Plugins),
                Slot::App(AppKind::Pet),
                Slot::Empty,
            ],
            dock: [
                Slot::App(AppKind::Terminal),
                Slot::App(AppKind::Browser),
                Slot::App(AppKind::Files),
                Slot::App(AppKind::Settings),
            ],
            folders: [Folder::new(); 4],
            folder_count: 0,
        }
    }

    fn page(&self, page: usize) -> &[Slot] {
        if page == 1 { &self.grid2 } else { &self.grid }
    }

    fn page_mut(&mut self, page: usize) -> &mut [Slot] {
        if page == 1 { &mut self.grid2 } else { &mut self.grid }
    }

    fn set_slot(&mut self, loc: Loc, slot: Slot) {
        match loc {
            Loc::Grid(i) => self.grid[i] = slot,
            Loc::Grid2(i) => self.grid2[i] = slot,
            Loc::Dock(i) => self.dock[i] = slot,
            Loc::Folder(_, _) => {}
        }
    }

    fn new_folder(&mut self, name: &str, a: AppKind, b: AppKind) -> Option<u8> {
        if self.folder_count >= self.folders.len() {
            return None;
        }
        let idx = self.folder_count;
        let f = &mut self.folders[idx];
        f.count = 2;
        f.members[0] = a;
        f.members[1] = b;
        let nb = name.as_bytes();
        f.name_len = nb.len().min(24);
        f.name[..f.name_len].copy_from_slice(&nb[..f.name_len]);
        self.folder_count += 1;
        Some(idx as u8)
    }

    fn add_to_folder(&mut self, f: usize, app: AppKind) -> bool {
        if f >= self.folder_count {
            return false;
        }
        let folder = &mut self.folders[f];
        if folder.count >= 6 || folder.contains(app) {
            return false;
        }
        folder.members[folder.count] = app;
        folder.count += 1;
        true
    }

    fn remove_from_folder(&mut self, f: usize, member: usize) {
        if f >= self.folder_count || member >= self.folders[f].count {
            return;
        }
        let folder = &mut self.folders[f];
        for i in member..folder.count - 1 {
            folder.members[i] = folder.members[i + 1];
        }
        folder.count -= 1;
    }

    fn first_empty(&self, page: usize) -> Option<usize> {
        self.page(page.min(1)).iter().position(|s| *s == Slot::Empty)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Loc {
    Grid(usize),
    Grid2(usize),
    Dock(usize),
    Folder(usize, usize),
}

impl Loc {
    fn is_grid(self) -> bool {
        matches!(self, Loc::Grid(_) | Loc::Grid2(_))
    }
}

const LAUNCHER_CFG: &str = "/disk/launcher.cfg";

fn save_layout(layout: &Layout) {
    let mut buf = [0u8; 512];
    let mut n = 0usize;
    for (key, slots) in [
        (&b"grid="[..], &layout.grid[..]),
        (b"grid2=", &layout.grid2[..]),
        (b"dock=", &layout.dock[..]),
    ] {
        n = put_bytes(&mut buf, n, key);
        for (i, slot) in slots.iter().enumerate() {
            if i > 0 {
                n = put_bytes(&mut buf, n, b",");
            }
            n = put_slot(&mut buf, n, *slot);
        }
        n = put_bytes(&mut buf, n, b"\n");
    }
    for f in 0..layout.folder_count {
        let folder = &layout.folders[f];
        n = put_bytes(&mut buf, n, b"folder");
        n = put_dec(&mut buf, n, f);
        n = put_bytes(&mut buf, n, b"=");
        n = put_bytes(&mut buf, n, &folder.name[..folder.name_len]);
        n = put_bytes(&mut buf, n, b":");
        for m in 0..folder.count {
            if m > 0 {
                n = put_bytes(&mut buf, n, b",");
            }
            n = put_dec(&mut buf, n, folder.members[m].index());
        }
        n = put_bytes(&mut buf, n, b"\n");
    }
    if let Some(h) = k::create(LAUNCHER_CFG) {
        k::write_file(h, 0, &buf[..n]);
        k::close(h);
    }
}

fn put_bytes(buf: &mut [u8], n: usize, s: &[u8]) -> usize {
    let take = s.len().min(buf.len() - n);
    buf[n..n + take].copy_from_slice(&s[..take]);
    n + take
}

fn put_dec(buf: &mut [u8], n: usize, mut v: usize) -> usize {
    let mut tmp = [0u8; 8];
    let mut i = tmp.len();
    loop {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    put_bytes(buf, n, &tmp[i..])
}

fn put_slot(buf: &mut [u8], n: usize, slot: Slot) -> usize {
    match slot {
        Slot::Empty => put_bytes(buf, n, b"_"),
        Slot::App(app) => put_dec(buf, n, app.index()),
        Slot::Folder(f) => {
            let n = put_bytes(buf, n, b"F");
            put_dec(buf, n, f as usize)
        }
    }
}

fn parse_slot(token: &[u8]) -> Option<Slot> {
    if token == b"_" {
        return Some(Slot::Empty);
    }
    if token.first() == Some(&b'F') {
        let f = parse_dec(&token[1..])?;
        if f < 4 {
            return Some(Slot::Folder(f as u8));
        }
        return None;
    }
    Some(Slot::App(AppKind::from_index(parse_dec(token)?)?))
}

fn parse_dec(token: &[u8]) -> Option<usize> {
    if token.is_empty() {
        return None;
    }
    let mut v = 0usize;
    for &b in token {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (b - b'0') as usize;
        if v > 99 {
            return None;
        }
    }
    Some(v)
}

/// One-time layout migration: the old default launcher used the dead APK
/// installer (Apk) and the DEX demo (Dvm). Swap them in-place for the new
/// native apps so existing saved layouts surface OpenCode + AI Studio without
/// wiping the user's arrangement. Returns true if anything changed.
fn migrate_layout(layout: &mut Layout) -> bool {
    fn fix(k: AppKind) -> AppKind {
        match k {
            AppKind::Apk => AppKind::OpenCode,
            AppKind::Dvm => AppKind::AiStudio,
            other => other,
        }
    }
    let mut changed = false;
    for s in layout.grid.iter_mut().chain(layout.grid2.iter_mut()).chain(layout.dock.iter_mut()) {
        if let Slot::App(k) = *s {
            let n = fix(k);
            if n as u8 as usize != k as u8 as usize {
                *s = Slot::App(n);
                changed = true;
            }
        }
    }
    for f in layout.folders.iter_mut() {
        for i in 0..f.count {
            let n = fix(f.members[i]);
            if n as u8 as usize != f.members[i] as u8 as usize {
                f.members[i] = n;
                changed = true;
            }
        }
    }
    changed
}

fn load_layout() -> Layout {
    let mut layout = Layout::default();
    let Some((_, size)) = k::stat(LAUNCHER_CFG) else {
        return layout;
    };
    let Some(h) = k::open(LAUNCHER_CFG) else {
        return layout;
    };
    let mut buf = [0u8; 512];
    let want = (size as usize).min(buf.len());
    let n = k::read_file(h, 0, &mut buf[..want]);
    k::close(h);
    let mut valid = true;
    for line in buf[..n].split(|&b| b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let Some(eq) = line.iter().position(|&b| b == b'=') else {
            valid = false;
            break;
        };
        let (key, value) = (&line[..eq], &line[eq + 1..]);
        if key.starts_with(b"folder") {
            let Some(f) = parse_dec(&key[6..]) else { valid = false; break };
            if f >= 4 {
                valid = false;
                break;
            }
            let Some(colon) = value.iter().position(|&b| b == b':') else {
                valid = false;
                break;
            };
            let folder = &mut layout.folders[f];
            let name = &value[..colon];
            folder.name_len = name.len().min(24);
            folder.name[..folder.name_len].copy_from_slice(&name[..folder.name_len]);
            folder.count = 0;
            for token in value[colon + 1..].split(|&b| b == b',') {
                if token.is_empty() {
                    continue;
                }
                match parse_dec(token).and_then(AppKind::from_index) {
                    Some(app) if folder.count < 6 => {
                        folder.members[folder.count] = app;
                        folder.count += 1;
                    }
                    _ => {
                        valid = false;
                        break;
                    }
                }
            }
            if !valid {
                break;
            }
            if f >= layout.folder_count {
                layout.folder_count = f + 1;
            }
            continue;
        }
        let slots: &mut [Slot] = match key {
            b"grid" => &mut layout.grid,
            b"grid2" => &mut layout.grid2,
            b"dock" => &mut layout.dock,
            _ => {
                valid = false;
                break;
            }
        };
        let mut i = 0usize;
        for token in value.split(|&b| b == b',') {
            if i >= slots.len() {
                valid = false;
                break;
            }
            match parse_slot(token) {
                Some(slot) => slots[i] = slot,
                None => {
                    valid = false;
                    break;
                }
            }
            i += 1;
        }
        if !valid || i > slots.len() {
            valid = false;
            break;
        }
    }
    if !valid {
        return Layout::default();
    }
    for page in 0..2 {
        for slot in layout.page(page).iter() {
            if let Slot::Folder(f) = slot {
                if *f as usize >= layout.folder_count || layout.folders[*f as usize].count == 0 {
                    return Layout::default();
                }
            }
        }
    }
    if migrate_layout(&mut layout) {
        save_layout(&layout);
    }
    layout
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    Lock,
    Home,
    App(AppKind),
    Recents,
}

struct Calculator {
    accumulator: i64,
    current: i64,
    pending: Option<u8>,
    fresh: bool,
}

impl Calculator {
    const fn new() -> Self {
        Self {
            accumulator: 0,
            current: 0,
            pending: None,
            fresh: true,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn apply(&mut self, op: u8) {
        if self.fresh && self.pending.is_some() {
            self.pending = if op == b'=' { None } else { Some(op) };
            return;
        }
        self.accumulator = match self.pending {
            None => self.current,
            Some(pending) => match pending {
                b'+' => self.accumulator.saturating_add(self.current),
                b'-' => self.accumulator.saturating_sub(self.current),
                b'*' => self.accumulator.saturating_mul(self.current),
                b'/' => {
                    if self.current == 0 {
                        0
                    } else {
                        self.accumulator / self.current
                    }
                }
                _ => self.current,
            },
        };
        self.current = self.accumulator;
        self.pending = if op == b'=' { None } else { Some(op) };
        self.fresh = true;
    }

    fn press(&mut self, label: &str) {
        match label {
            "AC" => self.reset(),
            "+/-" => {
                self.current = -self.current;
                self.accumulator = self.current;
                self.fresh = false;
            }
            "<" => {
                if !self.fresh {
                    self.current /= 10;
                }
            }
            "=" => self.apply(b'='),
            "+" | "-" | "*" | "/" => self.apply(label.as_bytes()[0]),
            "." => {}
            _ => {
                if let Some(digit) = label.as_bytes().first() {
                    let digit = digit.wrapping_sub(b'0') as i64;
                    if self.fresh {
                        self.current = digit;
                        self.fresh = false;
                    } else if self.current.unsigned_abs() < 100_000_000 {
                        self.current = self.current * 10 + digit;
                    }
                }
            }
        }
    }
}

// The shell's preferences live in `settings.rs` so the Settings app's own pages
// can share the same store. `Settings::new` is still a `const fn`, so the
// `Ui::new` initialiser keeps working unchanged.
use crate::settings::Settings;

#[derive(Clone, Copy, PartialEq, Eq)]
enum GMode {
    None,
    Bottom,
    EdgeLeft,
    EdgeRight,
    Drag,
    Consumed,
}

#[derive(Clone, Copy)]
struct Gesture {
    start_x: i64,
    start_y: i64,
    start_ms: u64,
    active: bool,
    mode: GMode,
    long_tried: bool,
}

impl Gesture {
    const fn new() -> Self {
        Self { start_x: 0, start_y: 0, start_ms: 0, active: false, mode: GMode::None, long_tried: false }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    from: Loc,
    slot: Slot,
    hover: Option<Loc>,
    hover_ms: u64,
}

/// Two-finger gesture state for the app that consumes it (Maps).
#[derive(Clone, Copy)]
struct PinchState {
    /// Finger separation, in logical pixels, when the gesture began.
    start_dist: f64,
}

/// Hand a pinch to the app under the fingers. Maps zooms its tiles, Photos
/// zooms the open picture; every other scene ignores the gesture.
fn pinch_app(ui: &mut Ui, delta_pct: i64, cx: i64, cy: i64) {
    match ui.scene {
        Scene::App(AppKind::Maps) => ui.apps.maps.pinch(delta_pct, cx, cy),
        Scene::App(AppKind::Photos) => ui.apps.photos.pinch(delta_pct, cx, cy),
        _ => {}
    }
}

/// One shade notification: an app, a short line, and when it happened. Fixed
/// storage because the shell has no allocator.
const NOTICE_MAX: usize = 4;
const NOTICE_TEXT: usize = 64;
/// How long a heads-up card stays on screen, and how much of the notice it
/// repeats (the shade keeps the longer copy).
const TOAST_MS: u64 = 4_000;
const TOAST_TEXT: usize = 48;

#[derive(Clone, Copy)]
struct Notice {
    app: AppKind,
    text: [u8; NOTICE_TEXT],
    len: u8,
    at_ms: u64,
}

impl Notice {
    const EMPTY: Notice = Notice {
        app: AppKind::Settings,
        text: [0; NOTICE_TEXT],
        len: 0,
        at_ms: 0,
    };

    fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len as usize]).unwrap_or("")
    }
}

/// Coarse relative age for a notification card: no allocation, and false
/// precision ("47m") would be worse than "10m+".
fn notice_age(ms: u64) -> &'static str {
    const AGES: [&str; 11] = [
        "now", "1m", "2m", "3m", "4m", "5m", "6m", "7m", "8m", "9m", "10m",
    ];
    if ms >= 3_600_000 {
        return "1h";
    }
    AGES[((ms / 60_000) as usize).min(AGES.len() - 1)]
}

/// Push onto the shade, newest first. Old entries fall off the end.
fn push_notice(ui: &mut Ui, app: AppKind, text: &str) {
    let mut index = NOTICE_MAX - 1;
    while index > 0 {
        ui.notices[index] = ui.notices[index - 1];
        index -= 1;
    }
    let mut notice = Notice::EMPTY;
    notice.app = app;
    notice.at_ms = k::uptime_ms();
    let bytes = text.as_bytes();
    let take = bytes.len().min(NOTICE_TEXT - 1);
    notice.text[..take].copy_from_slice(&bytes[..take]);
    notice.len = take as u8;
    ui.notices[0] = notice;
    if ui.notice_count < NOTICE_MAX {
        ui.notice_count += 1;
    }
    // Surface the same notice over whatever is open. The shade is the permanent
    // record; without a card a background app could announce nothing at all
    // while another app is in front.
    let take = take.min(TOAST_TEXT - 1);
    ui.toast_app = app;
    ui.toast_start = notice.at_ms;
    ui.toast_until = notice.at_ms + TOAST_MS;
    ui.toast_text[..take].copy_from_slice(&bytes[..take]);
    ui.toast_len = take as u8;
}

struct Ui {    scene: Scene,
    touch: (i64, i64),
    /// Second finger, when two are down (Maps pinch). None while one is.
    touch2: Option<(i64, i64)>,
    /// Start of the current two-finger gesture: separation and what the app
    /// looked like at that moment, so the pinch is measured from the start
    /// rather than from the previous frame.
    pinch: Option<PinchState>,
    press: Option<(i64, i64)>,
    calc: Calculator,
    settings: Settings,
    /// Wi-Fi / Bluetooth / Display / About sheets, drawn over the flat list.
    settings_pages: crate::settings_pages::SettingsPages,
    apps: apps::Apps,
    shift: bool,
    symbols: bool,
    osk: bool,
    shade: bool,
    paint_bg: bool,
    home_page: usize,
    searching: bool,
    search_query: [u8; 128],
    search_len: usize,
    gesture: Gesture,
    layout: Layout,
    edit_mode: bool,
    drag: Option<Drag>,
    folder_view: Option<usize>,
    renaming_folder: Option<usize>,
    recents: [AppKind; 8],
    recent_count: usize,
    recents_scroll: usize,
    scroll_accum: i64,
    fps_x10: u64,
    loop_count: u64,
    fps_window_ms: u64,
    last_jiggle_ms: u64,
    last_monitor_ms: u64,
    pet: pet::Pet,
    last_pet_ms: u64,
    pet_activity: usize,
    /// Feedback for the Pet app: 0 none, 1 imported, 2 removed, 3 failed.
    pet_msg: u8,
    /// True while waiting for the file picker to copy a pack in.
    pet_pending: bool,
    pet_poll_ms: u64,
    /// True while waiting for the picker to deliver a 3D model.
    pet3d_busy: bool,
    pet3d_poll_ms: u64,
    /// Last tap on the 3D pet, for double-tap detection.
    pet_last_tap: u64,
    /// Active pet drag: (touch x at press, yaw at press).
    pet_drag: Option<(i64, f32)>,
    /// Last tick at which the VRoid download state machine was stepped.
    last_hub_poll_ms: u64,
    /// Shade notifications, newest first.
    notices: [Notice; NOTICE_MAX],
    notice_count: usize,
    /// Last VRoid phase seen by the poll loop, so a completion is announced
    /// exactly once instead of on every tick of the Done state.
    dl_seen: u8,
    /// Heads-up card over an open app: who sent it, when it arrived and when it
    /// leaves. The frame loop keeps drawing while `toast_until` is ahead, which
    /// is what makes the slide possible.
    toast_app: AppKind,
    toast_start: u64,
    toast_until: u64,
    toast_text: [u8; TOAST_TEXT],
    toast_len: u8,
}

impl Ui {
    fn new(width: i64, height: i64) -> Self {
        Self {
            scene: Scene::Lock,
            touch: (width / 2, height / 2),
            touch2: None,
            pinch: None,
            press: None,
            calc: Calculator::new(),
            settings: Settings::new(),
            settings_pages: crate::settings_pages::SettingsPages::new(),
            apps: apps::Apps::new(),
            shift: false,
            symbols: false,
            osk: false,
            shade: false,
            paint_bg: true,
            home_page: 0,
            searching: false,
            search_query: [0u8; 128],
            search_len: 0,
            gesture: Gesture::new(),
            layout: load_layout(),
            edit_mode: false,
            drag: None,
            folder_view: None,
            renaming_folder: None,
            recents: [AppKind::Music; 8],
            recent_count: 0,
            recents_scroll: 0,
            scroll_accum: 0,
            fps_x10: 0,
            loop_count: 0,
            fps_window_ms: 0,
            last_jiggle_ms: 0,
            last_monitor_ms: 0,
            pet: pet::Pet::load_default(),
            last_pet_ms: 0,
            pet_activity: 0,
            pet_msg: 0,
            pet_pending: false,
            pet_poll_ms: 0,
            pet3d_busy: false,
            pet3d_poll_ms: 0,
            pet_last_tap: 0,
            pet_drag: None,
            last_hub_poll_ms: 0,
            notices: [Notice::EMPTY; NOTICE_MAX],
            notice_count: 0,
            dl_seen: 0,
            toast_app: AppKind::Settings,
            toast_start: 0,
            toast_until: 0,
            toast_text: [0u8; TOAST_TEXT],
            toast_len: 0,
        }
    }

    /// Pull the persisted shell preferences (wallpaper style, motion) into the
    /// in-memory settings. `Settings::new` is a `const fn`, so it cannot read
    /// the atomics that `theme::load` fills in.
    fn sync_persisted_settings(&mut self) {
        self.settings.wallpaper = theme::wallpaper();
        self.settings.animations = theme::animations();
    }

    fn push_recent(&mut self, app: AppKind) {
        let mut pos = self.recent_count;
        for i in 0..self.recent_count {
            if self.recents[i] == app {
                pos = i;
                break;
            }
        }
        let end = pos.min(7);
        for i in (1..=end).rev() {
            self.recents[i] = self.recents[i - 1];
        }
        self.recents[0] = app;
        if self.recent_count < 8 {
            self.recent_count += 1;
        }
    }

    fn remove_recent(&mut self, index: usize) {
        if index >= self.recent_count {
            return;
        }
        for i in index..self.recent_count - 1 {
            self.recents[i] = self.recents[i + 1];
        }
        self.recent_count -= 1;
        if self.recents_scroll + 4 > self.recent_count {
            self.recents_scroll = self.recent_count.saturating_sub(4);
        }
    }
}

fn gui_run() -> ! {
    let Some((width, height, stride, _)) = k::fb_info() else {
        k::print("gui: no framebuffer\n");
        k::exit(1);
    };
    let Some(base) = k::fb_back() else {
        k::print("gui: fb_back failed\n");
        k::exit(1);
    };

    let screen = Screen::new(base, width, height, stride);
    theme::load();
    INSTR.store(k::instr_map().unwrap_or(0), Ordering::Relaxed);
    while k::input_poll().is_some() {}
    let mut ui = Ui::new(screen.width(), screen.height());
    ui.sync_persisted_settings();
    k::kplugin::start_services();
    // Pick up a VRoid Hub token from an earlier run, if one was stored.
    oauthflow::init();
    // Japanese Hub names need the bundled CJK fallback atlas.
    let _ = font_store::init_cjk();
    let _ = font_store::init_families();
    let _ = font_store::init_ui24();
    // The lock-screen and header clocks draw at 44-55 px from the 48 px atlas.
    let _ = font_store::init_ui48();
    // One-shot atlas report: tells a bad bundled atlas (missing/box glyphs) apart
    // from a bad draw path on a device, where there is no debugger.
    font_store::diag(
        "/disk/tmp/font_diag.txt",
        &[0x62DF, 0x7EDF, 0x865A, 0x3042, 0x6A21, 0xB6],
    );
    let mut last_minute = u64::MAX;
    let mut last_second = u64::MAX;
    let mut dirty = true;
    ui_splash::begin(k::uptime_ms());

    loop {
        istamp(k::IBOX_HB, k::cntpct());
        let clock = clock();
        let (minute, second) = (clock[5], clock[6]);
        let now = k::uptime_ms();

        ui.loop_count += 1;
        let req = REQUEST_APP.swap(0, Ordering::Relaxed);
        if req > 0 {
            if let Some(kind) = appkind_from_u64(req - 1) {
                open_app(&screen, &mut ui, kind, clock);
                dirty = true;
            }
        }
        let want = REQUEST_URL_LEN.swap(0, Ordering::Relaxed) as usize;
        if want > 0 {
            let mut text = [0u8; 512];
            let n = want.min(text.len());
            unsafe {
                let src = core::slice::from_raw_parts(
                    core::ptr::addr_of!(REQUEST_URL).cast::<u8>(),
                    n,
                );
                text[..n].copy_from_slice(src);
            }
            if let Ok(url) = core::str::from_utf8(&text[..n]) {
                if ui.scene != Scene::App(AppKind::Browser) {
                    open_app(&screen, &mut ui, AppKind::Browser, clock);
                }
                ui.apps.browser.open_url(url);
                dirty = true;
            }
        }
        if REQUEST_BACK.swap(0, Ordering::Relaxed) > 0 {
            match ui.scene {
                Scene::App(app) => go_back(&screen, &mut ui, clock, app),
                Scene::Home => {}
                Scene::Recents => {
                    ui.scene = Scene::Home;
                    dirty = true;
                }
                Scene::Lock => {}
            }
        }
        // Keys from a hardware keyboard, delivered like on-screen presses.
        while let Some(ch) = pop_hardware_key() {
            if let Scene::App(app) = ui.scene {
                // The ring carries printable bytes: map them back to the
                // keyboard's (keycode, shift) so hardware and OSK share a path.
                if let Some((code, shift)) = apps::keycode_for_char(ch) {
                    if apps::key(&mut ui.apps, app, code, shift) {
                        dirty = true;
                    }
                }
            }
        }
        if now.saturating_sub(ui.fps_window_ms) >= 1000 {
            ui.fps_x10 = (ui.loop_count * 10).min(9990);
            ui.loop_count = 0;
            ui.fps_window_ms = now;
        }

        // A VRoid Hub sign-in may have finished while the WebView was on top:
        // the redirect lands in /disk/oauth_callback.txt and this exchanges it.
        if oauthflow::poll().is_some() {
            dirty = true;
        }
        if now.saturating_sub(ui.last_hub_poll_ms) >= 1000 {
            ui.last_hub_poll_ms = now;
            // Token refresh is network I/O: the Java side runs it on its own
            // thread (see MainActivity's kimi-token thread), so the draw loop
            // only notices that it is due and keeps painting.
            if oauthflow::refresh_due() {
                dirty = true;
            }
            dirty |= vroid_dl::poll();
            // Announce a finished or failed model download once, from the
            // phase transition, so the shade keeps a record the toast cannot.
            let phase = match vroid_dl::phase() {
                vroid_dl::Phase::Idle => 0,
                vroid_dl::Phase::Licensing => 1,
                vroid_dl::Phase::Locating => 2,
                vroid_dl::Phase::Downloading => 3,
                vroid_dl::Phase::Inflating => 4,
                vroid_dl::Phase::Done => 5,
                vroid_dl::Phase::Failed => 6,
            };
            if phase != ui.dl_seen {
                if phase == 5 {
                    push_notice(&mut ui, AppKind::Market, "VRoid model downloaded and installed");
                    dirty = true;
                } else if phase == 6 {
                    push_notice(&mut ui, AppKind::Market, "VRoid download failed");
                    dirty = true;
                }
                ui.dl_seen = phase;
            }
        }
        // The Browser polls every frame: a page load or a picture landing has
        // to show up immediately, not on the next one-second tick.
        dirty |= ui.apps.browser.poll();

        if ui.scene == Scene::App(AppKind::Clock) {
            if second != last_second {
                last_second = second;
                dirty = true;
            }
        } else if ui.scene == Scene::App(AppKind::Music) {
            if second != last_second {
                last_second = second;
                dirty = true;
            }
            if minute != last_minute {
                last_minute = minute;
            }
        } else if ui.scene == Scene::App(AppKind::Monitor) {
            if now.saturating_sub(ui.last_monitor_ms) >= 500 {
                ui.last_monitor_ms = now;
                dirty = true;
            }
        } else if minute != last_minute {
            last_minute = minute;
            dirty = true;
        }

        if ui.scene == Scene::App(AppKind::Browser) && !ui.shade {
            let osk = ui.osk && apps::text_focused(&ui.apps, AppKind::Browser);
            apps::browser_frame(&mut ui.apps, osk);
        }

        if ui.scene == Scene::App(AppKind::Terminal) && !ui.shade {
            if apps::terminal_frame(&mut ui.apps) {
                dirty = true;
            }
        }

        if ui.scene == Scene::App(AppKind::AiStudio) && !ui.shade {
            if apps::ai_frame(&mut ui.apps) {
                dirty = true;
            }
        }

        if ui.scene == Scene::App(AppKind::OpenCode) && !ui.shade {
            if apps::oc_frame(&mut ui.apps) {
                dirty = true;
            }
        }

        if ui.press.is_some() && ui.gesture.active && ui.gesture.mode == GMode::None && !ui.gesture.long_tried {
            let dx = ui.touch.0 - ui.gesture.start_x;
            let dy = ui.touch.1 - ui.gesture.start_y;
            if dx * dx + dy * dy < 24 * 24 && now.saturating_sub(ui.gesture.start_ms) >= 400 {
                ui.gesture.long_tried = true;
                if long_press(&screen, &mut ui, clock) {
                    dirty = true;
                }
            }
        }

        if ui.edit_mode && ui.drag.is_none() && now.saturating_sub(ui.last_jiggle_ms) >= 140 {
            ui.last_jiggle_ms = now;
            dirty = true;
        }

        // Desktop pet: advance its animation and repaint while on Home.
        if ui.settings.pet && ui.pet.valid && ui.scene == Scene::Home && !ui.shade
            && ui.folder_view.is_none() && !ui.edit_mode
        {
            if ui.last_pet_ms == 0 {
                ui.last_pet_ms = now;
            } else {
                let dt = now.saturating_sub(ui.last_pet_ms) as i64;
                if dt >= 100 {
                    ui.last_pet_ms = now;
                    ui.pet.tick(now, dt);
                    ui.paint_bg = true;
                    dirty = true;
                }
            }
        }

        // Reflect app activity in the pet's state (working/thinking/idle).
        {
            let app_open = matches!(ui.scene, Scene::App(_));
            let desired = pet::activity_state(app_open, false);
            if desired != ui.pet_activity {
                ui.pet_activity = desired;
                ui.pet.set_state(desired, now);
            }
        }

        // Animating home (edit-mode jiggle / folder view) moves icons every
        // frame; repaint the wallpaper each frame or old pixels ghost into
        // duplicated logos. (Icon drag uses the fast snapshot path below.)
        if ui.scene == Scene::Home && (ui.edit_mode || ui.folder_view.is_some()) {
            ui.paint_bg = true;
        }
        if ui.drag.is_none() {
            unsafe { DRAG_BG_VALID = false; }
        }

        // Keep repainting while the visible app still has background work.
        if !dirty {
            if let Scene::App(kind) = ui.scene {
                if apps::app_busy(&ui.apps, kind) {
                    dirty = true;
                }
            }
        }

        // A heads-up card slides in and out, so keep frames coming while one is
        // on screen even when the app underneath is idle.
        if !dirty && ui.toast_until > now && matches!(ui.scene, Scene::App(_)) {
            dirty = true;
        }

        if let Scene::App(AppKind::Maps) = ui.scene {
            if let Some((lat_x7, lon_x7)) = apps::map_location_x7() {
                ui.apps.maps.set_location(lat_x7, lon_x7);
            }
        }

        if dirty {
            if ui.scene == Scene::Home && ui.drag.is_some() {
                drag_render(&screen, &mut ui, clock);
            } else {
                render(&screen, &mut ui, clock);
            }
            dirty = false;
        }

        match k::input_poll() {
            Some(event) => {
                if event.kind == k::EV_KEY
                    && (event.code == k::BTN_LEFT || event.code == k::BTN_TOUCH)
                {
                    istamp(k::IBOX_INPUT, k::cntpct());
                    istamp(k::IBOX_IVAL, event.value as u64);
                    ibump_seq();
                }
                if handle(&screen, &mut ui, event, clock) {
                    dirty = true;
                }
            }
            None => k::sleep_ms(2),
        }
    }
}

/// Long-press while held: launcher edit mode on Home, context menu in Files.
fn long_press(screen: &Screen, ui: &mut Ui, clock: [u64; 7]) -> bool {
    if ui.shade || ui.scene == Scene::Lock {
        return false;
    }
    let point = ui.touch;
    match ui.scene {
        Scene::Home => {
            if ui.searching || ui.drag.is_some() {
                return false;
            }
            if let Some((loc, slot)) = home_slot_hit(screen, ui, point) {
                if slot == Slot::Empty {
                    return false;
                }
                ui.edit_mode = true;
                ui.gesture.mode = GMode::Drag;
                ui.drag = Some(Drag { from: loc, slot, hover: None, hover_ms: 0 });
                render(screen, ui, clock);
                true
            } else {
                false
            }
        }
        Scene::App(app) => {
            let app_point = app_point(screen, point);
            if apps::long_press(&mut ui.apps, app, app_point) {
                ui.gesture.mode = GMode::Consumed;
                ui.osk = false;
                render(screen, ui, clock);
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

// Hardware keyboards. A USB or Bluetooth keyboard (and the Android host's
// `dispatchKeyEvent`, which is what `adb shell input text` ends up in) reaches
// the guest through `kimi_push_key` and is delivered to the focused app on the
// next frame, exactly like an on-screen key press. The producer is the Java UI
// thread and the consumer is the GUI thread, so the ring uses two atomics and
// no lock; a lost key under contention is fine, a stalled UI is not.
const KEY_RING: usize = 64;
static mut KEY_BUF: [u8; KEY_RING] = [0; KEY_RING];
static KEY_HEAD: AtomicUsize = AtomicUsize::new(0);
static KEY_TAIL: AtomicUsize = AtomicUsize::new(0);

/// Push one character from the host into the guest's key ring.
#[no_mangle]
pub extern "C" fn kimi_push_key(ch: u32) -> u64 {
    let byte = match ch {
        0x08 | 0x0a | 0x09 => ch as u8,
        0x20..=0x7e => ch as u8,
        _ => return 0,
    };
    let head = KEY_HEAD.load(Ordering::Relaxed);
    let tail = KEY_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= KEY_RING {
        return 0;
    }
    unsafe {
        KEY_BUF[head % KEY_RING] = byte;
    }
    KEY_HEAD.store(head.wrapping_add(1), Ordering::Release);
    1
}

fn pop_hardware_key() -> Option<u8> {
    let tail = KEY_TAIL.load(Ordering::Relaxed);
    let head = KEY_HEAD.load(Ordering::Acquire);
    if tail == head {
        return None;
    }
    let byte = unsafe { KEY_BUF[tail % KEY_RING] };
    KEY_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(byte)
}

/// Bare-metal entry point (EL0 process image loaded by the KimiOS kernel).
#[no_mangle]
#[cfg(target_os = "none")]
pub extern "C" fn _start() -> ! {
    gui_run()
}

/// Library-OS entry point. The embedding host (iOS app / native harness) calls
/// this on a dedicated thread; it never returns. Named differently from `_start`
/// so it does not collide with the host C runtime's ELF entry symbol.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_gui_start() -> ! {
    gui_run()
}

/// Host-only test hook: request the GUI open an app by AppKind discriminant.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_request_app(kind: u64) -> u64 {
    REQUEST_APP.store(kind + 1, Ordering::Relaxed);
    1
}

/// Frontend hook: open the browser on `url`. The bytes are copied into a static
/// buffer; the GUI loop picks them up on its next tick.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_request_url(ptr: u64, len: u64) -> u64 {
    if ptr == 0 || len == 0 {
        return 0;
    }
    let n = (len as usize).min(512);
    unsafe {
        let src = core::slice::from_raw_parts(ptr as *const u8, n);
        let dst = core::ptr::addr_of_mut!(REQUEST_URL).cast::<u8>();
        core::ptr::copy_nonoverlapping(src.as_ptr(), dst, n);
    }
    REQUEST_URL_LEN.store(n as u64, Ordering::Relaxed);
    1
}

/// Frontend hook: is a Hub token refresh due? Pure state, no network, so the
/// Java watchdog can ask while the GUI thread keeps painting.
#[no_mangle]
pub extern "C" fn kimi_refresh_pending() -> u64 {
    if oauthflow::refresh_due() { 1 } else { 0 }
}

/// Frontend hook: run the due refresh. Blocks for the duration of the POST,
/// so it must be called from a worker thread (MainActivity's "kimi-token").
#[no_mangle]
pub extern "C" fn kimi_refresh_token() -> u64 {
    if oauthflow::refresh_blocking() { 1 } else { 0 }
}

/// Frontend hook: the Android back key. The guest decides what it means, so
/// the activity can stop finish()ing itself on every press.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_request_back() -> u64 {
    REQUEST_BACK.store(1, Ordering::Relaxed);
    1
}

/// Host/bridge test hook: exercise the VRoid Hub callback capture by driving a
/// synthetic `kimios://` redirect through the WebView. 1 = the page was opened.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_oauth_capture() -> u64 {
    oauthflow::test_capture() as u64
}

/// Host test hook: verify the bundled CJK fallback atlas.
/// bit0 = atlas failed to load, bit1 = hiragana missing, bit2 = kanji missing,
/// bit3 = ASCII missing, bit4 = a codepoint resolved to an empty glyph.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_font() -> u64 {
    let mut fail = 0u64;
    if !font_store::init_cjk() {
        return 1;
    }
    let Some(fb) = font_store::cjk() else { return 1 };
    if fb.glyph_for(0x3042).is_none() { fail |= 2; }   // ??
    if fb.glyph_for(0x53EF).is_none() { fail |= 4; }   // ??
    if fb.glyph_for(b'A' as u32).is_none() { fail |= 8; }
    for cp in [0x3042u32, 0x30A2, 0x53EF, 0x672C, 0xFF21] {
        match fb.glyph_for(cp) {
            Some(g) if g.w > 0 && g.h > 0 => {}
            _ => fail |= 16,
        }
    }
    // The records are reinterpreted straight from the blob, so their layout must
    // match the on-disk format exactly.
    if core::mem::size_of::<crate::font_data::Glyph>() != 16 { fail |= 32; }
    if core::mem::size_of::<crate::font_data::CmapEntry>() != 8 { fail |= 4096; }
    // `offset` is a u32, so `repr(C)` pads it to byte 12; the on-disk record
    // must use the same layout for the blob to be reinterpreted in place.
    if core::mem::offset_of!(crate::font_data::Glyph, offset) != 12 { fail |= 8192; }
    // Geometry checks stay size-agnostic: the atlas em is a generator constant
    // (`tools/make_cjk_font.py --size`) that changes with font-quality work, so
    // hard-coding 12x12 here only produced false failures on every regeneration.
    match fb.glyph_for(0x53EF) {
        None => fail |= 2048,
        Some(g) => {
            let (w, h) = (g.w as usize, g.h as usize);
            if w == 0 || h == 0 || w > 32 || h > 32 { fail |= 256; }
            let start = g.offset as usize;
            let end = start + w * h;
            if end > fb.alpha.len() {
                fail |= 512;
            } else {
                // The bitmap must carry real ink, and the top row of ??is a
                // horizontal bar, so it should be mostly covered.
                let mut ink = 0usize;
                for i in start..end {
                    if fb.alpha[i] > 128 { ink += 1; }
                }
                if ink * 8 < w * h { fail |= 1024; }
                // ??starts with a full-width horizontal stroke: no row at all
                // reaching ~80% of the glyph width means the mask is misaligned
                // (wrong atlas offset) or its polarity is inverted.
                let mut wide = false;
                for r in 0..h {
                    let mut row = 0usize;
                    for i in start + r * w..start + (r + 1) * w {
                        if fb.alpha[i] > 128 { row += 1; }
                    }
                    if row * 5 >= w * 4 { wide = true; }
                }
                if !wide { fail |= 128; }
            }
        }
    }
    // A space has no ink, so the generator has to emit it as an empty glyph on
    // purpose. If it is absent every word gap paints the `?` placeholder, which
    // is exactly what a missing glyph looks like in every web page on screen.
    for font in [crate::font_store::page_font(), crate::theme::ui_font()] {
        match font.glyph_for(0x20) {
            None => fail |= 16384,
            Some(g) => {
                if g.w != 0 || g.h != 0 { fail |= 32768; }
                // The advance must still be positive, or words would collide.
                if g.advance == 0 { fail |= 65536; }
            }
        }
    }
    match crate::font_store::mono() {
        None => fail |= 131072,
        Some(m) => match m.glyph_for(0x20) {
            None => fail |= 262144,
            Some(g) if g.w != 0 || g.h != 0 => fail |= 524288,
            Some(_) => {}
        },
    }
    fail
}

/// Host test hook: URL resolution for the guest browser frame. This is pure
/// string handling, so it runs on the dev box instead of the emulator.
#[no_mangle]
pub extern "C" fn kimi_test_mb() -> u64 {
    let mut out = [0u8; 512];
    let mut fail = 0u64;
    let cases: [(&str, &str, &str); 7] = [
        ("https://example.com/a/b", "c.html", "https://example.com/a/c.html"),
        ("https://example.com/a/b", "/x", "https://example.com/x"),
        ("https://example.com/a/b", "//cdn.example.org/x", "https://cdn.example.org/x"),
        ("https://example.com/a/b", "../up", "https://example.com/up"),
        ("https://example.com", "q", "https://example.com/q"),
        ("https://example.com/a/b", "https://other.example/z", "https://other.example/z"),
        ("https://example.com/a/b", "./same.html", "https://example.com/a/same.html"),
    ];
    let mut bit = 1u64;
    for (base, href, want) in cases {
        let n = crate::mb::resolve(base, href, &mut out);
        let got = core::str::from_utf8(&out[..n]).unwrap_or("");
        if got != want {
            fail |= bit;
        }
        bit <<= 1;
    }
    // Fragments and non-navigable schemes must not turn into a page load.
    if crate::mb::resolve("https://example.com/a", "#top", &mut out) != 0 {
        fail |= bit;
    }
    bit <<= 1;
    if crate::mb::resolve("https://example.com/a", "mailto:x@y", &mut out) != 0 {
        fail |= bit;
    }
    fail
}

/// Host/bridge test hook: verify the VRoid download parser pieces.
/// bit0 = Location header parsing, bit1 = JSON licence-id parsing.
#[no_mangle]
#[cfg(not(target_os = "none"))]
/// Returns a bitmask; 0 means every check passed. Bit 0 = Location parsing,
/// bit 1 = licence JSON parsing.
pub extern "C" fn kimi_test_vroid_dl() -> u64 {
    let mut fail = 0u64;
    if !vroid_dl::test_location() { fail |= 1; }
    if !vroid_dl::test_json() { fail |= 2; }
    fail
}

/// Bridge/intent hook (extras `vroiddl=1`) to drive one Hub download for
/// verification. The cached Hub page is reused if present. Returns 0 on success:
/// 1 = no cached model, 2 = download could not start, 3 = stuck/failed.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_vroid_download() -> u64 {
    if hub::count() == 0 && !hub::load_first_page() { return 1; }
    for i in 0..hub::count() {
        if let Some((name, true, _)) = hub::entry(i) {
            if let Some(id) = hub::entry_id(i) {
                return if vroid_dl::begin(id, name) { 0 } else { 2 };
            }
        }
    }
    1
}

/// Host-only test hook: load a `.theme` and `.kfont` asset (NUL-terminated path
/// pointers), apply them, and return a success bitmask (bit0 theme, bit1 font).
/// Used by the native harness to verify the downloadable-asset parsers.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_load(theme_path: u64, font_path: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let t = unsafe { cstr(theme_path as *const u8) };
    let f = unsafe { cstr(font_path as *const u8) };
    let ot = theme::load_theme_file(t, "nord");
    let of = font_store::load(f, "pixel-bold");
    if of { theme::apply_font(4); }
    (ot as u64) | ((of as u64) << 1)
}

/// Host-only test hook: load a `.glb`/`.vrm` named by a NUL-terminated path and
/// return `(error << 56) | (primitives << 32) | vertices`.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_load_model(path: u64) -> u64 {
    let mut n = 0;
    unsafe {
        while *(path as *const u8).add(n) != 0 { n += 1; }
        let s = core::str::from_utf8(core::slice::from_raw_parts(path as *const u8, n))
            .unwrap_or("");
        pet3d::test_load(s)
    }
}

/// Host-only test hook: verify the OSK symbol layer (63 = all checks pass).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_osk() -> u64 {
    keyboard::self_test()
}

#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_pet() -> u64 {
    pet::self_test()
}

#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_pet_pack(jp: u64, jl: u64, pp: u64, pl: u64) -> u64 {
    let json = unsafe { core::slice::from_raw_parts(jp as *const u8, jl as usize) };
    let png = unsafe { core::slice::from_raw_parts(pp as *const u8, pl as usize) };
    pet::test_pack(json, png)
}

#[no_mangle]
    #[cfg(not(target_os = "none"))]
    pub extern "C" fn kimi_test_pet3d(gp: u64, gl: u64) -> u64 {
        let bytes = unsafe { core::slice::from_raw_parts(gp as *const u8, gl as usize) };
        pet3d::test_render(bytes)
    }


    /// Host-only test hook: GET with a custom header, returns bytes fetched.
    #[no_mangle]
    #[cfg(not(target_os = "none"))]
    pub extern "C" fn kimi_test_fetch_hdr(up: u64, ul: u64, np: u64, nl: u64, vp: u64, vl: u64) -> u64 {
        let url = unsafe { core::slice::from_raw_parts(up as *const u8, ul as usize) };
        let name = unsafe { core::slice::from_raw_parts(np as *const u8, nl as usize) };
        let value = unsafe { core::slice::from_raw_parts(vp as *const u8, vl as usize) };
        let (Ok(u), Ok(n), Ok(v)) = (
            core::str::from_utf8(url),
            core::str::from_utf8(name),
            core::str::from_utf8(value),
        ) else {
            return u64::MAX;
        };
        k::fetch_hdr(u, "/disk/pet/hub.json", n, v).unwrap_or(u64::MAX)
    }

    /// Host-only test hook: drive the parallel async fetch slots. Returns a
    /// bitmask of failed checks (0 = good). The C harness also inspects its own
    /// mock slot records, so this only has to exercise the real wrappers.
    #[no_mangle]
    #[cfg(not(target_os = "none"))]
    pub extern "C" fn kimi_test_fetch_slots() -> u64 {
        let mut err = 0u64;
        // Legacy entry points must still drive slot 0.
        if !k::fetch_async_ex("https://t/legacy.png", "/disk/tmp/a.bin", "c=1",
                              "/disk/tmp/a.hdr") {
            err |= 1;
        }
        let mut p0 = [0u64; 3];
        if !k::fetch_progress(&mut p0) || p0 != [100, 1000, 1] {
            err |= 2;
        }
        // Two downloads in flight on different slots.
        if !k::fetch_async_slot("https://t/one.png", "/disk/tmp/one.bin", "", "", 1) {
            err |= 4;
        }
        if !k::fetch_async_slot("https://t/three.png", "/disk/tmp/three.bin", "", "", 3) {
            err |= 8;
        }
        let (mut p1, mut p3) = ([0u64; 3], [0u64; 3]);
        if !k::fetch_progress_slot(1, &mut p1) || p1 != [200, 1500, 1] {
            err |= 16;
        }
        if !k::fetch_progress_slot(3, &mut p3) || p3 != [400, 2500, 1] {
            err |= 32;
        }
        // A second poll must keep every slot's numbers its own, including the
        // legacy slot 0 that nobody has polled since.
        if !k::fetch_progress_slot(1, &mut p1) || p1[0] != 400 {
            err |= 64;
        }
        if !k::fetch_progress_slot(3, &mut p3) || p3[0] != 800 {
            err |= 128;
        }
        if !k::fetch_progress(&mut p0) || p0 != [200, 1000, 1] {
            err |= 256;
        }
        // Slot 2 was never started; polling it must be a harmless zero triple.
        let mut p2 = [0u64; 3];
        if !k::fetch_progress_slot(2, &mut p2) || p2 != [0, 0, 0] {
            err |= 512;
        }
        err
    }

    /// Host-only test hook: drive the async POST slot wrapper. The C harness
    /// inspects its mock record, so this only has to prove the request left
    /// libkimi with the body, content type and slot we passed.
    #[no_mangle]
    #[cfg(not(target_os = "none"))]
    pub extern "C" fn kimi_test_fetch_post() -> u64 {
        if !k::fetch_async_post_slot(
            "https://t/search",
            "/disk/tmp/p.bin",
            "q=cat%20pics&p=2",
            "application/x-www-form-urlencoded",
            "c=2",
            "/disk/tmp/p.hdr",
            2,
        ) {
            return 1;
        }
        let mut p = [0u64; 3];
        if !k::fetch_progress_slot(2, &mut p) {
            return 2;
        }
        // The mock starts a download in the running state.
        if p[2] != 1 {
            return 3;
        }
        0
    }

    /// Host-only test hook: gunzip one file to another and byte-compare it to a
    /// reference. Returns 0 only when the output has the expected length and
    /// every byte matches.
    #[no_mangle]
    #[cfg(not(target_os = "none"))]
    pub extern "C" fn kimi_gunzip_file_test(
        src: u64, srcl: u64,
        dst: u64, dstl: u64,
        want: u64, wantl: u64,
    ) -> u64 {
        let (Ok(s), Ok(d), Ok(w)) = (
            unsafe { core::str::from_utf8(core::slice::from_raw_parts(src as *const u8, srcl as usize)) },
            unsafe { core::str::from_utf8(core::slice::from_raw_parts(dst as *const u8, dstl as usize)) },
            unsafe { core::str::from_utf8(core::slice::from_raw_parts(want as *const u8, wantl as usize)) },
        ) else { return 1; };
        let Some(n) = k::alpine::gunzip_file_len(s, d) else { return 2; };
        let mut got = [0u8; 8192];
        let mut refb = [0u8; 8192];
        let Some(hg) = k::open(d) else { return 3; };
        let Some(hw) = k::open(w) else { k::close(hg); return 4; };
        let mut off = 0usize;
        let mut total = 0usize;
        while off < n {
            let a = k::read_file(hg, off, &mut got);
            let b = k::read_file(hw, off, &mut refb);
            if a == 0 || a != b || &got[..a] != &refb[..b] {
                k::close(hg); k::close(hw);
                return 5;
            }
            off += a; total += a;
        }
        let mut extra = [0u8; 1];
        if k::read_file(hw, n, &mut extra) != 0 { k::close(hg); k::close(hw); return 6; }
        k::close(hg); k::close(hw);
        if total == n && n > 0 { 0 } else { 7 }
    }

    /// Host-only test hook: self-check the PKCE primitives used by the VRoid Hub
    /// OAuth flow. Returns a bitmask; 0 means every check passed.
    ///
    /// Bit 0: SHA-256 of "" is wrong. Bit 1: SHA-256 of "abc" is wrong.
    /// Bit 2: the RFC 7636 Appendix B challenge is wrong. Bit 3: base64url
    /// encoding is wrong.
    #[no_mangle]
    #[cfg(not(target_os = "none"))]
    pub extern "C" fn kimi_test_pkce() -> u64 {
        let mut fail = 0u64;

        let empty = sha256::sha256(b"");
        if empty[0] != 0xe3 || empty[31] != 0x55 {
            fail |= 1;
        }
        let abc = sha256::sha256(b"abc");
        if abc[0] != 0xba || abc[31] != 0xad {
            fail |= 2;
        }

        // RFC 7636 Appendix B: the exact pair the authorization server checks.
        let challenge = sha256::pkce_challenge(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        if &challenge != b"E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM" {
            fail |= 4;
        }

        let mut buf = [0u8; 8];
        let n = sha256::base64url(&[0xfb, 0xff, 0xbf], &mut buf);
        if &buf[..n] != b"-_-_" {
            fail |= 8;
        }

        fail
    }

    /// Host-only test hook: exercise the VRoid Hub OAuth request builders and
    /// confirm this build carries usable credentials.
    ///
    /// Returns a bitmask; 0 means everything checked out.
    /// Bit 0: no credentials in this build (informational, not a defect).
    /// Bit 1: authorize URL malformed. Bit 2: token body malformed.
    /// Bit 3: redirect parsing failed. Bit 4: token response parsing failed.
    #[no_mangle]
    #[cfg(not(target_os = "none"))]
    pub extern "C" fn kimi_test_oauth() -> u64 {
        let mut fail = 0u64;
        // Credentials are injected only in release APK builds; host harnesses
        // intentionally compile without them, so `configured()` is not asserted.

        let mut buf = [0u8; oauth::AUTHORIZE_MAX];
        let n = oauth::build_authorize_url(
            "0123456789abcdef",
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            &mut buf,
        );
        let url = core::str::from_utf8(&buf[..n]).unwrap_or("");
        if n == 0
            || !url.starts_with(oauth::AUTHORIZE_URL)
            || !url.contains("code_challenge_method=S256")
            || !url.contains("redirect_uri=kimios%3A%2F%2Foauth")
            || !url.contains("scope=default")
        {
            fail |= 2;
        }

        let mut body = [0u8; oauth::TOKEN_BODY_MAX];
        let m = oauth::build_token_body("THE_CODE", "0123456789abcdef", &mut body);
        let b = core::str::from_utf8(&body[..m]).unwrap_or("");
        if m == 0
            || !b.contains("grant_type=authorization_code")
            || !b.contains("client_secret=")
            || !b.contains("code=THE_CODE")
        {
            fail |= 4;
        }

        if oauth::query_param("kimios://oauth?code=abc123&state=ff", "code") != Some("abc123") {
            fail |= 8;
        }

        let mut store = oauth::TokenStore::new();
        let canned = r#"{"access_token":"AT","expires_in":3599,"refresh_token":"RT"}"#;
        if !store.parse(canned) || store.access() != "AT" || store.refresh() != "RT" {
            fail |= 16;
        }

        let mut refresh_buf = [0u8; oauth::TOKEN_BODY_MAX];
        let rn = oauth::build_refresh_body("REFRESH_TOKEN", &mut refresh_buf);
        let r = core::str::from_utf8(&refresh_buf[..rn]).unwrap_or("");
        if rn == 0
            || !r.contains("grant_type=refresh_token")
            || !r.contains("redirect_uri=kimios%3A%2F%2Foauth")
            || !r.contains("refresh_token=REFRESH_TOKEN")
        {
            fail |= 32;
        }

        let mut stamped = oauth::TokenStore::new();
        let timed = r#"{"access_token":"AT","expires_in":3600,"created_at":1000}"#;
        if !stamped.parse(timed) {
            fail |= 64;
        } else {
            stamped.stamp(2000);
            let mut out = [0u8; 512];
            let n = stamped.to_json(&mut out);
            let json = core::str::from_utf8(&out[..n]).unwrap_or("");
            if stamped.expires_at() != Some(5600) { fail |= 128; }
            if stamped.expiring(5539, 60) { fail |= 256; }
            if !stamped.expiring(5540, 60) { fail |= 512; }
            if oauth::json_u64(json, "created_at") != Some(2000) { fail |= 1024; }
            if oauth::json_u64(json, "expires_in") != Some(3600) { fail |= 2048; }
        }

        fail
    }

    /// Host-only test hook: fetch+cache the kpkg repo (1 = success).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_kpkg() -> u64 {
    k::kpkg::update_quiet("") as u64
}

/// Host-only test hook: install a repo asset to dest (1 = success).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_install(name: u64, dest: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let nm = unsafe { cstr(name as *const u8) };
    let ds = unsafe { cstr(dest as *const u8) };
    k::kpkg::install_to(nm, ds) as u64
}

/// Host-only test hook: validate + install a local .kpkg/.kfont/.ktheme.
/// Returns (ok bit0) | (kind << 1) where kind is 0 theme, 1 font, 2 app.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_import(path: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let p = unsafe { cstr(path as *const u8) };
    let r = k::kpkg::import_local(p);
    (r.ok as u64) | ((r.kind as u64) << 1)
}

/// Host-only test hook: auto-import an Alpine package as a plugin (1 = success).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_import_alpine(pkg: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let p = unsafe { cstr(pkg as *const u8) };
    k::kimport::import_alpine(p) as u64
}

/// Host-only test hook: build the Marketplace store with a source filter
/// (0 all, 1 installed, 2 alpine, 3 npm) + search query; returns the row count.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_store_count(filter: u64, query: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let q = unsafe { cstr(query as *const u8) };
    apps::test_store_count(filter as u8, q)
}

/// Host-only test hook: write "name|name|..." of the first store rows to `out`.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_store_names(filter: u64, query: u64, out: u64, cap: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let q = unsafe { cstr(query as *const u8) };
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    apps::test_store_names(filter as u8, q, buf) as u64
}

/// Host-only test hook: run a store row by (name, src); copies captured output
/// into `out`, returns run_len + 1 (0 = row not found).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_store_run(name: u64, src: u64, out: u64, cap: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let nm = unsafe { cstr(name as *const u8) };
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    apps::test_store_run(nm, src as u8, buf)
}

/// Host-only VT parser test: feed a NUL-terminated escape-script, render the
/// plain-text grid into out, return (cy<<8)|cx.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_vt(script: u64, out: u64, cap: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let s = unsafe { cstr(script as *const u8) };
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    apps::test_vt_render(s, buf)
}

/// Device test: interactive PTY shell round-trip; copies raw stream into out.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_term(out: u64, cap: u64) -> u64 {
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    apps::test_term(buf)
}

/// Host-only AI client test: build a sample chat request into out; returns len.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_ai_request(out: u64, cap: u64) -> u64 {
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    ai::test_request(buf) as u64
}

/// Host-only AI client test: parse an SSE chunk; decoded text into out, returns
/// (done<<32)|len.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_ai_sse(chunk: u64, out: u64, cap: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let s = unsafe { cstr(chunk as *const u8) };
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    ai::test_sse(s, buf)
}

/// Host-only AI end-to-end: POST prompt to llama-server, stream reply into out.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_ai_chat(prompt: u64, out: u64, cap: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let s = unsafe { cstr(prompt as *const u8) };
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    ai::test_chat(s, buf)
}

/// Host-only OpenCode client test: drive a live `opencode serve` (Basic auth).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_opencode(pw: u64, prompt: u64, out: u64, cap: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let password = unsafe { cstr(pw as *const u8) };
    let pr = unsafe { cstr(prompt as *const u8) };
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    opencode::test_opencode(password, pr, buf)
}
/// Host-only: list opencode models (GET /api/model) into out.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_oc_models(pw: u64, out: u64, cap: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0; while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let s = unsafe { cstr(pw as *const u8) };
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    opencode::test_models(s, buf)
}
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_plugin_list(out: u64) -> u64 {
    let mut infos = [k::kplugin::PluginInfo {
        id: [0; 48], id_len: 0, name: [0; 48], name_len: 0,
        version: [0; 16], version_len: 0, ptype: 0, runtime: 0, enabled: false,
    }; 32];
    let n = k::kplugin::list(&mut infos);
    let buf = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, 4096) };
    let mut used = 0usize;
    for i in 0..n {
        let p = &infos[i];
        let mut line = [0u8; 64];
        let mut ln = 0usize;
        let id = p.id_str().as_bytes();
        let take = id.len().min(48);
        line[..take].copy_from_slice(&id[..take]);
        ln += take;
        line[ln] = b' '; ln += 1;
        line[ln] = b'0' + p.ptype; ln += 1;
        line[ln] = b' '; ln += 1;
        line[ln] = if p.enabled { b'1' } else { b'0' }; ln += 1;
        line[ln] = b'\n'; ln += 1;
        let copy = ln.min(buf.len() - used);
        buf[used..used + copy].copy_from_slice(&line[..copy]);
        used += copy;
    }
    n as u64
}

/// Host-only test hook: run an app plugin by id. Returns exit_code + 1, or 0
/// when the run is unavailable.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_plugin_run(id: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let id = unsafe { cstr(id as *const u8) };
    match k::kplugin::run(id) {
        Some(code) => code + 1,
        None => 0,
    }
}

/// Host-only test hook: Plugin Manager run with console-output capture.
/// Returns run_len + 1 (output view), 0 (exit-code path), MAX (unknown id).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_plugin_out(id: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let id = unsafe { cstr(id as *const u8) };
    apps::test_plugin_output(id)
}

/// Host-only test hook: enable/disable a plugin (1 = success).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_plugin_enable(id: u64, on: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let id = unsafe { cstr(id as *const u8) };
    k::kplugin::set_enabled(id, on != 0) as u64
}

/// Host-only test hook: uninstall a plugin (1 = success).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_plugin_uninstall(id: u64) -> u64 {
    unsafe fn cstr(p: *const u8) -> &'static str {
        let mut n = 0;
        while *p.add(n) != 0 { n += 1; }
        core::str::from_utf8(core::slice::from_raw_parts(p, n)).unwrap_or("")
    }
    let id = unsafe { cstr(id as *const u8) };
    k::kplugin::uninstall(id) as u64
}

/// Host-only test hook: Plugin API server port (0 = unavailable).
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_plugin_api() -> u64 {
    k::kplugin::api_port() as u64
}

/// Host-only test hook: start enabled service plugins; returns 1.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_plugin_services() -> u64 {
    k::kplugin::start_services();
    1
}

/// Host-only test hook: parse canned weather JSON (mode 1 HKO rhrread,
/// 2 Open-Meteo current, 3 HKO fnd); results written to out[0..8].
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_weather(json: u64, len: u64, mode: u64, out: u64) -> u64 {
    let data = unsafe { core::slice::from_raw_parts(json as *const u8, len as usize) };
    let out = unsafe { core::slice::from_raw_parts_mut(out as *mut i64, 8) };
    apps::weather_parse_test(data, mode, out) as u64
}

/// Host-only test hook: bounds-checked RGBA????????B blit; returns rows written.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_blit(
    src: u64, sw: u64, sh: u64,
    dst: u64, stride: u64,
    dx: u64, dy: u64, maxw: u64, maxh: u64,
) -> u64 {
    apps::blit_rgba_to_xrgb(
        src as *const u8, sw as i64, sh as i64,
        dst as *mut u32, stride as i64,
        dx as i64, dy as i64, maxw as i64, maxh as i64,
    ) as u64
}

/// Host-only test hook: drive the real handle() with packed input events
/// (kind<<48 | code<<32 | value) against a seeded app list. Returns the app's
/// scroll position; out[0..4] = [scene, state, osk, scroll_accum].
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_scroll(app: u64, events: u64, n: u64, out: u64) -> u64 {
    static mut TEST_FB: [u32; 1080 * 1920] = [0; 1080 * 1920];
    let Some(kind) = AppKind::from_index(app as usize) else { return u64::MAX };
    let screen = Screen::new(core::ptr::addr_of_mut!(TEST_FB) as u64, 1080, 1920, 1080 * 4);
    let mut ui = Ui::new(screen.width(), screen.height());
    ui.scene = Scene::App(kind);
    apps::test_seed(&mut ui.apps, kind);
    let clock = [0, 2026, 1, 1, 0, 0, 0];
    let packed = unsafe { core::slice::from_raw_parts(events as *const u64, n as usize) };
    for &raw in packed {
        let event = k::InputEvent {
            kind: (raw >> 48) as u16,
            code: ((raw >> 32) & 0xffff) as u16,
            value: raw as u32,
        };
        handle(&screen, &mut ui, event, clock);
    }
    let scene = match ui.scene {
        Scene::Lock => 0,
        Scene::Home => 1,
        Scene::App(_) => 2,
        Scene::Recents => 3,
    };
    let out = unsafe { core::slice::from_raw_parts_mut(out as *mut u64, 4) };
    out[0] = scene;
    out[1] = apps::test_state(&ui.apps, kind);
    out[2] = ui.osk as u64;
    out[3] = ui.scroll_accum as u64;
    apps::test_scroll(&ui.apps, kind)
}

/// Host-only test hook: a sideways swipe across a notification card dismisses
/// that card and keeps the rest in order, while a swipe over empty space does
/// nothing. Returns a bit field, 0 when every check passed.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_notice_swipe() -> u64 {
    // Nothing is drawn here, so a zero base is enough.
    let screen = Screen::new(0, 1080, 1920, 1080 * 4);
    let mut ui = Ui::new(screen.width(), screen.height());
    let mut fail = 0u64;
    if ui.notice_count != 0 {
        fail |= 1;
    }
    push_notice(&mut ui, AppKind::Market, "one");
    push_notice(&mut ui, AppKind::Notes, "two");
    push_notice(&mut ui, AppKind::Clock, "three");
    if ui.notice_count != 3 {
        fail |= 2;
    }
    // Cards are newest first, so row 0 is the Clock notice.
    if ui.notices[0].app != AppKind::Clock || ui.notices[2].app != AppKind::Market {
        fail |= 4;
    }
    let screen_y = |app_y: i64| app_y * screen.logical_height() / 800;
    // A swipe that starts above the cards must not dismiss anything.
    if dismiss_notice_swipe(&mut ui, screen_y(300), &screen) {
        fail |= 8;
    }
    if dismiss_notice_swipe(&mut ui, screen_y(390 + 86 + 20), &screen) != true {
        fail |= 16;
    }
    if ui.notice_count != 2 {
        fail |= 32;
    }
    if ui.notices[0].app != AppKind::Clock || ui.notices[1].app != AppKind::Market {
        fail |= 64;
    }
    // Row 2 no longer exists after the removal.
    if dismiss_notice_swipe(&mut ui, screen_y(390 + 86 * 2 + 20), &screen) {
        fail |= 128;
    }
    // And the empty tail slot really is empty.
    if ui.notices[2].len != 0 {
        fail |= 256;
    }
    fail
}

/// The firmware reports absolute axes plus one touch button. Only the press and
/// the release carry the button: repeating it on every move looks like a fresh
/// finger landing, which restarts the gesture and drops the drag.
#[cfg(not(target_os = "none"))]
fn shell_pos(x: i64, y: i64) -> [k::InputEvent; 2] {
    [
        k::InputEvent { kind: k::EV_ABS, code: k::ABS_X, value: (x * 32767 / 479) as u32 },
        k::InputEvent { kind: k::EV_ABS, code: k::ABS_Y, value: (y * 32767 / 799) as u32 },
    ]
}

#[cfg(not(target_os = "none"))]
fn shell_btn(down: bool) -> k::InputEvent {
    k::InputEvent {
        kind: k::EV_KEY,
        code: k::BTN_TOUCH,
        value: if down { 1 } else { 0 },
    }
}

#[cfg(not(target_os = "none"))]
fn shell_drag(
    ui: &mut Ui,
    screen: &Screen,
    clock: [u64; 7],
    from: (i64, i64),
    to: (i64, i64),
    hold_ms: u64,
) {
    for event in shell_pos(from.0, from.1) {
        handle(screen, ui, event, clock);
    }
    handle(screen, ui, shell_btn(true), clock);
    if hold_ms != 0 {
        k::sleep_ms(hold_ms);
    }
    let steps = 6i64;
    for step in 1..=steps {
        let x = from.0 + (to.0 - from.0) * step / steps;
        let y = from.1 + (to.1 - from.1) * step / steps;
        for event in shell_pos(x, y) {
            handle(screen, ui, event, clock);
        }
    }
    for event in shell_pos(to.0, to.1) {
        handle(screen, ui, event, clock);
    }
    handle(screen, ui, shell_btn(false), clock);
}

#[cfg(not(target_os = "none"))]
fn shell_tap(ui: &mut Ui, screen: &Screen, clock: [u64; 7], at: (i64, i64)) {
    for event in shell_pos(at.0, at.1) {
        handle(screen, ui, event, clock);
    }
    handle(screen, ui, shell_btn(true), clock);
    handle(screen, ui, shell_btn(false), clock);
}

#[cfg(not(target_os = "none"))]
fn shell_screen() -> Screen {
    static mut SHELL_FB: [u32; 480 * 800] = [0; 480 * 800];
    Screen::new(core::ptr::addr_of_mut!(SHELL_FB) as u64, 480, 800, 480 * 4)
}

/// Host-only test hook: drive the shell's own gestures and report what each one
/// did, so navigation can be checked without a device. Two entry points: all the
/// checks at once (a bit field, 0 = everything passed) and one check at a time,
/// so a hang or a crash names the step instead of the hook.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_shell() -> u64 {
    shell_run(0)
}

#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_shell_one(step: u64) -> u64 {
    if shell_run(step) == 0 {
        0
    } else {
        1
    }
}

#[cfg(not(target_os = "none"))]
fn shell_run(only: u64) -> u64 {
    let screen = shell_screen();
    let clock = [0, 2026, 11, 30, 21, 25, 0];
    let mut fail = 0u64;
    let mut ui = Ui::new(screen.width(), screen.height());
    macro_rules! step {
        ($n:expr) => {
            only == 0 || only == $n
        };
    }

    if step!(1) {
        // A fling up from the bottom of the home screen opens the switcher.
        ui.scene = Scene::Home;
        shell_drag(&mut ui, &screen, clock, (240, 780), (240, 640), 0);
        if ui.scene != Scene::Recents {
            fail |= 1;
        }
    }
    if step!(2) {
        // The same fling from the switcher returns home.
        ui.scene = Scene::Recents;
        shell_drag(&mut ui, &screen, clock, (240, 780), (240, 640), 0);
        if ui.scene != Scene::Home {
            fail |= 2;
        }
    }
    if step!(3) {
        // Pulling down from the status bar opens the shade.
        ui.scene = Scene::Home;
        shell_drag(&mut ui, &screen, clock, (240, 10), (240, 250), 0);
        if !ui.shade {
            fail |= 4;
        }
    }
    if step!(4) {
        // Pushing up from inside the shade closes it.
        ui.scene = Scene::Home;
        ui.shade = true;
        shell_drag(&mut ui, &screen, clock, (240, 700), (240, 560), 0);
        if ui.shade {
            fail |= 8;
        }
    }
    if step!(5) {
        // A tap anywhere on the lock screen unlocks.
        ui.scene = Scene::Lock;
        shell_tap(&mut ui, &screen, clock, (240, 400));
        if ui.scene != Scene::Home {
            fail |= 16;
        }
    }
    if step!(6) {
        // A quick fling up from an app goes home.
        ui.scene = Scene::App(AppKind::Notes);
        shell_drag(&mut ui, &screen, clock, (240, 780), (240, 640), 0);
        if ui.scene != Scene::Home {
            fail |= 32;
        }
    }
    if step!(7) {
        // Holding before the fling opens the switcher instead.
        ui.scene = Scene::App(AppKind::Notes);
        shell_drag(&mut ui, &screen, clock, (240, 780), (240, 640), 320);
        if ui.scene != Scene::Recents {
            fail |= 64;
        }
    }
    if step!(8) {
        // Swiping in from the left edge goes back, not home.
        ui.scene = Scene::App(AppKind::Notes);
        shell_drag(&mut ui, &screen, clock, (8, 400), (160, 400), 0);
        if ui.scene != Scene::Home {
            fail |= 128;
        }
    }
    if step!(9) {
        // Clear all in the shade empties the list and closes nothing else.
        ui.scene = Scene::Home;
        ui.notice_count = 0;
        ui.shade = true;
        push_notice(&mut ui, AppKind::Market, "one");
        push_notice(&mut ui, AppKind::Notes, "two");
        shell_tap(&mut ui, &screen, clock, (430, 372));
        if ui.notice_count != 0 || !ui.shade {
            fail |= 256;
        }
    }
    if step!(10) {
        // Do-not-disturb keeps the card off the screen but keeps the record.
        ui.scene = Scene::App(AppKind::Notes);
        ui.shade = false;
        ui.settings.dnd = true;
        ui.notice_count = 0;
        ui.toast_until = 0;
        push_notice(&mut ui, AppKind::Clock, "three");
        if ui.notice_count != 1 || heads_up_visible(&ui) {
            fail |= 512;
        }
    }
    if step!(11) {
        // Without it the same notice does raise a card over the app.
        ui.scene = Scene::App(AppKind::Notes);
        ui.shade = false;
        ui.settings.dnd = false;
        ui.notice_count = 0;
        ui.toast_until = 0;
        push_notice(&mut ui, AppKind::Clock, "four");
        if !heads_up_visible(&ui) {
            fail |= 1024;
        }
    }
    if step!(12) {
        // A single-finger pan on the Maps app has to move the map: this is the
        // path a device swipe takes (ABS_X/ABS_Y, no pinch involved).
        ui.scene = Scene::App(AppKind::Maps);
        ui.shade = false;
        ui.settings.dnd = false;
        ui.toast_until = 0;
        let before = ui.apps.maps.center();
        shell_drag(&mut ui, &screen, clock, (340, 400), (140, 400), 0);
        if ui.apps.maps.center() == before {
            fail |= 2048;
        }
    }
    fail
}

/// Host-only test hook: render one screen to a PPM at `dst` (no display, no
/// emulator). `app` 0..=18 is an app index, 19 home page 1, 20 home page 2,
/// 21 the lock screen, 22 the recents switcher. Returns 0 on success, or
/// 1 create, 2 short write, 3 bad path, 4 bad screen number.
#[no_mangle]
#[cfg(not(target_os = "none"))]
pub extern "C" fn kimi_test_render(app: u64, dst: u64) -> u64 {
    static mut GAL_FB: [u32; 1080 * 1920] = [0; 1080 * 1920];
    let mut n = 0usize;
    unsafe {
        while *(dst as *const u8).add(n) != 0 {
            n += 1;
        }
    }
    let Ok(path) = (unsafe {
        core::str::from_utf8(core::slice::from_raw_parts(dst as *const u8, n))
    }) else {
        return 3;
    };
    let screen = Screen::new(core::ptr::addr_of_mut!(GAL_FB) as u64, 1080, 1920, 1080 * 4);
    let mut ui = Ui::new(screen.width(), screen.height());
    match app {
        0..=18 => {
            let Some(kind) = AppKind::from_index(app as usize) else { return 4 };
            ui.scene = Scene::App(kind);
            apps::test_seed(&mut ui.apps, kind);
        }
        19 => {
            ui.scene = Scene::Home;
            ui.home_page = 0;
        }
        20 => {
            ui.scene = Scene::Home;
            ui.home_page = 1;
        }
        21 => {
            ui.scene = Scene::Lock;
            // Real lock screens list what arrived; seed two so the render shows
            // the stack instead of an empty gap.
            push_notice(&mut ui, AppKind::Notes, "Saved to notes");
            push_notice(&mut ui, AppKind::Market, "VRoid model downloaded and installed");
        }
        23 => {
            // Shade with a few notifications, so its list layout can be
            // inspected on the host instead of only on a device.
            ui.scene = Scene::Home;
            ui.shade = true;
            ui.settings.wifi = true;
            ui.settings.bluetooth = false;
            ui.settings.brightness = 62;
            push_notice(&mut ui, AppKind::Notes, "Saved to notes");
            push_notice(&mut ui, AppKind::Market, "VRoid model downloaded and installed");
        }
        22 => {
            ui.scene = Scene::Recents;
            // Seed a few entries so the gallery exercises the card layout, not
            // only the empty state.
            ui.recents = [AppKind::Notes, AppKind::Maps, AppKind::Weather, AppKind::Clock,
                AppKind::Photos, AppKind::Terminal, AppKind::Settings, AppKind::Music];
            ui.recent_count = 3;
        }
        24 => {
            // Heads-up card over an open app, parked in its settled position so
            // the layout can be inspected without racing the slide.
            ui.scene = Scene::App(AppKind::Notes);
            apps::test_seed(&mut ui.apps, AppKind::Notes);
            let now = k::uptime_ms();
            ui.toast_app = AppKind::Market;
            ui.toast_start = 0;
            ui.toast_until = now + 3_000;
            let text = b"VRoid model downloaded and installed";
            ui.toast_text[..text.len()].copy_from_slice(text);
            ui.toast_len = text.len() as u8;
        }
        _ => return 4,
    }
    // A fixed date keeps the clock, calendar and weather screens stable
    // between runs so two captures can be diffed.
    let clock = [0, 2026, 11, 29, 21, 25, 0];
    draw_scene(&screen, &mut ui, clock, true);
    if ui.shade {
        draw_shade(&screen, &ui, clock, 0);
    }
    // The shell paints the status bar over the scene, not inside it, so the
    // gallery has to ask for it explicitly or every capture is missing the one
    // strip a user sees on every screen.
    draw_status_bar(&screen, clock, &ui);
    draw_heads_up(&screen, &ui);

    let Some(handle) = k::create(path) else { return 1 };
    let header: &[u8] = b"P6\n1080 1920\n255\n";
    let mut off = k::write_file(handle, 0, header);
    if off != header.len() {
        k::close(handle);
        return 2;
    }
    let mut row = [0u8; 1080 * 3];
    for y in 0..1920usize {
        let base = unsafe { (core::ptr::addr_of!(GAL_FB) as *const u32).add(y * 1080) };
        for x in 0..1080usize {
            let p = unsafe { base.add(x).read() };
            row[x * 3] = ((p >> 16) & 0xff) as u8;
            row[x * 3 + 1] = ((p >> 8) & 0xff) as u8;
            row[x * 3 + 2] = (p & 0xff) as u8;
        }
        let wrote = k::write_file(handle, off, &row);
        if wrote != row.len() {
            k::close(handle);
            return 2;
        }
        off += wrote;
    }
    k::close(handle);
    0
}

/// Decode one image file with the browser engine's decoders.
/// Returns `(w << 32) | (h << 16) | decoded_pixels_nonzero`, or 0 on failure.
#[no_mangle]
pub extern "C" fn kimi_test_image(path: u64) -> u64 {
    let mut n = 0usize;
    unsafe {
        while *(path as *const u8).add(n) != 0 {
            n += 1;
        }
    }
    let Ok(p) = (unsafe {
        core::str::from_utf8(core::slice::from_raw_parts(path as *const u8, n))
    }) else {
        return 0;
    };
    // `k::stat` yields (kind, size): kind 1 = file, 2 = directory.
    let Some((kind, size)) = k::stat(p) else { return 0 };
    if kind != 1 {
        return 0;
    }
    let buf = crate::web::engine::image_buf();
    let cap = buf.len().min(size as usize);
    if cap == 0 {
        return 0;
    }
    let Some(h) = k::open(p) else { return 0 };
    let got = k::read_file(h, 0, &mut buf[..cap]);
    k::close(h);
    if got == 0 {
        return 0;
    }
    let eng = crate::web::engine::engine();
    eng.images.clear();
    let Some(id) = crate::web::image::decode(&buf[..got], &mut eng.images) else {
        return 0;
    };
    let Some(img) = eng.images.get(id) else { return 0 };
    let (w, hh, off, npx) = (img.w, img.h, img.off, img.px);
    let mut lit = 0u64;
    let mut i = 0usize;
    while i < npx as usize {
        if eng.images.px[off as usize + i] != 0 {
            lit += 1;
        }
        i += 1;
    }
    ((w as u64) << 32) | ((hh as u64) << 16) | (lit.min(0xffff))
}

/// Diagnostic for the CSS cascade: render `html` as if it lived at `base`
/// (which also makes relative `<link rel=stylesheet>` hrefs resolve on disk),
/// then report the resolved bits of the first `<a>` element as
/// `underline | bold << 1 | italic << 2 | (rules << 8) | (found << 24)`.
#[no_mangle]
pub extern "C" fn kimi_test_decoration(html: u64, len: u64, base: u64, baselen: u64) -> u64 {
    let n = len as usize;
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, n) };
    let Ok(base) = (unsafe {
        core::str::from_utf8(core::slice::from_raw_parts(base as *const u8, baselen as usize))
    }) else {
        return 0x1_0000_0000;
    };
    let eng = crate::web::engine::engine();
    eng.load_bytes(bytes, base, 440, 504);
    let mut i = 0usize;
    let mut found = 0u64;
    let mut bits = 0u64;
    while i < eng.dom.count {
        let node = *eng.dom.node(i as u16);
        if node.tag == crate::web::Tag::A {
            let st = eng.styles.get(i as u16);
            bits |= st.underline as u64;
            bits |= (st.bold as u64) << 1;
            bits |= (st.italic as u64) << 2;
            found = 1;
            break;
        }
        i += 1;
    }
    bits | ((eng.sheet.count as u64) << 8) | (found << 24)
}

/// Inspect the first `<a>` of whatever the engine currently holds (used after
/// `kimi_test_render_page` to compare the render path against a fresh load).
#[no_mangle]
pub extern "C" fn kimi_test_anchor_bits() -> u64 {
    let eng = crate::web::engine::engine();
    let mut i = 0usize;
    let mut found = 0u64;
    let mut bits = 0u64;
    while i < eng.dom.count {
        let node = *eng.dom.node(i as u16);
        if node.tag == crate::web::Tag::A {
            let st = eng.styles.get(i as u16);
            bits |= st.underline as u64;
            bits |= (st.bold as u64) << 1;
            bits |= (st.italic as u64) << 2;
            bits |= (st.link as u64 & 0xffff) << 4;
            found = 1;
            break;
        }
        i += 1;
    }
    bits | ((eng.sheet.count as u64) << 8) | (found << 24)
}

/// Host harness for form submission: load `html` as if it lived at `base`,
/// focus its first text field, type `text`, then activate submit. Returns 0
/// when the engine ends up at `want`; otherwise a bitfield (1 = load or focus
/// failed, 2 = typing rejected, 4 = submit failed, 8 = URL mismatch, with the
/// actual URL length in bits 32+).
#[no_mangle]
pub extern "C" fn kimi_test_form_submit(
    html: u64,
    len: u64,
    base: u64,
    baselen: u64,
    text: u64,
    textlen: u64,
    want: u64,
    wantlen: u64,
    out: u64,
    cap: u64,
) -> u64 {
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let base = unsafe { core::slice::from_raw_parts(base as *const u8, baselen as usize) };
    let text = unsafe { core::slice::from_raw_parts(text as *const u8, textlen as usize) };
    let want = unsafe { core::slice::from_raw_parts(want as *const u8, wantlen as usize) };
    let (Ok(base), Ok(text), Ok(want)) = (
        core::str::from_utf8(base),
        core::str::from_utf8(text),
        core::str::from_utf8(want),
    ) else {
        return 1;
    };
    let eng = crate::web::engine::engine();
    if !eng.load_bytes(bytes, base, 440, 504) {
        return 1;
    }
    let mut node = crate::web::NIL;
    let mut i = 0usize;
    while i < eng.frags.count {
        let frag = &eng.frags.items[i];
        if frag.kind == crate::web::FragKind::Field {
            let kind = eng.control_kind(frag.node) & 0xff;
            if kind == crate::web::CTL_TEXT || kind == crate::web::CTL_PASSWORD {
                node = frag.node;
                break;
            }
        }
        i += 1;
    }
    if node == crate::web::NIL || eng.activate_field(node, 440, 504) != 1 {
        return 1;
    }
    if !eng.type_text(text) {
        return 2;
    }
    if !eng.submit_form(node, 440, 504) {
        let msg = eng.status_str();
        let m = msg.as_bytes();
        let n = m.len().min(cap as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(m.as_ptr(), out as *mut u8, n);
        }
        return 4;
    }
    let got = eng.url_str();
    if got.as_bytes() != want.as_bytes() {
        let m = got.as_bytes();
        let n = m.len().min(cap as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(m.as_ptr(), out as *mut u8, n);
        }
        return 8 | ((got.len().min(0xffff) as u64) << 32);
    }
    0
}

/// Tap the first text control of a page through the real input path and
/// report what the shell made of it:
/// `field_focus | editing<<1 | osk<<2 | (focus != NIL)<<3 | typed<<4`.
///
/// This covers the part that only the shell can get wrong: whether a tap
/// inside the page reaches `browser_touch_up`, whether the keyboard gate at
/// the end of `tap_event` raises the keyboard for a page field (it keys off
/// `field_hit`, not off the address bar), and whether a following key event
/// lands in the page field rather than the address bar.
#[no_mangle]
pub extern "C" fn kimi_test_browser_field(
    html: u64,
    len: u64,
    base: u64,
    baselen: u64,
) -> u64 {
    static mut FIELD_FB: [u32; 1080 * 1920] = [0; 1080 * 1920];
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let base = unsafe { core::slice::from_raw_parts(base as *const u8, baselen as usize) };
    let Ok(base) = core::str::from_utf8(base) else {
        return 1;
    };
    let screen = Screen::new(core::ptr::addr_of_mut!(FIELD_FB) as u64, 1080, 1920, 1080 * 4);
    let mut ui = Ui::new(screen.width(), screen.height());
    ui.scene = Scene::App(AppKind::Browser);
    apps::test_seed(&mut ui.apps, AppKind::Browser);
    ui.apps.browser.preview(bytes, base);
    let eng = crate::web::engine::engine();
    let (x0, y0, _x1, _y1) = crate::apps::test_content_rect();
    let mut px = 0i64;
    let mut py = 0i64;
    let mut found = false;
    let mut i = 0usize;
    while i < eng.frags.count {
        let f = &eng.frags.items[i];
        if f.kind == crate::web::FragKind::Field {
            let kind = eng.control_kind(f.node) & 0xff;
            if kind == crate::web::CTL_TEXT || kind == crate::web::CTL_PASSWORD {
                px = x0 + (f.rect.x + f.rect.w / 2) as i64;
                py = y0 + (f.rect.y + f.rect.h / 2) as i64;
                found = true;
                break;
            }
        }
        i += 1;
    }
    if !found {
        return 5;
    }
    // The shell maps an absolute axis value onto app space, so undo that.
    let raw_x = (px * 32767 / 479) as u32;
    let raw_y = ((py * 853 / 800) * 32767 / 852) as u32;
    let clock = [0, 2026, 1, 1, 0, 0, 0];
    let events = [
        k::InputEvent { kind: k::EV_ABS, code: k::ABS_X, value: raw_x },
        k::InputEvent { kind: k::EV_ABS, code: k::ABS_Y, value: raw_y },
        k::InputEvent { kind: k::EV_KEY, code: k::BTN_TOUCH, value: 1 },
        k::InputEvent { kind: k::EV_KEY, code: k::BTN_TOUCH, value: 0 },
    ];
    for event in events {
        handle(&screen, &mut ui, event, clock);
    }
    // A key event must reach the page field, not the address bar.
    handle(
        &screen,
        &mut ui,
        k::InputEvent { kind: k::EV_KEY, code: 16, value: 1 },
        clock,
    );
    let eng = crate::web::engine::engine();
    let mut flags = 0u64;
    if ui.apps.browser.field_active() {
        flags |= 1;
    }
    if apps::text_focused(&ui.apps, AppKind::Browser) {
        flags |= 2;
    }
    if ui.osk {
        flags |= 4;
    }
    if eng.focus != crate::web::NIL {
        flags |= 8;
    }
    if eng.url_str() == ui.apps.browser.url_str() {
        flags |= 16;
    }
    flags
}

/// Address-bar focus: after a page control has the keyboard, tapping the
/// address pill must take the keyboard back so typing edits the URL.
/// Returns a bitfield: 1 = address is editing, 2 = a page control still holds
/// focus, 4 = the URL ends with the typed characters, 8 = the engine dropped
/// its focus, 16 = a page control was focused before the address tap (setup
/// check), 32 = the keyboard is up.
#[no_mangle]
pub extern "C" fn kimi_test_browser_addr(
    html: u64,
    len: u64,
    base: u64,
    baselen: u64,
) -> u64 {
    static mut ADDR_FB: [u32; 1080 * 1920] = [0; 1080 * 1920];
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let base = unsafe { core::slice::from_raw_parts(base as *const u8, baselen as usize) };
    let Ok(base) = core::str::from_utf8(base) else {
        return u64::MAX;
    };
    let screen = Screen::new(core::ptr::addr_of_mut!(ADDR_FB) as u64, 1080, 1920, 1080 * 4);
    let mut ui = Ui::new(screen.width(), screen.height());
    ui.scene = Scene::App(AppKind::Browser);
    apps::test_seed(&mut ui.apps, AppKind::Browser);
    ui.apps.browser.preview(bytes, base);
    let clock = [0, 2026, 1, 1, 0, 0, 0];
    let mut flags = 0u64;
    // Tap the first text control so the page, not the address bar, owns the
    // keyboard; this is the state the reader is in when they go back up.
    {
        let eng = crate::web::engine::engine();
        let (x0, y0, _x1, _y1) = crate::apps::test_content_rect();
        let mut hit = None;
        let mut i = 0usize;
        while i < eng.frags.count {
            let f = &eng.frags.items[i];
            if f.kind == crate::web::FragKind::Field {
                let kind = eng.control_kind(f.node) & 0xff;
                if kind == crate::web::CTL_TEXT || kind == crate::web::CTL_PASSWORD {
                    hit = Some((
                        x0 + (f.rect.x + f.rect.w / 2) as i64,
                        y0 + (f.rect.y + f.rect.h / 2) as i64,
                    ));
                    break;
                }
            }
            i += 1;
        }
        let Some((px, py)) = hit else { return u64::MAX - 1 };
        tap_at(&screen, &mut ui, px, py, clock);
    }
    if ui.apps.browser.field_active() {
        flags |= 16;
    }
    // Now tap the address pill.
    tap_at(&screen, &mut ui, 120, 126, clock);
    // Type "hi": keycodes 35 and 23 are the ASCII 'h' and 'i' scan codes the
    // shell translates for the on-screen keyboard.
    for code in [35u16, 23u16] {
        handle(
            &screen,
            &mut ui,
            k::InputEvent {
                kind: k::EV_KEY,
                code,
                value: 1,
            },
            clock,
        );
    }
    if ui.apps.browser.editing_active() {
        flags |= 1;
    }
    if ui.apps.browser.field_active() {
        flags |= 2;
    }
    if ui.apps.browser.url_str().ends_with("hi") {
        flags |= 4;
    }
    let eng = crate::web::engine::engine();
    if eng.focus == crate::web::NIL {
        flags |= 8;
    }
    if ui.osk {
        flags |= 32;
    }
    flags
}

fn tap_at(screen: &Screen, ui: &mut Ui, x: i64, y: i64, clock: [u64; 7]) {
    // The shell maps an absolute axis value onto app space, so undo that.
    let raw_x = (x * 32767 / 479) as u32;
    let raw_y = ((y * 853 / 800) * 32767 / 852) as u32;
    let events = [
        k::InputEvent { kind: k::EV_ABS, code: k::ABS_X, value: raw_x },
        k::InputEvent { kind: k::EV_ABS, code: k::ABS_Y, value: raw_y },
        k::InputEvent { kind: k::EV_KEY, code: k::BTN_TOUCH, value: 1 },
        k::InputEvent { kind: k::EV_KEY, code: k::BTN_TOUCH, value: 0 },
    ];
    for event in events {
        handle(screen, ui, event, clock);
    }
}

/// Scroll offset of the element named by an in-page fragment, after rendering
/// `html`. Returns `(scroll_y + 1)` so 0 can mean "no such anchor", with the
/// fragment-check bitfield in the high half of the low 32 bits: bit 32 = the
/// anchor existed, bit 33 = the offset was accepted by the scroll clamp.
#[no_mangle]
pub extern "C" fn kimi_test_anchor_scroll(html: u64, len: u64, name: u64, namelen: u64) -> u64 {
    if html == 0 || namelen == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let name = unsafe { core::slice::from_raw_parts(name as *const u8, namelen as usize) };
    {
        let eng = crate::web::engine::engine();
        eng.render_document(bytes, "file:///disk/preview.html", 440, 504);
    }
    let eng = crate::web::engine::engine();
    match eng.anchor_y(name) {
        None => 0,
        Some(y) => {
            let mut bits = (y.max(0) as u64) + 1;
            bits |= 1u64 << 32;
            if eng.scroll_to_anchor(name) {
                bits |= 1u64 << 33;
            }
            bits | ((eng.vp.scroll_y.max(0) as u64) << 40)
        }
    }
}

/// Does a fragment-only href resolve back to the document it lives in?
/// Returns 1 when `#target` resolves to `base` unchanged (the fragment belongs
/// to the current document, so it must not become a second fetch), 2 when it
/// resolves to something else, and 0 when the resolution failed.
#[no_mangle]
pub extern "C" fn kimi_test_anchor_href() -> u64 {
    let base = "https://en.wikipedia.org/wiki/Virtual_reality";
    let href = "#History";
    let mut out = [0u8; 512];
    let n = crate::web::engine::resolve_url(base.as_bytes(), href.as_bytes(), &mut out);
    if n == 0 {
        return 0;
    }
    if &out[..n] == base.as_bytes() {
        1
    } else {
        2
    }
}

/// Numbers describing the last page rendered by `kimi_test_render_page`:
/// `(decoded_images << 32) | (frags << 16) | image_frags_with_pixels`.
#[no_mangle]
pub extern "C" fn kimi_test_page_info() -> u64 {
    let e = crate::web::engine::engine();
    let mut with_px = 0u64;
    let mut i = 0usize;
    while i < e.frags.count {
        let f = &e.frags.items[i];
        if f.kind == crate::web::FragKind::Image && f.img != 0 {
            with_px += 1;
        }
        i += 1;
    }
    ((e.images.count as u64) << 32) | ((e.frags.count as u64) << 16) | with_px
}

/// Image-pipeline counters of the last rendered page, one byte each:
/// nodes visited / img tags / non-empty src / resolved / local path / decoded.
#[no_mangle]
pub extern "C" fn kimi_test_page_dbg() -> u64 {
    let e = crate::web::engine::engine();
    let mut v = 0u64;
    let mut i = 0usize;
    while i < 8 {
        let c = e.dbg[i].min(255) as u64;
        v |= c << (i * 8);
        i += 1;
    }
    v
}

/// The Browser page viewport in logical coordinates as four u64 words
/// `(left, top, right, bottom)`. Host harnesses call this instead of
/// hardcoding the chrome geometry that `apps.rs` owns.
#[no_mangle]
pub extern "C" fn kimi_test_content_rect(out: u64, cap: u64) -> u64 {
    if out == 0 || cap < 32 {
        return 0;
    }
    let (x0, y0, x1, y1) = crate::apps::test_content_rect();
    // SAFETY: `out` has at least 32 writable bytes (checked above).
    unsafe {
        let w = out as *mut u64;
        *w = x0 as u64;
        *w.add(1) = y0 as u64;
        *w.add(2) = x1 as u64;
        *w.add(3) = y1 as u64;
    }
    32
}

/// Address-bar classification: 0 = open as an address, 1 = a search whose URL
/// was written to `out`, 2 = the encoded query did not fit.
///
/// Host hook: join a relative href onto a base URL, the way the page loader
/// does. Returns the number of bytes written to `out` (0 = nothing to join).
#[no_mangle]
pub extern "C" fn kimi_test_resolve_url(
    base: u64,
    base_len: u64,
    href: u64,
    href_len: u64,
    out: u64,
    cap: u64,
) -> u64 {
    if base == 0 || href == 0 || out == 0 || cap == 0 {
        return 0;
    }
    let b = unsafe { core::slice::from_raw_parts(base as *const u8, base_len as usize) };
    let h = unsafe { core::slice::from_raw_parts(href as *const u8, href_len as usize) };
    let mut buf = [0u8; 512];
    let n = crate::web::engine::resolve_url(b, h, &mut buf);
    let n = n.min(cap as usize).min(buf.len());
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr(), out as *mut u8, n);
    }
    n as u64
}

/// Host hook: address-bar classification. `kind` 1 means the text is a search
/// and a URL was written; 0 means it is an address and nothing was written.
///
/// Returns `(written_len << 8) | kind` so a harness can check both the decision
/// and the exact query URL in one call.
#[no_mangle]
pub extern "C" fn kimi_test_browser_target(text: u64, len: u64, out: u64, cap: u64) -> u64 {
    if text == 0 || out == 0 {
        return 2;
    }
    let bytes = unsafe { core::slice::from_raw_parts(text as *const u8, len as usize) };
    let Ok(s) = core::str::from_utf8(bytes) else {
        return 2;
    };
    let mut buf = [0u8; 320];
    let kind = crate::apps::test_browser_target(s, &mut buf) as u64;
    if kind != 1 {
        return kind;
    }
    let mut n = 0usize;
    while n < buf.len() && buf[n] != 0 {
        n += 1;
    }
    if n as u64 > cap {
        return 2;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(buf.as_ptr(), out as *mut u8, n);
    }
    (n as u64) << 8 | 1
}

/// Simulate an app restart for the storage harness: flush the pending writes,
/// then forget the in-memory `localStorage` table and cookie jar so the next
/// access re-loads them from `/disk/web/`. Host tests only.
#[no_mangle]
pub extern "C" fn kimi_test_storage_restart() -> u64 {
    crate::web::js::storage::forget_and_reload();
    crate::web::cookies::forget_and_reload();
    1
}

/// Render one HTML document through the real Browser app and copy the
/// 480x800 logical framebuffer out as `u32` XRGB pixels. Host render tests
/// only; returns the number of bytes written (0 when `cap` is too small).
#[no_mangle]
pub extern "C" fn kimi_test_render_page(html: u64, len: u64, base: u64, out: u64, cap: u64) -> u64 {
    static mut PAGE_FB: [u32; (480 * 800) as usize] = [0; (480 * 800) as usize];
    const W: u64 = 480;
    const H: u64 = 800;
    if cap < W * H * 4 || html == 0 {
        return 0;
    }
    let mut blen = 0usize;
    unsafe {
        while *(base as *const u8).add(blen) != 0 {
            blen += 1;
        }
    }
    let base_s = unsafe { core::str::from_utf8(core::slice::from_raw_parts(base as *const u8, blen)) }
        .unwrap_or("file:///disk/preview.html");
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let screen = Screen::new(core::ptr::addr_of_mut!(PAGE_FB) as u64, W, H, W * 4);
    let mut ui = Ui::new(screen.width(), screen.height());
    ui.scene = Scene::App(AppKind::Browser);
    apps::test_seed(&mut ui.apps, AppKind::Browser);
    ui.apps.browser.preview(bytes, base_s);
    let clock = [0, 2026, 1, 1, 0, 0, 0];
    render(&screen, &mut ui, clock);
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u32, (W * H) as usize) };
    dst.copy_from_slice(unsafe { &*core::ptr::addr_of!(PAGE_FB) });
    W * H * 4
}

// ---------------------------------------------------------------------------
// TEMP (forms + navigation round): host probes. Strip with the rest of the
// `kimi_test_*` hooks at the end of the session.
// ---------------------------------------------------------------------------

static mut PROBE_DOM: crate::web::Dom = crate::web::Dom::EMPTY;
static mut PROBE_BASE: [u8; 512] = [0; 512];
static mut PROBE_BASE_LEN: usize = 0;

fn probe_cstr(ptr: u64) -> &'static [u8] {
    if ptr == 0 {
        return b"";
    }
    let mut n = 0usize;
    // SAFETY: the harness passes NUL-terminated strings.
    unsafe {
        while *(ptr as *const u8).add(n) != 0 && n < 4096 {
            n += 1;
        }
        core::slice::from_raw_parts(ptr as *const u8, n)
    }
}

fn probe_node_by_id(dom: &crate::web::Dom, id: &[u8]) -> u16 {
    let mut i = 0usize;
    while i < dom.count && i < crate::web::MAX_NODES {
        let n = dom.node(i as u16);
        if !n.is_text && dom.bytes(n.id) == id {
            return i as u16;
        }
        i += 1;
    }
    crate::web::NIL
}

/// Parse `html` into the probe DOM with `base` as the document URL; returns the
/// number of `<form>` elements.
#[no_mangle]
pub extern "C" fn kimi_test_forms_load(html: u64, len: u64, base: u64) -> u64 {
    if html == 0 || len == 0 {
        return 0;
    }
    // SAFETY: harness passes a valid buffer.
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    // SAFETY: single-threaded harness.
    unsafe {
        PROBE_DOM.clear();
    }
    let _ = crate::web::html::parse(probe_dom_mut(), bytes);
    let b = probe_cstr(base);
    let n = b.len().min(512);
    // SAFETY: single-threaded harness.
    unsafe {
        PROBE_BASE[..n].copy_from_slice(&b[..n]);
        PROBE_BASE_LEN = n;
    }
    crate::web::forms::count(probe_dom()) as u64
}

fn probe_base_str() -> &'static str {
    // SAFETY: single-threaded harness.
    unsafe {
        core::str::from_utf8(&PROBE_BASE[..PROBE_BASE_LEN]).unwrap_or("about:blank")
    }
}

/// The probe DOM cell, without creating a reference to the `static mut`.
fn probe_dom() -> &'static crate::web::Dom {
    // SAFETY: single-threaded harness; the reference lives for the run.
    unsafe { &*core::ptr::addr_of!(PROBE_DOM) }
}

/// Mutable probe DOM cell.
fn probe_dom_mut() -> &'static mut crate::web::Dom {
    // SAFETY: single-threaded harness; the reference lives for the run.
    unsafe { &mut *core::ptr::addr_of_mut!(PROBE_DOM) }
}

fn probe_write_submit(f: &crate::web::forms::FormSubmit, out: u64, cap: u64) -> u64 {
    let mut tmp = [0u8; 6144];
    let n = crate::web::forms::describe(f, &mut tmp);
    let m = n.min(cap as usize);
    // SAFETY: `m` bytes fit in the caller's buffer.
    unsafe {
        core::ptr::copy_nonoverlapping(tmp.as_ptr(), out as *mut u8, m);
    }
    m as u64
}

/// Submit through a control looked up by `id`: a click on a submit button, or
/// Enter when `enter` != 0 (text inputs only). Writes `METHOD url[\nbody]`;
/// returns the byte count (0 = not a submittable control).
#[no_mangle]
pub extern "C" fn kimi_test_form_submit_by_id(id: u64, out: u64, cap: u64, enter: u64) -> u64 {
    if out == 0 || cap == 0 {
        return 0;
    }
    let want = probe_cstr(id);
    let node = probe_node_by_id(probe_dom(), want);
    if node == crate::web::NIL {
        return 0;
    }
    let base = probe_base_str();
    let sub = if enter != 0 {
        crate::web::forms::enter_from_node(probe_dom(), base.as_bytes(), node)
    } else {
        crate::web::forms::submit_from_node(probe_dom(), base.as_bytes(), node)
    };
    match sub {
        Some(f) => probe_write_submit(&f, out, cap),
        None => 0,
    }
}

/// Implicit submission of the `index`-th form (no submitter pair), for the
/// "Enter with no button" case and for plain markup checks.
#[no_mangle]
pub extern "C" fn kimi_test_form_submit_index(index: u64, out: u64, cap: u64) -> u64 {
    if out == 0 || cap == 0 {
        return 0;
    }
    let form = crate::web::forms::form_node(probe_dom(), index as usize);
    if form == crate::web::NIL {
        return 0;
    }
    let base = probe_base_str();
    match crate::web::forms::submit_form(probe_dom(), base.as_bytes(), form, crate::web::NIL) {
        Some(f) => probe_write_submit(&f, out, cap),
        None => 0,
    }
}

/// Clear the probe navigation state (history + pending request).
#[no_mangle]
pub extern "C" fn kimi_test_nav_reset() {
    crate::web::nav::reset();
}

/// Push a page URL onto the probe history; returns the entry count.
#[no_mangle]
pub extern "C" fn kimi_test_nav_push(url: u64) -> u64 {
    let u = probe_cstr(url);
    crate::web::nav::push(u);
    crate::web::nav::len() as u64
}

/// Drain the pending navigation intent: returns 0 none / 1 reload / 2 back /
/// 3 forward and writes the URL to load into `out`.
#[no_mangle]
pub extern "C" fn kimi_test_nav_take(out: u64, cap: u64) -> u64 {
    let mut url = [0u8; crate::web::nav::NAV_URL_MAX];
    let kind = crate::web::nav::take_request(&mut url);
    if out != 0 && cap > 0 {
        let n = url.len().min(cap as usize);
        // SAFETY: `n` bytes fit in the caller's buffer.
        unsafe {
            core::ptr::copy_nonoverlapping(url.as_ptr(), out as *mut u8, n);
        }
    }
    match kind {
        None => 0,
        Some(crate::web::nav::NavKind::Reload) => 1,
        Some(crate::web::nav::NavKind::Back) => 2,
        Some(crate::web::nav::NavKind::Forward) => 3,
    }
}

/// Current history cursor URL (NUL-terminated copy into `out`).
#[no_mangle]
pub extern "C" fn kimi_test_nav_current(out: u64, cap: u64) -> u64 {
    let mut url = [0u8; crate::web::nav::NAV_URL_MAX];
    let n = crate::web::nav::current(&mut url);
    let m = n.min(cap as usize);
    if out != 0 && m > 0 {
        // SAFETY: `m` bytes fit in the caller's buffer.
        unsafe {
            core::ptr::copy_nonoverlapping(url.as_ptr(), out as *mut u8, m);
        }
    }
    m as u64
}

/// Renders `html` with the page scrolled by `scroll` pixels and copies the
/// 480x800 framebuffer into `out` (1,536,000 bytes). Used to check that
/// `position: fixed` / `sticky` boxes do not move with the page.
#[no_mangle]
pub extern "C" fn kimi_test_render_scrolled(
    html: u64,
    len: u64,
    base: u64,
    out: u64,
    cap: u64,
    scroll: u64,
) -> u64 {
    static mut SCROLL_FB: [u32; (480 * 800) as usize] = [0; (480 * 800) as usize];
    const W: u64 = 480;
    const H: u64 = 800;
    if cap < W * H * 4 || html == 0 {
        return 0;
    }
    let mut blen = 0usize;
    unsafe {
        while *(base as *const u8).add(blen) != 0 {
            blen += 1;
        }
    }
    let base_s = unsafe { core::str::from_utf8(core::slice::from_raw_parts(base as *const u8, blen)) }
        .unwrap_or("file:///disk/preview.html");
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let screen = Screen::new(core::ptr::addr_of_mut!(SCROLL_FB) as u64, W, H, W * 4);
    let mut ui = Ui::new(screen.width(), screen.height());
    ui.scene = Scene::App(AppKind::Browser);
    apps::test_seed(&mut ui.apps, AppKind::Browser);
    ui.apps.browser.preview(bytes, base_s);
    let clip = crate::web::Rect {
        x: 20,
        y: 196,
        w: 440,
        h: 504,
    };
    let eng = crate::web::engine::engine();
    let max = eng.max_scroll().max(0) as u64;
    eng.vp.scroll_y = scroll.min(max) as i32;
    eng.draw(&screen, clip);
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u32, (W * H) as usize) };
    dst.copy_from_slice(unsafe { &*core::ptr::addr_of!(SCROLL_FB) });
    W * H * 4
}

/// Load `html`, optionally dispatch a click on the element with id "btn", and
/// copy the document's visible text (text nodes outside script/style/title,
/// space separated) into `out`. Returns the number of bytes written.
///
/// Host DOM tests only: this drives the real engine so the JS DOM APIs and
/// event dispatch are exercised against the actual document tree.
#[no_mangle]
pub extern "C" fn kimi_test_dom_text(html: u64, len: u64, click: u64, out: u64, cap: u64) -> u64 {
    if html == 0 || out == 0 || cap == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let eng = crate::web::engine::engine();
    eng.load_html(bytes, "about:blank", 440, 800);
    if click != 0 {
        let mut i = 0usize;
        while i < eng.dom.count {
            let n = eng.dom.node(i as u16);
            if !n.is_text && eng.dom.bytes(n.id) == b"btn" {
                eng.dispatch_click(i as u16);
                break;
            }
            i += 1;
        }
    }
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u8, cap as usize) };
    let mut w = 0usize;
    // Depth-first walk of the body subtree, so nodes removed by a script are
    // not dumped from the flat node array.
    let body = eng.dom.find(eng.dom.root, crate::web::Tag::Body);
    let mut stack: [u16; 256] = [crate::web::NIL; 256];
    let mut sp = 0usize;
    if body != crate::web::NIL {
        stack[0] = body;
        sp = 1;
    }
    while sp > 0 {
        let n = stack[sp - 1];
        if n == crate::web::NIL {
            sp -= 1;
            continue;
        }
        let node = *eng.dom.node(n);
        stack[sp - 1] = node.next;
        if node.is_text {
            let mut skip = false;
            if node.parent != crate::web::NIL {
                let p = eng.dom.node(node.parent).tag;
                skip = matches!(
                    p,
                    crate::web::Tag::Script | crate::web::Tag::Style | crate::web::Tag::Title
                );
            }
            if !skip {
                let t = eng.dom.bytes(node.text);
                let mut k = 0usize;
                while k < t.len() && w < dst.len() {
                    dst[w] = t[k];
                    w += 1;
                    k += 1;
                }
                if w < dst.len() {
                    dst[w] = b' ';
                    w += 1;
                }
            }
        }
        if node.first != crate::web::NIL && sp < stack.len() {
            stack[sp] = node.first;
            sp += 1;
        }
    }
    while w > 0 && dst[w - 1] == b' ' {
        w -= 1;
    }
    w as u64
}

/// Load `html`, find the element whose id is `id`, and return one field of its
/// computed style (see `kimi_test_style_word`). Returns -1 when not found.
#[no_mangle]
pub extern "C" fn kimi_test_style_by_id(
    html: u64,
    len: u64,
    id: u64,
    idlen: u64,
    field: u64,
) -> i32 {
    if html == 0 || id == 0 {
        return -1;
    }
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let want = unsafe { core::slice::from_raw_parts(id as *const u8, idlen as usize) };
    let eng = crate::web::engine::engine();
    eng.load_html(bytes, "about:blank", 440, 800);
    let mut i = 0usize;
    while i < eng.dom.count {
        let n = eng.dom.node(i as u16);
        if !n.is_text && eng.dom.bytes(n.id) == want {
            return crate::web::css::kimi_test_style_word(i as u32, field as u32);
        }
        i += 1;
    }
    -1
}

/// Computed-style word of the element with id `id` after loading `html` and,
/// when `click` is nonzero, dispatching a click on the element with id `btn`.
/// Returns -1 when there is no such element.
#[no_mangle]
pub extern "C" fn kimi_test_dom_style(
    html: u64,
    len: u64,
    id: u64,
    idlen: u64,
    click: u64,
    field: u64,
) -> i32 {
    if html == 0 || id == 0 {
        return -1;
    }
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let want = unsafe { core::slice::from_raw_parts(id as *const u8, idlen as usize) };
    let eng = crate::web::engine::engine();
    eng.load_html(bytes, "about:blank", 440, 800);
    if click != 0 {
        let mut i = 0usize;
        while i < eng.dom.count {
            let n = eng.dom.node(i as u16);
            if !n.is_text && eng.dom.bytes(n.id) == b"btn" {
                eng.dispatch_click(i as u16);
                break;
            }
            i += 1;
        }
    }
    let mut i = 0usize;
    while i < eng.dom.count {
        let n = eng.dom.node(i as u16);
        if !n.is_text && eng.dom.bytes(n.id) == want {
            return crate::web::css::kimi_test_style_word(i as u32, field as u32);
        }
        i += 1;
    }
    -1
}

fn handle(screen: &Screen, ui: &mut Ui, event: k::InputEvent, clock: [u64; 7]) -> bool {
    let (width, height) = (screen.width(), screen.height());

    match (event.kind, event.code) {
        (k::EV_ABS, k::ABS_MT_X) => {
            ui.touch2 = Some((scale(event.value, width), ui.touch2.map_or(ui.touch.1, |p| p.1)));
            false
        }
        (k::EV_ABS, k::ABS_MT_Y) => {
            ui.touch2 = Some((ui.touch2.map_or(ui.touch.0, |p| p.0), scale(event.value, height)));
            false
        }
        // The bridge reports how many fingers are down once per frame, after the
        // positions, so the pinch is measured on a complete pair.
        (k::EV_ABS, k::ABS_MT_SLOT) => {
            if event.value >= 2 {
                if let Some((ax, ay)) = ui.touch2 {
                    let dx = ax - ui.touch.0;
                    let dy = ay - ui.touch.1;
                    let dist = Screen::isqrt((dx * dx + dy * dy) as u64).max(1) as f64;
                    let cx = (ax + ui.touch.0) / 2;
                    let cy = (ay + ui.touch.1) / 2;
                    let start = match ui.pinch {
                        Some(p) => p.start_dist,
                        None => {
                            ui.pinch = Some(PinchState { start_dist: dist });
                            dist
                        }
                    };
                    let pct = ((dist / start - 1.0) * 100.0) as i64;
                    pinch_app(ui, pct, cx, cy);
                    render(screen, ui, clock);
                }
            } else {
                ui.touch2 = None;
                ui.pinch = None;
            }
            true
        }
        (k::EV_ABS, k::ABS_X) => {
            ui.touch.0 = scale(event.value, width);
            // Dragging the pet rotates it: horizontal travel maps to yaw.
            if let Some((start_x, base_yaw)) = ui.pet_drag {
                let dx = (ui.touch.0 - start_x) as f32;
                pet3d::set_user_yaw(base_yaw + dx * 0.02);
                ui.paint_bg = true;
                render(screen, ui, clock);
                return true;
            }
            if drag_move(screen, ui, clock) {
                return true;
            }
            browser_drag_move(screen, ui);
            // A purely horizontal pan only ever reports ABS_X, so the maps
            // handlers have to see this axis too or sideways drags go nowhere.
            maps_drag_move(screen, ui);
            photos_drag_move(screen, ui);
            false
        }
        (k::EV_ABS, k::ABS_Y) => {
            let new_y = scale(event.value, height);
            let dy = new_y - ui.touch.1;
            let mut scrolled = false;
            if let Scene::App(app) = ui.scene {
                if ui.press.is_some()
                    && ui.gesture.mode == GMode::None
                    && !ui.shade
                    && dy.abs() >= 2
                {
                    let dx = ui.touch.0 - ui.gesture.start_x;
                    let dy_total = new_y - ui.gesture.start_y;
                    if dy_total.abs() >= dx.abs() && dx * dx + dy_total * dy_total >= 24 * 24 {
                        let point = app_point(screen, (ui.touch.0, new_y));
                        let osk_now = ui.osk && apps::text_focused(&ui.apps, app);
                        let osk_owns = osk_owns_point(ui, point);
                        if !osk_owns && apps::scroll_drag_hit(&ui.apps, app, point, osk_now)
                        {
                            let dy_app = dy * 800 / screen.height();
                            if apps::drag_scroll(&mut ui.apps, app, dy_app, &mut ui.scroll_accum) {
                                ui.gesture.long_tried = true;
                                scrolled = true;
                            }
                        }
                    }
                }
            }
            ui.touch.1 = new_y;
            if drag_move(screen, ui, clock) {
                return true;
            }
            browser_drag_move(screen, ui);
            maps_drag_move(screen, ui);
            photos_drag_move(screen, ui);
            scrolled
        }
        (k::EV_KEY, k::KEY_ESC) if event.value != 0 => {
            k::exit(0);
        }
        (k::EV_KEY, 42) | (k::EV_KEY, 54) => {
            ui.shift = event.value != 0;
            false
        }
        (k::EV_KEY, code)
            if event.value != 0 && code != k::BTN_LEFT && code != k::BTN_TOUCH =>
        {
            if ui.scene == Scene::Lock {
                if code == k::KEY_ENTER || code == k::KEY_SPACE || code == k::KEY_UP {
                    unlock(screen, ui, clock);
                    return true;
                }
                return false;
            }
            if ui.scene == Scene::Home && ui.searching {
                if search_input(ui, code, ui.shift) {
                    if ui.shift && code != 14 {
                        ui.shift = false;
                    }
                    render(screen, ui, clock);
                    return true;
                }
                return false;
            }
            if let Scene::App(app) = ui.scene {
                if apps::key(&mut ui.apps, app, code, ui.shift) {
                    render(screen, ui, clock);
                    return true;
                }
            }
            false
        }
        (k::EV_KEY, k::BTN_LEFT) | (k::EV_KEY, k::BTN_TOUCH) => {
            if event.value == 0 {
                // Finish a pet rotation drag: a near-still release is a tap.
                if let Some((start_x, _base_yaw)) = ui.pet_drag.take() {
                    let moved = (ui.touch.0 - start_x).abs();
                    ui.press = None;
                    ui.gesture.active = false;
                    if moved < 6 {
                        let now = k::uptime_ms();
                        if now.saturating_sub(ui.pet_last_tap) < 350 {
                            pet3d::spin();
                        }
                        ui.pet_last_tap = now;
                        ui.pet.tap(now, ui.touch.0 < start_x);
                        pet3d::bounce();
                    }
                    ui.paint_bg = true;
                    render(screen, ui, clock);
                    return true;
                }
                if ui.scene == Scene::App(AppKind::Browser) && !ui.shade {
                    let point = app_point(screen, ui.touch);
                    apps::browser_touch_up(&mut ui.apps, point);
                }
                if ui.scene == Scene::App(AppKind::Photos) && !ui.shade {
                    apps::photos_touch_end(&mut ui.apps);
                }
                let released = ui.press.take();
                let gesture = ui.gesture;
                ui.gesture.active = false;
                let now = k::uptime_ms();
                // Whether this touch began inside the keyboard panel, judged by
                // the press point so a finger that slides out of the panel still
                // counts as a key press rather than a swipe.
                let osk_owns_release =
                    osk_owns_point(ui, app_point(screen, (gesture.start_x, gesture.start_y)));
                let mut handled = false;
                if released.is_some() && ui.scene != Scene::Lock {
                    let dx = ui.touch.0 - gesture.start_x;
                    let dy = ui.touch.1 - gesture.start_y;
                    let dt = now.saturating_sub(gesture.start_ms);
                    if ui.drag.is_some() {
                        drop_drag(screen, ui, clock);
                        handled = true;
                    } else if gesture.mode == GMode::Consumed {
                        handled = true;
                    } else if ui.scene == Scene::Recents {
                        handled = recents_gesture(screen, ui, clock, gesture, dx, dy);
                    } else if gesture.mode == GMode::Bottom
                        && dy < -80
                        && dy.abs() > dx.abs()
                    {
                        match ui.scene {
                            Scene::App(_) => {
                                if dt >= 300 {
                                    open_recents(screen, ui, clock);
                                } else {
                                    close_app(screen, ui, clock);
                                }
                            }
                            Scene::Home => open_recents(screen, ui, clock),
                            _ => {}
                        }
                        handled = true;
                    } else if dx.abs() > 80
                        && dx.abs() > dy.abs() * 2
                        && ((gesture.mode == GMode::EdgeLeft && dx > 0)
                            || (gesture.mode == GMode::EdgeRight && dx < 0))
                    {
                        if let Scene::App(app) = ui.scene {
                            go_back(screen, ui, clock, app);
                            handled = true;
                        }
                    } else if !ui.shade
                        && gesture.start_y < screen.sy(48)
                        && dy > 70
                        && dy > dx.abs()
                    {
                        // Pulling down from the status bar opens the shade, the
                        // way every phone does it; the tap above stays for the
                        // tap-only case.
                        toggle_shade(screen, ui, clock, true);
                        handled = true;
                    } else if ui.shade && dy < -70 && dy.abs() > dx.abs() {
                        toggle_shade(screen, ui, clock, false);
                        handled = true;
                    } else if ui.shade
                        && dx.abs() > 80
                        && dx.abs() > dy.abs() * 2
                        && dismiss_notice_swipe(ui, gesture.start_y, screen)
                    {
                        handled = true;
                    }
                }
                render(screen, ui, clock);
                if !handled {
                    if let Some(start) = released {
                        if ui.scene == Scene::Lock {
                            unlock(screen, ui, clock);
                        } else {
                            let dx = ui.touch.0 - start.0;
                            let dy = ui.touch.1 - start.1;
                            if dx * dx + dy * dy < 24 * 24 {
                                tapped(screen, ui, ui.touch, clock);
                            } else if !osk_owns_release
                                && ui.scene == Scene::Home
                                && dx.abs() > 60
                                && dx.abs() > dy.abs() * 2
                            {
                                let next = if dx < 0 { (ui.home_page + 1).min(2) } else { ui.home_page.saturating_sub(1) };
                                if ui.searching {
                                    ui.searching = false;
                                    ui.osk = false;
                                    ui.shift = false;
                                    ui.symbols = false;
                                    ui.paint_bg = true;
                                    render(screen, ui, clock);
                                } else if ui.home_page != next && ui.drag.is_none() {
                                    ui.home_page = next;
                                    if next == 2 {
                                        apps::launcher_refresh(&mut ui.apps);
                                        ui.edit_mode = false;
                                        ui.folder_view = None;
                                    }
                                    ui.paint_bg = true;
                                    render(screen, ui, clock);
                                }
                            }
                        }
                    }
                }
                true
            } else {
                istamp(k::IBOX_HANDLER, k::cntpct());
                // A dialog that appears over the shell (an Android update
                // prompt, a permission sheet) can swallow the matching UP, so the
                // next DOWN would be paired with a press from a minute ago and
                // the finger would behave as if it were already down. Anything
                // older than a few seconds is stale press, not a press.
                if !ui.gesture.active || k::uptime_ms().saturating_sub(ui.gesture.start_ms) > 3000 {
                    ui.press = None;
                }
                ui.press = Some(ui.touch);
                apps::maps_touch_begin(&mut ui.apps, app_point(screen, ui.touch));
                if ui.scene == Scene::App(AppKind::Photos) {
                    apps::photos_touch_begin(&mut ui.apps, app_point(screen, ui.touch));
                }
                ui.scroll_accum = 0;
                ui.gesture = Gesture {
                    start_x: ui.touch.0,
                    start_y: ui.touch.1,
                    start_ms: k::uptime_ms(),
                    active: true,
                    mode: GMode::None,
                    long_tried: false,
                };
                // The keyboard, when up, outranks every gesture below. A press
                // that lands in its panel must not start a pet drag, a bottom
                // bar swipe, an edge swipe, a home-screen drag, or a browser
                // pan; the tap is still delivered on release through `tapped`,
                // which routes it to the key under the finger.
                let osk_owns = osk_owns_point(ui, app_point(screen, ui.touch));
                // Pressing on the 3D pet starts a rotation drag instead of any
                // other gesture: the pet is a 3D object, so dragging turns it.
                if !osk_owns && ui.scene == Scene::Home && ui.settings.pet && ui.settings.pet3d {
                    let (rx, ry, rw, rh) = pet3d_rect(width, height, 0, grid_right_bottom(ui, height));
                    if ui.touch.0 >= rx
                        && ui.touch.0 < rx + rw
                        && ui.touch.1 >= ry
                        && ui.touch.1 < ry + rh
                    {
                        ui.pet_drag = Some((ui.touch.0, pet3d::user_yaw()));
                        ui.gesture.mode = GMode::Consumed;
                    }
                }
                if !osk_owns && ui.scene != Scene::Lock && !ui.shade {
                    let bottom_band = height - 60;
                    if ui.touch.1 >= bottom_band {
                        ui.gesture.mode = GMode::Bottom;
                    } else if matches!(ui.scene, Scene::App(_) | Scene::Recents) {
                        if ui.touch.0 <= 20 {
                            ui.gesture.mode = GMode::EdgeLeft;
                        } else if ui.touch.0 >= width - 20 {
                            ui.gesture.mode = GMode::EdgeRight;
                        }
                    }
                }
                if !osk_owns && ui.scene == Scene::Home && ui.edit_mode && !ui.searching {
                    if let Some((loc, slot)) = home_slot_hit(screen, ui, ui.touch) {
                        let allowed = match loc {
                            Loc::Folder(_, _) => ui.folder_view.is_some(),
                            _ => ui.folder_view.is_none(),
                        };
                        if allowed && slot != Slot::Empty {
                            ui.gesture.mode = GMode::Drag;
                            ui.drag = Some(Drag { from: loc, slot, hover: None, hover_ms: 0 });
                        }
                    }
                }
                if !osk_owns && ui.scene == Scene::App(AppKind::Browser) && !ui.shade {
                    let point = app_point(screen, ui.touch);
                    if apps::browser_touch_down(&mut ui.apps, point) {
                        return false;
                    }
                }
                false
            }
        }
        _ => false,
    }
}

fn drag_move(screen: &Screen, ui: &mut Ui, clock: [u64; 7]) -> bool {
    if ui.drag.is_none() || ui.scene != Scene::Home {
        return false;
    }
    let from = ui.drag.map(|d| d.from);
    let target = home_slot_hit(screen, ui, ui.touch)
        .map(|(loc, _)| loc)
        .filter(|loc| Some(*loc) != from);
    let hover = ui.drag.and_then(|d| d.hover);
    if hover != target {
        if let Some(d) = ui.drag.as_mut() {
            d.hover = target;
            d.hover_ms = k::uptime_ms();
        }
    }
    render(screen, ui, clock);
    true
}

fn drop_drag(screen: &Screen, ui: &mut Ui, clock: [u64; 7]) {
    let Some(drag) = ui.drag.take() else { return };
    let now = k::uptime_ms();
    let target = home_slot_hit(screen, ui, ui.touch);
    let mut changed = false;
    let held = drag.hover.is_some() && now.saturating_sub(drag.hover_ms) >= 400;
    match drag.from {
        Loc::Folder(f, m) => {
            if let Slot::App(app) = drag.slot {
                let mut placed = false;
                match target {
                    Some((loc, Slot::Empty)) if loc.is_grid() => {
                        ui.layout.set_slot(loc, Slot::App(app));
                        placed = true;
                    }
                    Some((loc, Slot::App(other))) if loc.is_grid() => {
                        if let Some(nf) = ui.layout.new_folder("Folder", other, app) {
                            ui.layout.set_slot(loc, Slot::Folder(nf));
                            placed = true;
                        }
                    }
                    Some((_, Slot::Folder(f2))) => {
                        if ui.layout.add_to_folder(f2 as usize, app) {
                            placed = true;
                        }
                    }
                    None => {
                        if let Some(i) = ui.layout.first_empty(ui.home_page) {
                            let loc = if ui.home_page == 1 { Loc::Grid2(i) } else { Loc::Grid(i) };
                            ui.layout.set_slot(loc, Slot::App(app));
                            placed = true;
                        }
                    }
                    _ => {}
                }
                if placed {
                    ui.layout.remove_from_folder(f, m);
                    changed = true;
                }
            }
        }
        from => {
            match target {
                Some((loc, target_slot)) if loc != from => {
                    match (drag.slot, target_slot) {
                        (Slot::App(a), Slot::App(b)) if loc.is_grid() && held => {
                            if let Some(nf) = ui.layout.new_folder("Folder", b, a) {
                                ui.layout.set_slot(loc, Slot::Folder(nf));
                                ui.layout.set_slot(from, Slot::Empty);
                                changed = true;
                            }
                        }
                        (Slot::App(a), Slot::Folder(f)) => {
                            if ui.layout.add_to_folder(f as usize, a) {
                                ui.layout.set_slot(from, Slot::Empty);
                                changed = true;
                            }
                        }
                        (Slot::Folder(f1), Slot::Folder(f2)) if f1 != f2 => {
                            let src = ui.layout.folders[f1 as usize];
                            let mut merged = false;
                            for i in 0..src.count {
                                if ui.layout.add_to_folder(f2 as usize, src.members[i]) {
                                    merged = true;
                                }
                            }
                            if merged {
                                ui.layout.folders[f1 as usize].count = 0;
                                ui.layout.set_slot(from, Slot::Empty);
                                changed = true;
                            }
                        }
                        _ => {
                            ui.layout.set_slot(loc, drag.slot);
                            ui.layout.set_slot(from, target_slot);
                            changed = true;
                        }
                    }
                }
                None => {
                    if matches!(from, Loc::Dock(_)) {
                        if let Some(i) = ui.layout.first_empty(ui.home_page) {
                            let loc = if ui.home_page == 1 { Loc::Grid2(i) } else { Loc::Grid(i) };
                            ui.layout.set_slot(loc, drag.slot);
                            ui.layout.set_slot(from, Slot::Empty);
                            changed = true;
                        }
                    } else if from.is_grid() && ui.touch.1 >= screen.height() - 130 {
                        let index = ((ui.touch.0 - 20) / 109).clamp(0, 3) as usize;
                        let old = ui.layout.dock[index];
                        ui.layout.dock[index] = drag.slot;
                        ui.layout.set_slot(from, old);
                        changed = true;
                    }
                }
                _ => {}
            }
        }
    }
    if changed {
        for page in 0..2 {
            for i in 0..ui.layout.page(page).len() {
                if let Slot::Folder(f) = ui.layout.page(page)[i] {
                    if ui.layout.folders[f as usize].count == 0 {
                        ui.layout.page_mut(page)[i] = Slot::Empty;
                    }
                }
            }
        }
        for i in 0..4 {
            if let Slot::Folder(f) = ui.layout.dock[i] {
                if ui.layout.folders[f as usize].count == 0 {
                    ui.layout.dock[i] = Slot::Empty;
                }
            }
        }
        if let Some(f) = ui.folder_view {
            if ui.layout.folders[f].count == 0 {
                ui.folder_view = None;
            }
        }
        save_layout(&ui.layout);
    }
    render(screen, ui, clock);
}

fn recents_gesture(
    screen: &Screen,
    ui: &mut Ui,
    clock: [u64; 7],
    gesture: Gesture,
    dx: i64,
    dy: i64,
) -> bool {
    if gesture.mode == GMode::Bottom && dy < -80 && dy.abs() > dx.abs() {
        go_home(screen, ui, clock);
        return true;
    }
    if matches!(gesture.mode, GMode::EdgeLeft | GMode::EdgeRight) && dx.abs() > 80 {
        go_home(screen, ui, clock);
        return true;
    }
    if dy < -80 || dx.abs() > 120 {
        if let Some(index) = recents_card_at(screen, ui, (gesture.start_x, gesture.start_y)) {
            ui.remove_recent(index);
            ui.paint_bg = true;
            render(screen, ui, clock);
            return true;
        }
    }
    false
}

fn app_point(screen: &Screen, point: (i64, i64)) -> (i64, i64) {
    (point.0, point.1 * 800 / screen.height())
}

/// The on-screen keyboard has the highest priority of anything on screen: while
/// it is up, every touch inside its panel belongs to it and nothing else may act
/// on one.
///
/// Without this, a key press that drifts a few pixels while the finger lands
/// gets classified as an edge or bottom-bar swipe and closes the app instead of
/// typing, and app content underneath would see taps through the gaps between
/// keys. The gesture bar just below the panel stays live on purpose, so the
/// keyboard cannot trap the user in an app.
///
/// Returns `None` when no keyboard is showing.
fn osk_panel(ui: &Ui) -> Option<(i64, i64)> {
    if !ui.osk {
        return None;
    }
    let active = match ui.scene {
        Scene::App(app) => apps::text_focused(&ui.apps, app),
        Scene::Home => ui.searching,
        _ => false,
    };
    if active {
        Some((keyboard::TOP, keyboard::BOTTOM))
    } else {
        None
    }
}

/// Whether an app-space point falls inside the live keyboard panel.
fn osk_owns_point(ui: &Ui, app_pt: (i64, i64)) -> bool {
    match osk_panel(ui) {
        Some((top, bottom)) => app_pt.1 >= top && app_pt.1 < bottom,
        None => false,
    }
}

fn maps_drag_move(screen: &Screen, ui: &mut Ui) {
    if ui.scene != Scene::App(AppKind::Maps) || ui.shade || ui.press.is_none() {
        return;
    }
    let point = app_point(screen, ui.touch);
    apps::maps_touch_move(&mut ui.apps, point);
}

fn browser_drag_move(screen: &Screen, ui: &mut Ui) {
    if ui.scene != Scene::App(AppKind::Browser) || ui.shade || ui.press.is_none() {
        return;
    }
    let point = app_point(screen, ui.touch);
    apps::browser_touch_move(&mut ui.apps, point);
}

fn photos_drag_move(screen: &Screen, ui: &mut Ui) {
    if ui.scene != Scene::App(AppKind::Photos) || ui.shade || ui.press.is_none() {
        return;
    }
    let point = app_point(screen, ui.touch);
    apps::photos_touch_move(&mut ui.apps, point);
}

fn tapped(screen: &Screen, ui: &mut Ui, point: (i64, i64), clock: [u64; 7]) {
    let logical_height = screen.height();
    let app_point = (point.0, point.1 * 800 / logical_height);
    if ui.shade {
        shade_tap(screen, ui, app_point, clock);
        return;
    }
    if point.1 < 30 {
        toggle_shade(screen, ui, clock, true);
        return;
    }

    // A heads-up card owns the band it covers; the header chip above it keeps
    // its own tap so a notification can never trap you in an app.
    if ui.toast_until > k::uptime_ms()
        && matches!(ui.scene, Scene::App(_))
        && point.1 > 100
        && point.1 < 180
        && !(point.0 < 62 && point.1 < 96)
    {
        let app = ui.toast_app;
        ui.toast_until = 0;
        open_app(screen, ui, app, clock);
        return;
    }

    match ui.scene {
        Scene::Lock => unlock(screen, ui, clock),
        Scene::Recents => {
            if recents_clear_hit(screen, point) {
                ui.recent_count = 0;
                ui.recents_scroll = 0;
                ui.paint_bg = true;
                render(screen, ui, clock);
                return;
            }
            if let Some(dir) = recents_scroll_hit(screen, point) {
                let last = ui.recent_count.saturating_sub(RC_PER_PAGE);
                if dir < 0 {
                    ui.recents_scroll = ui.recents_scroll.saturating_sub(RC_PER_PAGE);
                } else {
                    ui.recents_scroll = (ui.recents_scroll + RC_PER_PAGE).min(last);
                }
                ui.paint_bg = true;
                render(screen, ui, clock);
                return;
            }
            if let Some(index) = recents_close_hit(screen, ui, point) {
                ui.remove_recent(index);
                ui.paint_bg = true;
                render(screen, ui, clock);
                return;
            }
            if let Some(index) = recents_card_at(screen, ui, point) {
                let app = ui.recents[index];
                open_app(screen, ui, app, clock);
                return;
            }
            go_home(screen, ui, clock);
        }
        Scene::Home => {
            if ui.searching && ui.osk {
                if let Some(key) = keyboard::hit(app_point, ui.symbols) {
                    osk_key_home(screen, ui, key, clock);
                    return;
                }
                if osk_owns_point(ui, app_point) {
                    return;
                }
            }
            if ui.edit_mode && !ui.searching && edit_done_hit(screen, point) {
                ui.edit_mode = false;
                ui.folder_view = None;
                save_layout(&ui.layout);
                ui.paint_bg = true;
                render(screen, ui, clock);
                return;
            }
            if search_pill_hit(screen, point) {
                if ui.searching && search_go_hit(screen, point) {
                    search_go(ui);
                } else {
                    ui.searching = true;
                    ui.osk = true;
                }
                render(screen, ui, clock);
                return;
            }
            if ui.searching {
                ui.searching = false;
                ui.osk = false;
                ui.shift = false;
                ui.symbols = false;
                ui.renaming_folder = None;
                render(screen, ui, clock);
                return;
            }
            if ui.edit_mode {
                if edit_done_hit(screen, point) {
                    ui.edit_mode = false;
                    ui.folder_view = None;
                    save_layout(&ui.layout);
                    ui.paint_bg = true;
                    render(screen, ui, clock);
                } else if let Some(f) = ui.folder_view {
                    if folder_rename_hit(screen, point) {
                        start_folder_rename(ui, f);
                        render(screen, ui, clock);
                    } else if !folder_panel_hit(screen, point) {
                        ui.folder_view = None;
                        ui.paint_bg = true;
                        render(screen, ui, clock);
                    }
                }
                return;
            }
            if let Some(f) = ui.folder_view {
                if let Some(m) = folder_member_hit(screen, ui, f, point) {
                    let app = ui.layout.folders[f].members[m];
                    ui.folder_view = None;
                    open_app(screen, ui, app, clock);
                } else if folder_rename_hit(screen, point) {
                    start_folder_rename(ui, f);
                    render(screen, ui, clock);
                } else if !folder_panel_hit(screen, point) {
                    ui.folder_view = None;
                    ui.paint_bg = true;
                    render(screen, ui, clock);
                }
                return;
            }
            if ui.settings.pet {
                // 3D and sprite pets occupy different areas, so each has its own
                // hit test; both must agree with what is actually drawn.
                if ui.settings.pet3d {
                    let (rx, ry, rw, rh) = pet3d_rect(screen.width(), screen.height(), 0, grid_right_bottom(ui, screen.height()));
                    if point.0 >= rx
                        && point.0 < rx + rw
                        && point.1 >= ry
                        && point.1 < ry + rh
                    {
                        let now = k::uptime_ms();
                        if now.saturating_sub(ui.pet_last_tap) < 350 {
                            // Second tap in quick succession: spin once.
                            pet3d::spin();
                        }
                        ui.pet_last_tap = now;
                        ui.pet.tap(now, point.0 < rx + rw / 2);
                        pet3d::bounce();
                        ui.paint_bg = true;
                        render(screen, ui, clock);
                        return;
                    }
                } else if ui.pet.valid {
                    let (px, py) = ui.pet.clamped_anchor(
                        screen,
                        screen.width() - 46,
                        screen.height() - 128,
                        crate::theme::pet_size() as i64,
                    );
                    if ui.pet.hit(px, py, point.0, point.1) {
                        ui.pet.tap(k::uptime_ms(), point.0 < px);
                        ui.paint_bg = true;
                        render(screen, ui, clock);
                        return;
                    }
                }
            }
            if let Some(page) = home_page_hit(screen, point) {
                if ui.home_page != page {
                    ui.home_page = page;
                    if page == 2 {
                        apps::launcher_refresh(&mut ui.apps);
                        ui.edit_mode = false;
                        ui.folder_view = None;
                    }
                    ui.paint_bg = true;
                    render(screen, ui, clock);
                }
            } else if music_hit(screen, point) {
                apps::home_music_toggle(&mut ui.apps);
                render(screen, ui, clock);
            } else if ui.home_page == 2 {
                if let Some(tile) = plugin_home_hit(screen, ui, point) {
                    if tile == 0 {
                        open_app(screen, ui, AppKind::Plugins, clock);
                    } else {
                        apps::launcher_run(&mut ui.apps, tile - 1);
                        render(screen, ui, clock);
                    }
                }
            } else if let Some((_, slot)) = home_slot_hit(screen, ui, point) {
                match slot {
                    Slot::App(app) => open_app(screen, ui, app, clock),
                    Slot::Folder(f) => {
                        ui.folder_view = Some(f as usize);
                        ui.paint_bg = true;
                        render(screen, ui, clock);
                    }
                    Slot::Empty => {}
                }
            }
        }
        Scene::App(app) => {
            let osk_now = ui.osk && apps::text_focused(&ui.apps, app);
            if osk_now {
                if let Some(key) = keyboard::hit(app_point, ui.symbols) {
                    osk_key(screen, ui, app, key, clock);
                    return;
                }
                // Swallow taps in the keyboard panel (gaps included) so they
                // never reach app logic; the gesture bar below still closes.
                if osk_owns_point(ui, app_point) {
                    return;
                }
            }
            if back_hit(screen, app_point) {
                // A Settings sheet's back chip sits under the shell's app
                // header button, so close the page before the whole app.
                if app == AppKind::Settings && ui.settings_pages.back() {
                    ui.paint_bg = true;
                    render(screen, ui, clock);
                } else if apps::nav_back(&mut ui.apps, app) {
                    ui.osk = apps::text_focused(&ui.apps, app);
                    render(screen, ui, clock);
                } else {
                    close_app(screen, ui, clock);
                }
                return;
            }
            if apps::back(&mut ui.apps, app) {
                render(screen, ui, clock);
                return;
            }
            let focused_before = apps::text_focused(&ui.apps, app);
            match app {
                AppKind::Calculator => {
                    if let Some(index) = calculator_hit(app_point) {
                        ui.calc.press(CALCULATOR_LABELS[index]);
                    }
                }
                AppKind::Settings => {
                    // An open sheet consumes the tap first (its back chip and
                    // rows); otherwise a row either opens a page or flips a
                    // switch.
                    if !crate::settings_pages::tap(
                        &mut ui.settings_pages,
                        &mut ui.settings,
                        app_point,
                    ) {
                        if let Some(row) = settings_hit(screen, app_point) {
                            match row {
                                0 | 1 | 3 => {
                                    ui.settings_pages
                                        .open_row(if row == 3 { 2 } else { row });
                                }
                                11 => ui.settings_pages.open_row(3),
                                row => toggle_settings(&mut ui.settings, row),
                            }
                        }
                    }
                }
                AppKind::Pet => pet_app_hit(ui, app_point),
                _ => apps::tap(screen, &mut ui.apps, app, app_point, osk_now, clock),
            }
            if apps::text_focused(&ui.apps, app)
                && (!focused_before || apps::field_hit(&ui.apps, app, app_point, osk_now))
            {
                ui.osk = true;
            }
            render(screen, ui, clock);
        }
    }
}

/// Dispatch an on-screen keyboard key through the same path as hardware
/// keys. Shift is one-shot: the next character consumes it.
fn osk_key(screen: &Screen, ui: &mut Ui, app: AppKind, key: keyboard::Key, clock: [u64; 7]) {
    let trace = match key {
        keyboard::Key::Hide => {
            ui.osk = false;
            ui.shift = false;
            ui.symbols = false;
            ui.paint_bg = true;
            901
        }
        keyboard::Key::Shift => {
            ui.shift = !ui.shift;
            900
        }
        keyboard::Key::Symbols => {
            ui.symbols = true;
            ui.shift = false;
            902
        }
        keyboard::Key::Letters => {
            ui.symbols = false;
            ui.shift = false;
            903
        }
        keyboard::Key::Sym(code, sh) => {
            apps::key(&mut ui.apps, app, code, sh);
            code as u64
        }
        keyboard::Key::Char(code) => {
            apps::key(&mut ui.apps, app, code, ui.shift);
            if ui.shift && code != 14 {
                ui.shift = false;
            }
            code as u64
        }
    };
    k::print("osk: code ");
    k::print_u64(trace);
    k::print("\n");
    render(screen, ui, clock);
}

fn osk_key_home(screen: &Screen, ui: &mut Ui, key: keyboard::Key, clock: [u64; 7]) {
    match key {
        keyboard::Key::Hide => {
            ui.osk = false;
            ui.shift = false;
            ui.symbols = false;
            ui.paint_bg = true;
        }
        keyboard::Key::Shift => {
            ui.shift = !ui.shift;
        }
        keyboard::Key::Symbols => {
            ui.symbols = true;
            ui.shift = false;
        }
        keyboard::Key::Letters => {
            ui.symbols = false;
            ui.shift = false;
        }
        keyboard::Key::Sym(code, sh) => {
            search_input(ui, code, sh);
        }
        keyboard::Key::Char(code) => {
            search_input(ui, code, ui.shift);
            if ui.shift && code != 14 {
                ui.shift = false;
            }
        }
    }
    render(screen, ui, clock);
}

fn search_input(ui: &mut Ui, code: u16, shift: bool) -> bool {
    match apps::key_char(code, shift) {
        Some((0, true)) => {
            ui.search_len = ui.search_len.saturating_sub(1);
            true
        }
        Some((b'\n', _)) => {
            search_go(ui);
            true
        }
        Some((byte, _)) => {
            if ui.search_len < ui.search_query.len() {
                ui.search_query[ui.search_len] = byte;
                ui.search_len += 1;
            }
            true
        }
        None => false,
    }
}

fn start_folder_rename(ui: &mut Ui, f: usize) {
    ui.renaming_folder = Some(f);
    ui.searching = true;
    ui.osk = true;
    ui.search_len = 0;
    let name = &ui.layout.folders[f].name[..ui.layout.folders[f].name_len];
    let len = name.len().min(ui.search_query.len());
    ui.search_query[..len].copy_from_slice(&name[..len]);
    ui.search_len = len;
}

fn search_go(ui: &mut Ui) {
    if let Some(f) = ui.renaming_folder.take() {
        if ui.search_len > 0 && f < ui.layout.folder_count {
            let len = ui.search_len.min(24);
            ui.layout.folders[f].name[..len].copy_from_slice(&ui.search_query[..len]);
            ui.layout.folders[f].name_len = len;
            save_layout(&ui.layout);
        }
        ui.searching = false;
        ui.osk = false;
        ui.shift = false;
        ui.symbols = false;
        ui.search_len = 0;
        return;
    }
    if ui.search_len == 0 {
        return;
    }
    let mut url = [0u8; 448];
    let prefix = b"https://duckduckgo.com/?q=";
    url[..prefix.len()].copy_from_slice(prefix);
    let mut used = prefix.len();
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in &ui.search_query[..ui.search_len] {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            if used + 1 > url.len() {
                break;
            }
            url[used] = byte;
            used += 1;
        } else if byte == b' ' {
            if used + 1 > url.len() {
                break;
            }
            url[used] = b'+';
            used += 1;
        } else {
            if used + 3 > url.len() {
                break;
            }
            url[used] = b'%';
            url[used + 1] = HEX[(byte >> 4) as usize];
            url[used + 2] = HEX[(byte & 15) as usize];
            used += 3;
        }
    }
    let _ = k::open_url(str_of(&url[..used]));
    ui.searching = false;
    ui.osk = false;
    ui.shift = false;
    ui.symbols = false;
}

fn search_pill_hit(screen: &Screen, point: (i64, i64)) -> bool {
    if screen.height() < 720 {
        return false;
    }
    point.0 >= 24
        && point.0 <= screen.width() - 24
        && point.1 >= screen.sy(142)
        && point.1 <= screen.sy(196)
}

fn search_go_hit(screen: &Screen, point: (i64, i64)) -> bool {
    point.0 >= screen.width() - 104
        && point.0 <= screen.width() - 28
        && point.1 >= screen.sy(148)
        && point.1 <= screen.sy(190)
}

/// Swipe a notification card sideways to dismiss it, the way a phone does.
/// `start_y` arrives in screen space while the cards are laid out in app
/// space (`y_offset + 390 + row * 86`), so the press point is converted
/// first. Returns true when a card was actually removed.
fn dismiss_notice_swipe(ui: &mut Ui, start_y: i64, screen: &Screen) -> bool {
    let app_y = start_y * 800 / screen.logical_height();
    if app_y < 386 {
        return false;
    }
    let row = ((app_y - 386) / 86) as usize;
    if row >= ui.notice_count {
        return false;
    }
    let mut index = row;
    while index + 1 < ui.notice_count {
        ui.notices[index] = ui.notices[index + 1];
        index += 1;
    }
    ui.notice_count -= 1;
    ui.notices[ui.notice_count] = Notice::EMPTY;
    ui.paint_bg = true;
    true
}

fn shade_tap(screen: &Screen, ui: &mut Ui, point: (i64, i64), clock: [u64; 7]) {
    let height = 800;
    let cards_end = 386 + ui.notice_count as i64 * 86;
    if point.1 > cards_end + 8 {
        toggle_shade(screen, ui, clock, false);
        return;
    }
    if let Some(toggle) = shade_toggle_hit(point) {
        match toggle {
            0 => ui.settings.wifi = !ui.settings.wifi,
            1 => ui.settings.bluetooth = !ui.settings.bluetooth,
            2 => ui.settings.dnd = !ui.settings.dnd,
            _ => ui.settings.torch = !ui.settings.torch,
        }
        render(screen, ui, clock);
        return;
    }
    if point.1 >= 318 && point.1 <= 366 {
        let level = ((point.0 - 24).clamp(0, 432) * 100 / 432).clamp(8, 100);
        ui.settings.brightness = level;
        render(screen, ui, clock);
        return;
    }
    if point.1 <= 64 && point.0 > screen.width() - 74 {
        // Settings shortcut in the shade header.
        toggle_shade(screen, ui, clock, false);
        open_app(screen, ui, AppKind::Settings, clock);
        return;
    }
    if ui.notice_count > 0 && point.1 >= 358 && point.1 < 386 && point.0 > 390 {
        // "Clear all" beside the NOTIFICATIONS heading.
        ui.notice_count = 0;
        ui.notices = [Notice::EMPTY; NOTICE_MAX];
        ui.paint_bg = true;
        render(screen, ui, clock);
        return;
    }
    if point.1 >= 386 && point.1 < cards_end {
        // Tapping a notification opens the app that posted it, the way a
        // phone does, and closes the shade.
        let row = ((point.1 - 386) / 86) as usize;
        if row < ui.notice_count {
            let app = ui.notices[row].app;
            toggle_shade(screen, ui, clock, false);
            open_app(screen, ui, app, clock);
            return;
        }
    }
    let _ = (height, clock);
}

fn toggle_shade(screen: &Screen, ui: &mut Ui, clock: [u64; 7], open: bool) {
    if ui.scene == Scene::App(AppKind::Browser) {
        if open {
            apps::browser_pause(&mut ui.apps);
        } else {
            apps::browser_resume(&mut ui.apps);
        }
    }
    ui.shade = open;
    ui.paint_bg = true;
    render(screen, ui, clock);
}

fn unlock(screen: &Screen, ui: &mut Ui, clock: [u64; 7]) {
    let height = screen.height();
    if ui.settings.animations {
        for step in 0..=ANIM_STEPS {
            let offset = height * (100 - ease(step, ANIM_STEPS)) / 100;
            screen.reset_dirty();
            draw_wallpaper(screen, 0, true);
            draw_lock(screen, clock, ui, 0);
            draw_home(screen, clock, ui, None, offset, true);
            draw_status_bar(screen, clock, ui);
            screen.fill_alpha(0, 0, screen.width(), screen.height(), 0x0000_0000, anim_scrim(step));
            present_dirty(screen);
            k::sleep_ms(ANIM_MS);
        }
    }
    ui.scene = Scene::Home;
    ui.paint_bg = true;
    render(screen, ui, clock);
}

fn open_app(screen: &Screen, ui: &mut Ui, app: AppKind, clock: [u64; 7]) {
    let width = screen.width();
    if ui.scene == Scene::App(AppKind::Browser) && app != AppKind::Browser {
        apps::browser_pause(&mut ui.apps);
    }
    // Leaving one app for another has to refresh the outgoing snapshot as well,
    // not just the trip back to the home screen.
    if let Scene::App(previous) = ui.scene {
        recents_thumb::capture(screen, previous);
    }
    apps::open(&mut ui.apps, app);
    ui.scroll_accum = 0;
    ui.push_recent(app);
    ui.folder_view = None;
    ui.edit_mode = false;
    ui.drag = None;
    ui.osk = match app {
        AppKind::Terminal | AppKind::AiStudio | AppKind::OpenCode => true,
        AppKind::Notes | AppKind::Browser | AppKind::Files | AppKind::Market => apps::text_focused(&ui.apps, app),
        _ => false,
    };
    ui.shift = false;
    if ui.settings.animations {
        for step in 0..=ANIM_STEPS {
            let offset = width * (100 - ease(step, ANIM_STEPS)) / 100;
            screen.reset_dirty();
            draw_wallpaper(screen, 0, true);
            draw_home(screen, clock, ui, None, 0, true);
            draw_app(screen, ui, app, clock, offset, true);
            draw_status_bar(screen, clock, ui);
            screen.fill_alpha(0, 0, screen.width(), screen.height(), 0x0000_0000, anim_scrim(step));
            present_dirty(screen);
            k::sleep_ms(ANIM_MS);
        }
    }
    ui.scene = Scene::App(app);
    ui.paint_bg = true;
    render(screen, ui, clock);
}

/// One step back inside the open app. Shared by the edge gesture and the
/// Android back key so both behave the same: first close the keyboard, then
/// walk the app's own history, then return to the home screen.
fn go_back(screen: &Screen, ui: &mut Ui, clock: [u64; 7], app: AppKind) {
    if ui.osk {
        ui.osk = false;
        ui.shift = false;
        ui.symbols = false;
        render(screen, ui, clock);
    } else if app == AppKind::Settings && ui.settings_pages.back() {
        render(screen, ui, clock);
    } else if app == AppKind::Browser && apps::browser_can_back(&ui.apps) {
        apps::browser_web_back(&mut ui.apps);
        render(screen, ui, clock);
    } else if apps::nav_back(&mut ui.apps, app) {
        ui.osk = apps::text_focused(&ui.apps, app);
        render(screen, ui, clock);
    } else {
        close_app(screen, ui, clock);
    }
}

fn close_app(screen: &Screen, ui: &mut Ui, clock: [u64; 7]) {
    let width = screen.width();
    if let Scene::App(app) = ui.scene {
        // Grab the frame before the transition starts, so the switcher shows
        // the app as the user last saw it.
        recents_thumb::capture(screen, app);
        if app == AppKind::Browser {
            apps::browser_pause(&mut ui.apps);
        }
        if ui.settings.animations {
            for step in 0..=ANIM_STEPS {
                let offset = width * ease(step, ANIM_STEPS) / 100;
                screen.reset_dirty();
                draw_wallpaper(screen, 0, true);
                draw_home(screen, clock, ui, None, 0, true);
                draw_app(screen, ui, app, clock, offset, true);
                draw_status_bar(screen, clock, ui);
                screen.fill_alpha(0, 0, width, screen.height(), 0x0000_0000, anim_scrim(step));
                present_dirty(screen);
                k::sleep_ms(ANIM_MS);
            }
        }
    }
    ui.scene = Scene::Home;
    ui.osk = false;
    ui.shift = false;
    ui.drag = None;
    if ui.home_page == 2 {
        apps::launcher_refresh(&mut ui.apps);
    }
    ui.paint_bg = true;
    render(screen, ui, clock);
}

fn open_recents(screen: &Screen, ui: &mut Ui, clock: [u64; 7]) {
    if let Scene::App(AppKind::Browser) = ui.scene {
        apps::browser_pause(&mut ui.apps);
    }
    if let Scene::App(app) = ui.scene {
        recents_thumb::capture(screen, app);
    }
    screen.set_app_space(false);
    let height = screen.height();
    ui.osk = false;
    ui.shade = false;
    ui.edit_mode = false;
    ui.drag = None;
    ui.folder_view = None;
    ui.recents_scroll = 0;
    if ui.settings.animations {
        for step in 0..=ANIM_STEPS {
            let offset = height * (100 - ease(step, ANIM_STEPS)) / 100;
            screen.reset_dirty();
            draw_wallpaper(screen, 0, ui.settings.dark);
            draw_recents(screen, ui, offset);
            draw_status_bar(screen, clock, ui);
            screen.fill_alpha(0, 0, screen.width(), screen.height(), 0x0000_0000, anim_scrim(step));
            present_dirty(screen);
            k::sleep_ms(ANIM_MS);
        }
    }
    ui.scene = Scene::Recents;
    ui.paint_bg = true;
    render(screen, ui, clock);
}

fn go_home(screen: &Screen, ui: &mut Ui, clock: [u64; 7]) {
    screen.set_app_space(false);
    let height = screen.height();
    if ui.settings.animations {
        for step in 0..=ANIM_STEPS {
            let offset = height * ease(step, ANIM_STEPS) / 100;
            screen.reset_dirty();
            draw_wallpaper(screen, 0, ui.settings.dark);
            draw_recents(screen, ui, offset);
            draw_status_bar(screen, clock, ui);
            screen.fill_alpha(0, 0, screen.width(), screen.height(), 0x0000_0000, anim_scrim(step));
            present_dirty(screen);
            k::sleep_ms(ANIM_MS);
        }
    }
    ui.scene = Scene::Home;
    if ui.home_page == 2 {
        apps::launcher_refresh(&mut ui.apps);
    }
    ui.paint_bg = true;
    render(screen, ui, clock);
}

fn render(screen: &Screen, ui: &mut Ui, clock: [u64; 7]) {
    // Settings can change the wallpaper, and the cached bitmap is keyed on the
    // style, so push the choice through before anything paints.
    set_wallpaper_style(ui.settings.wallpaper);
    screen.reset_dirty();
    // The splash owns the frame for the first moments: it is drawn before the
    // scene so a slow start shows the product mark instead of a half-built
    // home screen, and a fast start shows it for `HOLD_MS` so it cannot flash.
    let now = k::uptime_ms();
    if ui_splash::active(now) {
        ui_splash::draw(screen, ui_splash::elapsed(now));
        ui.paint_bg = false;
        present_dirty(screen);
        return;
    }
    let paint = ui.paint_bg;
    draw_scene(screen, ui, clock, paint);
    if ui.shade {
        draw_shade(screen, ui, clock, 0);
    } else {
        draw_status_bar(screen, clock, ui);
        draw_heads_up(screen, ui);
    }
    ui.paint_bg = false;
    present_dirty(screen);
}

/// Copy only the drawn (dirty) region of the back buffer to the display.
fn present_dirty(screen: &Screen) {
    if let Some(d) = screen.dirty_rect() {
        k::fb_present(d[0] as u64, d[1] as u64, d[2] as u64, d[3] as u64);
    }
}

/// Rect (logical) that the 3D pet occupies on Home. Shared by the renderer and
/// the tap test so the visible character and its hit area cannot drift apart.
/// Bottom edge (app space) of the right-hand part of the app grid: the pet may
/// stand in the empty bottom-right corner but must not climb over an icon or its
/// label on that side.
fn grid_right_bottom(ui: &Ui, height: i64) -> i64 {
    let (top, spacing, icon) = grid_metrics(height);
    let mut last_row = 0usize;
    let mut any = false;
    if ui.home_page == 2 {
        return top + spacing / 2 + 2 * spacing + icon / 2 + 40;
    }
    for (index, slot) in ui.layout.page(ui.home_page).iter().enumerate() {
        if matches!(slot, Slot::Empty) || index % 4 < 2 {
            continue;
        }
        any = true;
        last_row = last_row.max(index / 4);
    }
    if !any {
        return top;
    }
    let cy = top + spacing / 2 + last_row as i64 * spacing;
    // Clear the label band under the last row, not just the icon: the pet is
    // drawn with its own outline margin, and 24 px clipped the label of the
    // bottom-right app.
    cy + icon / 2 + 40
}

fn pet3d_rect(width: i64, height: i64, y_offset: i64, clear_y: i64) -> (i64, i64, i64, i64) {
    let pct = crate::theme::pet_size() as i64;
    // Stand on top of the dock instead of behind it, so the feet stay visible.
    let dock_top = height - 120;
    let foot = dock_top - 8;
    let room = (foot - clear_y).max(96);
    let hgt = (110 * pct.min(160) / 100).clamp(60, 190).min(room);
    let wid = hgt * 3 / 4;
    (width - 40 - wid, foot - hgt + y_offset, wid, hgt)
}

fn draw_scene(screen: &Screen, ui: &mut Ui, clock: [u64; 7], paint_bg: bool) {
    match ui.scene {
        Scene::Lock => {
            draw_wallpaper(screen, 0, true);
            draw_lock(screen, clock, ui, 0);
        }
        Scene::Home => {
            let pressed = ui
                .press
                .and_then(|point| home_slot_hit(screen, ui, point))
                .map(|(_, slot)| slot);
            draw_home(screen, clock, ui, pressed, 0, paint_bg);
            if ui.searching && ui.osk {
                screen.set_app_space(true);
                let pressed = ui
                    .press
                    .map(|p| (p.0, p.1 * 800 / screen.logical_height()));
                keyboard::draw(screen, ui.shift, ui.symbols, pressed);
                screen.set_app_space(false);
            }
        }
        Scene::App(app) => {
            draw_app(screen, ui, app, clock, 0, paint_bg);
        }
        Scene::Recents => {
            draw_recents(screen, ui, 0);
        }
    }
}

static mut WP_CACHE: [u32; 1080 * 1920] = [0; 1080 * 1920];
/// 0 invalid, otherwise `1 + style * 2 + (0 dark / 1 light)`.
static mut WP_STATE: u8 = 0;

fn draw_wallpaper(screen: &Screen, y_offset: i64, dark: bool) {
    let (pw, ph) = screen.physical_size();
    // Full-screen wallpaper is static: render the fill + dot grid once into a
    // cache, then blit it on repaints (animation frames) instead of redrawing
    // hundreds of dots every frame.
    if y_offset == 0 && pw == 1080 && ph == 1920 {
        unsafe {
            let want = 1 + wallpaper_style() * 2 + if dark { 0 } else { 1 };
            if WP_STATE != want {
                let cs = Screen::new(WP_CACHE.as_mut_ptr() as u64, 1080, 1920, 1080 * 4);
                paint_wallpaper(&cs, 0, dark);
                WP_STATE = want;
            }
            let dst = screen.back_ptr();
            let stride = screen.stride_pixels();
            for y in 0..1920usize {
                core::ptr::copy_nonoverlapping(
                    WP_CACHE.as_ptr().add(y * 1080),
                    dst.add(y * stride as usize),
                    1080,
                );
            }
            screen.mark_full_dirty();
            return;
        }
    }
    paint_wallpaper(screen, y_offset, dark);
}

/// Wallpaper style, from `wallpaper`: 0 deep indigo, 1 aurora, 2 dusk,
/// 3 graphite, 4 cheip night sky. The light theme keeps the flat pale backdrop.
///
/// This is runtime state rather than a constant because Settings can change it;
/// `draw_wallpaper` reads it through `WP_STYLE` so the cached bitmap can be
/// keyed on it.
static WP_STYLE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(4);
const WALLPAPER_STYLES: usize = 5;

fn wallpaper_style() -> u8 {
    WP_STYLE.load(core::sync::atomic::Ordering::Relaxed).min(WALLPAPER_STYLES as u8 - 1)
}

fn set_wallpaper_style(style: u8) {
    let style = style.min(WALLPAPER_STYLES as u8 - 1);
    if wallpaper_style() != style {
        WP_STYLE.store(style, core::sync::atomic::Ordering::Relaxed);
        unsafe {
            WP_STATE = 0;
        }
    }
}

fn paint_wallpaper(screen: &Screen, y_offset: i64, dark: bool) {
    if dark {
        if y_offset == 0 {
            crate::wallpaper::draw(screen, wallpaper_style());
            return;
        }
        // Partial repaint behind an app: the wallpaper module draws whole
        // screens, so fall back to the flat colour for the band we own.
        screen.fill(0, y_offset, screen.width(), screen.height() - y_offset, 0x0004_0406);
        return;
    }
    let color = if dark { 0x0004_0406 } else { 0x00dc_dce6 };
    screen.fill(0, y_offset, screen.width(), screen.height() - y_offset, color);
    if dark {
        // Nothing-style dot grid.
        let mut y = 40 + y_offset;
        while y < screen.height() {
            let mut x = 16;
            while x < screen.width() {
                screen.fill(x, y, 2, 2, 0x0015_151b);
                x += 24;
            }
            y += 24;
        }
    }
}

// --- Fast icon drag: snapshot the static home once, then per move only blit
// the snapshot + redraw the moving icon (avoids re-rendering all supersampled
// text every touch event, which made dragging unusably laggy). ---
static DRAG_BG_CAPTURE: AtomicU64 = AtomicU64::new(0);
static mut DRAG_BG: [u32; 1080 * 1920] = [0; 1080 * 1920];
static mut DRAG_BG_VALID: bool = false;

fn loc_center(ui: &Ui, loc: Loc, width: i64, height: i64) -> (i64, i64) {
    match loc {
        Loc::Grid(i) => grid_center_for(ui, width, height, 0, i),
        Loc::Grid2(i) => grid_center_for(ui, width, height, 1, i),
        Loc::Dock(i) => (76 + i as i64 * 109, height - 120 + 46),
        Loc::Folder(_, _) => (width / 2, height / 2),
    }
}

/// A half-empty last row left-aligned in a four-column grid reads as a layout
/// bug, so centre it. Returns the horizontal nudge for one slot.
fn grid_tail_shift(ui: &Ui, page: usize, index: usize) -> i64 {
    let slots = ui.layout.page(page);
    if index >= slots.len() || matches!(slots[index], Slot::Empty) {
        return 0;
    }
    let filled = slots.iter().filter(|s| !matches!(s, Slot::Empty)).count();
    let tail = filled % 4;
    // A single leftover icon centred on its own looks like a stray tile, so
    // only short rows of two or three get centred.
    if tail < 2 || index < filled - tail {
        return 0;
    }
    (4 - tail) as i64 * 56
}

fn grid_center_for(ui: &Ui, width: i64, height: i64, page: usize, index: usize) -> (i64, i64) {
    let (cx, cy) = grid_center(width, height, index);
    (cx + grid_tail_shift(ui, page, index), cy)
}

fn draw_drag_overlay(screen: &Screen, ui: &Ui) {
    let (width, height) = (screen.width(), screen.height());
    let (_, _, icon) = grid_metrics(height);
    if let Some(hover) = ui.drag.and_then(|d| d.hover) {
        let (cx, cy) = loc_center(ui, hover, width, height);
        let r = if matches!(hover, Loc::Dock(_)) { 36 } else { icon / 2 + 8 };
        screen.ring(cx, cy, r, 3, RED());
    }
    if let Some(drag) = ui.drag {
        let size = icon + 10;
        screen.round_rect(
            ui.touch.0 - size / 2 - 4, ui.touch.1 - size / 2 - 4,
            size + 8, size + 8, size / 4, 0x0000_0000,
        );
        draw_slot_icon(screen, ui, drag.slot, ui.touch.0, ui.touch.1, size, true);
    }
}

fn drag_render(screen: &Screen, ui: &mut Ui, clock: [u64; 7]) {
    let (pw, ph) = screen.physical_size();
    if pw != 1080 || ph != 1920 {
        render(screen, ui, clock);
        return;
    }
    unsafe {
        let stride = screen.stride_pixels() as usize;
        if !DRAG_BG_VALID {
            // Capture the static home (origin slot empty, no overlay) once.
            DRAG_BG_CAPTURE.store(1, Ordering::Relaxed);
            ui.paint_bg = true;
            render(screen, ui, clock);
            DRAG_BG_CAPTURE.store(0, Ordering::Relaxed);
            let src = screen.back_ptr();
            for y in 0..1920usize {
                core::ptr::copy_nonoverlapping(src.add(y * stride), DRAG_BG.as_mut_ptr().add(y * 1080), 1080);
            }
            DRAG_BG_VALID = true;
        } else {
            let dst = screen.back_ptr();
            for y in 0..1920usize {
                core::ptr::copy_nonoverlapping(DRAG_BG.as_ptr().add(y * 1080), dst.add(y * stride), 1080);
            }
            screen.reset_dirty();
        }
        screen.set_app_space(false);
        draw_drag_overlay(screen, ui);
        screen.mark_full_dirty();
        present_dirty(screen);
    }
}

/// Heads-up card for the freshest notification while an app is in front. It
/// slides down under the status bar when it arrives and back up as its four
/// seconds run out; tapping it opens the app that sent it. The shade keeps the
/// full list, so the card only repeats the newest line.
/// Whether a heads-up card would be painted right now. The shade keeps the
/// whole record, so the card only ever repeats the newest line over an app, and
/// Do Not Disturb silences it without dropping the notice.
fn heads_up_visible(ui: &Ui) -> bool {
    ui.toast_until > k::uptime_ms()
        && !ui.shade
        && !ui.settings.dnd
        && matches!(ui.scene, Scene::App(_))
}

fn draw_heads_up(screen: &Screen, ui: &Ui) {
    if !heads_up_visible(ui) {
        return;
    }
    let now = k::uptime_ms();
    // Do Not Disturb silences the card but keeps the notice in the shade.
    screen.set_app_space(true);
    let width = screen.width();
    let started = now.saturating_sub(ui.toast_start);
    let left = ui.toast_until - now;
    // Parked position in app space: clear of the app's own header chip, so a card
    // never hides the way back. The travel distance carries it fully off the top
    // during both slides. A zero stamp means "no arrival frame to animate from"
    // (the gallery, or the first millisecond after boot), so the card starts
    // parked.
    let settled = 96;
    let travel = 160;
    let hidden = settled - travel;
    let y = if ui.toast_start != 0 && started < 180 {
        hidden + travel * started as i64 / 180
    } else if left < 150 {
        hidden + travel * left as i64 / 150
    } else {
        settled
    };
    let height = 54;
    screen.round_rect(16, y, width - 32, height, 20, 0x001c_1c26);
    let accent = crate::theme::ACCENT();
    screen.circle(44, y + height / 2, 14, accent);
    crate::icons::draw(
        screen,
        icon_for(ui.toast_app),
        33,
        y + height / 2 - 12,
        23,
        0x00ff_ffff,
    );
    screen.text(66, y + 6, ui.toast_app.label(), 1, accent);
    let len = (ui.toast_len as usize).min(TOAST_TEXT);
    let full = str_of(&ui.toast_text[..len]);
    // A notice may be longer than the card: cut whole characters and mark the
    // cut with an ellipsis rather than letting the line run under the edge.
    let room = width - 32 - 66 - 12 - Screen::text_width("\u{2026}", 2);
    let mut end = full.len();
    while end > 0 && Screen::text_width(&full[..end], 2) > room {
        end -= 1;
        while end > 0 && !full.is_char_boundary(end) {
            end -= 1;
        }
    }
    let mut line = [0u8; TOAST_TEXT + 4];
    line[..end].copy_from_slice(&full.as_bytes()[..end]);
    let mut used = end;
    if end < full.len() {
        let ell = "\u{2026}".as_bytes();
        line[used..used + ell.len()].copy_from_slice(ell);
        used += ell.len();
    }
    screen.text(66, y + 20, str_of(&line[..used]), 2, TEXT());
}

fn draw_status_bar(screen: &Screen, clock: [u64; 7], ui: &Ui) {
    screen.set_app_space(false);
    let width = screen.width();
    // The bar is transparent over the wallpaper and over an app's own surface:
    // a solid black strip here read as a letterbox on the immersive build. A
    // short scrim keeps the glyphs legible on a bright gradient.
    crate::wallpaper::scrim(screen, 0, 34, 40);

    let mut time = [0u8; 5];
    format_time(clock[4], clock[5], &mut time);
    screen.text(16, 7, str_of(&time), 2, TEXT());

    // No notification dot: a red speck with nothing behind it read as a stuck
    // notification. Real status items belong in the shade.

    icons::draw(screen, icons::Icon::Signal, width - 108, 6, 15, TEXT());
    if ui.settings.dnd {
        // Silence icon to the left of the signal bars, like Android's.
        icons::draw(screen, icons::Icon::Dnd, width - 138, 6, 15, TEXT());
    }
    icons::draw(screen, icons::Icon::Wifi, width - 74, 6, 15, TEXT());

    // Battery: the level is the platform's business. When the platform cannot
    // answer, draw the empty shell rather than inventing a percentage, and let
    // the colour carry the only judgement a status bar should make: low is red.
    let level = k::battery_level();
    let charging = k::charging().unwrap_or(false);
    let body_w = 24i64;
    let body_h = 12i64;
    let body_x = width - 16 - body_w;
    let body_y = 7i64;
    let ink = if charging {
        GREEN()
    } else {
        match level {
            Some(l) if l <= 15 => RED(),
            _ => TEXT(),
        }
    };
    screen.line(body_x, body_y, body_x + body_w, body_y, 1, ink);
    screen.line(body_x, body_y + body_h, body_x + body_w, body_y + body_h, 1, ink);
    screen.line(body_x, body_y, body_x, body_y + body_h, 2, ink);
    screen.line(body_x + body_w, body_y, body_x + body_w, body_y + body_h, 2, ink);
    // Terminal nub on the right.
    screen.fill(body_x + body_w + 1, body_y + 4, 2, 4, ink);
    if let Some(percent) = level {
        let inner = body_w - 4;
        let fill = (inner * percent as i64 / 100).max(if percent > 0 { 1 } else { 0 });
        screen.fill(body_x + 2, body_y + 2, fill, body_h - 4, ink);
    }
    if charging {
        // A bolt cut out of the green fill, the way Android draws it.
        let cx = body_x + body_w / 2;
        screen.line(cx + 3, body_y + 2, cx - 2, body_y + 6, 2, BLACK());
        screen.line(cx - 2, body_y + 6, cx + 2, body_y + 6, 2, BLACK());
        screen.line(cx + 2, body_y + 6, cx - 3, body_y + body_h - 2, 2, BLACK());
    }
}

fn draw_lock(screen: &Screen, clock: [u64; 7], ui: &Ui, y_offset: i64) {
    screen.set_app_space(false);
    let width = screen.width();
    let center = width / 2;

    let mut time = [0u8; 5];
    format_time(clock[4], clock[5], &mut time);
    // cheip-os lock: the clock is the page. Two stacked lines at display size,
    // hours in white and minutes in the lime accent, with the date under them.
    let hours = str_of(&time[..2]);
    let minutes = str_of(&time[3..5]);
    let scale = 8;
    let hw = Screen::text_width(hours, scale);
    let mw = Screen::text_width(minutes, scale);
    let line_y = screen.sy(64) + y_offset;
    screen.text(center - hw / 2, line_y, hours, scale, TEXT());
    screen.text(center - mw / 2, line_y + screen.sy(92), minutes, scale, ACCENT());

    let mut date = [0u8; 16];
    format_date(clock, &mut date);
    screen.text_centered(center, screen.sy(252) + y_offset, cstr_of(&date), 2, MUTED());

    // Real notifications, newest first. A hardcoded "System" card used to sit
    // here, which taught nothing and hid the ones that matter.
    let now = k::uptime_ms();
    let mut row = 0usize;
    let mut drawn = 0usize;
    // Two fit above the padlock; the shade holds the rest.
    while row < ui.notice_count && drawn < 2 {
        let notice = ui.notices[row];
        row += 1;
        if notice.len == 0 {
            continue;
        }
        notification_card(
            screen,
            28,
            screen.sy(304) + y_offset + drawn as i64 * screen.sy(100),
            app_accent(notice.app),
            icon_for(notice.app),
            notice.app.label(),
            notice.text(),
            notice_age(now.saturating_sub(notice.at_ms)),
        );
        drawn += 1;
    }

    // A padlock, not stacked arcs: at this size concentric ridges read as a
    // spinner or a Wi-Fi glyph, while a keyhole reads as "locked" instantly.
    crate::icons::draw(
        screen,
        crate::icons::Icon::Lock,
        center - 40,
        screen.sy(520) + y_offset,
        80,
        ACCENT(),
    );
    screen.text_centered(center, screen.sy(636) + y_offset, "Touch to unlock", 2, TEXT());
    screen.text_centered(center, screen.sy(664) + y_offset, "tap, swipe up, or press enter", 1, 0x005a_5a5a);

    draw_home_indicator(screen);
}

/// Draw `text` truncated to `max_w` at `scale`, on a char boundary.
fn fit_text(text: &str, max_w: i64, scale: i64) -> &str {
    if Screen::text_width(text, scale) <= max_w {
        return text;
    }
    let mut len = text.len();
    while len > 0 && (!text.is_char_boundary(len) || Screen::text_width(&text[..len], scale) > max_w) {
        len -= 1;
    }
    &text[..len]
}

fn notification_card(
    screen: &Screen,
    x: i64,
    y: i64,
    accent: u32,
    icon: crate::icons::Icon,
    title: &str,
    body: &str,
    age: &str,
) {
    let width = screen.width() - 56;
    let height = screen.sy(92);
    // cheip-os: an outlined card, the app glyph in a tinted disc, the body in
    // the reading size and the age tucked into the top right.
    screen.card(x, y, width, height, 24);
    screen.circle(x + 38, y + height / 2, 20, accent);
    crate::icons::draw(screen, icon, x + 26, y + height / 2 - 12, 24, TEXT());
    screen.text(x + 70, y + height * 20 / 100, title, 1, MUTED());
    let age_x = x + width - 20 - Screen::text_width(age, 1);
    screen.text(age_x, y + height * 20 / 100, age, 1, 0x005a_5a5a);
    // The body is the one line that can run long; cut it at a word boundary
    // when possible and mark the cut, rather than ending mid-word.
    let body_w = width - 94;
    let mut body_len = body.len();
    while body_len > 0
        && (!body.is_char_boundary(body_len) || Screen::text_width(&body[..body_len], 2) > body_w - 24)
    {
        body_len -= 1;
    }
    let cut = body_len < body.len();
    if cut {
        while body_len > 0 && !body.is_char_boundary(body_len) {
            body_len -= 1;
        }
        screen.text(x + 70, y + height * 46 / 100, &body[..body_len], 2, TEXT());
        screen.text(
            x + 70 + Screen::text_width(&body[..body_len], 2),
            y + height * 46 / 100,
            "...",
            2,
            TEXT(),
        );
    } else {
        screen.text(x + 70, y + height * 46 / 100, body, 2, TEXT());
    }
}

fn grid_metrics(height: i64) -> (i64, i64, i64) {
    let top = if height < 720 { height * 140 / 800 } else { height * 330 / 800 };
    let spacing = (height - 160 - top) / 3;
    let icon = spacing.saturating_sub(34).min(60).max(30);
    (top, spacing, icon)
}

fn draw_home(
    screen: &Screen,
    clock: [u64; 7],
    ui: &Ui,
    pressed: Option<Slot>,
    y_offset: i64,
    paint_bg: bool,
) {
    screen.set_app_space(false);
    let (width, height) = (screen.width(), screen.height());
    let compact = height < 720;

    if paint_bg {
        draw_wallpaper(screen, y_offset, ui.settings.dark);
    }

    // cheip-os home: the clock is set directly on the black backdrop, huge and
    // left aligned — no card. The weather reading sits on the same baseline at
    // the right edge, the only other thing the top of the page says.
    let mut time = [0u8; 5];
    format_time(clock[4], clock[5], &mut time);
    screen.text(24, screen.sy(44) + y_offset, str_of(&time), 5, TEXT());
    let mut date = [0u8; 16];
    format_date(clock, &mut date);
    screen.text(26, screen.sy(112) + y_offset, cstr_of(&date), 1, MUTED());
    let mut temp_buf = [0u8; 20];
    // With no reading there is nothing to say: an empty card reads better than
    // a dash and "NO DATA", which looks like a broken app.
    if let Some((temp, cond)) = apps::home_weather(&ui.apps.weather) {
        let temp_text = format_i64(temp, &mut temp_buf);
        screen.text(width - 24 - Screen::text_width(temp_text, 4), screen.sy(52) + y_offset, temp_text, 4, TEXT());
        // The condition sits under the temperature, right-aligned with it, and
        // is cut down until it fits the 132 px the column leaves free.
        let mut cond_len = cond.len();
        while cond_len > 0
            && (!cond.is_char_boundary(cond_len) || Screen::text_width(&cond[..cond_len], 1) > 132)
        {
            cond_len -= 1;
        }
        let cond_width = Screen::text_width(&cond[..cond_len], 1);
        screen.text(width - 24 - cond_width, screen.sy(106) + y_offset, &cond[..cond_len], 1, MUTED());
    }

    if !compact && ui.edit_mode && !ui.searching {
        screen.text(24, screen.sy(162) + y_offset, "Hold & drag to rearrange", 1, MUTED());
        screen.round_rect(width - 110, screen.sy(142) + y_offset, 86, screen.sy(54), 27, ACCENT());
        screen.text_centered(width - 67, screen.sy(160) + y_offset, "DONE", 2, ON_ACCENT());
    } else if !compact {
        // Search pill.
        let pill_bg = if ui.searching { SURFACE_MAX() } else { SURFACE() };
        screen.round_rect(24, screen.sy(142) + y_offset, width - 48, screen.sy(54), 27, pill_bg);
        screen.ring(54, screen.sy(169) + y_offset, 8, 2, MUTED());
        screen.line(60, screen.sy(175) + y_offset, 66, screen.sy(181) + y_offset, 2, MUTED());
        if ui.searching {
            if ui.search_len == 0 {
                screen.text(80, screen.sy(162) + y_offset, "Search the web", 2, MUTED());
            } else {
                let start = ui.search_len.saturating_sub(24);
                let shown = ui.search_len - start;
                screen.text(
                    80,
                    screen.sy(162) + y_offset,
                    str_of(&ui.search_query[start..start + shown]),
                    2,
                    TEXT(),
                );
            }
            screen.round_rect(width - 100, screen.sy(148) + y_offset, 72, screen.sy(42), 21, ACCENT());
            screen.text_centered(width - 64, screen.sy(160) + y_offset, "GO", 2, ON_ACCENT());
        } else {
            screen.text(80, screen.sy(162) + y_offset, "Search", 2, MUTED());
        }

        // Music widget: an outlined card, like every other card in this look.
        let music_y = screen.sy(212) + y_offset;
        let (title, subtitle, playing, progress) = apps::home_music(&ui.apps.music);
        screen.card(24, music_y, width - 48, screen.sy(100), 28);
        screen.circle(74, music_y + screen.sy(50), 24, SURFACE());
        screen.circle(74, music_y + screen.sy(50), 7, ACCENT());
        screen.text(122, music_y + screen.sy(20), title, 2, TEXT());
        screen.text(122, music_y + screen.sy(48), subtitle, 1, MUTED());
        draw_play(screen, width - 76, music_y + screen.sy(50), playing);
        screen.round_rect(122, music_y + screen.sy(76), width - 190, 4, 2, OUTLINE());
        screen.round_rect(122, music_y + screen.sy(76), (width - 190) * progress / 1000, 4, 2, ACCENT());
    }

    // Page indicator (three pages). Drawn before the pet so the avatar reads as
    // standing in front of it rather than behind a strip of broken glyphs.
    let dots_y = height - 142 + y_offset;
    for page in 0..3usize {
        let dx = width / 2 - 24 + page as i64 * 24;
        if page == ui.home_page {
            screen.round_rect(dx - 10, dots_y - 3, 20, 6, 3, ACCENT());
        } else {
            screen.circle(dx, dots_y, 3, OUTLINE());
        }
    }

    if ui.settings.pet && ui.folder_view.is_none() {
        if ui.settings.pet3d {
            // Finish a Marketplace avatar download wherever the user is, then
            // activate it.
            if pet3d::remote_busy() {
                pet3d::poll_remote_install();
            }
            // Offscreen 3D render blitted 1:1 into the pet's rect.
            let (px, py, wid, hgt) = pet3d_rect(width, height, y_offset, grid_right_bottom(ui, height));
            let t = k::uptime_ms();
            pet3d::update_pose(ui.pet.state(), (t as f32) * 0.001);
            pet3d::update_expressions((t as f32) * 0.001);
            // Gentle sway around the front instead of a constant spin, so the face stays visible.
            let yaw = crate::k3d::sin((t as f32) * 0.0004) * 0.34
                + pet3d::spin_yaw(t)
                + pet3d::user_yaw();
            // Soft contact shadow, so the avatar sits on the wallpaper instead of
            // floating over it.
            let shadow_w = (wid / 2).max(24);
            let shadow_h = (hgt / 26).clamp(8, 18);
            screen.round_rect_blend(
                px + (wid - shadow_w) / 2,
                py + hgt - shadow_h - shadow_h / 3,
                shadow_w,
                shadow_h,
                shadow_h / 2,
                0x0000_0000,
                150,
            );
            pet3d::draw(screen, px, py, wid, hgt, yaw, 0.02);
        } else if ui.pet.valid {
            let (ax, ay) = ui.pet.clamped_anchor(
                screen,
                width - 46,
                height - 128 + y_offset,
                crate::theme::pet_size() as i64,
            );
            ui.pet.draw(screen, ax, ay);
        }
    }

    // App grid (persisted layout, edit-mode jiggle + drag).
    let (_, _, icon) = grid_metrics(height);
    let jiggle = if ui.edit_mode { ((k::uptime_ms() / 140) % 2) as i64 * 2 - 1 } else { 0 };
    let drag_from = ui.drag.map(|d| d.from);
    let capturing = DRAG_BG_CAPTURE.load(Ordering::Relaxed) == 1;
    let drag_hover = if capturing { None } else { ui.drag.and_then(|d| d.hover) };
    if ui.home_page == 2 {
        let count = apps::launcher_count(&ui.apps);
        let pressed_tile = ui.press.and_then(|p| plugin_home_hit(screen, ui, p));
        for index in 0..12usize {
            if index > 0 && index - 1 >= count {
                continue;
            }
            let (cx, cy) = grid_center(width, height, index);
            let is_pressed = pressed_tile == Some(index);
            draw_app_icon(screen, AppKind::Plugins, cx, cy + y_offset, icon, is_pressed);
            let label = if index == 0 {
                "Manage"
            } else {
                let name = apps::launcher_name(&ui.apps, index - 1);
                &name[..name.len().min(10)]
            };
            screen.text_centered(cx, cy + icon / 2 + 12 + y_offset, label, 1, MUTED());
        }
        if count == 0 {
            let (_, cy) = grid_center(width, height, 5);
            screen.text_centered(width / 2, cy + y_offset, "No plugin apps yet", 2, MUTED());
        }
    } else {
        let page_slots = ui.layout.page(ui.home_page);
        for (index, slot) in page_slots.iter().enumerate() {
            let loc = if ui.home_page == 1 { Loc::Grid2(index) } else { Loc::Grid(index) };
            if drag_from == Some(loc) {
                continue;
            }
            let (cx, cy) = grid_center_for(ui, width, height, ui.home_page, index);
            let cx = cx + jiggle;
            draw_slot_icon(screen, ui, *slot, cx, cy + y_offset, icon, pressed == Some(*slot));
            if drag_hover == Some(loc) {
                screen.ring(cx, cy + y_offset, icon / 2 + 8, 3, RED());
            }
            let label = slot_label(ui, *slot);
            screen.text_centered(cx, cy + icon / 2 + 12 + y_offset, label, 1, MUTED());
        }
    }

    

    // Dock: the cheip plate (#111111) holding circular tiles, a little deeper
    // than the tiles themselves so the pill reads as a tray.
    let dock_y = height - 120 + y_offset;
    screen.round_rect(20, dock_y, width - 40, 92, 46, crate::theme::DOCK());
    for (index, slot) in ui.layout.dock.iter().enumerate() {
        if drag_from == Some(Loc::Dock(index)) {
            continue;
        }
        let cx = 76 + index as i64 * 109 + jiggle;
        draw_slot_icon(screen, ui, *slot, cx, dock_y + 46, 56, pressed == Some(*slot));
        if drag_hover == Some(Loc::Dock(index)) {
            screen.ring(cx, dock_y + 46, 36, 3, RED());
        }
    }

    if let Some(f) = ui.folder_view {
        draw_folder_view(screen, ui, f, y_offset);
    }

    if !capturing {
        if let Some(drag) = ui.drag {
            let size = icon + 10;
            screen.round_rect(
                ui.touch.0 - size / 2 - 4,
                ui.touch.1 - size / 2 - 4,
                size + 8,
                size + 8,
                size / 4,
                0x0000_0000,
            );
            draw_slot_icon(screen, ui, drag.slot, ui.touch.0, ui.touch.1, size, true);
        }
    }

    draw_home_indicator(screen);
}


fn slot_label(ui: &Ui, slot: Slot) -> &str {
    match slot {
        Slot::App(app) => app.label(),
        Slot::Folder(f) => ui.layout.folders[f as usize].name_str(),
        Slot::Empty => "",
    }
}

fn draw_slot_icon(screen: &Screen, ui: &Ui, slot: Slot, cx: i64, cy: i64, size: i64, pressed: bool) {
    match slot {
        Slot::App(app) => draw_app_icon(screen, app, cx, cy, size, pressed),
        Slot::Folder(f) => {
            let tile = if pressed { SURFACE_MAX() } else { SURFACE_HI() };
            screen.round_rect(cx - size / 2, cy - size / 2, size, size, size / 4, tile);
            let folder = &ui.layout.folders[f as usize];
            for m in 0..folder.count.min(4) {
                let col = (m % 2) as i64;
                let row = (m / 2) as i64;
                let gx = cx - size / 5 + col * size * 2 / 5;
                let gy = cy - size / 5 + row * size * 2 / 5;
                draw_glyph(screen, folder.members[m], gx, gy, size * 2 / 5, TEXT());
            }
        }
        // An empty grid slot draws nothing; a lone ring read as a stray icon.
        Slot::Empty => {}
    }
}

fn folder_panel_rect(screen: &Screen) -> (i64, i64, i64, i64) {
    (40, screen.sy(220), screen.width() - 80, screen.sy(400))
}

fn folder_member_pos(screen: &Screen, m: usize) -> (i64, i64) {
    let col = (m % 3) as i64;
    let row = (m / 3) as i64;
    (110 + col * 130, screen.sy(320) + row * screen.sy(140))
}

fn draw_folder_view(screen: &Screen, ui: &Ui, f: usize, y_offset: i64) {
    if f >= ui.layout.folder_count {
        return;
    }
    let (x, y, w, h) = folder_panel_rect(screen);
    screen.round_rect(x, y + y_offset, w, h, 30, SURFACE_HI());
    let folder = &ui.layout.folders[f];
    screen.text_centered(x + w / 2, y + y_offset + 18, folder.name_str(), 2, TEXT());
    for m in 0..folder.count {
        if ui.drag.map(|d| d.from) == Some(Loc::Folder(f, m)) {
            continue;
        }
        let (cx, cy) = folder_member_pos(screen, m);
        draw_app_icon(screen, folder.members[m], cx, cy + y_offset, 60, false);
        screen.text_centered(cx, cy + 42 + y_offset, folder.members[m].label(), 1, MUTED());
    }
    button_home(screen, x + 20, y + y_offset + h - 60, 130, 40, "Rename", SURFACE_MAX(), TEXT());
    screen.text(x + 170, y + y_offset + h - 48, "Tap outside to close", 1, MUTED());
    if ui.edit_mode {
        screen.text(x + 170, y + y_offset + h - 26, "Hold a member to drag it out", 1, MUTED());
    }
}

fn button_home(screen: &Screen, x: i64, y: i64, w: i64, h: i64, label: &str, bg: u32, fg: u32) {
    screen.round_rect(x, y, w, h, h / 2, bg);
    screen.text_centered(x + w / 2, y + h / 2 - 8, label, 2, fg);
}

/// Recents rows, cheip-os style: a stack of outlined cards, one per app, with a
/// dark circular tile, the name and a close mark. The old two-up grid of
/// snapshot windows was a wall of identical black rectangles that said nothing
/// about which app was which.
const RC_ROW_H: i64 = 84;
const RC_ROW_GAP: i64 = 12;
const RC_TOP: i64 = 128;
const RC_PER_PAGE: usize = 5;
const RC_CLEAR_Y: i64 = 736;

/// Top-left corner of recents row `slot` (0..RC_PER_PAGE) in app space.
fn rc_rect(screen: &Screen, slot: usize) -> (i64, i64) {
    (20, RC_TOP + slot as i64 * (RC_ROW_H + RC_ROW_GAP))
}

fn draw_recents(screen: &Screen, ui: &Ui, y_offset: i64) {
    screen.set_app_space(true);
    let width = screen.width();
    draw_wallpaper(screen, 0, ui.settings.dark);
    screen.text(24, 44 + y_offset, "Recents", 4, TEXT());
    let mut count_text = [0u8; 20];
    let label = format_i64(ui.recent_count as i64, &mut count_text);
    screen.text(26, 92 + y_offset, label, 1, MUTED());
    screen.text(26 + Screen::text_width(label, 1) + 6, 92 + y_offset, "apps open", 1, MUTED());
    if ui.recent_count == 0 {
        screen.text_centered(width / 2, 360 + y_offset, "No recent apps", 2, MUTED());
        screen.text_centered(width / 2, 400 + y_offset, "Open apps from the home screen", 1, MUTED());
    }
    for slot in 0..RC_PER_PAGE {
        let index = ui.recents_scroll + slot;
        if index >= ui.recent_count {
            break;
        }
        let app = ui.recents[index];
        let (x, y) = rc_rect(screen, slot);
        let y = y + y_offset;
        screen.card(x, y, width - 40, RC_ROW_H, 24);
        screen.circle(x + 44, y + RC_ROW_H / 2, 26, SURFACE());
        draw_glyph(screen, app, x + 44, y + RC_ROW_H / 2, 28, TEXT());
        screen.text(x + 86, y + 20, app.label(), 2, TEXT());
        screen.text(x + 86, y + 48, "Tap to resume", 1, 0x005a_5a5a);
        // The close mark: two strokes, not a font glyph, so it is identical in
        // every theme.
        let cx = x + width - 40 - 24;
        let cy = y + RC_ROW_H / 2;
        screen.circle(cx, cy, 16, SURFACE());
        screen.line(cx - 5, cy - 5, cx + 5, cy + 5, 2, MUTED());
        screen.line(cx + 5, cy - 5, cx - 5, cy + 5, 2, MUTED());
    }
    if ui.recent_count > 0 {
        // Clear all: the white circle at the foot of the list, cheip's one
        // bright object on an otherwise black page.
        screen.circle(width / 2, RC_CLEAR_Y + y_offset, 28, TEXT());
        screen.line(width / 2 - 9, RC_CLEAR_Y + y_offset - 9, width / 2 + 9, RC_CLEAR_Y + y_offset + 9, 3, BLACK());
        screen.line(width / 2 + 9, RC_CLEAR_Y + y_offset - 9, width / 2 - 9, RC_CLEAR_Y + y_offset + 9, 3, BLACK());
    }
    if ui.recent_count > RC_PER_PAGE {
        button_home(screen, 16, 744 + y_offset, 60, 30, "up", SURFACE_HI(), MUTED());
        button_home(screen, width - 76, 744 + y_offset, 60, 30, "dn", SURFACE_HI(), MUTED());
    }
    draw_home_indicator(screen);
}

/// One accent colour per app, so the grid reads as a set of products instead
/// of twenty identical grey squares. Values are chosen to stay distinguishable
/// on the near-black wallpaper and to sit under a white glyph.
fn app_accent(app: AppKind) -> u32 {
    match app {
        AppKind::Browser => 0x002f6fed,
        AppKind::Market => 0x007a5cf6,
        AppKind::Photos => 0x00f2762e,
        AppKind::Files => 0x00d9a416,
        AppKind::Terminal => 0x004b5566,
        AppKind::Pet => 0x0012a594,
        AppKind::Maps => 0x000f9e6f,
        AppKind::Clock => 0x005b63e8,
        AppKind::Settings => 0x006b7280,
        AppKind::Notes => 0x00d9a416,
        AppKind::Calculator => 0x00088ec2,
        AppKind::Music => 0x00c026d3,
        AppKind::Weather => 0x00188fd8,
        AppKind::AiStudio => 0x00933ce8,
        AppKind::Monitor => 0x00cf4040,
        AppKind::Apk => 0x00d63a5a,
        AppKind::Dvm => 0x00e0652a,
        AppKind::OpenCode => 0x000f7a6e,
        AppKind::Plugins => 0x00567084,
    }
}

fn draw_app_icon(screen: &Screen, app: AppKind, cx: i64, cy: i64, size: i64, pressed: bool) {
    // cheip-os: a dark circular tile with a white line glyph. The per-app
    // colours are gone — on a pure black home the circle is the shape and the
    // glyph is the identity; pressed deepens the tile and dims the glyph.
    let _ = app_accent(app);
    let radius = size / 2;
    screen.circle(cx, cy, radius, if pressed { SURFACE_MAX() } else { SURFACE() });
    draw_glyph(screen, app, cx, cy, size * 52 / 100, if pressed { MUTED() } else { TEXT() });
}

/// One icon per app, from the shared 24x24 set, so the home grid, a title
/// chip, a folder preview and a recents card all show the same glyph.
fn icon_for(app: AppKind) -> crate::icons::Icon {
    use crate::icons::Icon;
    match app {
        AppKind::Music => Icon::Music,
        AppKind::Clock => Icon::Clock,
        AppKind::Settings => Icon::Settings,
        AppKind::Calculator => Icon::Calculator,
        AppKind::Notes => Icon::Notes,
        AppKind::Maps => Icon::Maps,
        AppKind::Photos => Icon::Photos,
        AppKind::Files => Icon::Files,
        AppKind::Weather => Icon::Weather,
        AppKind::Terminal => Icon::Terminal,
        AppKind::Browser => Icon::Browser,
        AppKind::Apk => Icon::Files,
        AppKind::Dvm => Icon::Terminal,
        AppKind::Market => Icon::Market,
        AppKind::Monitor => Icon::Settings,
        AppKind::Plugins => Icon::More,
        AppKind::AiStudio => Icon::Chat,
        AppKind::OpenCode => Icon::Terminal,
        AppKind::Pet => Icon::Pet,
    }
}

fn draw_glyph(screen: &Screen, app: AppKind, cx: i64, cy: i64, size: i64, color: u32) {
    let size = size.max(8);
    crate::icons::draw(screen, icon_for(app), cx - size / 2, cy - size / 2, size, color);
}

fn draw_play(screen: &Screen, cx: i64, cy: i64, playing: bool) {
    screen.circle(cx, cy, 21, SURFACE());
    screen.ring(cx, cy, 20, 2, OUTLINE());
    if playing {
        screen.fill(cx - 6, cy - 8, 4, 16, TEXT());
        screen.fill(cx + 2, cy - 8, 4, 16, TEXT());
    } else {
        screen.line(cx - 4, cy - 8, cx - 4, cy + 8, 2, TEXT());
        screen.line(cx - 4, cy - 8, cx + 8, cy, 2, TEXT());
        screen.line(cx - 4, cy + 8, cx + 8, cy, 2, TEXT());
        screen.line(cx - 2, cy, cx + 7, cy, 2, TEXT());
    }
}

fn draw_arc(
    screen: &Screen,
    cx: i64,
    cy: i64,
    radius: i64,
    from: usize,
    to: usize,
    thickness: i64,
    color: u32,
) {
    let mut previous = (
        cx + CLOCK_X[from] * radius / 1024,
        cy + CLOCK_Y[from] * radius / 1024,
    );
    for index in from + 1..=to {
        let point = (
            cx + CLOCK_X[index.min(59)] * radius / 1024,
            cy + CLOCK_Y[index.min(59)] * radius / 1024,
        );
        screen.line(previous.0, previous.1, point.0, point.1, thickness, color);
        previous = point;
    }
}

fn draw_home_indicator(screen: &Screen) {
    let width = screen.width();
    screen.round_rect(width / 2 - 62, screen.height() - 20, 124, 5, 2, TEXT());
}

fn draw_app(
    screen: &Screen,
    ui: &mut Ui,
    app: AppKind,
    clock: [u64; 7],
    x_offset: i64,
    paint_bg: bool,
) {
    screen.set_app_space(true);
    let x = x_offset;
    let width = screen.width();
    let height = screen.height();
    if paint_bg {
        // Full-screen app surface: a hint lighter than the wallpaper so the page
        // reads as its own place instead of cards floating on black.
        screen.fill(x, 0, width - x, height, crate::theme::PANEL());
    } else {
        // Repaint the shell strip above the app every frame. The status bar
        // floats over it, and repainting only the body would leave the previous
        // minute's digits showing through the new ones.
        screen.fill(x, 0, width - x, 93, BLACK());
    }

    // Compact floating header: a round back chip and a large title, with no
    // rule underneath. The old bar drew a hard 1 px divider across the whole
    // width at y=92, which is what made every app read as a desktop window
    // with a menu rather than a phone app.
    //
    // It is painted after the app body: modules that own the whole screen
    // (Photos fills 0..h, the photo viewer fills 0..h) would otherwise paint
    // over the chip and the title.
    let osk = x_offset == 0 && ui.osk && apps::text_focused(&ui.apps, app);
    if app == AppKind::Monitor {
        apps::monitor_sync(&mut ui.apps, &ui.recents[..ui.recent_count], ui.fps_x10);
    }
    match app {
        AppKind::Calculator => draw_calculator(screen, ui, x),
        AppKind::Clock => draw_clock_app(screen, clock, x),
        AppKind::Settings => draw_settings(screen, ui, x),
        AppKind::Pet => draw_pet_app(screen, ui, x),
        _ => apps::draw(screen, &mut ui.apps, app, clock, osk),
    }
    screen.circle(x + 36, 65, 20, SURFACE());
    draw_back(screen, x + 36, 65);
    screen.text(x + 68, 52, app.label(), 3, TEXT());
    if osk {
        let pressed = ui
            .press
            .map(|p| (p.0, p.1 * 800 / screen.logical_height()));
        keyboard::draw(screen, ui.shift, ui.symbols, pressed);
    }
    draw_home_indicator(screen);
}

fn draw_back(screen: &Screen, cx: i64, cy: i64) {
    screen.line(cx + 9, cy - 12, cx - 9, cy, 3, TEXT());
    screen.line(cx - 9, cy, cx + 9, cy + 12, 3, TEXT());
}

fn draw_calculator(screen: &Screen, ui: &Ui, x_offset: i64) {
    let x = x_offset;
    let width = screen.width();
    screen.fill(x, 93, width, screen.height() - 93, BLACK());

    screen.round_rect(x + 20, 112, width - 40, 148, 30, SURFACE());
    let mut digits = [0u8; 20];
    let text = format_i64(ui.calc.current, &mut digits);
    let scale = if text.len() > 9 { 3 } else { 4 };
    let text_width = Screen::text_width(text, scale);
    screen.text(x + width - 44 - text_width, 176, text, scale, TEXT());
    if let Some(op) = ui.calc.pending {
        screen.text(x + width - 44 - 20, 136, str_of(&[op]), 2, RED());
    }

    for row in 0..5usize {
        for column in 0..4usize {
            let label = CALCULATOR_LABELS[row * 4 + column];
            if label.is_empty() {
                continue;
            }
            let (bx, by, bw, bh) = calculator_button(x, row, column);
            let (bw, color, text_color) = if label == "=" {
                (bw * 2 + 10, ACCENT(), ON_ACCENT())
            } else if label == "AC" {
                (bw, SURFACE_MAX(), RED())
            } else {
                (bw, SURFACE_HI(), TEXT())
            };
            let pressed = ui.press.map_or(false, |point| {
                point.0 >= bx && point.0 < bx + bw && point.1 >= by && point.1 < by + bh
            });
            let color = if pressed { SURFACE_MAX() } else { color };
            screen.round_rect(bx, by, bw, bh, 26, color);
            screen.text_centered(bx + bw / 2, by + bh / 2 - 11, label, 3, text_color);
        }
    }
}

const CALCULATOR_LABELS: [&str; 20] = [
    "AC", "+/-", "<", "/", "7", "8", "9", "*", "4", "5", "6", "-", "1", "2", "3", "+", "0",
    ".", "=", "",
];

fn calculator_button(x_offset: i64, row: usize, column: usize) -> (i64, i64, i64, i64) {
    let margin = 16;
    let gap = 10;
    let button_width = (480 - margin * 2 - gap * 3) / 4;
    let button_height = 86;
    let bx = x_offset + margin + column as i64 * (button_width + gap);
    let by = 280 + row as i64 * (button_height + 10);
    (bx, by, button_width, button_height)
}

fn calculator_hit(point: (i64, i64)) -> Option<usize> {
    for row in 0..5usize {
        for column in 0..4usize {
            let label = CALCULATOR_LABELS[row * 4 + column];
            if label.is_empty() {
                continue;
            }
            let (bx, by, bw, bh) = calculator_button(0, row, column);
            let bw = if label == "=" { bw * 2 + 10 } else { bw };
            if point.0 >= bx && point.0 < bx + bw && point.1 >= by && point.1 < by + bh {
                return Some(row * 4 + column);
            }
        }
    }
    None
}

fn draw_clock_app(screen: &Screen, clock: [u64; 7], x_offset: i64) {
    let x = x_offset;
    let cx = x + screen.width() / 2;
    let cy = 380;
    let radius = 150;

    screen.fill(x, 93, screen.width(), screen.height() - 93, BLACK());

    // Minute dots around the face, Nothing style.
    for index in 0..60 {
        let dx = CLOCK_X[index];
        let dy = CLOCK_Y[index];
        let big = index % 5 == 0;
        screen.circle(
            cx + dx * (radius - 10) / 1024,
            cy + dy * (radius - 10) / 1024,
            if big { 3 } else { 1 },
            if big { TEXT() } else { OUTLINE() },
        );
    }

    let hour = clock[4] % 12;
    let hour_index = (hour * 5 + clock[5] / 12) as usize;
    screen.line(
        cx,
        cy,
        cx + CLOCK_X[hour_index] * 72 / 1024,
        cy + CLOCK_Y[hour_index] * 72 / 1024,
        8,
        TEXT(),
    );
    let minute_index = clock[5] as usize;
    screen.line(
        cx,
        cy,
        cx + CLOCK_X[minute_index] * 112 / 1024,
        cy + CLOCK_Y[minute_index] * 112 / 1024,
        5,
        TEXT(),
    );
    let second_index = clock[6] as usize;
    screen.line(
        cx,
        cy,
        cx + CLOCK_X[second_index] * 124 / 1024,
        cy + CLOCK_Y[second_index] * 124 / 1024,
        2,
        RED(),
    );
    screen.circle(cx, cy, 7, RED());

    let mut time = [0u8; 8];
    let length = format_hms(clock[4], clock[5], clock[6], &mut time);
    // Hours and minutes carry the reading at display size; the seconds are set
    // small and muted so a ticking digit never reflows the pair beside it.
    let hhmm = str_of(&time[..length.min(5)]);
    let secs = if length > 5 { str_of(&time[5..length]) } else { "" };
    let big = 4;
    let small = 2;
    let big_w = Screen::text_width(hhmm, big);
    let sec_w = Screen::text_width(secs, small);
    let total = big_w + 8 + sec_w;
    let x0 = cx - total / 2;
    screen.text(x0, 560, hhmm, big, TEXT());
    screen.text(x0 + big_w + 8, 560 + 26, secs, small, MUTED());

    let mut date = [0u8; 16];
    format_date(clock, &mut date);
    screen.text_centered(cx, 650, cstr_of(&date), 2, MUTED());
}

fn draw_settings(screen: &Screen, ui: &mut Ui, x_offset: i64) {
    let x = x_offset;
    let width = screen.width();
    // The sheets own the screen while they are open: they draw their own header
    // and back chip, so the flat list must not paint underneath them.
    let _ = ui.settings_pages.poll(&mut ui.settings);
    if crate::settings_pages::draw(screen, &mut ui.settings_pages, &mut ui.settings) {
        return;
    }
    let settings = &ui.settings;
    screen.fill(x, 93, width, screen.height() - 93, BLACK());

    use crate::icons::Icon;
    screen.text(x + 24, 112, "CONNECTIVITY", 1, MUTED());
    let rows = [
        ("Wi-Fi", if settings.wifi { "On" } else { "Off" }, settings.wifi, 0x0030_a46c, Icon::Wifi, false),
        (
            "Bluetooth",
            "Not connected",
            settings.bluetooth,
            0x00b8_c4ff,
            Icon::Bluetooth,
            true,
        ),
        (
            "Do Not Disturb",
            "Off",
            settings.dnd,
            0x00d8_b060,
            Icon::Dnd,
            true,
        ),
    ];
    for (index, (label, subtitle, value, accent, glyph, light)) in rows.iter().enumerate() {
        let y = 126 + index as i64 * 90;
        screen.card(x + 20, y, width - 40, 80, 28);
        settings_disc(screen, x + 58, y + 40, *accent, *glyph, if *light { 0x0000_0000 } else { crate::theme::TEXT() });
        screen.text(x + 88, y + 20, label, 2, TEXT());
        screen.text(x + 88, y + 48, subtitle, 1, MUTED());
        draw_switch(screen, x + width - 92, y + 24, *value);
    }

    screen.text(x + 24, 404, "APPEARANCE", 1, MUTED());
    screen.card(x + 20, 422, width - 40, 228, 28);
    settings_disc(screen, x + 58, 456, 0x009c_74e8, Icon::Moon, crate::theme::TEXT());
    screen.text(x + 88, 438, "Display", 2, TEXT());
    screen.text(x + 88, 466, "Dark mode, brightness, font", 1, MUTED());
    draw_switch(screen, x + width - 92, 440, settings.dark);
    screen.fill(x + 40, 490, width - 80, 1, OUTLINE());
    settings_disc(screen, x + 58, 526, 0x00d8_9040, Icon::More, 0x0000_0000);
    screen.text(x + 88, 508, "UI animations", 2, TEXT());
    screen.text(x + 88, 536, "Smooth slide and fade", 1, MUTED());
    draw_switch(screen, x + width - 92, 510, settings.animations);
    screen.fill(x + 40, 560, width - 80, 1, OUTLINE());
    settings_disc(screen, x + 58, 596, 0x0060_a8fa, Icon::Pet, 0x0000_0000);
    screen.text(x + 88, 578, "Desktop pet", 2, TEXT());
    screen.text(x + 88, 606, "Your 3D model on the home screen", 1, MUTED());
    draw_switch(screen, x + width - 92, 580, settings.pet);

    screen.card(x + 20, 658, width - 40, 56, 28);
    screen.text(x + 44, 672, "Wallpaper", 2, TEXT());
    screen.text(x + 44, 696, "Tap a style", 1, MUTED());
    for index in 0..WALLPAPER_STYLES {
        let sx = wallpaper_swatch_x(x, width, index);
        // The tile shows the style itself, not a flat approximation of it.
        crate::wallpaper::swatch(screen, index as u8, sx, 672, 28, 28);
        if settings.wallpaper as usize == index {
            screen.ring(sx + 14, 686, 16, 2, crate::theme::ACCENT());
        }
    }

    // About device: the one row of the list that opens a page instead of
    // flipping a switch.
    screen.card(x + 20, 722, width - 40, 52, 26);
    screen.text(x + 44, 728, "About device", 2, TEXT());
    screen.text(x + 44, 750, "Model, build, storage", 1, MUTED());
}

/// Dark disc with a white glyph inside, the leading badge every Settings row
/// uses. One tile colour for every row: the glyph, not a tint, is the identity.
fn settings_disc(screen: &Screen, cx: i64, cy: i64, tint: u32, glyph: crate::icons::Icon, fg: u32) {
    let _ = (tint, fg);
    screen.circle(cx, cy, 20, SURFACE());
    crate::icons::draw(screen, glyph, cx - 11, cy - 11, 22, TEXT());
}

/// Left edge of wallpaper swatch `index` on the Settings screen.
fn wallpaper_swatch_x(x: i64, width: i64, index: usize) -> i64 {
    x + width - 40 - (WALLPAPER_STYLES as i64 - index as i64) * 36
}

/// Pet manager: show/hide the pet, preview its state, and install or remove an
/// imported sprite pack from `/disk/import/pet`.
/// Text split into two pieces drawn as one centred run (e.g. `100` + `%`).
fn draw_centered_pair(screen: &Screen, cx: i64, y: i64, a: &str, b: &str, color: u32) {
    let aw = Screen::text_width(a, 1);
    let bw = Screen::text_width(b, 1);
    let x0 = cx - (aw + bw) / 2;
    screen.text(x0, y, a, 1, color);
    screen.text(x0 + aw, y, b, 1, color);
}

fn draw_pet_app(screen: &Screen, ui: &mut Ui, x_offset: i64) {
    // After the user picks files the host copies them in asynchronously, so poll
    // until both halves are present and then install without another tap.
    if ui.pet3d_busy {
        let now = k::uptime_ms();
        if now.saturating_sub(ui.pet3d_poll_ms) >= 400 {
            ui.pet3d_poll_ms = now;
            if pet3d::install_model_from("/disk/pet/import") {
                ui.pet3d_busy = false;
                ui.pet_msg = 1;
                push_notice(ui, AppKind::Pet, "New 3D model installed as the avatar");
            }
        }
    }
    if ui.pet_pending {
        let now = k::uptime_ms();
        if now.saturating_sub(ui.pet_poll_ms) >= 400 {
            ui.pet_poll_ms = now;
            match pet::Pet::install_from("/disk/import/pet") {
                pet::InstallResult::Ok => {
                    ui.pet = pet::Pet::load_default();
                    ui.settings.pet = true;
                    ui.pet_msg = 1;
                    ui.pet_pending = false;
                }
                pet::InstallResult::Invalid => {
                    ui.pet_msg = 3;
                    ui.pet_pending = false;
                }
                pet::InstallResult::NoFiles => {}
            }
        }
    }
    let x = x_offset;
    let width = screen.width();
    screen.fill(x, 93, width, screen.height() - 93, BLACK());

    // Preview card.
    screen.round_rect(x + 20, 118, width - 40, 150, 28, SURFACE());
    screen.text(x + 44, 136, "Desktop pet", 2, TEXT());
    screen.text(x + 44, 174, "Tap the pet on Home to play", 1, MUTED());
    if ui.pet.valid {
        // Cap the preview so a very large pet cannot spill out of the card; the
        // real size is what Home shows.
        let cap = (crate::theme::pet_size() as i64).min(200);
        ui.pet.draw_scaled(screen, x + width - 116, 226, cap);
    }
    let lx = x + 44;
    let state_label = "State:";
    screen.text(lx, 212, state_label, 1, MUTED());
    screen.text(lx + Screen::text_width(state_label, 1) + 8, 212, ui.pet.state_name(), 1, TEXT());
    let source_label = "Source:";
    screen.text(lx, 238, source_label, 1, MUTED());
    screen.text(lx + Screen::text_width(source_label, 1) + 8, 238, ui.pet.source_name(), 1, TEXT());

    // Show-on-Home toggle.
    screen.round_rect(x + 20, 288, width - 40, 84, 28, SURFACE());
    screen.text(x + 44, 306, "Show on Home", 2, TEXT());
    screen.text(x + 44, 338, "Draws the pet over the launcher", 1, MUTED());
    draw_switch(screen, x + width - 108, 312, ui.settings.pet);

    // Size stepper: - [100%] +
    screen.round_rect(x + 20, 392, width - 40, 84, 28, SURFACE());
    screen.text(x + 44, 410, "Size", 2, TEXT());
    screen.text(x + 44, 442, "Pet scale on Home", 1, MUTED());
    pet_pill(screen, x + width - 236, 408, 56, 48, "-", SURFACE_HI(), TEXT());
    pet_pill(screen, x + width - 96, 408, 56, 48, "+", SURFACE_HI(), TEXT());
    let mut num = [0u8; 20];
    let label = format_i64(crate::theme::pet_size() as i64, &mut num);
    draw_centered_pair(screen, x + width - 166, 424, label, "%", TEXT());

    // Presets: jump straight to small / medium / large.
    pet_pill(screen, x + 20, 492, 130, 48, "S", SURFACE_HI(), TEXT());
    pet_pill(screen, x + 175, 492, 130, 48, "M", SURFACE_HI(), TEXT());
    pet_pill(screen, x + 330, 492, 130, 48, "L", SURFACE_HI(), TEXT());

    // Actions: pick files straight from the device, or re-install what is already there.
    pet_pill(screen, x + 20, 560, 270, 52, "Pick pack files", RED(), TEXT());
    pet_pill(screen, x + 302, 560, 158, 52, "Install", SURFACE_HI(), TEXT());
    pet_pill(screen, x + 20, 622, 190, 46, "Remove pack", SURFACE_HI(), TEXT());
    pet_pill(
        screen,
        x + 220,
        622,
        240,
        46,
        if ui.pet3d_busy { "Picking..." } else { "Pick 3D model" },
        RED_DIM(),
        TEXT(),
    );
    // Model picker: cycles through the installed library.
    {
        let mut name = [0u8; 96];
        let n = pet3d::active_name(&mut name);
        let label = if n > 0 {
            core::str::from_utf8(&name[..n]).unwrap_or("Default")
        } else {
            "Default (built-in)"
        };
        screen.text(x + 24, 712, "Model", 1, MUTED());
        screen.text(x + 88, 712, label, 1, TEXT());
        pet_pill(screen, x + 300, 704, 56, 34, "<", SURFACE_HI(), TEXT());
        pet_pill(screen, x + 364, 704, 56, 34, ">", SURFACE_HI(), TEXT());
    }
    let installed = pet::Pet::pack_present();
    screen.text(
        x + 44,
        764,
        if installed { "Imported pack installed" } else { "Using the built-in whale" },
        1,
        MUTED(),
    );


    match ui.pet_msg {
        1 => {
            screen.text(x + 44, 762, "Pack imported", 1, GREEN());
        }
        2 => {
            screen.text(x + 44, 762, "Pack removed", 1, GREEN());
        }
        3 => {
            screen.text(x + 44, 762, "Import failed - check the pack files", 1, RED());
        }
        _ => {}
    }
    if ui.pet_pending {
        screen.text(x + 44, 762, "Waiting for the picked files...", 1, MUTED());
    }
}

fn pet_pill(screen: &Screen, x: i64, y: i64, w: i64, h: i64, label: &str, fill: u32, fg: u32) {
    screen.round_rect(x, y, w, h, h / 2, fill);
    let tw = Screen::text_width(label, 1);
    screen.text(x + (w - tw) / 2, y + h / 2 - 6, label, 1, fg);
}

fn pet_app_hit(ui: &mut Ui, point: (i64, i64)) {
    let (px, py) = point;
    if py >= 288 && py < 372 && px >= 340 && px < 462 {
        ui.settings.pet = !ui.settings.pet;
        return;
    }
    // Size stepper.
    if py >= 408 && py < 456 {
        if px >= 244 && px < 300 {
            crate::theme::set_pet_size(crate::theme::pet_size_step(false));
            return;
        }
        if px >= 384 && px < 440 {
            crate::theme::set_pet_size(crate::theme::pet_size_step(true));
            return;
        }
    }
    // Presets: S / M / L.
    if py >= 492 && py < 540 {
        if px >= 20 && px < 150 {
            crate::theme::set_pet_size(100);
            return;
        }
        if px >= 175 && px < 305 {
            crate::theme::set_pet_size(300);
            return;
        }
        if px >= 330 && px < 460 {
            crate::theme::set_pet_size(crate::theme::MAX_PET_SIZE);
            return;
        }
    }
    if py < 560 || py >= 612 {
        if py >= 622 && py < 668 {
            if px >= 20 && px < 210 {
                if pet::Pet::uninstall() {
                    ui.pet = pet::Pet::load_default();
                    ui.pet_msg = 2;
                } else {
                    ui.pet_msg = 3;
                }
                return;
            }
            if px >= 220 && px < 460 {
                // Pick a .glb/.vrm from anywhere on the device.
                ui.pet_msg = 0;
                k::mkdir("/disk/pet/import");
                if k::import_file("/disk/pet/import") {
                    ui.pet3d_busy = true;
                    ui.pet3d_poll_ms = 0;
                } else {
                    ui.pet_msg = 3;
                }
                return;
            }
        }
        if py >= 704 && py < 740 {
            // Model picker: cycle through the installed library.
            if px >= 300 && px < 356 {
                let mut name = [0u8; 96];
                pet3d::cycle_active(-1, &mut name);
                return;
            }
            if px >= 364 && px < 420 {
                let mut name = [0u8; 96];
                pet3d::cycle_active(1, &mut name);
                return;
            }
        }
        return;
    }
    if px >= 20 && px < 290 {
        // Let the user choose the files from anywhere on the device.
        ui.pet_msg = 0;
        if k::import_file("/disk/import/pet") {
            ui.pet_pending = true;
            ui.pet_poll_ms = 0;
        } else {
            ui.pet_msg = 3;
        }
    } else if px >= 302 && px < 460 {
        match pet::Pet::install_from("/disk/import/pet") {
            pet::InstallResult::Ok => {
                ui.pet = pet::Pet::load_default();
                ui.settings.pet = true;
                ui.pet_msg = 1;
            }
            pet::InstallResult::NoFiles => ui.pet_msg = 0,
            pet::InstallResult::Invalid => ui.pet_msg = 3,
        }
    }
}

fn draw_switch(screen: &Screen, x: i64, y: i64, on: bool) {
    // cheip-os: the switch is a pill that fills lime when on and a black knob
    // when it is, so the state is the fill and not a tint.
    let track = if on { crate::theme::ACCENT() } else { SURFACE_MAX() };
    screen.round_rect(x, y, 52, 32, 16, track);
    let knob = if on { x + 38 } else { x + 14 };
    screen.circle(knob, y + 16, 11, if on { crate::theme::ON_ACCENT() } else { MUTED() });
}

fn settings_hit(screen: &Screen, point: (i64, i64)) -> Option<usize> {
    for index in 0..3 {
        let y = 126 + index as i64 * 90;
        if point.0 >= 20
            && point.0 < screen.width() - 20
            && point.1 >= y
            && point.1 < y + 80
        {
            return Some(index);
        }
    }
    if point.0 >= 20 && point.0 < screen.width() - 20 && point.1 >= 422 && point.1 < 490 {
        return Some(3);
    }
    if point.0 >= 20 && point.0 < screen.width() - 20 && point.1 >= 490 && point.1 < 560 {
        return Some(4);
    }
    if point.0 >= 20 && point.0 < screen.width() - 20 && point.1 >= 560 && point.1 < 650 {
        return Some(5);
    }
    if point.1 >= 658 && point.1 < 714 {
        for index in 0..WALLPAPER_STYLES {
            let sx = wallpaper_swatch_x(0, screen.width(), index);
            if point.0 >= sx - 2 && point.0 < sx + 30 {
                return Some(6 + index);
            }
        }
    }
    if point.0 >= 20 && point.0 < screen.width() - 20 && point.1 >= 718 && point.1 < 778 {
        return Some(11);
    }
    None
}

fn toggle_settings(settings: &mut Settings, row: usize) {
    match row {
        0 => settings.wifi = !settings.wifi,
        1 => settings.bluetooth = !settings.bluetooth,
        2 => settings.dnd = !settings.dnd,
        3 => settings.dark = !settings.dark,
        4 => settings.animations = !settings.animations,
        5 => settings.pet = !settings.pet,
        6..=10 => settings.wallpaper = (row - 6) as u8,
        _ => return,
    }
    // Motion and wallpaper are shell preferences, not session state: write them
    // through to /disk/config.cfg so the next boot starts where the user left it.
    theme::set_animations(settings.animations);
    theme::set_wallpaper(settings.wallpaper);
    theme::save();
}

fn draw_placeholder(screen: &Screen, app: AppKind, x_offset: i64) {
    let x = x_offset;
    let width = screen.width();
    let cx = x + width / 2;
    screen.fill(x, 93, width, screen.height() - 93, BLACK());
    screen.round_rect(cx - 52, 250, 104, 104, 30, SURFACE());
    draw_glyph(screen, app, cx, 302, 100, TEXT());
    screen.text_centered(cx, 400, app.label(), 3, TEXT());
    screen.round_rect(cx - 110, 460, 220, 52, 26, SURFACE());
    screen.text_centered(cx, 476, "Coming soon", 2, MUTED());
    screen.text_centered(cx, 540, "Material 3 / Nothing concept", 1, 0x0060_606c);
}

fn draw_shade(screen: &Screen, ui: &Ui, clock: [u64; 7], y_offset: i64) {
    screen.set_app_space(true);
    let width = screen.width();
    let height = screen.height();

    // The sheet owns the whole screen. A half-height sheet left the launcher
    // (wallpaper, page dots, pet legs, dock) legible under the dim, so the
    // shade reads as a translucent overlay instead of a panel. Cover edge to
    // edge; the rounded bottom corners sit below the visible area.
    let sheet_bottom = height;
    screen.round_rect(
        0,
        y_offset - 40,
        width,
        sheet_bottom - y_offset + 80,
        40,
        BLACK(),
    );

    screen.round_rect(width / 2 - 20, y_offset + 12, 40, 4, 2, 0x0050_505a);

    // The status bar already shows the clock; a second copy here read as two
    // stacked times, so the sheet starts straight at its title.
    let title = "Quick settings";
    let title_x = (width - Screen::text_width(title, 2)) / 2;
    screen.text(title_x, y_offset + 30, title, 2, MUTED());

    for index in 0..4 {
        let column = index % 2;
        let row = index / 2;
        let x = 24 + column as i64 * 220;
        let y = y_offset + 72 + row as i64 * 108;
        let enabled = match index {
            0 => ui.settings.wifi,
            1 => ui.settings.bluetooth,
            2 => ui.settings.dnd,
            _ => ui.settings.torch,
        };
        let (title, subtitle) = match index {
            0 => ("Wi-Fi", if enabled { "On" } else { "Off" }),
            1 => ("Bluetooth", if enabled { "On" } else { "Off" }),
            2 => ("Do Not Disturb", if enabled { "On" } else { "Off" }),
            _ => ("Torch", if enabled { "On" } else { "Off" }),
        };
        // cheip-os: an outlined card with a round toggle at its left; the tile
        // fills with the accent when the toggle is on and the glyph flips to
        // black, so the state is readable from across the room.
        screen.card(x, y, 208, 64, 32);
        let on_color = crate::theme::ON_ACCENT();
        screen.circle(x + 38, y + 32, 24, if enabled { crate::theme::ACCENT() } else { SURFACE() });
        shade_glyph(screen, index, x + 38, y + 32, if enabled { on_color } else { TEXT() });
        screen.text(x + 74, y + 14, title, 2, TEXT());
        screen.text(x + 74, y + 42, subtitle, 1, MUTED());
    }

    // Brightness slider.
    screen.text(24, y_offset + 300, "BRIGHTNESS", 1, MUTED());
    screen.round_rect(24, y_offset + 322, width - 48, 22, 11, SURFACE());
    let fill = (width - 48) * ui.settings.brightness / 100;
    screen.round_rect(24, y_offset + 322, fill, 22, 11, crate::theme::ACCENT());
    screen.circle(24 + fill, y_offset + 333, 14, TEXT());
    screen.circle(24 + fill, y_offset + 333, 10, BLACK());

    screen.text(24, y_offset + 366, "NOTIFICATIONS", 1, MUTED());
    if ui.notice_count > 0 {
        // Right-aligned shortcut, the same place phones put it.
        let clear = "Clear all";
        screen.text(
            width - 24 - Screen::text_width(clear, 1),
            y_offset + 366,
            clear,
            1,
            crate::theme::ACCENT(),
        );
    }
    if ui.notice_count == 0 {
        screen.text(24, y_offset + 392, "No notifications", 1, MUTED());
    }
    let now = k::uptime_ms();
    let mut row = 0;
    while row < ui.notice_count {
        let notice = ui.notices[row];
        if notice.len == 0 {
            row += 1;
            continue;
        }
        notification_card(
            screen,
            24,
            y_offset + 390 + row as i64 * 86,
            app_accent(notice.app),
            icon_for(notice.app),
            notice.app.label(),
            notice.text(),
            notice_age(now.saturating_sub(notice.at_ms)),
        );
        row += 1;
    }

    // Settings shortcut in the header.
    screen.ring(width - 42, y_offset + 40, 11, 2, TEXT());
    screen.circle(width - 42, y_offset + 40, 3, TEXT());
}

fn shade_glyph(screen: &Screen, index: usize, cx: i64, cy: i64, color: u32) {
    match index {
        0 => crate::icons::draw(screen, crate::icons::Icon::Wifi, cx - 12, cy - 12, 24, color),
        1 => crate::icons::draw(screen, crate::icons::Icon::Bluetooth, cx - 12, cy - 12, 24, color),
        2 => crate::icons::draw(screen, crate::icons::Icon::Dnd, cx - 12, cy - 12, 24, color),
        // Torch: a lit bulb with eight rays, drawn here because the shared set
        // has no torch metaphor.
        _ => {
            screen.circle(cx, cy, 6, color);
            for ray in 0..8 {
                let (dx, dy) = match ray {
                    0 => (0, -1),
                    1 => (1, -1),
                    2 => (1, 0),
                    3 => (1, 1),
                    4 => (0, 1),
                    5 => (-1, 1),
                    6 => (-1, 0),
                    _ => (-1, -1),
                };
                screen.line(cx + dx * 10, cy + dy * 10, cx + dx * 15, cy + dy * 15, 2, color);
            }
        }
    }
}

fn shade_toggle_hit(point: (i64, i64)) -> Option<usize> {
    for index in 0..4 {
        let column = index % 2;
        let row = index / 2;
        let x = 24 + column as i64 * 220;
        let y = 72 + row as i64 * 108;
        if point.0 >= x && point.0 < x + 208 && point.1 >= y && point.1 < y + 64 {
            return Some(index);
        }
    }
    None
}

fn back_hit(_screen: &Screen, point: (i64, i64)) -> bool {
    let bottom = 800 - 30;
    (point.0 < 76 && point.1 > 30 && point.1 < 96) || point.1 > bottom
}

fn music_hit(screen: &Screen, point: (i64, i64)) -> bool {
    if screen.height() < 720 {
        return false;
    }
    point.0 >= screen.width() - 108
        && point.0 <= screen.width() - 44
        && point.1 >= 224
        && point.1 <= 300
}

fn grid_center(width: i64, height: i64, index: usize) -> (i64, i64) {
    let (top, spacing, _) = grid_metrics(height);
    let column = index % 4;
    let row = index / 4;
    let cx = width / 2 + (column as i64 - 1) * 112 - 56;
    let cy = top + spacing / 2 + row as i64 * spacing;
    (cx, cy)
}

fn home_page_hit(screen: &Screen, point: (i64, i64)) -> Option<usize> {
    let width = screen.width();
    let dots_y = screen.height() - 142;
    if (point.1 - dots_y).abs() > 16 {
        return None;
    }
    for page in 0..3usize {
        let dx = width / 2 - 24 + page as i64 * 24;
        if (point.0 - dx).abs() <= 14 {
            return Some(page);
        }
    }
    None
}

fn plugin_home_hit(screen: &Screen, ui: &Ui, point: (i64, i64)) -> Option<usize> {
    if ui.home_page != 2 {
        return None;
    }
    let width = screen.width();
    let height = screen.logical_height();
    let (_, _, icon) = grid_metrics(height);
    let reach = icon / 2 + 10;
    let count = apps::launcher_count(&ui.apps);
    for index in 0..12usize {
        if index > 0 && index - 1 >= count {
            continue;
        }
        let (cx, cy) = grid_center(width, height, index);
        if (point.0 - cx).abs() <= reach && (point.1 - cy).abs() <= reach {
            return Some(index);
        }
    }
    None
}

fn home_slot_hit(screen: &Screen, ui: &Ui, point: (i64, i64)) -> Option<(Loc, Slot)> {
    let width = screen.width();
    let height = screen.logical_height();
    if let Some(f) = ui.folder_view {
        if let Some(m) = folder_member_hit(screen, ui, f, point) {
            return Some((Loc::Folder(f, m), Slot::App(ui.layout.folders[f].members[m])));
        }
    }
    if ui.home_page == 2 {
        return None;
    }
    let (_, _, icon) = grid_metrics(height);
    let reach = icon / 2 + 10;
    for (index, slot) in ui.layout.page(ui.home_page).iter().enumerate() {
        let (cx, cy) = grid_center_for(ui, width, height, ui.home_page, index);
        if (point.0 - cx).abs() <= reach && (point.1 - cy).abs() <= reach {
            let loc = if ui.home_page == 1 { Loc::Grid2(index) } else { Loc::Grid(index) };
            return Some((loc, *slot));
        }
    }
    let dock_y = height - 120 + 46;
    for (index, slot) in ui.layout.dock.iter().enumerate() {
        let cx = 76 + index as i64 * 109;
        if (point.0 - cx).abs() <= 34 && (point.1 - dock_y).abs() <= 34 {
            return Some((Loc::Dock(index), *slot));
        }
    }
    None
}

fn folder_panel_hit(screen: &Screen, point: (i64, i64)) -> bool {
    let (x, y, w, h) = folder_panel_rect(screen);
    point.0 >= x && point.0 <= x + w && point.1 >= y && point.1 <= y + h
}

fn folder_member_hit(screen: &Screen, ui: &Ui, f: usize, point: (i64, i64)) -> Option<usize> {
    if f >= ui.layout.folder_count {
        return None;
    }
    for m in 0..ui.layout.folders[f].count {
        let (cx, cy) = folder_member_pos(screen, m);
        if (point.0 - cx).abs() <= 48 && (point.1 - cy).abs() <= 48 {
            return Some(m);
        }
    }
    None
}

fn folder_rename_hit(screen: &Screen, point: (i64, i64)) -> bool {
    let (x, y, _, h) = folder_panel_rect(screen);
    let by = y + h - 60;
    point.0 >= x + 20 && point.0 <= x + 150 && point.1 >= by && point.1 <= by + 40
}

fn edit_done_hit(screen: &Screen, point: (i64, i64)) -> bool {
    let width = screen.width();
    point.0 >= width - 110
        && point.0 <= width - 24
        && point.1 >= screen.sy(142)
        && point.1 <= screen.sy(196)
}

fn recents_card_at(screen: &Screen, ui: &Ui, point: (i64, i64)) -> Option<usize> {
    for slot in 0..RC_PER_PAGE {
        let index = ui.recents_scroll + slot;
        if index >= ui.recent_count {
            break;
        }
        let (x, y) = rc_rect(screen, slot);
        if point.0 >= x
            && point.0 <= screen.width() - 20
            && point.1 >= y
            && point.1 <= y + RC_ROW_H
        {
            return Some(index);
        }
    }
    None
}

/// The per-row close mark, which sits in the right-hand 48 px of the row.
fn recents_close_hit(screen: &Screen, ui: &Ui, point: (i64, i64)) -> Option<usize> {
    for slot in 0..RC_PER_PAGE {
        let index = ui.recents_scroll + slot;
        if index >= ui.recent_count {
            break;
        }
        let (_, y) = rc_rect(screen, slot);
        if point.0 >= screen.width() - 96
            && point.0 <= screen.width() - 20
            && point.1 >= y
            && point.1 <= y + RC_ROW_H
        {
            return Some(index);
        }
    }
    None
}

fn recents_clear_hit(screen: &Screen, point: (i64, i64)) -> bool {
    let cx = screen.width() / 2;
    let dx = point.0 - cx;
    let dy = point.1 - RC_CLEAR_Y;
    dx * dx + dy * dy <= 44 * 44
}

fn recents_scroll_hit(screen: &Screen, point: (i64, i64)) -> Option<i64> {
    let width = screen.width();
    if point.1 < 744 || point.1 > 782 {
        return None;
    }
    if point.0 >= 8 && point.0 <= 84 {
        return Some(-1);
    }
    if point.0 >= width - 84 && point.0 <= width - 8 {
        return Some(1);
    }
    None
}

impl AppKind {
    fn label(self) -> &'static str {
        match self {
            AppKind::Music => "Music",
            AppKind::Clock => "Clock",
            AppKind::Settings => "Settings",
            AppKind::Calculator => "Calculator",
            AppKind::Notes => "Notes",
            AppKind::Maps => "Maps",
            AppKind::Photos => "Photos",
            AppKind::Files => "Files",
            AppKind::Weather => "Weather",
            AppKind::Terminal => "Terminal",
            AppKind::Browser => "Browser",
            AppKind::Apk => "APK",
            AppKind::Dvm => "DEX",
            AppKind::Market => "Market",
            AppKind::Monitor => "Monitor",
            AppKind::Plugins => "Plugins",
            AppKind::AiStudio => "AI Studio",
            AppKind::OpenCode => "OpenCode",
            AppKind::Pet => "Pet",
        }
    }
}

fn clock() -> [u64; 7] {
    if let Some(local) = k::local_time() {
        [local[0], local[1], local[2], local[3], local[4], local[5], local[6]]
    } else {
        k::rtc().unwrap_or([0, 2026, 1, 1, 0, 0, 0])
    }
}

fn scale(value: u32, dimension: i64) -> i64 {
    (value as i64 * (dimension - 1)) / 32767
}

fn ease(step: i64, total: i64) -> i64 {
    let progress = (step * 100 / total).clamp(0, 100);
    let left = 100 - progress;
    100 - left * left * left / 10_000
}

/// Frames and frame delay of a scene transition. Twelve frames at 14 ms is about
/// a sixth of a second: long enough to read as a movement, short enough that a
/// tap on the icon still feels like the thing it opened.
const ANIM_STEPS: i64 = 12;
const ANIM_MS: u64 = 14;

/// Darkness laid over a transition frame, peaking halfway through. Without it
/// the outgoing and incoming scenes meet at a hard vertical seam; with it the
/// change reads as a deliberate fade-through, which is what makes the switch
/// feel like the OS moving rather than two windows swapping.
fn anim_scrim(step: i64) -> u32 {
    let progress = (step * 100 / ANIM_STEPS).clamp(0, 100);
    let mid = if progress < 50 { progress } else { 100 - progress };
    (mid * 12 / 5) as u32
}

fn format_time(hour: u64, minute: u64, buffer: &mut [u8; 5]) {
    buffer[0] = b'0' + (hour / 10) as u8;
    buffer[1] = b'0' + (hour % 10) as u8;
    buffer[2] = b':';
    buffer[3] = b'0' + (minute / 10) as u8;
    buffer[4] = b'0' + (minute % 10) as u8;
}

fn format_hms(hour: u64, minute: u64, second: u64, buffer: &mut [u8; 8]) -> usize {
    buffer[0] = b'0' + (hour / 10) as u8;
    buffer[1] = b'0' + (hour % 10) as u8;
    buffer[2] = b':';
    buffer[3] = b'0' + (minute / 10) as u8;
    buffer[4] = b'0' + (minute % 10) as u8;
    buffer[5] = b':';
    buffer[6] = b'0' + (second / 10) as u8;
    buffer[7] = b'0' + (second % 10) as u8;
    8
}

fn format_date(clock: [u64; 7], buffer: &mut [u8; 16]) {
    let (year, month, day) = (clock[1], clock[2].clamp(1, 12), clock[3].clamp(1, 31));
    let weekday = weekday(year, month, day);
    let mut length = 0;
    for byte in WEEKDAYS[weekday].bytes() {
        buffer[length] = byte;
        length += 1;
    }
    buffer[length] = b',';
    buffer[length + 1] = b' ';
    length += 2;
    for byte in MONTHS[(month - 1) as usize].bytes() {
        buffer[length] = byte;
        length += 1;
    }
    buffer[length] = b' ';
    length += 1;
    if day >= 10 {
        buffer[length] = b'0' + (day / 10) as u8;
        length += 1;
    }
    buffer[length] = b'0' + (day % 10) as u8;
    length += 1;
    for byte in &mut buffer[length..16] {
        *byte = 0;
    }
}

const WEEKDAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

fn weekday(year: u64, month: u64, day: u64) -> usize {
    let table = [0u64, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let adjusted = if month < 3 { year - 1 } else { year };
    let index = (adjusted
        + adjusted / 4
        - adjusted / 100
        + adjusted / 400
        + table[(month - 1) as usize]
        + day)
        % 7;
    index as usize
}

fn format_i64(value: i64, buffer: &mut [u8; 20]) -> &str {
    let negative = value < 0;
    let mut magnitude = value.unsigned_abs();
    let mut index = buffer.len();
    loop {
        index -= 1;
        buffer[index] = b'0' + (magnitude % 10) as u8;
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }
    if negative {
        index -= 1;
        buffer[index] = b'-';
    }
    core::str::from_utf8(&buffer[index..]).unwrap_or("0")
}

fn str_of(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("")
}

/// Like `str_of`, but stops at the first NUL. Fixed-size text buffers such as
/// the date keep their tail zeroed; drawing them whole used to paint the
/// padding as a row of `?` glyphs.
fn cstr_of(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    str_of(&bytes[..end])
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // A silent `exit(2)` tells the log nothing; the location does. Format into
    // a fixed buffer: the GUI is no_std and may be panicking *because* an index
    // or a length went bad, so no allocation and no cleverness.
    struct Buf {
        bytes: [u8; 160],
        used: usize,
    }
    impl core::fmt::Write for Buf {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            for &b in s.as_bytes() {
                if self.used < self.bytes.len() {
                    self.bytes[self.used] = b;
                    self.used += 1;
                }
            }
            Ok(())
        }
    }
    let mut buf = Buf {
        bytes: [0u8; 160],
        used: 0,
    };
    let _ = core::fmt::Write::write_fmt(&mut buf, format_args!("PANIC {}", info));
    if let Ok(text) = core::str::from_utf8(&buf.bytes[..buf.used.min(159)]) {
        k::print(text);
    }
    k::print("\n");
    k::exit(2)
}
