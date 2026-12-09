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
//! fetch slot in the order 1, 2, 0 ??the browser prefers 0..=2 and Maps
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
//! Maps opens with ??central London ??and the UI says so instead of printing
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
/// Columns in the hourly strip. Open-Meteo returns whole arrays, so asking for
/// eight hours costs eight numbers per field rather than a shaped object; six
/// of the eight fit at once and the other two are one drag away.
pub const HOURS: usize = 8;
/// Columns the strip shows at once. Six 70 px columns fill the 444 px content
/// width exactly, so a column is never cut by the edge: Screen has no clip
/// rectangle, and half a column would have to be faked or left as a gap.
const HOUR_COLS: usize = 6;
/// Column pitch and width. The 6 px between columns is the separator gutter.
const HOUR_PITCH: i64 = 70;
const HOUR_COL_W: i64 = 64;
/// Strip height: hour label, glyph, temperature and the scrollbar.
const HOUR_STRIP_H: i64 = 88;

/// A five-day response with units blocks is ~1.5 KiB; 8 KiB is generous. The
/// hourly arrays add a few hundred bytes and still leave the buffer mostly
/// empty, which is the safety margin for a response that grows units.
const JSON_CAP: usize = 8 * 1024;
/// Maps' default centre (London) in 1e-7 degrees, used when there is no fix.
const SEED_LAT7: i64 = 515_074_000;
const SEED_LON7: i64 = -1_278_000;

const WDAY: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Persisted one-byte preferences. The shell `Settings` struct is not this
/// module's to change, so the same `.new`-then-rename dance Notes uses keeps
/// these two bytes crash-safe.
const UNITS_FILE: &str = "/disk/pet/weather_units.txt";
const UNITS_TMP: &str = "/disk/pet/weather_units.new";
const CITY_FILE: &str = "/disk/pet/weather_city.txt";
const CITY_TMP: &str = "/disk/pet/weather_city.new";

/// The five cities the picker offers, with the coordinates the fetch uses.
/// London is index 0 so a fresh install and the old single-city app behave the
/// same; the names are ASCII because the atlas has no accented glyphs.
struct City {
    name: &'static str,
    lat7: i64,
    lon7: i64,
}

const CITIES: [City; 5] = [
    City { name: "London", lat7: SEED_LAT7, lon7: SEED_LON7 },
    City { name: "Tokyo", lat7: 356_762_000, lon7: 1_396_503_000 },
    City { name: "New York", lat7: 407_128_000, lon7: -740_060_000 },
    City { name: "Sao Paulo", lat7: -235_505_000, lon7: -466_333_000 },
    City { name: "Reykjavik", lat7: 641_466_000, lon7: -219_426_000 },
];

/// Last reading per city, so the picker can preview a city it has already
/// fetched. RAM only: a preview is a convenience, not state worth a write.
static mut CITY_TEMP10: [i32; 5] = [0; 5];
static mut CITY_KNOWN: [bool; 5] = [false; 5];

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

/// One hour of the strip below the hero.
///
/// The API returns whole arrays for the next eight hours; the strip needs the
/// hour, a condition and the temperature, plus `is_day` so a 02:00 column can
/// show a moon instead of a sun. `named` is false when the response's `time`
/// array ran out before the numeric arrays did, so a column is never labelled
/// "0" because of a shaping surprise.
#[derive(Clone, Copy)]
struct Hour {
    code: u8,
    /// Degrees C, tenths.
    temp10: i32,
    /// Local hour, 0..=23.
    hour: u8,
    /// 1 = daylight, so the glyph is a sun/cloud rather than a moon.
    day: bool,
    named: bool,
}

impl Hour {
    const EMPTY: Hour = Hour {
        code: 255,
        temp10: 0,
        hour: 0,
        day: true,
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

/// The colours a screenful needs.
///
/// The night lift is not derivable from the other fields: a deep-indigo
/// night sky and a near-black storm sky are both dark, and both want the
/// same lifts: pure white ink, a brighter dim, and white glass for the
/// chips and rules. A black wash over a dark sky (what the day skins use)
/// leaves the chips and the row rules invisible, which is what made the
/// night hero read as unanchored text floating on a gradient.
#[derive(Clone, Copy)]
struct Skin {
    top: u32,
    bottom: u32,
    ink: u32,
    dim: u32,
    /// True when the background is pale enough to need dark text.
    pale: bool,
    /// True for the after-dark palettes.
    night: bool,
}

/// [day, night] for each sky.
///
/// The night rows are not just darker: they carry pure-white ink (a light
/// blue-white measured 16:1 against the night sky but read as washed out next
/// to the glyphs) and a `dim` bright enough to stay legible on the darker
/// bottom half of the gradient, where the day dims sit at about 3:1.
const SKINS: [[Skin; 2]; 7] = [
    // Clear: warm blue by day, deep indigo at night.
    [
        Skin { top: 0x0016_4a86, bottom: 0x0058_9fc8, ink: 0x00f7_fbff, dim: 0x00c2_dcf2, pale: false, night: false },
        Skin { top: 0x0008_0c24, bottom: 0x0016_1f4a, ink: 0x00ff_ffff, dim: 0x00cd_d6f2, pale: false, night: true },
    ],
    // Partly cloudy: a softer blue.
    [
        Skin { top: 0x001b_4468, bottom: 0x004c_7f9e, ink: 0x00f6_faff, dim: 0x00bf_d4e4, pale: false, night: false },
        Skin { top: 0x0009_0d20, bottom: 0x0019_2140, ink: 0x00ff_ffff, dim: 0x00cc_d4ee, pale: false, night: true },
    ],
    // Overcast: neutral slate.
    [
        Skin { top: 0x0022_282f, bottom: 0x0042_4c58, ink: 0x00f2_f6fa, dim: 0x00b6_c2ce, pale: false, night: false },
        Skin { top: 0x000b_0e13, bottom: 0x001b_222b, ink: 0x00ff_ffff, dim: 0x00c6_d0dc, pale: false, night: true },
    ],
    // Fog: flat grey.
    [
        Skin { top: 0x002a_2d31, bottom: 0x0050_565c, ink: 0x00f4_f6f8, dim: 0x00c0_c6cc, pale: false, night: false },
        Skin { top: 0x000e_1013, bottom: 0x0020_2429, ink: 0x00ff_ffff, dim: 0x00c8_cfd6, pale: false, night: true },
    ],
    // Rain: grey-blue, darker than overcast.
    [
        Skin { top: 0x0018_2630, bottom: 0x0034_4a5c, ink: 0x00f2_f8ff, dim: 0x00b2_c8da, pale: false, night: false },
        Skin { top: 0x0007_0d13, bottom: 0x0014_1f2a, ink: 0x00ff_ffff, dim: 0x00c2_d4e6, pale: false, night: true },
    ],
    // Snow: pale, so the ink flips to near-black; the night row is ordinary.
    [
        Skin { top: 0x005f_7488, bottom: 0x00a8_bccc, ink: 0x000a_1218, dim: 0x0028_3844, pale: true, night: false },
        Skin { top: 0x0011_1824, bottom: 0x0028_3446, ink: 0x00ff_ffff, dim: 0x00c8_d8ee, pale: false, night: true },
    ],
    // Storm: near-black violet.
    [
        Skin { top: 0x0014_1524, bottom: 0x002c_2a44, ink: 0x00f4_f2ff, dim: 0x00b8_b4d4, pale: false, night: false },
        Skin { top: 0x0006_0610, bottom: 0x0012_1122, ink: 0x00ff_ffff, dim: 0x00c8_c4ea, pale: false, night: true },
    ],
];

/// Ink for the pale (day, bright-horizon) case: near-black, so it wins against
/// the light end of a clear or snow sky where white ink drops under 3:1.
const PALE_INK: u32 = 0x000d_1a24;
const PALE_DIM: u32 = 0x0024_333f;
const PALE_FAINT: u32 = 0x0026_323d;
/// The light trio, for a pale skin whose top band is still deep enough for white.
const LIGHT_INK: u32 = 0x00f7_fbff;
const LIGHT_DIM: u32 = 0x00c8_d8ee;
const LIGHT_FAINT: u32 = 0x009f_b2c4;

/// Relative luminance of a packed colour, on the gamma values (0..255), which
/// is close enough to the sRGB curve to pick ink at a single threshold.
fn luma(c: u32) -> i64 {
    let r = ((c >> 16) & 0xff) as i64;
    let g = ((c >> 8) & 0xff) as i64;
    let b = (c & 0xff) as i64;
    (299 * r + 587 * g + 114 * b) / 1000
}

/// The sky under `f` percent of the gradient, top to bottom.
fn sky_at(skin: &Skin, f: i64) -> u32 {
    mix(skin.top, skin.bottom, f.clamp(0, 100))
}

/// Ink trio for text drawn at `f` percent down the sky. Chosen from the sky
/// itself, never from the shell theme, so a bright horizon gets dark ink and a
/// deep one gets white regardless of `ui.settings.dark`.
///
/// `pale_above` is the luma where white stops working: scale-2 rows stay white
/// at 4.2:1 (readable at 22 px), while the 11 px footer needs 4.5:1 and so
/// flips to dark ink earlier.
fn band_inks(skin: &Skin, f: i64, pale_above: i64) -> (u32, u32, u32) {
    if luma(sky_at(skin, f)) > pale_above {
        (PALE_INK, PALE_DIM, PALE_FAINT)
    } else if luma(skin.ink) > 128 {
        // A white-ink skin keeps its own tuned dim and faint tones.
        (
            skin.ink,
            skin.dim,
            mix(skin.bottom, skin.ink, if skin.night { 46 } else { 30 }),
        )
    } else {
        // A pale skin (snow) on a deep band: white, so the top half does not
        // lose the hero to dark ink on a slate sky.
        (LIGHT_INK, LIGHT_DIM, LIGHT_FAINT)
    }
}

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
    hours: [Hour; HOURS],
    hour_count: usize,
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
        hours: [Hour::EMPTY; HOURS],
        hour_count: 0,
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
    hours: [Hour; HOURS],
    hour_count: usize,
    /// First visible column of the hourly strip, in columns. `drag` owns it;
    /// `draw` only reads it, so the strip needs no scroll state machine.
    hour_off: usize,
    /// Minutes since `last_ok` as of the last `poll`, so the "Updated 3m ago"
    /// line can ask for a repaint when the number it prints changes.
    ago_min: u64,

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

    /// Show Fahrenheit. Persisted in `UNITS_FILE`; every printed temperature
    /// goes through `to_unit`, so one flag switches the whole surface.
    units_f: bool,
    /// Index into `CITIES`.
    city: u8,
    /// A city was picked explicitly, so the fetch must not fall back to the
    /// location provider (picking London on a device with a fix must still
    /// show London).
    manual: bool,
    /// The city sheet is open.
    picking: bool,
}

/// Area of the last `draw` call, and the refresh pill inside it.
///
/// `draw` takes `&self` (the shell calls it with a shared borrow while it keeps
/// the mutable one for `poll`), so the hit rectangle cannot live on the struct.
/// A single app instance exists at a time, which makes module state enough.
static mut LAST_AREA: (i64, i64, i64, i64) = (0, 0, 0, 0);
static mut REFRESH_RECT: (i64, i64, i64, i64) = (0, 0, 0, 0);
/// Area the hourly strip occupied in the last draw, for the drag hit-test.
static mut STRIP_RECT: (i64, i64, i64, i64) = (0, 0, 0, 0);
/// The two halves of the C/F control, and the location line, as drawn.
static mut UNITS_RECT: [(i64, i64, i64, i64); 2] = [(0, 0, 0, 0); 2];
static mut CITY_RECT: (i64, i64, i64, i64) = (0, 0, 0, 0);
/// One row per city while the sheet is open.
static mut SHEET_RECTS: [(i64, i64, i64, i64); 5] = [(0, 0, 0, 0); 5];

fn inside(p: (i64, i64), r: (i64, i64, i64, i64)) -> bool {
    r.2 > 0 && p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3
}

impl WeatherApp {
    pub fn new() -> Self {
        let units_f = matches!(load_byte(UNITS_FILE), Some(b'f') | Some(b'F'));
        let saved = load_byte(CITY_FILE);
        let manual = matches!(saved, Some(b'0'..=b'4'));
        let city = if manual { saved.unwrap() - b'0' } else { 0 };
        let (lat7, lon7) = if manual {
            (CITIES[city as usize].lat7, CITIES[city as usize].lon7)
        } else {
            (SEED_LAT7, SEED_LON7)
        };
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
            hours: [Hour::EMPTY; HOURS],
            hour_count: 0,
            hour_off: 0,
            ago_min: u64::MAX,
            lat7,
            lon7,
            has_fix: false,
            fetching: false,
            slot: 0,
            waited: 0,
            last_ok: 0,
            last_fail: 0,
            failed: false,
            dirty: true,
            force: false,
            units_f,
            city,
            manual,
            picking: false,
        }
    }

    /// Name of the city the reading is for, for the location line and the
    /// sheet's "this one" marker.
    pub fn city_name(&self) -> &'static str {
        CITIES[(self.city as usize).min(CITIES.len() - 1)].name
    }

    /// True while the city sheet covers the app.
    pub fn picking(&self) -> bool {
        self.picking
    }

    fn pick_city(&mut self, i: u8) {
        let i = (i as usize).min(CITIES.len() - 1) as u8;
        // Picking the city that is already showing must not blank the screen and
        // throw away a good reading: the sheet stays the same, the row just
        // confirms the choice.
        let same = i == self.city && self.valid;
        self.city = i;
        self.manual = true;
        self.picking = false;
        self.lat7 = CITIES[i as usize].lat7;
        self.lon7 = CITIES[i as usize].lon7;
        self.has_fix = true;
        if same {
            self.dirty = true;
            save_byte(CITY_FILE, CITY_TMP, b'0' + i);
            return;
        }
        // The reading on screen belongs to the previous city, so it is dropped
        // rather than relabelled: showing London's 12 C under "Tokyo" is worse
        // than an empty hero for the one round trip the fetch needs. The hourly
        // strip and the forecast rows go with it, otherwise they would still be
        // advertising the old city's weather under the new name.
        self.valid = false;
        for day in self.days.iter_mut() {
            day.named = false;
        }
        self.day_count = 0;
        self.hour_count = 0;
        self.force = true;
        self.last_fail = 0;
        self.failed = false;
        self.dirty = true;
        save_byte(CITY_FILE, CITY_TMP, b'0' + i);
    }

    fn set_units(&mut self, f: bool) {
        if self.units_f == f {
            return;
        }
        self.units_f = f;
        self.dirty = true;
        save_byte(UNITS_FILE, UNITS_TMP, if f { b'f' } else { b'c' });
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
        // The sheet is modal: a row picks, anything else closes it. It must be
        // tested first, or a tap that lands over the pill behind the scrim
        // would refresh instead of dismissing.
        if self.picking {
            let mut i = 0;
            while i < CITIES.len() {
                if inside(point, unsafe { SHEET_RECTS[i] }) {
                    self.pick_city(i as u8);
                    return true;
                }
                i += 1;
            }
            self.picking = false;
            self.dirty = true;
            return true;
        }
        if inside(point, unsafe { CITY_RECT }) {
            self.picking = true;
            self.dirty = true;
            return true;
        }
        let mut u = 0;
        while u < 2 {
            if inside(point, unsafe { UNITS_RECT[u] }) {
                self.set_units(u == 1);
                return true;
            }
            u += 1;
        }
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

    /// True when a drag that starts at `point` is the hourly strip's business.
    ///
    /// The shell asks this before it routes a gesture to `drag`, so a drag over
    /// the forecast rows keeps doing whatever the shell does with it.
    pub fn strip_hit(&self, point: (i64, i64)) -> bool {
        !self.picking && inside(point, unsafe { STRIP_RECT })
    }

    /// Drag the hourly strip by `dx` app pixels (positive: the finger moved
    /// right, so the strip moves toward earlier hours).
    ///
    /// `accum` is the same leftover-pixel scratch the shell keeps for row
    /// scrolling, and the maths is deliberately the same shape as
    /// `apps::drag_scroll`: whole columns fall out of the accumulator once it
    /// reaches one pitch. That is what makes the strip feel like the lists
    /// instead of like a new gesture. Returns true when the visible column
    /// changed, i.e. when the shell should repaint.
    pub fn drag(&mut self, dx: i64, accum: &mut i64) -> bool {
        let before = self.hour_off;
        let max = self.hour_max();
        *accum = accum.saturating_add(-dx);
        while *accum >= HOUR_PITCH {
            self.hour_off = (self.hour_off + 1).min(max);
            *accum -= HOUR_PITCH;
        }
        while *accum <= -HOUR_PITCH {
            self.hour_off = self.hour_off.saturating_sub(1);
            *accum += HOUR_PITCH;
        }
        self.hour_off = self.hour_off.min(max);
        if self.hour_off != before {
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// First visible hourly column, for the probe and for tests.
    pub fn hour_offset(&self) -> usize {
        self.hour_off
    }

    /// Highest first column the strip can scroll to.
    pub fn hour_max_col(&self) -> usize {
        self.hour_max()
    }

    /// True once a forecast has been parsed, so the shell can show a value.
    pub fn has_data(&self) -> bool {
        self.valid
    }

    /// Current temperature in whole degrees (rounded half away from zero).
    ///
    /// `round10` already lands on whole degrees ??it takes tenths in and gives
    /// degrees out ??so the old `/ 10` here turned 12.3 C into 1 C. The probe's
    /// shim check caught it; the home widget printed the wrong number.
    pub fn temp_degrees(&self) -> i64 {
        round10(to_unit(self.temp10, self.units_f) as i64)
    }

    /// Short condition word for the home-screen widget (<= 12 characters).
    pub fn condition_label(&self) -> &'static str {
        short_condition(self.code)
    }

    /// The shell header used to print `HH:MM` here; the freshness line under
    /// the hero ("Updated 2 min ago") says the same thing better and the two
    /// together read as a duplicate, so the header label is now empty and the
    /// bytes it used to take go unused.
    pub fn updated_label(&self, buf: &mut [u8; 8]) -> usize {
        let _ = buf;
        0
    }

    /// Advance the state machine. Returns true when the shell should repaint.
    ///
    /// Called once per frame while the app is open; it does at most one
    /// `fetch_async_slot` start or one completion per call and never blocks.
    pub fn poll(&mut self) -> bool {
        // The freshness line prints minutes, so the shell gets a repaint when
        // that number changes even though no state machine moved.
        if self.valid {
            let mins = k::uptime_ms().saturating_sub(self.last_ok) / 60_000;
            if mins != self.ago_min {
                self.ago_min = mins;
                self.dirty = true;
            }
        }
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
        if self.manual {
            // A picked city wins over the device fix: the user said which
            // place they want, and the location provider cannot know better.
            let c = &CITIES[(self.city as usize).min(CITIES.len() - 1)];
            self.lat7 = c.lat7;
            self.lon7 = c.lon7;
            self.has_fix = true;
        } else {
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
            b"&daily=weather_code,temperature_2m_max,temperature_2m_min",
        );
        // The strip's three arrays. `forecast_hours` starts at the current hour,
        // so hour 0 of the array is "now" and the strip needs no clock maths to
        // align its columns with the wall clock.
        push(
            &mut url,
            &mut n,
            b"&hourly=temperature_2m,weather_code,is_day&forecast_hours=",
        );
        push(&mut url, &mut n, int_text(HOURS as i64, &mut [0u8; 12]).as_bytes());
        push(&mut url, &mut n, b"&timezone=auto&forecast_days=5");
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
        self.hours = p.hours;
        self.hour_count = p.hour_count.min(HOURS);
        unsafe {
            CITY_TEMP10[self.city as usize] = p.temp10;
            CITY_KNOWN[self.city as usize] = true;
        }
        // A shorter response must not leave the strip scrolled past its end.
        if self.hour_off > self.hour_max() {
            self.hour_off = self.hour_max();
        }
    }

    /// Highest first-column index the strip can show: zero when every hour fits.
    fn hour_max(&self) -> usize {
        self.hour_count.saturating_sub(HOUR_COLS)
    }

    // ----------------------------------------------------------------- draw

    /// Paint the app into `area` (x, y, w, h in logical pixels).
    pub fn draw(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        if aw < 80 || ah < 120 {
            unsafe {
                REFRESH_RECT = (0, 0, 0, 0);
                UNITS_RECT = [(0, 0, 0, 0); 2];
                CITY_RECT = (0, 0, 0, 0);
                SHEET_RECTS = [(0, 0, 0, 0); 5];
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

        // Ink comes from the sky under the text, not from the shell theme: the
        // hero, strip and chips sit high on the gradient, the five-day list and
        // the footer lower down where a bright day sky has gone pale enough
        // that white ink would wash out.
        let (ink_hh, dim_hh, _) = band_inks(skin, 12, 135);
        let (ink_hi, dim_hi, _) = band_inks(skin, 33, 130);
        let (ink_lo, dim_lo, _) = band_inks(skin, 72, 135);
        // The footer is 11 px, so on a pale horizon it gets the strongest
        // ink the sky allows rather than a dim tier that would sit at 3:1.
        let (ink_ft, _, _) = band_inks(skin, 97, 100);
        let (dim_ft, faint_ft) = (ink_ft, ink_ft);
        let skin_hh = Skin { ink: ink_hh, dim: dim_hh, ..*skin };
        let skin_hi = Skin { ink: ink_hi, dim: dim_hi, ..*skin };
        let skin_ft = Skin { ink: ink_ft, dim: dim_ft, ..*skin };

        // Hint line: location state, or that a refresh is running. One line
        // of small text, so a missing fix is explained instead of printed as
        // coordinates the app does not have.
        // The freshness line under the hero now owns "Updating...", so the
        // hint only explains a state that has no data to describe.
        let hint = if !self.valid && self.failed {
            "No data - retrying later"
        } else if !self.valid {
            "Fetching weather..."
        } else if !self.manual && !self.has_fix {
            "Location unavailable - using a default city"
        } else {
            ""
        };
        if !hint.is_empty() {
            let ink = if !self.valid && self.failed { warn_ink(&skin_hh) } else { dim_hh };
            screen.text(ax + pad, ay + 8, hint, 1, ink);
        }

        // Refresh pill, top right of the header. The only control the app has;
        // `tap` hit-tests exactly this rectangle as recorded here.
        let pill_w = 74;
        let pill_h = 22;
        let pill = (ax + aw - pad - pill_w, ay + 6, pill_w, pill_h);
        unsafe {
            REFRESH_RECT = pill;
        }
        chip(screen, pill.0, pill.1, pill.2, pill.3, &skin_hh);
        let label = if self.fetching {
            "WAIT"
        } else if self.failed {
            "RETRY"
        } else {
            "REFRESH"
        };
        // A failed fetch turns the pill into the retry affordance, so it has to
        // look different from an idle pill: amber ink is the only warning hue
        // the palette has that stays legible on all seven skies.
        let pill_ink = if self.failed && !self.fetching {
            warn_ink(&skin_hh)
        } else {
            ink_hh
        };
        screen.text_centered(pill.0 + pill.2 / 2, pill.1 + 7, label, 1, pill_ink);

        // Units: a two-segment control on the header row, just left of the
        // pill. The degree sign is geometry because the atlas has no U+00B0,
        // and the active half is lifted rather than inverted so it reads on
        // night and snow skins alike.
        let seg_w = 62;
        let seg = (pill.0 - 8 - seg_w, pill.1, seg_w, pill_h);
        chip(screen, seg.0, seg.1, seg.2, seg.3, &skin_hh);
        let half = seg_w / 2;
        let active = if self.units_f { 1 } else { 0 };
        let mut u = 0;
        while u < 2 {
            let sx = seg.0 + half * u as i64;
            if u == active {
                screen.round_rect_blend(
                    sx + 2,
                    seg.1 + 2,
                    half - 4,
                    seg.3 - 4,
                    8,
                    0x00ff_ffff,
                    if skin.night { 34 } else { 26 },
                );
            }
            let ink = if u == active { ink_hh } else { dim_hh };
            let cx = sx + half / 2 - 7;
            screen.ring(cx, seg.1 + 7, 3, 1, ink);
            screen.text(cx + 5, seg.1 + 8, if u == 0 { "C" } else { "F" }, 1, ink);
            // The drawn half is 31x22, which is too small to hit reliably with a
            // thumb, so the touch target is grown to 34x44 around it: the two
            // halves stay disjoint and the extra height overlaps the hero, where
            // nothing else is tappable.
            let ty = (seg.1 - 11).max(0);
            unsafe {
                UNITS_RECT[u] = (sx - if u == 0 { 3 } else { 0 }, ty, half + 3, seg.3 + 22);
            }
            u += 1;
        }

        // Hero: the temperature at scale 6 (crisp from ~20 px up), the degree
        // mark as geometry because the atlas has no such glyph, then the unit.
        let hero_y = ay + 26;
        let mut hero_buf = [0u8; 12];
        let drawn = if self.valid {
            let text = format_deg(to_unit(self.temp10, self.units_f), &mut hero_buf);
            screen.text(ax + pad, hero_y, text, 6, ink_hh)
        } else {
            screen.text(ax + pad, hero_y, "--", 6, dim_hh)
        };
        // The mark hugs the number: at 6x scale a 6 px gap plus the glyph's own
        // side bearing left a hole wide enough to read as a separate field.
        let mark_x = ax + pad + drawn + 3;
        // The degree mark and the unit letter sit side by side on the cap
        // line, the way a printed temperature reads: centring the letter
        // under the ring instead made the two marks drift into a diagonal.
        screen.ring(mark_x + 5, hero_y + 12, 5, 2, ink_hh);
        screen.text(mark_x + 13, hero_y + 4, if self.units_f { "F" } else { "C" }, 2, dim_hh);

        // Condition, and the big glyph on the right of the hero.
        let cond = if self.valid { condition_text(self.code) } else { "" };
        if !cond.is_empty() {
            screen.text(ax + pad, hero_y + 72, cond, 2, ink_hh);
        }

        // Location line, under the hero: which city this reading is for. It is
        // the picker's tap target, so a caret says it opens something; the hit
        // rectangle is taller than the text because 14 px is a small target.
        let city_y = hero_y + 104;
        let city_name = self.city_name();
        screen.text(ax + pad, city_y, city_name, 2, ink_hh);
        let tw = Screen::text_width(city_name, 2);
        let caret = ax + pad + tw + 9;
        // A 5 px deep, 2 px stroke chevron centred on the cap line. Sitting at
        // the baseline made it read as a stray mark under the word.
        screen.line(caret, city_y + 7, caret + 5, city_y + 12, 2, dim_hh);
        screen.line(caret + 10, city_y + 7, caret + 5, city_y + 12, 2, dim_hh);
        unsafe {
            // 40 px tall around a 16 px line: the row under it is the status
            // line, which is not tappable, so the extra height costs nothing.
            CITY_RECT = (ax + pad - 8, city_y - 8, tw + 34, 40);
        }

        // Freshness: the age of the number under it, or the state of the fetch
        // when there is no number yet. Kept under the hero rather than in the
        // footer because it explains the reading it sits beneath.
        let mut status = [0u8; 40];
        let status_text = status_line(
            k::uptime_ms().saturating_sub(self.last_ok),
            self.fetching,
            self.failed,
            self.valid,
            &mut status,
        );
        if !status_text.is_empty() {
            screen.text(ax + pad, city_y + 26, status_text, 1, dim_hh);
        }
        let glyph_r = 34;
        let (gx, gy) = (ax + aw - pad - glyph_r, hero_y + 40);
        if self.night && sky == Sky::Clear {
            moon(screen, gx, gy, glyph_r, ink_hh, skin.top, skin.bottom, ay, ah);
        } else {
            glyph(screen, sky, gx, gy, glyph_r, ink_hh);
        }

        // Hourly strip, directly under the hero. One column per hour, six to a
        // page: the offset lives in hour_off and only ever moves through
        // drag, so there is no new state machine to get out of sync.
        let strip_y = hero_y + 148;
        let strip = (ax + pad, strip_y, aw - 2 * pad, HOUR_STRIP_H);
        unsafe {
            STRIP_RECT = strip;
        }
        draw_hours(
            screen,
            &skin_hi,
            &self.hours,
            self.hour_count,
            self.hour_off,
            strip,
            self.units_f,
        );

        // Three stat chips.
        let chips_y = strip_y + HOUR_STRIP_H + 12;
        let gap = 8;
        let chip_w = (aw - 2 * pad - 2 * gap) / 3;
        let chip_h = 56;
        let mut vals = [[0u8; 16]; 3];
        let mut lens = [0usize; 3];
        if self.valid {
            let feels = to_unit(self.feels10, self.units_f);
            push(&mut vals[0], &mut lens[0], format_deg(feels, &mut [0u8; 12]).as_bytes());
            push(&mut vals[1], &mut lens[1], int_text(self.humidity.max(0) as i64, &mut [0u8; 12]).as_bytes());
            push(&mut vals[1], &mut lens[1], b"%");
            push(&mut vals[2], &mut lens[2], tenths_text(self.wind10, &mut [0u8; 12]).as_bytes());
        }
        let labels = ["FEELS", "HUMIDITY", "WIND"];
        let mut i = 0;
        while i < 3 {
            let x = ax + pad + (chip_w + gap) * i as i64;
            chip(screen, x, chips_y, chip_w, chip_h, &skin_hi);
            screen.text(x + 10, chips_y + 8, labels[i], 1, dim_hi);
            let value = core::str::from_utf8(&vals[i][..lens[i]]).unwrap_or("--");
            screen.text(x + 10, chips_y + 24, value, 2, ink_hi);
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
            // `Screen::text` returns the pen (x + advance), not the advance, so
            // adding `ux` to its result again pushed the slash and the "h"
            // a whole column past the right edge of the screen.
            let uw = Screen::text_width("km", 1);
            screen.text(ux, chips_y + 30, "km", 1, dim_hi);
            screen.line(ux + uw + 1, chips_y + 39, ux + uw + 5, chips_y + 29, 1, dim_hi);
            screen.text(ux + uw + 7, chips_y + 30, "h", 1, dim_hi);
        }

        // Five forecast rows. The row height is derived from the space that is
        // actually left rather than fixed, so the last row lands just above the
        // attribution: with a fixed 40 px a phone-height screen ended up with a
        // band of empty sky under "Sun".
        let rows_y = chips_y + chip_h + 14;
        let row_h = ((ay + ah - 28 - rows_y) / DAYS as i64).clamp(38, 56);
        let mut row = 0;
        while row < DAYS {
            let y = rows_y + row_h * row as i64;
            if y + row_h > ay + ah {
                break;
            }
            if row > 0 {
                // Night rules need more ink to read at all: the same 26 %
                // mix that separates rows in daylight disappears on a dark
                // sky, where the contrast between the two ends of the
                // gradient collapses.
                let rule = mix(skin.bottom, ink_lo, if skin.night { 48 } else { 26 });
                screen.fill(ax + pad, y - 5, aw - 2 * pad, 1, rule);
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
            let text_y = y + (row_h - 20) / 2;
            screen.text(ax + pad, text_y, name, 2, ink_lo);
            let small = 15;
            let gx = ax + pad + 104;
            if day.named {
                glyph(screen, Sky::of(day.code), gx + small, y + row_h / 2 - 4, small, ink_lo);
            }
            let hi = if day.named {
                format_deg(to_unit(day.max10, self.units_f), &mut hi_buf)
            } else {
                "--"
            };
            let lo = if day.named {
                format_deg(to_unit(day.min10, self.units_f), &mut lo_buf)
            } else {
                "--"
            };
            let hi_w = Screen::text_width(hi, 2);
            let lo_w = Screen::text_width(lo, 2);
            let right = ax + aw - pad;
            screen.text(right - lo_w, text_y, lo, 2, dim_lo);
            screen.text(right - lo_w - hi_w - 12, text_y, hi, 2, ink_lo);
            row += 1;
        }

        // The attribution keeps the bottom row to itself now that freshness
        // moved up under the hero.
        let credit = "Open-Meteo";
        screen.text(
            ax + aw - pad - Screen::text_width(credit, 1),
            ay + ah - 18,
            credit,
            1,
            faint_ft,
        );

        // The picker last, so it covers everything including the footer.
        if self.picking {
            draw_sheet(screen, self, area);
        } else {
            unsafe {
                SHEET_RECTS = [(0, 0, 0, 0); 5];
            }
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
    // Glass, not a wash. A black wash over a dark night sky is invisible --
    // measured on the night render, the chip and the page came out the same
    // colour -- so a light skin whitens and a night skin whitens too, at a
    // low alpha. Sunlight and the three pale-off skies still take the black
    // wash, which is what keeps white text readable on them.
    let (fill, alpha): (u32, u32) = if skin.pale {
        (0x00ff_ffff, 70)
    } else if skin.night {
        (0x00ff_ffff, 26)
    } else {
        (0x0000_0000, 48)
    };
    screen.round_rect_blend(x, y, w, h, 12, fill, alpha);
}

/// Warning ink: amber on the dark skies, a dark amber on the one pale skin
/// (snowfall) where a light amber would wash out.
fn warn_ink(skin: &Skin) -> u32 {
    if skin.pale {
        0x0084_3c08
    } else {
        0x00ff_c46b
    }
}

/// The freshness line: "Updated just now", "Updated 2 min ago", ...
///
/// ms is the age of the last good reading. Written into the caller's buffer
/// because there is no allocator, and the returned &str borrows it.
fn updated_line(ms: u64, buf: &mut [u8; 40]) -> &str {
    let mut n = 0usize;
    let secs = ms / 1000;
    push(buf, &mut n, b"Updated ");
    if secs < 45 {
        push(buf, &mut n, b"just now");
    } else {
        // Spelled-out units: "Updated 2 min ago" reads as a sentence, and
        // "2m" was ambiguous with "2 m" metres on a line that also prints a
        // wind speed in km/h.
        let (v, unit): (u64, &[u8]) = if secs < 3600 {
            ((secs / 60).max(1), &b" min"[..])
        } else if secs < 86_400 {
            (secs / 3600, &b" h"[..])
        } else {
            (secs / 86_400, &b" d"[..])
        };
        let mut num = [0u8; 12];
        push(buf, &mut n, int_text(v as i64, &mut num).as_bytes());
        push(buf, &mut n, unit);
        push(buf, &mut n, b" ago");
    }
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

/// The freshness line's three states, in one place so the probe can drive it
/// without a network: "Updating..." while a transfer runs, the offline note
/// once a fetch has failed with data still on screen, and otherwise the age of
/// the reading. Empty when there is no reading at all (the hint line above
/// already explains that state).
fn status_line(ms: u64, fetching: bool, failed: bool, valid: bool, buf: &mut [u8; 40]) -> &str {
    if !valid {
        return "";
    }
    if fetching {
        return "Updating...";
    }
    if failed {
    // The shell has no middot glyph, so a plain hyphen stands in for the separator.
        return "Offline - showing last reading";
    }
    updated_line(ms, buf)
}

/// Celsius tenths to the displayed unit's tenths. 12.3 C is 54.1 F, and the
/// integer divide is rounded so a tenth of a degree does not drift at the
/// ends of the scale.
fn to_unit(x10: i32, f: bool) -> i32 {
    if !f {
        return x10;
    }
    let n = x10 * 9;
    let q = if n >= 0 { (n + 2) / 5 } else { (n - 2) / 5 };
    q + 320
}

/// One byte to `<path>.new`, close, then rename over `<path>`: the rename is
/// the commit point, so a power loss leaves the old preference or the new one,
/// never half of either.
fn save_byte(dst: &str, tmp: &str, byte: u8) -> bool {
    let _ = k::mkdir("/disk/pet");
    let Some(h) = k::create(tmp) else {
        return false;
    };
    let n = k::write_file(h, 0, &[byte]);
    k::close(h);
    if n == 0 {
        let _ = k::unlink(tmp);
        return false;
    }
    if !k::rename(tmp, dst) {
        let _ = k::unlink(tmp);
        return false;
    }
    true
}

fn load_byte(path: &str) -> Option<u8> {
    let mut b = [0u8; 1];
    if read_file(path, &mut b) == 1 {
        Some(b[0])
    } else {
        None
    }
}

/// The city sheet: a modal card of five rows, each with the city name and the
/// last temperature seen there, styled like the forecast rows it covers.
fn draw_sheet(screen: &Screen, app: &WeatherApp, area: (i64, i64, i64, i64)) {
    let (ax, ay, aw, ah) = area;
    let row_h = 44;
    let card_h = 40 + row_h * CITIES.len() as i64 + 10;
    let card = (ax + 14, ay + (ah - card_h) / 2, aw - 28, card_h);
    // A dark card on every sky: it is a modal, and one fixed surface colour is
    // what makes its own ink legible without a second sky lookup.
    // The card sits a shade above the scrim rather than on it: 244 left the
    // chips behind it faintly readable ("72%" ghosting through the card), so the
    // card is nearly opaque and the scrim darker than before.
    screen.round_rect_blend(ax, ay, aw, ah, 0, 0x0000_0000, 150);
    screen.round_rect_blend(card.0, card.1, card.2, card.3, 16, 0x000a_1117, 250);
    screen.text(card.0 + 16, card.1 + 14, "Choose city", 2, LIGHT_INK);
    // No "TAP A CITY" hint: at scale 1 the space between "A" and "CITY" is only
    // 3 px and the line read as "TAP ACITY", so the rows carry the affordance
    // on their own (an accent bar marks the current city).
    let mut i = 0;
    while i < CITIES.len() {
        let ry = card.1 + 40 + row_h * i as i64;
        if i > 0 {
            screen.fill(card.0 + 16, ry - 1, card.2 - 32, 1, mix(0x000a_1117, LIGHT_INK, 18));
        }
        let here = i == app.city as usize;
        if here {
            // A 3 px accent bar is the "this one" marker: a filled row would
            // fight the card's own surface at this size.
            screen.fill(card.0 + 6, ry + 8, 3, row_h - 18, LIGHT_INK);
        }
        screen.text(
            card.0 + 18,
            ry + 12,
            CITIES[i].name,
            2,
            if here { LIGHT_INK } else { LIGHT_DIM },
        );
        let (known, temp10) = unsafe { (CITY_KNOWN[i], CITY_TEMP10[i]) };
        if known {
            let mut tb = [0u8; 12];
            let text = format_deg(to_unit(temp10, app.units_f), &mut tb);
            // Right-aligned number-then-unit: the unit letter, the degree ring as
            // geometry (the atlas has no U+00B0) and then the number, so the
            // three parts line up down the column however wide the number is.
            let right = card.0 + card.2 - 18;
            let unit = if app.units_f { "F" } else { "C" };
            let uw = Screen::text_width(unit, 1);
            screen.text(right - uw, ry + 12, unit, 1, LIGHT_DIM);
            screen.ring(right - uw - 8, ry + 14, 3, 1, LIGHT_DIM);
            let w = Screen::text_width(text, 2);
            screen.text(right - uw - 14 - w, ry + 12, text, 2, LIGHT_INK);
        } else {
            screen.text(
                card.0 + card.2 - 18 - Screen::text_width("tap to load", 1),
                ry + 18,
                "tap to load",
                1,
                LIGHT_FAINT,
            );
        }
        unsafe {
            SHEET_RECTS[i] = (card.0 + 1, ry, card.2 - 2, row_h - 2);
        }
        i += 1;
    }
}

/// Paint one page of the hourly strip.
///
/// Only whole columns are drawn. Screen has no clip rectangle, so a column
/// that would cross the strip's right edge is skipped rather than half
/// painted; the track and thumb underneath are what tell the user there is
/// more to see.
fn draw_hours(
    screen: &Screen,
    skin: &Skin,
    hours: &[Hour; HOURS],
    count: usize,
    off: usize,
    rect: (i64, i64, i64, i64),
    units_f: bool,
) {
    let (rx, ry, rw, rh) = rect;
    chip(screen, rx, ry, rw, rh, skin);
    if count == 0 {
        screen.text(rx + 12, ry + rh / 2 - 4, "Hourly", 1, skin.dim);
        return;
    }
    let fit = (((rw - 20) / HOUR_PITCH).clamp(1, HOUR_COLS as i64)) as usize;
    let mut i = off;
    let mut col = 0usize;
    while i < count && col < fit {
        let x = rx + 10 + col as i64 * HOUR_PITCH;
        let h = hours[i];
        let mut hb = [0u8; 12];
        let label = if i == 0 {
            "Now"
        } else if h.named {
            int_text(h.hour as i64, &mut hb)
        } else {
            "--"
        };
        screen.text_centered(x + HOUR_COL_W / 2, ry + 8, label, 1, skin.dim);
        if h.named {
            let sky = Sky::of(h.code);
            let cx = x + HOUR_COL_W / 2;
            let cy = ry + 38;
            if !h.day && sky == Sky::Clear {
                moon(screen, cx + 1, cy, 10, skin.ink, skin.top, skin.bottom, ry, rh);
            } else if !h.day && sky == Sky::Partly {
                cloud(screen, cx, cy, 10, skin.ink);
            } else {
                glyph(screen, sky, cx, cy, 12, skin.ink);
            }
        }
        let mut tb = [0u8; 12];
        let temp = if h.named {
            format_deg(to_unit(h.temp10, units_f), &mut tb)
        } else {
            "--"
        };
        screen.text_centered(x + HOUR_COL_W / 2, ry + rh - 32, temp, 2, skin.ink);
        if col + 1 < fit && i + 1 < count {
            let sep = x + HOUR_COL_W + (HOUR_PITCH - HOUR_COL_W) / 2;
            let ink = mix(skin.bottom, skin.ink, if skin.night { 44 } else { 26 });
            screen.fill(sep, ry + 14, 1, rh - 34, ink);
        }
        i += 1;
        col += 1;
    }
    if count > fit {
        // A 2 px track at the very bottom of the card, in ink at two
        // strengths rather than at full ink: full ink under the numbers read
        // as an underline striking through them.
        let track_w = rw - 24;
        let ty = ry + rh - 4;
        let track = mix(skin.bottom, skin.ink, if skin.pale { 30 } else { 18 });
        let thumb = mix(skin.bottom, skin.ink, 62);
        screen.fill(rx + 12, ty, track_w, 1, track);
        let thumb_w = (track_w * fit as i64 / count as i64).max(12);
        let max = count - fit;
        let tx = rx + 12 + (track_w - thumb_w) * off.min(max) as i64 / max.max(1) as i64;
        screen.fill(tx, ty, thumb_w, 1, thumb);
    }
}

// ------------------------------------------------------------------ glyphs

/// Draw a condition glyph centred on (cx, cy) with radius `r`.
///
/// Everything is geometry: there is no icon atlas for these and a bitmap set
/// would cost more flash than the shapes do. The sun-behind-cloud case is the
/// one exception ??it is exactly [`Icon::Weather`], so the launcher tile and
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
            if r < 20 {
                // Below 20 px the sun-behind-cloud tile turns into a blob: its
                // strokes are sub-pixel, and the row render showed it reading
                // as a house. Geometry survives the size: a disc peeking out
                // from behind a cloud.
                screen.circle(cx + r * 42 / 100, cy - r * 42 / 100, r * 30 / 100, ink);
                cloud(screen, cx - r * 10 / 100, cy + r * 18 / 100, r * 76 / 100, ink);
            } else {
                let size = r * 2;
                icons::draw(screen, Icon::Weather, cx - r, cy - r, size, ink);
            }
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
                // Below 20 px the drops only read when they start below the
                // cloud's base; higher up they merge into it as a blob.
                let y = cy + if r < 20 { r * 62 / 100 } else { r * 45 / 100 };
                screen.line(x, y, x - r * 12 / 100, y + r * 30 / 100, t, ink);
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
    if r < 20 {
        // At strip size the usual bite eats the disc and leaves a speck; a
        // bigger offset with a same-size bite keeps a thin crescent.
        screen.circle(cx, cy, r * 62 / 100, ink);
        screen.circle(cx + r * 44 / 100, cy - r * 30 / 100, r * 60 / 100, sky);
        return;
    }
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

/// Unit-circle ray directions at 45-degree steps, in tenths (no libm here either).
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

/// Hour-of-day for each entry of the `hourly.time` array.
///
/// Entries are `2026-12-09T08:00`, so the hour is characters 11..13. Only the
/// hour is needed: the strip scrolls forward from "now" and never prints a
/// date, which keeps this a byte compare instead of a second date parser.
fn hour_names(buf: &[u8], hours: &mut [Hour; HOURS]) -> usize {
    let Some((start, end)) = container(buf, b"time") else {
        return 0;
    };
    let mut n = 0usize;
    let mut i = start;
    while i < end && n < HOURS {
        i = skip_ws(buf, i);
        if i >= end {
            break;
        }
        if buf[i] != b'"' {
            i += 1;
            continue;
        }
        let mut s = [0u8; 16];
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
        if c == 16 {
            if let Some(h) = digits(&s[11..13]) {
                hours[n].hour = (h % 24) as u8;
                hours[n].named = true;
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
/// promises ??a captive portal's HTML, a 404 page, or an empty file.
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
    if let Some((hour_start, hour_end)) = container(buf, b"hourly") {
        let hourly = &buf[hour_start..hour_end];
        let mut codes = [255i32; HOURS];
        let mut temps = [0i32; HOURS];
        let mut daylight = [10i32; HOURS];
        let nc = numbers_x10(hourly, b"weather_code", &mut codes);
        let nt = numbers_x10(hourly, b"temperature_2m", &mut temps);
        let nd = numbers_x10(hourly, b"is_day", &mut daylight);
        let named = hour_names(hourly, &mut out.hours);
        let rows = nc.min(nt).min(nd).min(named).min(HOURS);
        let mut i = 0;
        while i < rows {
            out.hours[i].code = round10(codes[i] as i64).clamp(0, 255) as u8;
            out.hours[i].temp10 = temps[i];
            // `is_day` is 0/1; a missing array leaves the default 10, i.e. day.
            out.hours[i].day = daylight[i] != 0;
            i += 1;
        }
        out.hour_count = rows;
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
    // `2026-12-09T07:30` ??the hour is at offset 11 of the string.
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
/// Two hours of a clear night, for the `is_day` flag: the fixture below
/// stays daytime so screen 8 does not show moons at noon.
pub const NIGHT_FIXTURE: &[u8] = br#"{"current":{"time":"2026-12-09T23:00","interval":900,"temperature_2m":3.1,"relative_humidity_2m":80,"apparent_temperature":1.0,"weather_code":0,"wind_speed_10m":2.0},"daily":{"time":["2026-12-09"],"weather_code":[0],"temperature_2m_max":[4.0],"temperature_2m_min":[1.0]},"hourly":{"time":["2026-12-09T23:00","2026-12-10T00:00"],"temperature_2m":[3.1,2.4],"weather_code":[0,0],"is_day":[0,0]}}"#;
pub const FIXTURE: &[u8] = br#"{"latitude":51.5,"longitude":-0.12,"generationtime_ms":0.18,"utc_offset_seconds":0,"timezone":"Europe/London","timezone_abbreviation":"GMT","elevation":23.0,"current_units":{"time":"iso8601","interval":"seconds","temperature_2m":"\u00b0C","relative_humidity_2m":"%","apparent_temperature":"\u00b0C","weather_code":"wmo code","wind_speed_10m":"km/h"},"current":{"time":"2026-12-09T07:30","interval":900,"temperature_2m":12.3,"relative_humidity_2m":72,"apparent_temperature":11.1,"weather_code":3,"wind_speed_10m":5.4},"daily_units":{"time":"iso8601","weather_code":"wmo code","temperature_2m_max":"\u00b0C","temperature_2m_min":"\u00b0C"},"daily":{"time":["2026-12-09","2026-12-10","2026-12-11","2026-12-12","2026-12-13"],"weather_code":[3,61,0,71,95],"temperature_2m_max":[15.1,13.2,9.8,-1.4,7.0],"temperature_2m_min":[10.2,8.9,4.1,-5.5,2.3],"hourly_units":{"time":"iso8601","temperature_2m":"\u00b0C","weather_code":"wmo code","is_day":""},"hourly":{"time":["2026-12-09T07:00","2026-12-09T08:00","2026-12-09T09:00","2026-12-09T10:00","2026-12-09T11:00","2026-12-09T12:00","2026-12-09T13:00","2026-12-09T14:00"],"temperature_2m":[12.3,13.1,14.0,14.6,14.2,13.0,11.8,10.9],"weather_code":[3,2,1,1,2,0,0,1],"is_day":[1,1,1,1,1,1,0,0]}}"#;

#[cfg(not(target_os = "none"))]
impl WeatherApp {
    /// Host-only: fill the app from [`FIXTURE`] so the screenshot harness has a
    /// populated screen without a network.
    pub fn test_seed_fixture(&mut self) {
        if let Some(p) = parse(FIXTURE) {
            self.apply(&p);
            self.valid = true;
            self.failed = false;
            self.has_fix = true;
            self.last_ok = k::uptime_ms().saturating_sub(190_000);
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
    /// 32 the shell shims (whole degrees, short condition) are wrong,
    /// 64 the tap hit-test accepts or refuses the wrong point,
    /// 128 the hourly block does not parse into eight named columns,
    /// 256 the freshness line formats a bucket wrong,
    /// 512 the strip drag steps, or clamps, wrong,
    /// 1024 the strip hit-test accepts or refuses the wrong point,
    /// 2048 the C/F conversion is wrong (12.3 C must be 54.1 F),
    /// 4096 the city picker or the units toggle does not persist,
    /// 8192 the freshness line's state machine is wrong.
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
        // (6) the shell shims: the widget's whole-degree reading and the short
        // condition word, plus the header label staying empty now that the
        // freshness line under the hero carries the age.
        let mut app = WeatherApp::new();
        if app.has_data() {
            bits |= 32;
        }
        app.test_seed_fixture();
        let mut label = [0u8; 8];
        if !app.has_data()
            || app.temp_degrees() != 12
            || app.condition_label() != "Overcast"
            || app.updated_label(&mut label) != 0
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
        // (8) the hourly block: eight columns, 07:00 first, and the day flag
        // coming from `is_day` rather than from the current conditions.
        if p.hour_count != HOURS
            || !p.hours[0].named
            || p.hours[0].hour != 7
            || p.hours[0].temp10 != 123
            || p.hours[0].code != 3
            || !p.hours[0].day
            || p.hours[5].hour != 12
            || !p.hours[5].day
            || p.hours[6].day
            || p.hours[7].day
        {
            bits |= 128;
        }
        if let Some(night) = parse(NIGHT_FIXTURE) {
            if night.hour_count != 2
                || night.hours[0].day
                || night.hours[1].day
                || night.hours[1].hour != 0
            {
                bits |= 128;
            }
        } else {
            bits |= 128;
        }
        // (9) the freshness line: each bucket, and one buffer reused.
        let mut line = [0u8; 40];
        if updated_line(10_000, &mut line) != "Updated just now"
            || updated_line(190_000, &mut line) != "Updated 3 min ago"
            || updated_line(7_200_000, &mut line) != "Updated 2 h ago"
            || updated_line(260_000_000, &mut line) != "Updated 3 d ago"
        {
            bits |= 256;
        }
        // (10) the strip drag: one pitch per column, both directions, clamped
        // at both ends, and the remainder left in the accumulator.
        let mut accum = 0i64;
        app.hour_off = 0;
        if !app.drag(-70, &mut accum) || app.hour_off != 1 || accum != 0 {
            bits |= 512;
        }
        if !app.drag(-80, &mut accum) || app.hour_off != 2 || accum != 10 {
            bits |= 512;
        }
        if !app.drag(150, &mut accum) || app.hour_off != 0 || accum != 0 {
            bits |= 512;
        }
        let mut big = 0i64;
        app.drag(-10_000, &mut big);
        if app.hour_off != app.hour_max_col() || app.hour_max_col() != HOURS - HOUR_COLS {
            bits |= 512;
        }
        let mut more = 0i64;
        if app.drag(-70, &mut more) {
            bits |= 512;
        }
        // (11) the strip hit-test: recorded by `draw`, true only inside.
        unsafe {
            STRIP_RECT = (10, 200, 100, 88);
        }
        if !app.strip_hit((10, 200)) || !app.strip_hit((109, 287)) || app.strip_hit((110, 250))
            || app.strip_hit((50, 199))
        {
            bits |= 1024;
        }
        // (12) units: the fixture's 12.3 C is 54.1 F, a negative converts
        // without losing its sign, and the display rounds the converted tenths.
        if to_unit(123, true) != 541
            || to_unit(-55, true) != 221
            || to_unit(-50, true) != 230
            || to_unit(0, true) != 320
            || to_unit(123, false) != 123
            || format_deg(to_unit(123, true), &mut [0u8; 12]) != "54"
        {
            bits |= 2048;
        }
        // (13) city picker and units toggle persist one byte each, through a
        // staging file and a rename, and a reopened app reads them back.
        let _ = k::unlink(CITY_FILE);
        let _ = k::unlink(UNITS_FILE);
        let mut app2 = WeatherApp::new();
        if app2.city_name() != "London" || app2.picking() {
            bits |= 4096;
        }
        app2.pick_city(2);
        if app2.city_name() != "New York"
            || load_byte(CITY_FILE) != Some(b'2')
            || app2.picking()
            || !app2.manual
        {
            bits |= 4096;
        }
        app2.set_units(true);
        if !app2.units_f || load_byte(UNITS_FILE) != Some(b'f') {
            bits |= 4096;
        }
        let app3 = WeatherApp::new();
        if app3.city_name() != "New York" || !app3.units_f {
            bits |= 4096;
        }
        // Re-picking the city that is already showing keeps its reading; picking
        // a different one drops the hero, the strip and the rows rather than
        // relabelling the old city's weather.
        let mut app4 = WeatherApp::new();
        app4.test_seed_fixture();
        // `new()` restores whatever city the previous block persisted, so pick
        // *that* one for the "already showing" case instead of assuming London.
        let cur = app4.city;
        app4.pick_city(cur);
        if !app4.has_data() || app4.hour_count == 0 || app4.day_count == 0 {
            bits |= 4096;
        }
        app4.pick_city((cur + 1) % CITIES.len() as u8);
        if app4.has_data()
            || app4.hour_count != 0
            || app4.day_count != 0
            || app4.days.iter().any(|d| d.named)
        {
            bits |= 4096;
        }
        // Leave no preference behind: the next probe run must start at C/London
        // and the shared screen harness must not inherit a Fahrenheit app.
        let _ = k::unlink(CITY_FILE);
        let _ = k::unlink(UNITS_FILE);
        let _ = k::unlink(CITY_TMP);
        let _ = k::unlink(UNITS_TMP);
        // (14) the freshness line: age, in flight, and the offline note.
        let mut st = [0u8; 40];
        if status_line(0, false, false, true, &mut st) != "Updated just now" {
            bits |= 8192;
        }
        if status_line(125_000, false, false, true, &mut st) != "Updated 2 min ago" {
            bits |= 8192;
        }
        if status_line(9_000, false, true, true, &mut st) != "Offline - showing last reading" {
            bits |= 8192;
        }
        if status_line(9_000, true, false, true, &mut st) != "Updating..." {
            bits |= 8192;
        }
        if !status_line(9_000, false, false, false, &mut st).is_empty() {
            bits |= 8192;
        }
        bits
    }


    /// Host-only: render the app into `out` at 480x800. `variant` picks the
    /// weather so all the gradients can be eyeballed: 0 clear day, 1 rain day,
    /// 2 snow day, 3 clear night, 4 storm, 9 the city sheet open, 10 Fahrenheit.
    #[no_mangle]
    pub extern "C" fn kimi_test_weatherapp_render(out: *mut u32, cap: usize, variant: u64) -> u64 {
        if cap < W * H || out.is_null() {
            return 0;
        }
        // 5 is the same partly-cloudy day with the strip scrolled to its last
        // page, 6 is a clear night (moons in the strip), 7 is a failed refresh
        // with stale data on screen. 0x200 flips the shell to the light preset
        // first, to prove the body ink never follows ui.settings.dark.
        let flip = variant & 0x200 != 0;
        if flip {
            crate::theme::apply_theme(1);
        }
        let variant = variant & 0xff;
        let (code, night, temp, feels, hum, wind) = match variant {
            1 => (61u8, false, 42, 38, 91, 184),
            2 => (71, false, -14, -22, 84, 73),
            3 => (0, true, 87, 84, 62, 21),
            4 => (95, false, 231, 245, 78, 350),
            6 => (0, true, 87, 84, 62, 21),
            7 => (61, false, 42, 38, 91, 184),
            8 => (0, false, 240, 232, 40, 90),
            9 => (2, false, 123, 111, 72, 54),
            10 => (0, false, 123, 111, 72, 54),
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
        app.has_fix = true;
        // Three minutes old, so the freshness line shows its commonest state.
        app.last_ok = k::uptime_ms().saturating_sub(190_000);
        app.failed = false;
        if variant == 5 {
            app.hour_off = app.hour_max_col();
        }
        if variant == 6 {
            let mut h = 0;
            while h < app.hour_count {
                app.hours[h].day = false;
                app.hours[h].code = if h % 3 == 2 { 1 } else { 0 };
                h += 1;
            }
        }
        if variant == 7 {
            app.failed = true;
            app.last_fail = k::uptime_ms().saturating_sub(30_000);
        }
        // Re-derive the daily codes so each variant's rows match its sky.
        let mut i = 0;
        while i < DAYS {
            app.days[i].code = match variant {
                1 => [61, 63, 80, 51, 65][i],
                2 => [71, 73, 75, 85, 77][i],
                3 => [0, 1, 2, 3, 45][i],
                4 => [95, 96, 99, 82, 61][i],
                8 => [0, 1, 2, 3, 45][i],
                9 => [2, 3, 61, 0, 45][i],
                10 => [0, 1, 2, 3, 45][i],
                _ => [2, 3, 61, 0, 45][i],
            };
            i += 1;
        }
        // The picker previews the last reading per city; a host render has only
        // the fixture's city, so seed the other four to show the row shape, and
        // restore them afterwards because the screen harness renders more than
        // one screen in a process.
        let saved = unsafe { (CITY_TEMP10, CITY_KNOWN) };
        if variant == 9 {
            app.picking = true;
            app.city = 0;
            unsafe {
                CITY_TEMP10 = [123, 189, -32, 274, -58];
                CITY_KNOWN = [true; 5];
            }
        }
        if variant == 10 {
            app.units_f = true;
        }
        let screen = Screen::new(out as u64, W as u64, H as u64, (W * 4) as u64);
        app.draw(&screen, (0, 0, W as i64, H as i64));
        unsafe {
            CITY_TEMP10 = saved.0;
            CITY_KNOWN = saved.1;
        }
        if flip {
            crate::theme::apply_theme(0);
        }
        (W * H * 4) as u64
    }
}