//! A real weather app: live Open-Meteo data, no API key, no browser.
//!
//! `https://api.open-meteo.com/v1/forecast` returns a few hundred bytes of
//! JSON for the current conditions plus a five-day outlook, so the whole
//! document fits in one static buffer and is parsed by a byte scanner instead
//! of a JSON crate (this crate is `#![no_std]` with no allocator).
//!
//! ## Requests
//!
//! One request at a time, into `/disk/tmp/weather.json`, on the first free
//! fetch slot in the order 1, 2, 0 — the browser prefers 0..=2 and Maps
//! prefers 3, so starting at 1 keeps out of both their way and only borrows
//! 2 or 0 when those are idle. A slot counts as free unless its transfer is
//! *running*: the host never resets a slot's state after it finishes, so
//! "state == 0" would make a slot usable exactly once.
//!
//! Refresh policy: at most one request per 10 minutes, and after a hard
//! failure no retry for 5 minutes. Both use `k::uptime_ms()`, so a device that
//! slept for an hour refreshes on the next poll instead of waiting for a timer
//! that never ran.
//!
//! ## Location
//!
//! `crate::apps::map_location_x7()` is the shared one-shot fix (1e-7 degrees,
//! the unit `maps.rs` works in). Without a fix the request uses the same seed
//! Maps opens with — central London — and the UI says so instead of printing
//! coordinates it does not have.
//!
//! ## Drawing
//!
//! One vertical gradient per condition (clear / partly / overcast / rain /
//! snow / storm / fog, each with a night variant), a hero temperature, three
//! stat chips and five forecast rows. Glyphs are drawn with `circle`/`line`/
//! `round_rect` except the sun-behind-cloud case, which reuses
//! [`crate::icons::Icon::Weather`] so the app and the launcher tile show the
//! same shape.

#![allow(static_mut_refs)]

use libkimi as k;

use crate::draw::Screen;
use crate::icons::{self, Icon};

/// Where the JSON lands. `/disk/tmp` is created on demand.
const FILE: &str = "/disk/tmp/weather.json";
/// Slot preference: the browser uses 0..=2, Maps uses 3, so start at 1.
const SLOTS: [u64; 3] = [1, 2, 0];
/// Frames to wait for a transfer before calling it a failure.
const DL_PATIENCE: u16 = 400;
/// One refresh per ten minutes.
const REFRESH_MS: u64 = 10 * 60 * 1000;
/// After a hard failure, leave the network alone for five minutes.
const RETRY_MS: u64 = 5 * 60 * 1000;
/// Forecast rows.
pub const DAYS: usize = 5;
/// A five-day response with units blocks is ~1.5 KiB; 8 KiB is generous.
const JSON_CAP: usize = 8 * 1024;
/// Maps' default centre (London) in 1e-7 degrees, used when there is no fix.
const SEED_LAT7: i64 = 515_074_000;
const SEED_LON7: i64 = -1_278_000;

const WDAY: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// One forecast day, already reduced to display units.
#[derive(Clone, Copy)]
struct Day {
    /// WMO weather code (0..=99 in practice).
    code: u8,
    /// Degrees C, tenths.
    max10: i32,
    min10: i32,
    /// 0 = Sunday.
    weekday: u8,
    /// False when the response had no `time` entry for this row.
    named: bool,
}

impl Day {
    const EMPTY: Day = Day {
        code: 255,
        max10: 0,
        min10: 0,
        weekday: 0,
        named: false,
    };
}

/// The gradient family a WMO code falls into. Total over `u8`: anything that
/// is not a known code is treated as overcast, which is both the most common
/// neutral case and the one that stays legible under white text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sky {
    Clear,
    Partly,
    Cloud,
    Fog,
    Rain,
    Snow,
    Storm,
}

impl Sky {
    fn of(code: u8) -> Sky {
        match code {
            0 => Sky::Clear,
            1 | 2 => Sky::Partly,
            3 => Sky::Cloud,
            45 | 48 => Sky::Fog,
            51..=57 | 61..=67 | 80..=82 => Sky::Rain,
            71..=77 | 85 | 86 => Sky::Snow,
            95..=99 => Sky::Storm,
            _ => Sky::Cloud,
        }
    }

    /// Index into the palette table; the probe checks it is always in range.
    fn index(self) -> usize {
        match self {
            Sky::Clear => 0,
            Sky::Partly => 1,
            Sky::Cloud => 2,
            Sky::Fog => 3,
            Sky::Rain => 4,
            Sky::Snow => 5,
            Sky::Storm => 6,
        }
    }
}

/// The three colours a screenful needs.
struct Skin {
    top: u32,
    bottom: u32,
    ink: u32,
    dim: u32,
    /// True when the background is pale enough to need dark text.
    pale: bool,
}

/// `[day, night]` for each sky.
const SKINS: [[Skin; 2]; 7] = [
    // Clear: warm blue by day, deep indigo at night.
    [
        Skin { top: 0x0016_4a86, bottom: 0x0058_9fc8, ink: 0x00f7_fbff, dim: 0x00c2_dcf2, pale: false },
        Skin { top: 0x0008_0c24, bottom: 0x0016_1f4a, ink: 0x00ee_f2ff, dim: 0x00a8_b0d8, pale: false },
    ],
    // Partly cloudy: a softer blue.
    [
        Skin { top: 0x001b_4468, bottom: 0x004c_7f9e, ink: 0x00f6_faff, dim: 0x00bf_d4e4, pale: false },
        Skin { top: 0x0009_0d20, bottom: 0x0019_2140, ink: 0x00ec_f1ff, dim: 0x00a6_aecf, pale: false },
    ],
    // Overcast: neutral slate.
    [
        Skin { top: 0x0022_282f, bottom: 0x0042_4c58, ink: 0x00f2_f6fa, dim: 0x00b6_c2ce, pale: false },
        Skin { top: 0x000b_0e13, bottom: 0x001b_222b, ink: 0x00ed_f2f8, dim: 0x00a3_afbd, pale: false },
    ],
    // Fog: flat grey.
    [
        Skin { top: 0x002a_2d31, bottom: 0x0050_565c, ink: 0x00f4_f6f8, dim: 0x00c0_c6cc, pale: false },
        Skin { top: 0x000e_1013, bottom: 0x0020_2429, ink: 0x00ee_f1f4, dim: 0x00a8_afb6, pale: false },
    ],
    // Rain: grey-blue, darker than overcast.
    [
        Skin { top: 0x0018_2630, bottom: 0x0034_4a5c, ink: 0x00f2_f8ff, dim: 0x00b2_c8da, pale: false },
        Skin { top: 0x0007_0d13, bottom: 0x0014_1f2a, ink: 0x00eb_f3fc, dim: 0x009c_b0c4, pale: false },
    ],
    // Snow: pale, so the ink flips to near-black.
    [
        Skin { top: 0x005f_7488, bottom: 0x00a8_bccc, ink: 0x000a_1218, dim: 0x0028_3844, pale: true },
        Skin { top: 0x0011_1824, bottom: 0x0028_3446, ink: 0x00f0_f6ff, dim: 0x00a6_b6cc, pale: false },
    ],
    // Storm: near-black violet.
    [
        Skin { top: 0x0014_1524, bottom: 0x002c_2a44, ink: 0x00f4_f2ff, dim: 0x00b8_b4d4, pale: false },
        Skin { top: 0x0006_0610, bottom: 0x0012_1122, ink: 0x00ee_ecff, dim: 0x00a2_9ec4, pale: false },
    ],
];

/// What a parsed response turns into.
struct Parsed {
    temp10: i32,
    feels10: i32,
    humidity: i32,
    wind10: i32,
    code: u8,
    night: bool,
    days: [Day; DAYS],
    day_count: usize,
}

impl Parsed {
    const EMPTY: Parsed = Parsed {
        temp10: 0,
        feels10: 0,
        humidity: -1,
        wind10: -1,
        code: 255,
        night: false,
        days: [Day::EMPTY; DAYS],
        day_count: 0,
    };
}

/// The app. Self-contained: the shell only calls `poll`, `draw` and `busy`.
pub struct WeatherApp {
    temp10: i32,
    feels10: i32,
    humidity: i32,
    wind10: i32,
    code: u8,
    night: bool,
    valid: bool,
    days: [Day; DAYS],
    day_count: usize,

    lat7: i64,
    lon7: i64,
    has_fix: bool,

    /// A transfer is in flight.
    fetching: bool,
    slot: u64,
    waited: u16,
    /// `uptime_ms` of the last good parse (0 = never).
    last_ok: u64,
    /// `uptime_ms` of the last hard failure (0 = no failure yet).
    last_fail: u64,
    /// The most recent attempt failed, so the UI can say so.
    failed: bool,
    /// Set while the state changed since the last draw, so `poll` can ask the
    /// shell for a repaint.
    dirty: bool,

    /// A tap asked for a refresh, so the 10-minute timer must not swallow it.
    force: bool,
    /// Wall-clock hour/minute of the last good parse, for the header label.
    hh: u8,
    mm: u8,
    clocked: bool,
}

/// Area of the last `draw` call, and the refresh pill inside it.
///
/// `draw` takes `&self` (the shell calls it with a shared borrow while it keeps
/// the mutable one for `poll`), so the hit rectangle cannot live on the struct.
/// A single app instance exists at a time, which makes module state enough.
static mut LAST_AREA: (i64, i64, i64, i64) = (0, 0, 0, 0);
static mut REFRESH_RECT: (i64, i64, i64, i64) = (0, 0, 0, 0);

fn inside(p: (i64, i64), r: (i64, i64, i64, i64)) -> bool {
    r.2 > 0 && p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3
}

impl WeatherApp {
    pub fn new() -> Self {
        WeatherApp {
            temp10: 0,
            feels10: 0,
            humidity: -1,
            wind10: -1,
            code: 255,
            night: false,
            valid: false,
            days: [Day::EMPTY; DAYS],
            day_count: 0,
            lat7: SEED_LAT7,
            lon7: SEED_LON7,
            has_fix: false,
            fetching: false,
            slot: 0,
            waited: 0,
            last_ok: 0,
            last_fail: 0,
            failed: false,
            dirty: true,
            force: false,
            hh: 0,
            mm: 0,
            clocked: false,
        }
    }

    /// True while a transfer is in flight, i.e. the shell should keep ticking.
    pub fn busy(&self) -> bool {
        self.fetching
    }

    /// Handle a tap. Returns true when the tap landed on something.
    ///
    /// The only control is the refresh pill in the header, and it is hit-tested
    /// against the rectangle the last `draw` recorded, so a tap on the forecast
    /// rows is not mistaken for it after the layout changes.
    pub fn tap(&mut self, point: (i64, i64)) -> bool {
        let rect = unsafe { REFRESH_RECT };
        if !inside(point, rect) || self.fetching {
            return false;
        }
        // A tap means "now", so clear the backoff and the refresh timer.
        self.force = true;
        self.last_fail = 0;
        self.failed = false;
        self.dirty = true;
        true
    }

    /// True once a forecast has been parsed, so the shell can show a value.
    pub fn has_data(&self) -> bool {
        self.valid
    }

    /// Current temperature in whole degrees (rounded half away from zero).
    pub fn temp_degrees(&self) -> i64 {
        round10(self.temp10 as i64) / 10
    }

    /// Short condition word for the home-screen widget (<= 12 characters).
    pub fn condition_label(&self) -> &'static str {
        short_condition(self.code)
    }

    /// Write the `HH:MM` of the last successful reading, or nothing when there
    /// is no reading yet (the caller prints its own "--").
    pub fn updated_label(&self, buf: &mut [u8; 8]) -> usize {
        if !self.valid || !self.clocked {
            return 0;
        }
        buf[0] = b'0' + (self.hh / 10) % 10;
        buf[1] = b'0' + self.hh % 10;
        buf[2] = b':';
        buf[3] = b'0' + (self.mm / 10) % 10;
        buf[4] = b'0' + self.mm % 10;
        5
    }

    /// Advance the state machine. Returns true when the shell should repaint.
    ///
    /// Called once per frame while the app is open; it does at most one
    /// `fetch_async_slot` start or one completion per call and never blocks.
    pub fn poll(&mut self) -> bool {
        if self.fetching {
            return self.step();
        }
        let now = k::uptime_ms();
        if self.valid && !self.force && now.saturating_sub(self.last_ok) < REFRESH_MS {
            return take(&mut self.dirty);
        }
        // A hard failure parks the network for five minutes. `last_fail == 0`
        // means "no failure yet", not "failed at uptime 0".
        if self.last_fail != 0 && now.saturating_sub(self.last_fail) < RETRY_MS {
            return take(&mut self.dirty);
        }
        self.start(now);
        take(&mut self.dirty)
    }

    fn start(&mut self, now: u64) {
        let _ = k::mkdir("/disk/tmp");
        // Re-read the fix on every attempt: the app can be opened before the
        // location provider has a fix, and the next poll should pick it up
        // without a restart.
        match crate::apps::map_location_x7() {
            Some((lat, lon)) => {
                self.lat7 = lat;
                self.lon7 = lon;
                self.has_fix = true;
            }
            None => {
                self.lat7 = SEED_LAT7;
                self.lon7 = SEED_LON7;
                self.has_fix = false;
            }
        }

        let mut url = [0u8; 320];
        let mut n = 0usize;
        push(&mut url, &mut n, b"https://api.open-meteo.com/v1/forecast?latitude=");
        push(&mut url, &mut n, coord_text(self.lat7, true).as_bytes());
        push(&mut url, &mut n, b"&longitude=");
        push(&mut url, &mut n, coord_text(self.lon7, false).as_bytes());
        push(
            &mut url,
            &mut n,
            b"&current=temperature_2m,relative_humidity_2m,apparent_temperature,weather_code,wind_speed_10m",
        );
        push(
            &mut url,
            &mut n,
            b"&daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=5",
        );
        let target = match core::str::from_utf8(&url[..n]) {
            Ok(s) => s,
            Err(_) => return,
        };

        for slot in SLOTS {
            let mut progress = [0u64; 3];
            let known = k::fetch_progress_slot(slot, &mut progress);
            if known && progress[2] == 1 {
                // Someone else is using it right now.
                continue;
            }
            if k::fetch_async_slot(target, FILE, "", "", slot) {
                self.fetching = true;
                self.slot = slot;
                self.waited = 0;
                self.failed = false;
                self.force = false;
                self.last_ok = now;
                self.dirty = true;
                return;
            }
        }
        // Every slot busy (or the fetch syscall refused): treat it as a hard
        // failure so the app does not spin on the network every frame.
        self.fail(now);
    }

    fn step(&mut self) -> bool {
        let mut progress = [0u64; 3];
        let known = k::fetch_progress_slot(self.slot, &mut progress);
        self.waited = self.waited.saturating_add(1);
        let done = known && progress[2] == 2;
        let failed = (known && progress[2] == 3) || self.waited > DL_PATIENCE;
        if !done && !failed {
            return false;
        }
        self.fetching = false;
        let now = k::uptime_ms();
        if !done {
            self.fail(now);
            return take(&mut self.dirty);
        }
        let mut buffer = [0u8; JSON_CAP];
        let got = read_file(FILE, &mut buffer);
        let _ = k::unlink(FILE);
        match parse(&buffer[..got]) {
            Some(parsed) => {
                self.apply(&parsed);
                self.valid = true;
                self.failed = false;
                self.last_ok = now;
                self.stamp_clock();
                self.dirty = true;
            }
            None => {
                // A parse failure is not retried sooner than a network failure:
                // a 404 page or a captive-portal interstitial would otherwise
                // hammer the API every frame.
                self.fail(now);
            }
        }
        take(&mut self.dirty)
    }

    fn fail(&mut self, now: u64) {
        self.fetching = false;
        self.failed = true;
        self.last_fail = now.max(1);
        self.dirty = true;
    }

    fn apply(&mut self, p: &Parsed) {
        self.temp10 = p.temp10;
        self.feels10 = p.feels10;
        self.humidity = p.humidity;
        self.wind10 = p.wind10;
        self.code = p.code;
        self.night = p.night;
        self.days = p.days;
        self.day_count = p.day_count.min(DAYS);
    }

    /// Record the wall clock of a good reading for the header label.
    ///
    /// `last_ok` is uptime, which is not a time of day; the shell prints
    /// "updated HH:MM", so the hour and minute come from the clock syscall and
    /// simply stay blank when the device has no wall clock yet.
    fn stamp_clock(&mut self) {
        if let Some(t) = k::local_time() {
            self.hh = (t[4] % 24) as u8;
            self.mm = (t[5] % 60) as u8;
            self.clocked = true;
        }
    }

    // ----------------------------------------------------------------- draw

    /// Paint the app into `area` (x, y, w, h in logical pixels).
    pub fn draw(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        if aw < 80 || ah < 120 {
            unsafe {
                REFRESH_RECT = (0, 0, 0, 0);
            }
            return;
        }
        unsafe {
            LAST_AREA = area;
        }
        let sky = Sky::of(self.code);
        let skin = &SKINS[sky.index()][if self.night { 1 } else { 0 }];
        screen.gradient(ax, ay, aw, ah, skin.top, skin.bottom);
        let pad = 18;

        // Hint line: location state, or that a refresh is running. One line
        // of small text, so a missing fix is explained instead of printed as
        // coordinates the app does not have.
        let hint = if !self.valid && self.failed {
            "No data - retrying later"
        } else if !self.valid {
            "Fetching weather..."
        } else if !self.has_fix {
            "Location unavailable - using a default city"
        } else if self.fetching {
            "Updating..."
        } else {
            ""
        };
        if !hint.is_empty() {
            screen.text(ax + pad, ay + 8, hint, 1, skin.dim);
        }

        // Refresh pill, top right of the header. The only control the app has;
        // `tap` hit-tests exactly this rectangle as recorded here.
        let pill_w = 74;
        let pill_h = 22;
        let pill = (ax + aw - pad - pill_w, ay + 6, pill_w, pill_h);
        unsafe {
            REFRESH_RECT = pill;
        }
        chip(screen, pill.0, pill.1, pill.2, pill.3, skin);
        let label = if self.fetching { "WAIT" } else { "REFRESH" };
        screen.text_centered(pill.0 + pill.2 / 2, pill.1 + 7, label, 1, skin.ink);

        // Hero: the temperature at scale 6 (crisp from ~20 px up), the degree
        // mark as geometry because the atlas has no such glyph, then the unit.
        let hero_y = ay + 26;
        let mut hero_buf = [0u8; 12];
        let drawn = if self.valid {
            let text = format_deg(self.temp10, &mut hero_buf);
            screen.text(ax + pad, hero_y, text, 6, skin.ink)
        } else {
            screen.text(ax + pad, hero_y, "--", 6, skin.dim)
        };
        let mark_x = ax + pad + drawn + 6;
        screen.ring(mark_x + 5, hero_y + 12, 5, 2, skin.ink);
        screen.text(mark_x + 16, hero_y + 30, "C", 2, skin.dim);

        // Condition, and the big glyph on the right of the hero.
        let cond = if self.valid { condition_text(self.code) } else { "" };
        if !cond.is_empty() {
            screen.text(ax + pad, hero_y + 76, cond, 2, skin.ink);
        }
        let glyph_r = 34;
        let (gx, gy) = (ax + aw - pad - glyph_r, hero_y + 40);
        if self.night && sky == Sky::Clear {
            moon(screen, gx, gy, glyph_r, skin.ink, skin.top, skin.bottom, ay, ah);
        } else {
            glyph(screen, sky, gx, gy, glyph_r, skin.ink);
        }

        // Three stat chips.
        let chips_y = hero_y + 116;
        let gap = 8;
        let chip_w = (aw - 2 * pad - 2 * gap) / 3;
        let chip_h = 56;
        let mut vals = [[0u8; 16]; 3];
        let mut lens = [0usize; 3];
        if self.valid {
            push(&mut vals[0], &mut lens[0], format_deg(self.feels10, &mut [0u8; 12]).as_bytes());
            push(&mut vals[1], &mut lens[1], int_text(self.humidity.max(0) as i64, &mut [0u8; 12]).as_bytes());
            push(&mut vals[1], &mut lens[1], b"%");
            push(&mut vals[2], &mut lens[2], tenths_text(self.wind10, &mut [0u8; 12]).as_bytes());
        }
        let labels = ["FEELS", "HUMIDITY", "WIND"];
        let mut i = 0;
        while i < 3 {
            let x = ax + pad + (chip_w + gap) * i as i64;
            chip(screen, x, chips_y, chip_w, chip_h, skin);
            screen.text(x + 10, chips_y + 8, labels[i], 1, skin.dim);
            let value = core::str::from_utf8(&vals[i][..lens[i]]).unwrap_or("--");
            screen.text(x + 10, chips_y + 24, value, 2, skin.ink);
            i += 1;
        }
        if self.valid {
            // The wind chip carries its unit in a lighter tone so the number
            // stays the loudest thing on the chip.
            let x = ax + pad + (chip_w + gap) * 2;
            let w = Screen::text_width(
                core::str::from_utf8(&vals[2][..lens[2]]).unwrap_or("--"),
                2,
            );
            // "km/h" with the slash drawn as geometry: the atlas has no '/'
            // (printing it silently dropped the character and produced "kmh").
            let ux = x + 10 + w + 5;
            let uw = screen.text(ux, chips_y + 30, "km", 1, skin.dim);
            screen.line(ux + uw + 1, chips_y + 39, ux + uw + 5, chips_y + 29, 1, skin.dim);
            screen.text(ux + uw + 7, chips_y + 30, "h", 1, skin.dim);
        }

        // Five forecast rows.
        let rows_y = chips_y + chip_h + 14;
        let row_h = 44;
        let mut row = 0;
        while row < DAYS {
            let y = rows_y + row_h * row as i64;
            if y + row_h > ay + ah {
                break;
            }
            if row > 0 {
                screen.fill(ax + pad, y - 5, aw - 2 * pad, 1, mix(skin.bottom, skin.ink, 26));
            }
            let day = self.days[row];
            let mut hi_buf = [0u8; 12];
            let mut lo_buf = [0u8; 12];
            let name = if !day.named {
                "--"
            } else if row == 0 {
                "Today"
            } else {
                WDAY[(day.weekday % 7) as usize]
            };
            screen.text(ax + pad, y + 8, name, 2, skin.ink);
            let small = 15;
            let gx = ax + pad + 104;
            if day.named {
                glyph(screen, Sky::of(day.code), gx + small, y + row_h / 2 - 4, small, skin.ink);
            }
            let hi = if day.named {
                format_deg(day.max10, &mut hi_buf)
            } else {
                "--"
            };
            let lo = if day.named {
                format_deg(day.min10, &mut lo_buf)
            } else {
                "--"
            };
            let hi_w = Screen::text_width(hi, 2);
            let lo_w = Screen::text_width(lo, 2);
            let right = ax + aw - pad;
            screen.text(right - lo_w, y + 8, lo, 2, skin.dim);
            screen.text(right - lo_w - hi_w - 12, y + 8, hi, 2, skin.ink);
            row += 1;
        }

        // Freshness, bottom-right, when there is something to say.
        if self.valid && !self.fetching {
            screen.text(ax + pad, ay + ah - 18, "Open-Meteo", 1, skin.dim);
        }
    }
}

/// `Option`-free "swap and clear" so `poll` can build its return value without
/// borrowing `self` twice.
fn take(flag: &mut bool) -> bool {
    let v = *flag;
    *flag = false;
    v
}

fn chip(screen: &Screen, x: i64, y: i64, w: i64, h: i64, skin: &Skin) {
    let fill = if skin.pale { 0x00ff_ffff } else { 0x0000_0000 };
    let alpha: u32 = if skin.pale { 70 } else { 48 };
    screen.round_rect_blend(x, y, w, h, 12, fill, alpha);
}

// ------------------------------------------------------------------ glyphs

/// Draw a condition glyph centred on (cx, cy) with radius `r`.
///
/// Everything is geometry: there is no icon atlas for these and a bitmap set
/// would cost more flash than the shapes do. The sun-behind-cloud case is the
/// one exception — it is exactly [`Icon::Weather`], so the launcher tile and
/// the app agree.
fn glyph(screen: &Screen, sky: Sky, cx: i64, cy: i64, r: i64, ink: u32) {
    let t = (r / 8).max(2);
    match sky {
        Sky::Clear => {
            screen.circle(cx, cy, r * 55 / 100, ink);
            let mut k = 0;
            while k < 8 {
                let (dx, dy) = RAYS[k];
                // RAYS is in tenths of `r`: 10 == one full radius.
                screen.line(
                    cx + dx * r * 8 / 100,
                    cy + dy * r * 8 / 100,
                    cx + dx * r / 10,
                    cy + dy * r / 10,
                    t,
                    ink,
                );
                k += 1;
            }
        }
        Sky::Partly => {
            let size = r * 2;
            icons::draw(screen, Icon::Weather, cx - r, cy - r, size, ink);
        }
        Sky::Cloud => cloud(screen, cx, cy, r, ink),
        Sky::Fog => {
            cloud(screen, cx, cy - r / 3, r * 80 / 100, ink);
            let mut i = 0;
            while i < 3 {
                let y = cy + r / 2 + i * (t + 2);
                let half = r - i * r / 5;
                screen.line(cx - half, y, cx + half, y, t, ink);
                i += 1;
            }
        }
        Sky::Rain => {
            cloud(screen, cx, cy - r / 3, r * 85 / 100, ink);
            let mut i = 0;
            while i < 3 {
                let x = cx - r * 45 / 100 + i * r * 45 / 100;
                let y = cy + r * 45 / 100;
                screen.line(x, y, x - r * 12 / 100, y + r * 35 / 100, t, ink);
                i += 1;
            }
        }
        Sky::Snow => {
            cloud(screen, cx, cy - r / 3, r * 85 / 100, ink);
            let mut i = 0;
            while i < 3 {
                let x = cx - r * 45 / 100 + i * r * 45 / 100;
                let y = cy + r * 55 / 100 + (i % 2) * (r / 8);
                if r >= 24 {
                    // Big enough for a six-point flake; three crossing
                    // strokes instead of a plus sign, which reads as maths.
                    let k = (r * 9 / 100).max(t);
                    screen.line(x - k, y, x + k, y, t, ink);
                    screen.line(x - k / 2, y - k * 9 / 10, x + k / 2, y + k * 9 / 10, t, ink);
                    screen.line(x - k / 2, y + k * 9 / 10, x + k / 2, y - k * 9 / 10, t, ink);
                } else {
                    // At 15 px a flake is a couple of pixels: dots are the
                    // only shape that survives, and they still read as snow
                    // next to the slanted rain strokes.
                    screen.circle(x, y, (r * 11 / 100).max(2), ink);
                }
                i += 1;
            }
        }
        Sky::Storm => {
            cloud(screen, cx, cy - r / 2, r * 90 / 100, ink);
            screen.line(
                cx + r * 15 / 100,
                cy + r * 10 / 100,
                cx - r * 15 / 100,
                cy + r * 55 / 100,
                t,
                ink,
            );
            screen.line(
                cx - r * 15 / 100,
                cy + r * 55 / 100,
                cx + r * 20 / 100,
                cy + r * 50 / 100,
                t,
                ink,
            );
            screen.line(
                cx + r * 20 / 100,
                cy + r * 50 / 100,
                cx - r * 10 / 100,
                cy + r,
                t,
                ink,
            );
        }
    }
}

/// A crescent moon for a clear night: a disc with a bite of the *sky* taken
/// out of it, plus two small stars. The bite is painted with the gradient
/// colour sampled at the moon's own row, which is exact enough at this radius
/// and avoids needing an alpha channel.
fn moon(
    screen: &Screen,
    cx: i64,
    cy: i64,
    r: i64,
    ink: u32,
    top: u32,
    bottom: u32,
    ay: i64,
    ah: i64,
) {
    let t = ((cy - ay) * 100 / ah.max(1)).clamp(0, 100);
    let sky = mix(top, bottom, t);
    screen.circle(cx, cy, r * 58 / 100, ink);
    screen.circle(cx + r * 34 / 100, cy - r * 22 / 100, r * 50 / 100, sky);
    screen.circle(cx - r * 62 / 100, cy - r * 52 / 100, (r * 9 / 100).max(2), ink);
    screen.circle(cx - r * 34 / 100, cy + r * 60 / 100, (r * 6 / 100).max(1), ink);
}

/// A cloud: three overlapping discs on a rounded base.
fn cloud(screen: &Screen, cx: i64, cy: i64, r: i64, ink: u32) {
    screen.circle(cx - r * 45 / 100, cy + r * 8 / 100, r * 32 / 100, ink);
    screen.circle(cx, cy - r * 12 / 100, r * 44 / 100, ink);
    screen.circle(cx + r * 42 / 100, cy + r * 6 / 100, r * 30 / 100, ink);
    screen.round_rect(
        cx - r * 76 / 100,
        cy + r * 4 / 100,
        r * 152 / 100,
        r * 36 / 100,
        r * 18 / 100,
        ink,
    );
}

/// Unit-circle ray directions at 45° steps, in tenths (no libm here either).
const RAYS: [(i64, i64); 8] = [
    (10, 0),
    (7, 7),
    (0, 10),
    (-7, 7),
    (-10, 0),
    (-7, -7),
    (0, -10),
    (7, -7),
];

// ---------------------------------------------------------------- formatting

/// Whole degrees, rounded half away from zero. A negative temperature must
/// keep exactly one minus sign: the bug this guards against prints "--5".
fn format_deg(x10: i32, buf: &mut [u8; 12]) -> &str {
    int_text(round10(x10 as i64), buf)
}

/// One decimal (wind speed), e.g. `5.4`.
fn tenths_text(x10: i32, buf: &mut [u8; 12]) -> &str {
    let v = x10 as i64;
    let neg = v < 0;
    let m = v.unsigned_abs();
    let mut at = 0usize;
    if neg && buf.len() > 3 {
        buf[at] = b'-';
        at += 1;
    }
    let whole = m / 10;
    let frac = (m % 10) as u8;
    let mut digits = [0u8; 12];
    let mut n = 0usize;
    let mut w = whole;
    loop {
        digits[n] = b'0' + (w % 10) as u8;
        w /= 10;
        n += 1;
        if w == 0 || n == digits.len() {
            break;
        }
    }
    while n > 0 && at + 2 <= buf.len() {
        n -= 1;
        buf[at] = digits[n];
        at += 1;
    }
    if at + 2 < buf.len() {
        buf[at] = b'.';
        buf[at + 1] = b'0' + frac;
        at += 2;
    }
    core::str::from_utf8(&buf[..at]).unwrap_or("0")
}

fn int_text(value: i64, buf: &mut [u8; 12]) -> &str {
    let mut at = 0usize;
    let mut m = value.unsigned_abs();
    if value < 0 && buf.len() > 2 {
        buf[at] = b'-';
        at += 1;
    }
    let mut digits = [0u8; 20];
    let mut n = 0usize;
    loop {
        digits[n] = b'0' + (m % 10) as u8;
        m /= 10;
        n += 1;
        if m == 0 || n == digits.len() {
            break;
        }
    }
    while n > 0 && at < buf.len() {
        n -= 1;
        buf[at] = digits[n];
        at += 1;
    }
    core::str::from_utf8(&buf[..at]).unwrap_or("0")
}

fn round10(v: i64) -> i64 {
    if v >= 0 {
        (v + 5) / 10
    } else {
        -((-v + 5) / 10)
    }
}

/// Coordinate as a decimal degrees string with one decimal: the API accepts
/// more digits, but two decimals are ~1 km and the URL stays short.
fn coord_text(x7: i64, _lat: bool) -> &'static str {
    // Two static buffers, one per axis, so a single URL can hold both.
    static mut BUF: [[u8; 16]; 2] = [[0; 16]; 2];
    let which = if _lat { 0 } else { 1 };
    let buf = unsafe { &mut BUF[which] };
    let neg = x7 < 0;
    let mut v = x7.unsigned_abs() / 100_000; // 1e-7 -> 1e-2
    let mut at = 0usize;
    if neg {
        buf[at] = b'-';
        at += 1;
    }
    let frac = (v % 100) as u8;
    v /= 100;
    let mut digits = [0u8; 12];
    let mut n = 0usize;
    loop {
        digits[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
        if v == 0 || n == digits.len() {
            break;
        }
    }
    while n > 0 {
        n -= 1;
        buf[at] = digits[n];
        at += 1;
    }
    buf[at] = b'.';
    buf[at + 1] = b'0' + frac / 10;
    buf[at + 2] = b'0' + frac % 10;
    at += 3;
    core::str::from_utf8(&buf[..at]).unwrap_or("0")
}

fn condition_text(code: u8) -> &'static str {
    match code {
        0 => "Clear sky",
        1 => "Mainly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 | 48 => "Fog",
        51 | 53 | 55 => "Drizzle",
        56 | 57 => "Freezing drizzle",
        61 | 63 | 65 => "Rain",
        66 | 67 => "Freezing rain",
        71 | 73 | 75 => "Snowfall",
        77 => "Snow grains",
        80 | 81 | 82 => "Rain showers",
        85 | 86 => "Snow showers",
        95 => "Thunderstorm",
        96 | 99 => "Thunderstorm with hail",
        _ => "Unknown",
    }
}

/// Short condition word for the home widget's right column.
///
/// The widget is ~12 characters wide, so the forecast phrasing is shortened to
/// the nouns a glance needs ("Partly" not "Partly cloudy").
fn short_condition(code: u8) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mostly clear",
        2 => "Partly",
        3 => "Overcast",
        45 | 48 => "Fog",
        51 | 53 | 55 => "Drizzle",
        56 | 57 => "Freezing",
        61 | 63 | 65 => "Rain",
        66 | 67 => "Ice rain",
        71 | 73 | 75 => "Snow",
        77 => "Snow grains",
        80 | 81 | 82 => "Showers",
        85 | 86 => "Snow showers",
        95 => "Thunderstorm",
        96 | 99 => "Storm hail",
        _ => "Unknown",
    }
}

// ------------------------------------------------------------------ parsing

fn push(buf: &mut [u8], at: &mut usize, bytes: &[u8]) {
    let mut i = 0;
    while i < bytes.len() && *at < buf.len() {
        buf[*at] = bytes[i];
        *at += 1;
        i += 1;
    }
}

fn read_file(path: &str, buf: &mut [u8]) -> usize {
    match k::open(path) {
        Some(h) => {
            let n = k::read_file(h, 0, buf);
            k::close(h);
            n.min(buf.len())
        }
        None => 0,
    }
}

fn find(buf: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= buf.len() {
        return None;
    }
    let mut i = from;
    while i + needle.len() <= buf.len() {
        if &buf[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn skip_ws(buf: &[u8], mut i: usize) -> usize {
    while i < buf.len() && matches!(buf[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

/// End of the value that starts at `i`: for objects and arrays, the matching
/// close bracket; for scalars, just past the token. Strings are skipped with
/// their escapes so a `}` inside a date or a name cannot end a block early.
fn skip_value(buf: &[u8], i: usize) -> usize {
    let i = skip_ws(buf, i);
    if i >= buf.len() {
        return i;
    }
    match buf[i] {
        b'{' | b'[' => {
            let close = if buf[i] == b'{' { b'}' } else { b']' };
            let mut depth = 0i32;
            let mut j = i;
            while j < buf.len() {
                match buf[j] {
                    b'"' => {
                        j += 1;
                        while j < buf.len() {
                            if buf[j] == b'\\' {
                                j += 2;
                                continue;
                            }
                            if buf[j] == b'"' {
                                break;
                            }
                            j += 1;
                        }
                    }
                    b'{' | b'[' => {
                        if buf[j] == buf[i] {
                            depth += 1;
                        }
                    }
                    _ if buf[j] == close => {
                        depth -= 1;
                        if depth == 0 {
                            return j + 1;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            buf.len()
        }
        b'"' => {
            let mut j = i + 1;
            while j < buf.len() {
                if buf[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if buf[j] == b'"' {
                    return j + 1;
                }
                j += 1;
            }
            buf.len()
        }
        _ => {
            let mut j = i;
            while j < buf.len() && !matches!(buf[j], b',' | b'}' | b']') {
                j += 1;
            }
            j
        }
    }
}

/// The `[start, end)` span *inside* the object or array stored under `key`.
fn container(buf: &[u8], key: &[u8]) -> Option<(usize, usize)> {
    let mut needle = [0u8; 40];
    if key.len() + 2 > needle.len() {
        return None;
    }
    needle[0] = b'"';
    needle[1..1 + key.len()].copy_from_slice(key);
    needle[1 + key.len()] = b'"';
    let mut from = 0usize;
    while let Some(hit) = find(buf, from, &needle[..key.len() + 2]) {
        let mut i = skip_ws(buf, hit + key.len() + 2);
        if i < buf.len() && buf[i] == b':' {
            i = skip_ws(buf, i + 1);
            if i < buf.len() && (buf[i] == b'{' || buf[i] == b'[') {
                let end = skip_value(buf, i);
                return Some((i + 1, end.saturating_sub(1)));
            }
        }
        from = hit + 1;
    }
    None
}

/// A number stored under `key`, in tenths, rounded half away from zero.
fn number_x10(buf: &[u8], key: &[u8]) -> Option<i32> {
    let mut from = 0usize;
    let mut needle = [0u8; 40];
    if key.len() + 2 > needle.len() {
        return None;
    }
    needle[0] = b'"';
    needle[1..1 + key.len()].copy_from_slice(key);
    needle[1 + key.len()] = b'"';
    let pat = &needle[..key.len() + 2];
    while let Some(hit) = find(buf, from, pat) {
        let mut i = skip_ws(buf, hit + pat.len());
        if i >= buf.len() || buf[i] != b':' {
            from = hit + 1;
            continue;
        }
        i = skip_ws(buf, i + 1);
        if let Some(v) = parse_number(buf, i) {
            return Some(v);
        }
        from = hit + 1;
    }
    None
}

/// Read one JSON number at `i` and return it in tenths.
fn parse_number(buf: &[u8], mut i: usize) -> Option<i32> {
    let neg = i < buf.len() && buf[i] == b'-';
    if neg {
        i += 1;
    }
    let start = i;
    let mut whole = 0i64;
    while i < buf.len() && buf[i].is_ascii_digit() {
        whole = whole.saturating_mul(10).saturating_add((buf[i] - b'0') as i64);
        i += 1;
    }
    if i == start {
        return None;
    }
    let mut frac = 0i64;
    let mut extra = 0i64;
    if i < buf.len() && buf[i] == b'.' {
        i += 1;
        let mut nd = 0;
        while i < buf.len() && buf[i].is_ascii_digit() {
            if nd == 0 {
                frac = (buf[i] - b'0') as i64;
            } else if nd == 1 {
                extra = (buf[i] - b'0') as i64;
            }
            nd += 1;
            i += 1;
        }
    }
    let mut v = whole.saturating_mul(10).saturating_add(frac);
    if extra >= 5 {
        v += 1;
    }
    if neg {
        v = -v;
    }
    Some(v.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}

/// Parse the numbers of an array under `key` into `out`, in order.
fn numbers_x10(buf: &[u8], key: &[u8], out: &mut [i32]) -> usize {
    let Some((start, end)) = container(buf, key) else {
        return 0;
    };
    let mut n = 0usize;
    let mut i = start;
    while i < end && n < out.len() {
        i = skip_ws(buf, i);
        if i >= end {
            break;
        }
        if buf[i] == b'[' || buf[i] == b'{' {
            // nested array: skip it
            i = skip_value(buf, i);
            continue;
        }
        if buf[i] == b',' || buf[i] == b']' {
            i += 1;
            continue;
        }
        match parse_number(buf, i) {
            Some(v) => {
                out[n] = v;
                n += 1;
                i = skip_value(buf, i);
            }
            None => break,
        }
    }
    n
}

/// Read the ISO dates of the `time` array and turn each into a weekday.
fn day_names(buf: &[u8], days: &mut [Day; DAYS]) -> usize {
    let Some((start, end)) = container(buf, b"time") else {
        return 0;
    };
    let mut n = 0usize;
    let mut i = start;
    while i < end && n < DAYS {
        i = skip_ws(buf, i);
        if i >= end {
            break;
        }
        if buf[i] != b'"' {
            i += 1;
            continue;
        }
        let mut s = [0u8; 10];
        let mut c = 0usize;
        i += 1;
        while i < end && buf[i] != b'"' {
            if c < s.len() {
                s[c] = buf[i];
                c += 1;
            }
            i += 1;
        }
        i += 1;
        if c == 10 {
            let y = digits(&s[0..4]);
            let m = digits(&s[5..7]);
            let d = digits(&s[8..10]);
            if let (Some(y), Some(m), Some(d)) = (y, m, d) {
                days[n].weekday = weekday_of(y as i64, m as i64, d as i64);
                days[n].named = true;
                n += 1;
            }
        }
    }
    n
}

fn digits(s: &[u8]) -> Option<i32> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0i32;
    for &b in s {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (b - b'0') as i32;
    }
    Some(v)
}

/// Days since 1970-01-01 (Howard Hinnant's civil-from-days, integer only).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 0 = Sunday. 1970-01-01 was a Thursday, hence the +4.
fn weekday_of(y: i64, m: i64, d: i64) -> u8 {
    (days_from_civil(y, m, d) + 4).rem_euclid(7) as u8
}

/// Parse a response. Returns `None` when the document is not the shape the API
/// promises — a captive portal's HTML, a 404 page, or an empty file.
fn parse(buf: &[u8]) -> Option<Parsed> {
    let (cur_start, cur_end) = container(buf, b"current")?;
    let current = &buf[cur_start..cur_end];
    let temp10 = number_x10(current, b"temperature_2m")?;
    let code = number_x10(current, b"weather_code")?;
    let mut out = Parsed::EMPTY;
    out.temp10 = temp10;
    out.code = round10(code as i64).clamp(0, 255) as u8;
    out.feels10 = number_x10(current, b"apparent_temperature").unwrap_or(temp10);
    out.humidity = number_x10(current, b"relative_humidity_2m")
        .map_or(-1, |v| round10(v as i64) as i32);
    out.wind10 = number_x10(current, b"wind_speed_10m").unwrap_or(-1);
    out.night = is_night(current);

    if let Some((day_start, day_end)) = container(buf, b"daily") {
        let daily = &buf[day_start..day_end];
        let mut codes = [255i32; DAYS];
        let mut hi = [0i32; DAYS];
        let mut lo = [0i32; DAYS];
        let nc = numbers_x10(daily, b"weather_code", &mut codes);
        let nh = numbers_x10(daily, b"temperature_2m_max", &mut hi);
        let nl = numbers_x10(daily, b"temperature_2m_min", &mut lo);
        let named = day_names(daily, &mut out.days);
        let rows = nc.min(nh).min(nl).min(DAYS);
        let mut i = 0;
        while i < rows {
            out.days[i].code = round10(codes[i] as i64).clamp(0, 255) as u8;
            out.days[i].max10 = hi[i];
            out.days[i].min10 = lo[i];
            if i >= named {
                out.days[i].named = false;
            }
            i += 1;
        }
        out.day_count = rows;
    }
    if out.day_count == 0 {
        return None;
    }
    Some(out)
}

/// Local hour from `current.time` (`2026-12-09T00:30`). Before 06:00 or from
/// 19:00 the sky gradient uses its night colours.
fn is_night(current: &[u8]) -> bool {
    let Some(at) = find(current, 0, b"\"time\"") else {
        return false;
    };
    let mut i = skip_ws(current, at + 6);
    if i < current.len() && current[i] == b':' {
        i = skip_ws(current, i + 1);
    }
    if i >= current.len() || current[i] != b'"' {
        return false;
    }
    // `2026-12-09T07:30` — the hour is at offset 11 of the string.
    if i + 13 >= current.len() {
        return false;
    }
    let h = match digits(&current[i + 12..i + 14]) {
        Some(h) => h,
        None => return false,
    };
    !(6..19).contains(&h)
}

/// Blend two 0x00RRGGBB colours, `t` in 0..=100.
fn mix(a: u32, b: u32, t: i64) -> u32 {
    let t = t.clamp(0, 100);
    let mut out = 0u32;
    let mut shift = 16;
    loop {
        let ca = ((a >> shift) & 0xff) as i64;
        let cb = ((b >> shift) & 0xff) as i64;
        let v = (ca * (100 - t) + cb * t) / 100;
        out |= ((v as u32) & 0xff) << shift;
        if shift == 0 {
            break;
        }
        shift -= 8;
    }
    out
}

// -------------------------------------------------------------------- probe

/// A canned response, shaped exactly like Open-Meteo's: `current` with all five
/// fields, and `daily` with the three arrays plus `time`. Shared by the host
/// probe and the host screenshot seed so both see the same numbers.
#[cfg(not(target_os = "none"))]
pub const FIXTURE: &[u8] = br#"{"latitude":51.5,"longitude":-0.12,"generationtime_ms":0.18,"utc_offset_seconds":0,"timezone":"Europe/London","timezone_abbreviation":"GMT","elevation":23.0,"current_units":{"time":"iso8601","interval":"seconds","temperature_2m":"\u00b0C","relative_humidity_2m":"%","apparent_temperature":"\u00b0C","weather_code":"wmo code","wind_speed_10m":"km/h"},"current":{"time":"2026-12-09T07:30","interval":900,"temperature_2m":12.3,"relative_humidity_2m":72,"apparent_temperature":11.1,"weather_code":3,"wind_speed_10m":5.4},"daily_units":{"time":"iso8601","weather_code":"wmo code","temperature_2m_max":"\u00b0C","temperature_2m_min":"\u00b0C"},"daily":{"time":["2026-12-09","2026-12-10","2026-12-11","2026-12-12","2026-12-13"],"weather_code":[3,61,0,71,95],"temperature_2m_max":[15.1,13.2,9.8,-1.4,7.0],"temperature_2m_min":[10.2,8.9,4.1,-5.5,2.3]}}"#;

#[cfg(not(target_os = "none"))]
impl WeatherApp {
    /// Host-only: fill the app from [`FIXTURE`] so the screenshot harness has a
    /// populated screen without a network.
    pub fn test_seed_fixture(&mut self) {
        if let Some(p) = parse(FIXTURE) {
            self.apply(&p);
            self.valid = true;
            self.failed = false;
            self.clocked = true;
            self.hh = 7;
            self.mm = 30;
            self.has_fix = true;
            self.dirty = true;
        }
    }
}

/// Host-only: parse a canned body and report the fields the old shell hook
/// reported, so the C harness keeps working after the app moved out of
/// `apps.rs`. Layout: 0 temp (tenths), 1 humidity %, 2 wind (tenths),
/// 3 apparent (tenths), 4 weather code.
#[cfg(not(target_os = "none"))]
pub fn test_parse(data: &[u8], out: &mut [i64]) -> bool {
    let Some(p) = parse(data) else {
        return false;
    };
    if out.len() >= 5 {
        out[0] = p.temp10 as i64;
        out[1] = p.humidity as i64;
        out[2] = p.wind10 as i64;
        out[3] = p.feels10 as i64;
        out[4] = p.code as i64;
    }
    true
}

#[cfg(not(target_os = "none"))]
mod probe {
    use super::*;

    const W: usize = 480;
    const H: usize = 800;
    static mut FB: [u32; W * H] = [0; W * H];

    /// Host probe. Bits:
    /// 1 the canned fixture does not parse,
    /// 2 the parsed current values are not the fixture's (12.3 C, 72 %, code 3),
    /// 4 the daily row count is not 5,
    /// 8 a WMO code maps outside the gradient table (not total),
    /// 16 a negative temperature formats badly,
    /// 32 the shell shims (whole degrees, short condition, HH:MM) are wrong,
    /// 64 the tap hit-test accepts or refuses the wrong point.
    #[no_mangle]
    pub extern "C" fn kimi_test_weatherapp() -> u64 {
        let mut bits = 0u64;
        let parsed = parse(FIXTURE);
        if parsed.is_none() {
            return 1;
        }
        let p = parsed.unwrap();
        // (2) current temperature: 12.3 degrees -> 123 tenths.
        if p.temp10 != 123 || p.humidity != 72 || p.code != 3 {
            bits |= 2;
        }
        // (3) five forecast rows, with the temperatures of the fixture.
        if p.day_count != DAYS
            || p.days[1].code != 61
            || p.days[1].max10 != 132
            || p.days[3].min10 != -55
            || !p.days[0].named
        {
            bits |= 4;
        }
        // (4) totality: every u8 code lands in the table, and the obvious
        // cases are not swapped.
        let mut code = 0u32;
        while code < 256 {
            let sky = Sky::of(code as u8);
            if sky.index() >= SKINS.len() || SKINS[sky.index()].len() != 2 {
                bits |= 8;
            }
            code += 1;
        }
        if Sky::of(0) != Sky::Clear
            || Sky::of(95) != Sky::Storm
            || Sky::of(71) != Sky::Snow
            || Sky::of(3) != Sky::Cloud
            || Sky::of(200) != Sky::Cloud
        {
            bits |= 8;
        }
        // (5) formatting: one minus sign, correct rounding both ways.
        if format_deg(-55, &mut [0u8; 12]) != "-6"
            || format_deg(-5, &mut [0u8; 12]) != "-1"
            || format_deg(123, &mut [0u8; 12]) != "12"
            || format_deg(-4, &mut [0u8; 12]) != "0"
            || tenths_text(54, &mut [0u8; 12]) != "5.4"
            || tenths_text(-9, &mut [0u8; 12]) != "-0.9"
        {
            bits |= 16;
        }
        // (6) the shell shims: the widget's whole-degree reading, the short
        // condition word and the zero-padded HH:MM header label.
        let mut app = WeatherApp::new();
        if app.has_data() {
            bits |= 32;
        }
        app.test_seed_fixture();
        let mut label = [0u8; 8];
        let n = app.updated_label(&mut label);
        if !app.has_data()
            || app.temp_degrees() != 12
            || app.condition_label() != "Overcast"
            || n != 5
            || &label[..n] != b"07:30"
        {
            bits |= 32;
        }
        // (7) the tap hit-test: with no recorded rectangle a tap must be ignored,
        // with one it must land only inside, and a hit must arm a refresh.
        unsafe {
            REFRESH_RECT = (0, 0, 0, 0);
        }
        if !inside((5, 5), (0, 0, 10, 10)) || inside((15, 5), (0, 0, 10, 10)) {
            bits |= 64;
        }
        if app.tap((2, 700)) {
            bits |= 64;
        }
        unsafe {
            REFRESH_RECT = (10, 10, 40, 20);
        }
        if app.tap((60, 12)) {
            bits |= 64;
        }
        if !app.tap((12, 12)) || !app.force {
            bits |= 64;
        }
        bits
    }


    /// Host-only: render the app into `out` at 480x800. `variant` picks the
    /// weather so all the gradients can be eyeballed: 0 clear day, 1 rain day,
    /// 2 snow day, 3 clear night, 4 storm.
    #[no_mangle]
    pub extern "C" fn kimi_test_weatherapp_render(out: *mut u32, cap: usize, variant: u64) -> u64 {
        if cap < W * H || out.is_null() {
            return 0;
        }
        let (code, night, temp, feels, hum, wind) = match variant {
            1 => (61u8, false, 42, 38, 91, 184),
            2 => (71, false, -14, -22, 84, 73),
            3 => (0, true, 87, 84, 62, 21),
            4 => (95, false, 231, 245, 78, 350),
            _ => (2, false, 123, 111, 72, 54),
        };
        let mut app = WeatherApp::new();
        if let Some(p) = parse(FIXTURE) {
            app.apply(&p);
        }
        app.code = code;
        app.night = night;
        app.temp10 = temp;
        app.feels10 = feels;
        app.humidity = hum;
        app.wind10 = wind;
        app.valid = true;
        app.has_fix = variant != 5;
        // Re-derive the daily codes so each variant's rows match its sky.
        let mut i = 0;
        while i < DAYS {
            app.days[i].code = match variant {
                1 => [61, 63, 80, 51, 65][i],
                2 => [71, 73, 75, 85, 77][i],
                3 => [0, 1, 2, 3, 45][i],
                4 => [95, 96, 99, 82, 61][i],
                _ => [2, 3, 61, 0, 45][i],
            };
            i += 1;
        }
        let screen = Screen::new(out as u64, W as u64, H as u64, (W * 4) as u64);
        app.draw(&screen, (0, 0, W as i64, H as i64));
        (W * H * 4) as u64
    }
}