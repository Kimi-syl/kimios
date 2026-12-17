//! Settings, as a small stack of full-height pages: Wi-Fi, Bluetooth,
//! Display and About device.
//!
//! The shell's Settings screen used to be one flat list. This module keeps that
//! list's visual language (SURFACE cards, a 44 px leading tile, scale-2 title
//! over a scale-1 MUTED subtitle, radius-22 cards) but pushes each section one
//! level deep:
//!
//! - [`Page`] names the open sheet (`None` when the flat list is showing);
//! - [`SettingsPages::open_row`] maps a row of the flat list onto a page;
//! - [`SettingsPages::draw`] paints the open sheet and returns `true` while a
//!   page is up (so the shell can hide its chrome), `false` when none is;
//! - [`SettingsPages::tap`] consumes a tap on the sheet;
//! - [`SettingsPages::poll`] advances time-based rows (Wi-Fi scan, Bluetooth
//!   pairing, the About storage cache) once per frame.
//!
//! This is UI, not a radio stack. Wi-Fi and Bluetooth are believable models of
//! the shell's own switches; the Display page writes the real values that the
//! shell reads back through [`crate::settings::Settings`], which persists
//! itself, so a toggle made here survives a reboot.
//!
//! Everything is allocation-free: state is a fixed struct and every string is
//! either a literal or a byte buffer built in place.

use libkimi as k;

use crate::draw::Screen;
use crate::icons::{self, Icon};
use crate::settings::{Settings, FONT_DEFAULT, FONT_LARGE, FONT_SMALL};
use crate::theme;

// ---------------------------------------------------------------------------
// Pages
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    None,
    Wifi,
    Bluetooth,
    Display,
    About,
}

impl Page {
    pub fn index(self) -> u8 {
        match self {
            Page::None => 0,
            Page::Wifi => 1,
            Page::Bluetooth => 2,
            Page::Display => 3,
            Page::About => 4,
        }
    }

    /// Page opened by row `row` of the flat Settings list: 0 Wi-Fi,
    /// 1 Bluetooth, 2 Display, anything else About device.
    pub fn from_row(row: usize) -> Self {
        match row {
            0 => Page::Wifi,
            1 => Page::Bluetooth,
            2 => Page::Display,
            _ => Page::About,
        }
    }
}

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const ROW_H: i64 = 80;
const ROW_GAP: i64 = 10;
const MARGIN: i64 = 20;
const BACK_TOP: i64 = 36;
const TILE: i64 = 44;
const CONTENT_TOP: i64 = 118;

const SCAN_MS: u64 = 2500;
const PAIR_MS: u64 = 4000;
const TOAST_MS: u64 = 2600;
const SYS_MS: u64 = 1000;

const BIT_OPEN: u64 = 1 << 0;
const BIT_BACK: u64 = 1 << 1;
const BIT_WIFI_OFF: u64 = 1 << 2;
const BIT_SCAN: u64 = 1 << 3;
const BIT_NET_SWITCH: u64 = 1 << 4;
const BIT_PAIR: u64 = 1 << 5;
const BIT_BRIGHTNESS: u64 = 1 << 6;
const BIT_FONT: u64 = 1 << 7;
const BIT_ABOUT: u64 = 1 << 8;
const BIT_RENDER: u64 = 1 << 9;
const BIT_ABOUT_LIVE: u64 = 1 << 10;
const BIT_ABOUT_FALLBACK: u64 = 1 << 11;
const BIT_BRIGHTNESS_APPLY: u64 = 1 << 12;

/// One network row on the Wi-Fi sheet.
struct Net {
    name: &'static [u8],
    locked: bool,
    signal: u8,
}

const NETS: [Net; 4] = [
    Net { name: b"KimiOS-5G", locked: false, signal: 4 },
    Net { name: b"KimiOS-Guest", locked: false, signal: 2 },
    Net { name: b"Home-2.4G", locked: true, signal: 3 },
    Net { name: b"Neighbor-5G", locked: true, signal: 1 },
];

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

pub struct SettingsPages {
    pub page: Page,
    /// Width of the sheet as last drawn; the tap zones are derived from it.
    area_w: i64,
    scan_round: u8,
    scanning: bool,
    scan_ms: u64,
    /// Index into `NETS` of the connected network (0 = KimiOS-5G).
    connected: u8,
    pairing: bool,
    pair_ms: u64,
    pair_round: u8,
    bt_connected: bool,
    /// Second paired device appended by "Pair new device".
    extra_paired: bool,
    sys: [u64; 10],
    /// False when the platform reported no sysinfo at all; the About sheet then
    /// says `Unavailable` instead of inventing zeros.
    sys_ok: bool,
    sys_ms: u64,
    status: [u8; 40],
    status_len: usize,
    status_ms: u64,
    /// Last brightness percent pushed to the window (-1 = never pushed yet).
    bright_last: i64,
    /// Number of window-brightness syscalls issued (probe-visible).
    bright_calls: u32,
    /// Whether the platform confirmed the last window-brightness call.
    bright_ok: bool,
    /// Set when the Display sheet opens so the OS is re-synced to the slider.
    bright_synced: bool,
}

impl SettingsPages {
    pub fn new() -> Self {
        Self {
            page: Page::None,
            area_w: 480,
            scan_round: 0,
            scanning: false,
            scan_ms: 0,
            connected: 0,
            pairing: false,
            pair_ms: 0,
            pair_round: 0,
            bt_connected: false,
            extra_paired: false,
            sys: [0; 10],
            sys_ok: false,
            sys_ms: 0,
            status: [0; 40],
            status_len: 0,
            status_ms: 0,
            bright_last: -1,
            bright_calls: 0,
            bright_ok: false,
            bright_synced: false,
        }
    }

    pub fn blank() -> Self {
        Self::new()
    }

    pub fn count() -> usize {
        5
    }

    /// Open the sheet belonging to row `row` of the flat Settings list.
    pub fn open_row(&mut self, row: usize) {
        self.page = Page::from_row(row);
        self.status_len = 0;
        if self.page == Page::Display {
            // Re-assert the stored value on the window when the sheet opens so
            // the OS and the slider agree even after an external change.
            self.bright_synced = false;
        }
    }

    /// Push `settings.brightness` to the window if it differs from the last
    /// value applied. Cheap no-op otherwise (the shell taps every frame-safe
    /// path); `bright_ok` records whether the platform confirmed it.
    pub fn apply_brightness(&mut self, settings: &Settings) {
        let v = settings.brightness.max(0).min(100) as i64;
        if v == self.bright_last {
            return;
        }
        self.bright_last = v;
        self.bright_calls = self.bright_calls.wrapping_add(1);
        self.bright_ok = k::set_window_brightness(v as u8);
    }

    /// Close the current sheet. Returns whether one was open.
    pub fn back(&mut self) -> bool {
        if self.page == Page::None {
            return false;
        }
        self.page = Page::None;
        self.status_len = 0;
        true
    }

    /// Advance time-based rows. Call once per frame while a page is open.
    pub fn poll(&mut self, settings: &mut Settings) -> bool {
        let now = k::uptime_ms();
        let mut changed = false;
        if self.scanning && now.saturating_sub(self.scan_ms) >= SCAN_MS {
            self.scanning = false;
            self.scan_round = self.scan_round.wrapping_add(1);
            self.toast(b"Networks refreshed");
            changed = true;
        }
        if self.pairing && now.saturating_sub(self.pair_ms) >= PAIR_MS {
            self.pairing = false;
            self.extra_paired = true;
            self.pair_round = self.pair_round.wrapping_add(1);
            self.toast(b"KimiOS Buds paired");
            changed = true;
        }
        if self.status_len > 0 && now.saturating_sub(self.status_ms) > TOAST_MS {
            self.status_len = 0;
            changed = true;
        }
        if self.page == Page::About && now.saturating_sub(self.sys_ms) > SYS_MS {
            self.sys_ms = now;
            let info = k::sysinfo();
            self.sys_ok = info.is_some();
            self.sys = info.unwrap_or([0; 10]);
            changed = true;
        }
        let _ = settings;
        changed
    }

    fn toast(&mut self, text: &[u8]) {
        let n = text.len().min(self.status.len());
        self.status[..n].copy_from_slice(&text[..n]);
        self.status_len = n;
        self.status_ms = k::uptime_ms();
    }

    fn status_text(&self) -> &str {
        as_str(&self.status[..self.status_len]).unwrap_or("")
    }

    // -- drawing ------------------------------------------------------------

    /// Draw the open sheet. Returns `true` while a page is up.
    pub fn draw(&mut self, screen: &Screen, settings: &mut Settings) -> bool {
        if self.page == Page::None {
            return false;
        }
        let w = screen.width();
        let h = screen.height();
        self.area_w = w;
        screen.fill(0, 0, w, h, theme::BLACK());
        self.draw_header(screen, w);
        match self.page {
            Page::Wifi => self.draw_wifi(screen, settings, w),
            Page::Bluetooth => self.draw_bt(screen, settings, w),
            Page::Display => self.draw_display(screen, settings, w),
            Page::About => self.draw_about(screen, w),
            Page::None => {}
        }
        if self.status_len > 0 {
            screen.text_centered(w / 2, h - 40, self.status_text(), 1, theme::MUTED());
        }
        true
    }

    fn draw_header(&self, screen: &Screen, w: i64) {
        screen.round_rect(20, BACK_TOP, 48, 48, 24, theme::SURFACE_HI());
        icons::draw(screen, Icon::Back, 34, BACK_TOP + 14, 20, theme::TEXT());
        let title: &str = match self.page {
            Page::Wifi => "Wi-Fi",
            Page::Bluetooth => "Bluetooth",
            Page::Display => "Display",
            Page::About => "About device",
            Page::None => "",
        };
        screen.text(92, BACK_TOP + 12, title, 2, theme::TEXT());
        screen.fill(0, 100, w, 1, theme::SURFACE_MAX());
    }

    fn card(&self, screen: &Screen, w: i64, y: i64, h: i64) {
        screen.round_rect(MARGIN, y, w - 2 * MARGIN, h, 22, theme::SURFACE());
    }

    fn tile(&self, screen: &Screen, y: i64, tint: u32, glyph: Icon, fg: u32) {
        let ty = y + (ROW_H - TILE) / 2;
        screen.round_rect(MARGIN + 16, ty, TILE, TILE, 12, tint);
        icons::draw(screen, glyph, MARGIN + 16 + 12, ty + 12, 20, fg);
    }

    fn title(&self, screen: &Screen, y: i64, text: &str, color: u32) {
        screen.text(MARGIN + 16 + TILE + 16, y + 18, text, 2, color);
    }

    fn subtitle(&self, screen: &Screen, y: i64, text: &str, color: u32) {
        screen.text(MARGIN + 16 + TILE + 16, y + 48, text, 1, color);
    }

    fn row(&self, screen: &Screen, w: i64, y: i64, tint: u32, glyph: Icon, title: &str, sub: &str) {
        self.card(screen, w, y, ROW_H);
        self.tile(screen, y, tint, glyph, theme::TEXT());
        self.title(screen, y, title, theme::TEXT());
        self.subtitle(screen, y, sub, theme::MUTED());
    }

    fn bars(&self, screen: &Screen, w: i64, y: i64, level: u8, color: u32, inset: i64) {
        let base = y + ROW_H / 2 + 9;
        let x0 = w - MARGIN - 28 - inset;
        let mut i = 0i64;
        while i < 4 {
            let h = 6 + i * 4;
            let lit = (i + 1) as u8 <= level;
            let c = if lit { color } else { theme::SURFACE_MAX() };
            screen.round_rect(x0 + i * 7, base - h, 4, h, 1, c);
            i += 1;
        }
    }

    fn switch(&self, screen: &Screen, w: i64, y: i64, on: bool) {
        let sx = w - MARGIN - 16 - 56;
        let sy = y + (ROW_H - 30) / 2;
        let track = if on { theme::ACCENT() } else { theme::SURFACE_MAX() };
        screen.round_rect(sx, sy, 56, 30, 15, track);
        let kx = if on { sx + 40 } else { sx + 16 };
        screen.circle(kx, sy + 15, 11, theme::TEXT());
    }

    fn button(&self, screen: &Screen, w: i64, y: i64, label: &str, fill: u32) {
        let bw = w - 2 * MARGIN;
        screen.round_rect(MARGIN, y, bw, 56, 22, fill);
        let fg = if fill == theme::ACCENT() { theme::BLACK() } else { theme::TEXT() };
        screen.text_centered(MARGIN + bw / 2, y + 18, label, 2, fg);
    }

    fn draw_wifi(&self, screen: &Screen, settings: &Settings, w: i64) {
        let mut y = CONTENT_TOP;
        if !settings.wifi {
            self.card(screen, w, y, ROW_H);
            self.tile(screen, y, 0x005c1a16, Icon::Lock, theme::MUTED());
            self.title(screen, y, "Wi-Fi is off", theme::TEXT());
            self.subtitle(screen, y, "Turn it on to see networks", theme::MUTED());
            y += ROW_H + ROW_GAP;
            self.button(screen, w, y, "Turn on", theme::ACCENT());
            return;
        }
        let name: &str = if settings.wifi_name().is_empty() {
            "KimiOS-5G"
        } else {
            as_str(settings.wifi_name()).unwrap_or("KimiOS-5G")
        };
        self.row(screen, w, y, 0x0030a46c, Icon::Wifi, name, "Connected");
        self.bars(screen, w, y, 4, theme::GREEN(), 70);
        // The switch sits in the right half of the connected row.
        self.switch(screen, w, y, true);
        y += ROW_H + ROW_GAP;

        let mut i = 1usize;
        while i < NETS.len() {
            let net = &NETS[i];
            let (sub, tint) = if net.locked {
                ("Secured", 0x00474b5c)
            } else {
                ("Open", 0x00243a2e)
            };
            let glyph = if net.locked { Icon::Lock } else { Icon::Signal };
            self.row(screen, w, y, tint, glyph, as_str(net.name).unwrap_or(""), sub);
            self.bars(screen, w, y, net.signal, theme::MUTED(), 0);
            if self.connected as usize == i {
                screen.ring(w - MARGIN - 44, y + ROW_H / 2, 9, 2, theme::GREEN());
            }
            y += ROW_H + ROW_GAP;
            i += 1;
        }

        if self.scanning {
            self.card(screen, w, y, ROW_H);
            self.tile(screen, y, 0x001e1e25, Icon::Signal, theme::MUTED());
            self.title(screen, y, "Scanning…", theme::TEXT());
            self.subtitle(screen, y, "Looking for networks", theme::MUTED());
        } else {
            self.row(screen, w, y, 0x001e1e25, Icon::Signal, "Scan for networks", "Tap to refresh the list");
        }
    }

    fn draw_bt(&self, screen: &Screen, settings: &Settings, w: i64) {
        let mut y = CONTENT_TOP;
        if !settings.bluetooth {
            self.card(screen, w, y, ROW_H);
            self.tile(screen, y, 0x003b3c54, Icon::Lock, theme::MUTED());
            self.title(screen, y, "Bluetooth is off", theme::TEXT());
            self.subtitle(screen, y, "Turn it on to pair devices", theme::MUTED());
            y += ROW_H + ROW_GAP;
            self.button(screen, w, y, "Turn on", theme::ACCENT());
            return;
        }
        let state = if self.bt_connected { "Connected" } else { "Not connected" };
        self.row(screen, w, y, 0x003b3c54, Icon::Bluetooth, "Bluetooth", state);
        y += ROW_H + ROW_GAP;

        let devices: [&str; 2] = ["WH-1000XM4", "KimiOS Buds"];
        let mut d = 0usize;
        while d < 2 {
            if d == 1 && !self.extra_paired {
                d += 1;
                continue;
            }
            let connected = d == 0 && self.bt_connected || d == 1 && self.bt_connected;
            let sub = if d == 0 && connected { "Connected" } else { "Paired" };
            self.row(screen, w, y, 0x003b3c54, Icon::Bluetooth, devices[d], sub);
            let bw = 120;
            let bx = w - MARGIN - 16 - bw;
            screen.round_rect(bx, y + 16, bw, 48, 22, theme::SURFACE_MAX());
            let label = if d == 0 && connected { "Disconnect" } else { "Connect" };
            screen.text_centered(bx + bw / 2, y + 32, label, 1, theme::TEXT());
            y += ROW_H + ROW_GAP;
            d += 1;
        }

        if self.pairing {
            self.card(screen, w, y, ROW_H);
            self.tile(screen, y, 0x001e1e25, Icon::Search, theme::TEXT());
            self.title(screen, y, "Searching…", theme::TEXT());
            self.subtitle(screen, y, "Keep devices close to the phone", theme::MUTED());
        } else {
            self.row(screen, w, y, 0x001e1e25, Icon::Bluetooth, "Pair new device", "Search and pair nearby devices");
        }
    }

    fn draw_display(&mut self, screen: &Screen, settings: &mut Settings, w: i64) {
        if !self.bright_synced {
            self.apply_brightness(settings);
            self.bright_synced = true;
        }
        let mut y = CONTENT_TOP;
        self.row(screen, w, y, 0x009c74e8, Icon::Moon, "Dark mode", "Nothing palette");
        self.switch(screen, w, y, settings.dark);
        y += ROW_H + ROW_GAP;

        // Brightness: card with title row and a track under it.
        let card_h = ROW_H + 26;
        self.card(screen, w, y, card_h);
        self.tile(screen, y, 0x00d89040, Icon::Battery, theme::TEXT());
        self.title(screen, y, "Brightness", theme::TEXT());
        let mut num = [0u8; 20];
        let v = settings.brightness.max(0).min(100);
        let digits = format_i64(v, &mut num);
        let mut label = [0u8; 6];
        let mut m = 0usize;
        m = push(&mut label, m, &num[..digits]);
        m = push(&mut label, m, b"%");
        if let Some(t) = as_str(&label[..m]) {
            let tw = Screen::text_width(t, 1);
            screen.text(w - MARGIN - 24 - tw, y + 20, t, 1, theme::MUTED());
        }
        let tx = MARGIN + 32;
        let tw = w - MARGIN - 32 - 28;
        let ty = y + card_h - 26;
        screen.round_rect(tx, ty, tw, 6, 3, theme::SURFACE_MAX());
        let fill = (tw * v) / 100;
        if fill > 0 {
            screen.round_rect(tx, ty, fill, 6, 3, theme::ACCENT());
        }
        let knob_x = (tx + fill).min(tx + tw);
        screen.circle(knob_x, ty + 3, 10, theme::TEXT());
        y += card_h + ROW_GAP;

        // Font size: three segment pills.
        self.card(screen, w, y, card_h);
        self.tile(screen, y, 0x0060a8fa, Icon::Notes, theme::TEXT());
        self.title(screen, y, "Font size", theme::TEXT());
        self.subtitle(screen, y, "Editor and list text", theme::MUTED());
        let labels: [&str; 3] = ["Small", "Default", "Large"];
        let seg_w = (w - 2 * MARGIN - 48) / 3;
        let seg_y = y + card_h - 40;
        let mut i = 0i64;
        while i < 3 {
            let sx = MARGIN + 24 + i * seg_w;
            let selected = settings.font as i64 == i;
            let bg = if selected { theme::ACCENT() } else { theme::SURFACE_MAX() };
            screen.round_rect(sx, seg_y, seg_w - 8, 36, 16, bg);
            let fg = if selected { theme::BLACK() } else { theme::TEXT() };
            screen.text_centered(sx + (seg_w - 8) / 2, seg_y + 10, labels[i as usize], 1, fg);
            i += 1;
        }
    }

    fn draw_about(&mut self, screen: &Screen, w: i64) {
        let mut y = CONTENT_TOP;
        let rows: [(&str, &str); 4] = [
            ("Model", "KimiOS 1.0"),
            ("Serial", "KIMIOS-2026-0001"),
            ("Android version", "15 (API 35)"),
            ("Kernel", "KimiOS 6.6.30"),
        ];
        let mut i = 0usize;
        while i < rows.len() {
            self.card(screen, w, y, 64);
            screen.text(MARGIN + 24, y + 24, rows[i].0, 2, theme::TEXT());
            let tw = Screen::text_width(rows[i].1, 1);
            screen.text(w - MARGIN - 24 - tw, y + 26, rows[i].1, 1, theme::MUTED());
            y += 64 + 8;
            i += 1;
        }
        // Live values only: when the platform reports nothing the row says
        // `Unavailable` rather than inventing a number.
        let mut line = [0u8; 56];
        let n = about_storage_text(&self.sys, self.sys_ok, &mut line);
        self.value_row(screen, w, y, "Storage", &line[..n]);
        y += 64 + 8;

        let mut line2 = [0u8; 56];
        let n = about_ram_text(&self.sys, self.sys_ok, &mut line2);
        self.value_row(screen, w, y, "RAM", &line2[..n]);
        y += 64 + 8;

        let mut line3 = [0u8; 56];
        let n = about_battery_text(&self.sys, self.sys_ok, &mut line3);
        self.value_row(screen, w, y, "Battery", &line3[..n]);
        y += 64 + 8;

        self.card(screen, w, y, 64);
        screen.text(MARGIN + 24, y + 24, "Build", 2, theme::TEXT());
        let t = "2026.12.09-1";
        let tw = Screen::text_width(t, 1);
        screen.text(w - MARGIN - 24 - tw, y + 26, t, 1, theme::MUTED());
        if self.bright_calls > 0 && !self.bright_ok {
            screen.text(MARGIN + 24, y + 74, "Brightness change not applied", 1, theme::MUTED());
        }
    }

    /// One About row: scale-2 label on the left, scale-1 muted value right-aligned.
    fn value_row(&self, screen: &Screen, w: i64, y: i64, title: &str, value: &[u8]) {
        self.card(screen, w, y, 64);
        screen.text(MARGIN + 24, y + 24, title, 2, theme::TEXT());
        if let Some(t) = as_str(value) {
            let tw = Screen::text_width(t, 1);
            screen.text(w - MARGIN - 24 - tw, y + 26, t, 1, theme::MUTED());
        }
    }

    // -- input ---------------------------------------------------------------

    /// Consume a tap. Returns `true` while a page is still open.
    pub fn tap(&mut self, settings: &mut Settings, point: (i64, i64)) -> bool {
        if self.page == Page::None {
            return false;
        }
        if point.0 >= 16 && point.0 < 76 && point.1 >= BACK_TOP && point.1 < BACK_TOP + 56 {
            return self.back();
        }
        let w = self.area_w;
        match self.page {
            Page::Wifi => self.tap_wifi(settings, w, point),
            Page::Bluetooth => self.tap_bt(settings, w, point),
            Page::Display => self.tap_display(settings, w, point),
            Page::About => {}
            Page::None => {}
        }
        true
    }

    fn row_y(row: usize) -> i64 {
        CONTENT_TOP + row as i64 * (ROW_H + ROW_GAP)
    }

    fn tap_wifi(&mut self, settings: &mut Settings, w: i64, point: (i64, i64)) {
        if !settings.wifi {
            let by = Self::row_y(1);
            if point.1 >= by && point.1 < by + 56 {
                settings.wifi = true;
                settings.save();
                self.toast(b"Wi-Fi on");
            }
            return;
        }
        let top = Self::row_y(0);
        if point.1 >= top && point.1 < top + ROW_H && point.0 > w - 100 {
            settings.wifi = false;
            settings.save();
            self.toast(b"Wi-Fi off");
            return;
        }
        let mut i = 1usize;
        while i < NETS.len() {
            let y = Self::row_y(i);
            if point.1 >= y && point.1 < y + ROW_H {
                if NETS[i].locked {
                    self.toast(b"Password required");
                } else {
                    self.connected = i as u8;
                    settings.set_wifi_name(NETS[i].name);
                    settings.save();
                    self.toast(b"Connected");
                }
                return;
            }
            i += 1;
        }
        let y = Self::row_y(NETS.len());
        if point.1 >= y && point.1 < y + ROW_H && !self.scanning {
            self.scanning = true;
            self.scan_ms = k::uptime_ms();
            self.toast(b"Scanning");
        }
    }

    fn tap_bt(&mut self, settings: &mut Settings, w: i64, point: (i64, i64)) {
        if !settings.bluetooth {
            let by = Self::row_y(1);
            if point.1 >= by && point.1 < by + 56 {
                settings.bluetooth = true;
                settings.save();
                self.toast(b"Bluetooth on");
            }
            return;
        }
        let y0 = Self::row_y(1);
        if point.1 >= y0 && point.1 < y0 + ROW_H && point.0 > w - 160 {
            self.bt_connected = !self.bt_connected;
            self.toast(if self.bt_connected { b"Connected to WH-1000XM4" } else { b"Disconnected" });
            return;
        }
        let mut count = 1usize;
        if self.extra_paired {
            count = 2;
            let y1 = Self::row_y(2);
            if point.1 >= y1 && point.1 < y1 + ROW_H && point.0 > w - 160 {
                self.bt_connected = true;
                self.toast(b"Connected to KimiOS Buds");
                return;
            }
        }
        let yp = Self::row_y(1 + count);
        if point.1 >= yp && point.1 < yp + ROW_H && !self.pairing {
            self.pairing = true;
            self.pair_ms = k::uptime_ms();
            self.toast(b"Searching");
        }
    }

    fn tap_display(&mut self, settings: &mut Settings, w: i64, point: (i64, i64)) {
        let y0 = Self::row_y(0);
        if point.1 >= y0 && point.1 < y0 + ROW_H && point.0 > w - 100 {
            settings.dark = !settings.dark;
            settings.save();
            return;
        }
        let by = Self::row_y(1);
        let card_h = ROW_H + 26;
        if point.1 >= by && point.1 < by + card_h {
            let tx = MARGIN + 32;
            let tw = (w - MARGIN - 32 - 28).max(1);
            let rel = (point.0 - tx).max(0).min(tw);
            settings.brightness = (rel * 100) / tw;
            settings.save();
            self.bright_synced = true;
            self.apply_brightness(settings);
            return;
        }
        let fy = Self::row_y(2);
        if point.1 >= fy && point.1 < fy + card_h {
            let seg_w = (w - 2 * MARGIN - 48).max(3) / 3;
            let mut i = 0i64;
            while i < 3 {
                let sx = MARGIN + 24 + i * seg_w;
                if point.0 >= sx && point.0 < sx + seg_w - 8 {
                    settings.font = i as u8;
                    settings.save();
                    return;
                }
                i += 1;
            }
        }
    }
}

impl Default for SettingsPages {
    fn default() -> Self {
        Self::new()
    }
}

/// Free-function form for the shell's dispatch.
pub fn draw(screen: &Screen, pages: &mut SettingsPages, settings: &mut Settings) -> bool {
    pages.draw(screen, settings)
}

/// Free-function form for the shell's dispatch.
pub fn tap(pages: &mut SettingsPages, settings: &mut Settings, point: (i64, i64)) -> bool {
    pages.tap(settings, point)
}

// ---------------------------------------------------------------------------
// Text helpers (no allocator)
// ---------------------------------------------------------------------------

fn as_str(bytes: &[u8]) -> Option<&str> {
    core::str::from_utf8(bytes).ok()
}

fn push(buf: &mut [u8], n: usize, s: &[u8]) -> usize {
    let take = s.len().min(buf.len() - n);
    buf[n..n + take].copy_from_slice(&s[..take]);
    n + take
}

fn format_i64(mut v: i64, buf: &mut [u8; 20]) -> usize {
    if v < 0 {
        v = 0;
    }
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let n = buf.len() - i;
    buf.copy_within(i.., 0);
    n
}

fn gib_text(kb: u64, out: &mut [u8; 20]) -> usize {
    let tenths = if kb == 0 { 0 } else { ((kb as u128) * 10 / 1_048_576) as u64 };
    let whole = tenths / 10;
    let frac = tenths % 10;
    let mut tmp = [0u8; 20];
    let n = format_number(whole, &mut tmp);
    let mut m = 0usize;
    m = push(out, m, &tmp[..n]);
    m = push(out, m, b".");
    let d = [b'0' + frac as u8];
    m = push(out, m, &d);
    m = push(out, m, b" GB");
    m
}

fn format_number(mut v: u64, buf: &mut [u8; 20]) -> usize {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let n = buf.len() - i;
    buf.copy_within(i.., 0);
    n
}

/// `free / total` of the storage backing `/disk`, or `Unavailable`.
fn about_storage_text(sys: &[u64; 10], ok: bool, out: &mut [u8; 56]) -> usize {
    if !ok || sys[3] == 0 {
        return push(out, 0, b"Unavailable");
    }
    let total = sys[3];
    let used = sys[4].min(total);
    let mut free_t = [0u8; 20];
    let mut total_t = [0u8; 20];
    let nf = gib_text(total - used, &mut free_t);
    let nt = gib_text(total, &mut total_t);
    let mut m = 0usize;
    m = push(out, m, &free_t[..nf]);
    m = push(out, m, b" free / ");
    m = push(out, m, &total_t[..nt]);
    m
}

/// `used / total` of physical RAM, or `Unavailable`.
fn about_ram_text(sys: &[u64; 10], ok: bool, out: &mut [u8; 56]) -> usize {
    if !ok || sys[1] == 0 {
        return push(out, 0, b"Unavailable");
    }
    let total = sys[1];
    let used = sys[2].min(total);
    let mut used_t = [0u8; 20];
    let mut total_t = [0u8; 20];
    let nu = gib_text(used, &mut used_t);
    let nt = gib_text(total, &mut total_t);
    let mut m = 0usize;
    m = push(out, m, &used_t[..nu]);
    m = push(out, m, b" / ");
    m = push(out, m, &total_t[..nt]);
    m
}

/// `73% · Charging`, `65% · 3 h 5 min left`, `65%`, or `Unavailable` when the
/// platform reports no battery at all.
fn about_battery_text(sys: &[u64; 10], ok: bool, out: &mut [u8; 56]) -> usize {
    if !ok || sys[9] & 1 == 0 {
        return push(out, 0, b"Unavailable");
    }
    let level = (sys[9] >> 8) & 0xff;
    let charging = (sys[9] >> 16) & 1 == 1;
    let mins = (sys[9] >> 32) & 0xffff;
    let mut num = [0u8; 20];
    let n = format_number(level, &mut num);
    let mut m = push(out, 0, &num[..n]);
    m = push(out, m, b"%");
    if charging {
        m = push(out, m, b" \xc2\xb7 Charging");
    } else if mins > 0 {
        m = push(out, m, b" \xc2\xb7 ");
        let h = mins / 60;
        let mm = mins % 60;
        if h > 0 {
            let n = format_number(h, &mut num);
            m = push(out, m, &num[..n]);
            m = push(out, m, b" h ");
            let n = format_number(mm, &mut num);
            m = push(out, m, &num[..n]);
            m = push(out, m, b" min left");
        } else {
            let n = format_number(mins, &mut num);
            m = push(out, m, &num[..n]);
            m = push(out, m, b" min left");
        }
    }
    m
}

// ---------------------------------------------------------------------------
// Probe
// ---------------------------------------------------------------------------

static mut FB_SMALL: [u32; 240 * 400] = [0; 240 * 400];

fn screen_small() -> Screen {
    let fb = unsafe { &mut *core::ptr::addr_of_mut!(FB_SMALL) };
    for px in fb.iter_mut() {
        *px = 0;
    }
    Screen::new(fb.as_mut_ptr() as u64, 240, 400, 240 * 4)
}

/// Probe for the pages: zero is healthy.
///
/// * bit0 - row -> page mapping / count is wrong
/// * bit1 - the back chip does not close the sheet
/// * bit2 - the Wi-Fi off state or its "Turn on" button is broken
/// * bit3 - the scan row does not resolve after its deadline
/// * bit4 - choosing an open network does not switch the marker/save it
/// * bit5 - Bluetooth pairing does not add a device after its search
/// * bit6 - dark mode / brightness are not written and reloaded
/// * bit7 - the font segments do not write `settings.font`
/// * bit8 - the About sheet paints nothing (or panics on empty sysinfo)
/// * bit9 - one of the five seeded variants renders nothing
/// * bit10 - About does not show a live, formatted sysinfo value
/// * bit11 - the About `Unavailable` fallback is not neutral
/// * bit12 - brightness is not pushed once per change (or again when Display opens)
#[no_mangle]
pub extern "C" fn kimi_test_settings_pages() -> u64 {
    let mut bits = 0u64;

    // bit0/bit1: mapping + back.
    {
        let mut p = SettingsPages::new();
        if p.page != Page::None || SettingsPages::count() != 5 {
            bits |= BIT_OPEN;
        }
        let want = [Page::Wifi, Page::Bluetooth, Page::Display, Page::About];
        let mut row = 0usize;
        while row < 4 {
            p.open_row(row);
            if p.page != want[row] {
                bits |= BIT_OPEN;
            }
            row += 1;
        }
        if !p.back() || p.page != Page::None {
            bits |= BIT_BACK;
        }
        p.open_row(0);
        p.tap(&mut Settings::new(), (40, BACK_TOP + 10));
        if p.page != Page::None {
            bits |= BIT_BACK;
        }
    }

    // bit2/bit3/bit4: Wi-Fi off -> on -> pick a network -> scan resolves.
    {
        let screen = screen_small();
        let mut p = SettingsPages::new();
        let mut s = Settings::new();
        p.open_row(0);
        s.wifi = false;
        p.draw(&screen, &mut s);
        let by = SettingsPages::row_y(1);
        p.tap(&mut s, (120, by + 20));
        if !s.wifi {
            bits |= BIT_WIFI_OFF;
        }
        p.draw(&screen, &mut s);
        let guest_y = SettingsPages::row_y(1);
        p.tap(&mut s, (120, guest_y + 20));
        if s.wifi_name() != &b"KimiOS-Guest"[..] {
            bits |= BIT_NET_SWITCH;
        }
        let mut reload = Settings::new();
        reload.load();
        if reload.wifi_name() != &b"KimiOS-Guest"[..] {
            bits |= BIT_NET_SWITCH;
        }
        let scan_y = SettingsPages::row_y(NETS.len());
        p.tap(&mut s, (120, scan_y + 20));
        let before = p.scan_round;
        k::sleep_ms(SCAN_MS + 150);
        p.poll(&mut s);
        if p.scanning || p.scan_round == before {
            bits |= BIT_SCAN;
        }
    }

    // bit5: Bluetooth on, then "Pair new device" resolves into a second row.
    {
        let screen = screen_small();
        let mut p = SettingsPages::new();
        let mut s = Settings::new();
        p.open_row(1);
        p.draw(&screen, &mut s);
        let by = SettingsPages::row_y(1);
        p.tap(&mut s, (120, by + 20));
        if !s.bluetooth {
            bits |= BIT_PAIR;
        }
        p.draw(&screen, &mut s);
        let py = SettingsPages::row_y(2);
        p.tap(&mut s, (120, py + 20));
        let before = p.pair_round;
        k::sleep_ms(PAIR_MS + 200);
        p.poll(&mut s);
        if p.pairing || p.pair_round == before || !p.extra_paired {
            bits |= BIT_PAIR;
        }
    }

    // bit6/bit7: display writes dark, brightness and font and persists them.
    {
        let screen = screen_small();
        let mut p = SettingsPages::new();
        let mut s = Settings::new();
        p.open_row(2);
        p.draw(&screen, &mut s);
        let dark = s.dark;
        p.tap(&mut s, (430, SettingsPages::row_y(0) + 40));
        if s.dark == dark {
            bits |= BIT_BRIGHTNESS;
        }
        let by = SettingsPages::row_y(1);
        p.tap(&mut s, (240, by + 70));
        if !(40..=60).contains(&s.brightness) {
            bits |= BIT_BRIGHTNESS;
        }
        let fy = SettingsPages::row_y(2);
        let seg_w = (480 - 2 * MARGIN - 48) / 3;
        p.tap(&mut s, (MARGIN + 24 + 2 * seg_w + 20, fy + 70));
        if s.font != FONT_LARGE {
            bits |= BIT_FONT;
        }
        let mut reload = Settings::new();
        reload.load();
        if reload.font != FONT_LARGE || !(40..=60).contains(&reload.brightness) {
            bits |= BIT_FONT | BIT_BRIGHTNESS;
        }
    }

    // bit8: About paints with empty sysinfo.
    {
        let screen = screen_small();
        let mut p = SettingsPages::new();
        let mut s = Settings::new();
        p.open_row(3);
        p.poll(&mut s);
        p.draw(&screen, &mut s);
        let fb = unsafe { &*core::ptr::addr_of!(FB_SMALL) };
        let mut lit = 0usize;
        for &px in fb.iter() {
            if px != 0 {
                lit += 1;
            }
        }
        if lit == 0 {
            bits |= BIT_ABOUT;
        }
    }

    // bit9: all five seeded variants paint pixels.
    {
        let screen = screen_small();
        let fb = unsafe { &*core::ptr::addr_of!(FB_SMALL) };
        for variant in 0..5usize {
            for px in unsafe { &mut *core::ptr::addr_of_mut!(FB_SMALL) }.iter_mut() {
                *px = 0;
            }
            let mut p = SettingsPages::new();
            let mut s = Settings::new();
            match variant {
                0 => p.open_row(0),
                1 => {
                    p.open_row(0);
                    s.wifi = false;
                }
                2 => {
                    p.open_row(1);
                    s.bluetooth = true;
                }
                3 => p.open_row(2),
                _ => p.open_row(3),
            }
            p.draw(&screen, &mut s);
            let mut lit = 0usize;
            for &px in fb.iter() {
                if px != 0 {
                    lit += 1;
                }
            }
            if lit < 200 {
                bits |= BIT_RENDER;
            }
        }
    }

    // bit10/bit11: About reads the live sysinfo values, and falls back to the
    // neutral `Unavailable` text when the platform reports nothing.
    {
        let mut p = SettingsPages::new();
        let mut s = Settings::new();
        p.open_row(3);
        p.poll(&mut s);
        let mut b = [0u8; 56];
        if p.sys_ok {
            let n = about_storage_text(&p.sys, true, &mut b);
            if n == 0 || &b[..n] == b"Unavailable" || as_str(&b[..n]).is_none() {
                bits |= BIT_ABOUT_LIVE;
            }
            let n = about_battery_text(&p.sys, true, &mut b);
            if n == 0 || &b[..n] == b"Unavailable" {
                bits |= BIT_ABOUT_LIVE;
            }
        }
        let n = about_storage_text(&[0u64; 10], false, &mut b);
        if &b[..n] != b"Unavailable" {
            bits |= BIT_ABOUT_FALLBACK;
        }
        let n = about_battery_text(&[0u64; 10], false, &mut b);
        if &b[..n] != b"Unavailable" {
            bits |= BIT_ABOUT_FALLBACK;
        }
    }

    // bit12: the brightness slider pushes the value to the window exactly once per
    // change, never for an unchanged value, and re-asserts it when Display opens.
    {
        let mut p = SettingsPages::new();
        let mut s = Settings::new();
        s.brightness = 40;
        p.apply_brightness(&s);
        let first = p.bright_calls;
        p.apply_brightness(&s);
        if first != 1 || p.bright_calls != 1 {
            bits |= BIT_BRIGHTNESS_APPLY;
        }
        let screen = screen_small();
        let mut q = SettingsPages::new();
        q.open_row(2);
        q.draw(&screen, &mut s);
        if q.bright_calls != 1 {
            bits |= BIT_BRIGHTNESS_APPLY;
        }
        q.draw(&screen, &mut s);
        if q.bright_calls != 1 {
            bits |= BIT_BRIGHTNESS_APPLY;
        }
        let by = SettingsPages::row_y(1);
        q.tap(&mut s, (300, by + 70));
        if q.bright_calls != 2 {
            bits |= BIT_BRIGHTNESS_APPLY;
        }
        // The stored value survives a failed platform call (host has no 69).
        let mut reload = Settings::new();
        reload.load();
        if reload.brightness != s.brightness {
            bits |= BIT_BRIGHTNESS_APPLY;
        }
    }

    let _ = (FONT_SMALL, FONT_DEFAULT);
    bits
}

/// Render one seeded variant into a caller-owned 480x800 framebuffer.
///
/// `variant`: 0 Wi-Fi, 1 Wi-Fi off, 2 Bluetooth, 3 Display, 4 About.
/// Returns 0 on success, 1 when `cap` is smaller than 480*800.
#[no_mangle]
pub extern "C" fn kimi_test_settings_pages_render(out: *mut u32, cap: usize, variant: u64) -> u64 {
    if out.is_null() || cap < 480 * 800 {
        return 1;
    }
    let screen = Screen::new(out as u64, 480, 800, 480 * 4);
    let mut p = SettingsPages::new();
    let mut s = Settings::new();
    match variant {
        0 => p.open_row(0),
        1 => {
            p.open_row(0);
            s.wifi = false;
        }
        2 => {
            p.open_row(1);
            s.bluetooth = true;
        }
        3 => p.open_row(2),
        _ => p.open_row(3),
    }
    p.poll(&mut s);
    p.draw(&screen, &mut s);
    0
}

/// Write the three About values as `storage=<text>\nram=<text>\nbattery=<text>\n`
/// into `out`. `mode` 0 uses the live sysinfo values, `mode` 1 forces the
/// unavailable path. Returns the byte count (never panics on short buffers).
#[no_mangle]
pub extern "C" fn kimi_test_settings_about(out: *mut u8, cap: usize, mode: u64) -> usize {
    if out.is_null() {
        return 0;
    }
    let buf = unsafe { core::slice::from_raw_parts_mut(out, cap) };
    let (sys, ok) = if mode == 1 {
        ([0u64; 10], false)
    } else {
        match k::sysinfo() {
            Some(s) => (s, true),
            None => ([0u64; 10], false),
        }
    };
    let mut m = 0usize;
    let mut t = [0u8; 56];
    m = push(buf, m, b"storage=");
    let n = about_storage_text(&sys, ok, &mut t);
    m = push(buf, m, &t[..n]);
    m = push(buf, m, b"\nram=");
    let n = about_ram_text(&sys, ok, &mut t);
    m = push(buf, m, &t[..n]);
    m = push(buf, m, b"\nbattery=");
    let n = about_battery_text(&sys, ok, &mut t);
    m = push(buf, m, &t[..n]);
    m = push(buf, m, b"\n");
    m
}
