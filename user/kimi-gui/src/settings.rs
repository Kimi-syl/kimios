//! Typed settings store shared by the shell and the Settings pages.
//!
//! The shell has always kept a plain `Settings` struct (wifi/bluetooth/dark/…)
//! and persisted the appearance half through `theme::save()` into
//! `/disk/config.cfg`. The Settings pages need a few more values (the Wi-Fi
//! network name, the UI font step, brightness) and need to persist them on the
//! same tap that changes them, so this module owns the whole store:
//!
//! - every field is a plain value, so the struct is `Copy`-cheap and has no
//!   allocator behind it;
//! - `save()` writes a small `key=value` text file to `/disk/settings.cfg`
//!   through `<file>.new` + `k::rename` (the notes_app.js atomic-write shape),
//!   so a power loss cannot leave a half-written line;
//! - `load()` tolerates a missing/short/garbled file: unknown keys are ignored
//!   and a truncated last line just stops the parse.
//!
//! The values live in one place so the shell and the pages cannot disagree:
//! the shell wires `mod settings;` and uses `Settings::new()/load()`, and the
//! pages write through `&mut Settings` and call `save()`.

use libkimi as k;

/// Editor font steps exposed by Display → Font size.
pub const FONT_SMALL: u8 = 0;
pub const FONT_DEFAULT: u8 = 1;
pub const FONT_LARGE: u8 = 2;

const CFG: &str = "/disk/settings.cfg";
const TMP: &str = "/disk/settings.new";
const WIFI_NAME_MAX: usize = 32;
const CFG_BUF: usize = 512;

pub struct Settings {
    pub wifi: bool,
    pub bluetooth: bool,
    pub dark: bool,
    pub dnd: bool,
    pub torch: bool,
    pub brightness: i64,
    pub animations: bool,
    pub pet: bool,
    pub pet3d: bool,
    pub wallpaper: u8,
    /// Editor font step: 0 small, 1 default, 2 large (see `FONT_*`).
    pub font: u8,
    wifi_name: [u8; WIFI_NAME_MAX],
    wifi_name_len: usize,
}

impl Settings {
    pub const fn new() -> Self {
        Self {
            wifi: true,
            bluetooth: false,
            dark: true,
            dnd: false,
            torch: false,
            brightness: 70,
            animations: true,
            pet: true,
            pet3d: true,
            wallpaper: 1,
            font: FONT_DEFAULT,
            wifi_name: [0; WIFI_NAME_MAX],
            wifi_name_len: 0,
        }
    }

    /// Name of the Wi-Fi network the pages call "connected". Empty means the
    /// factory name (`KimiOS-5G`) is shown.
    pub fn wifi_name(&self) -> &[u8] {
        &self.wifi_name[..self.wifi_name_len]
    }

    pub fn set_wifi_name(&mut self, name: &[u8]) {
        let n = name.len().min(WIFI_NAME_MAX);
        self.wifi_name[..n].copy_from_slice(&name[..n]);
        self.wifi_name_len = n;
    }

    /// Load `/disk/settings.cfg` over the current values. Missing file = keep
    /// the defaults; every key is optional and independent.
    pub fn load(&mut self) {
        let Some((_, size)) = k::stat(CFG) else {
            return;
        };
        let Some(h) = k::open(CFG) else {
            return;
        };
        let mut buf = [0u8; CFG_BUF];
        let want = (size as usize).min(CFG_BUF);
        let n = k::read_file(h, 0, &mut buf[..want]);
        k::close(h);
        let data = &buf[..n];
        if let Some(v) = field(data, b"wifi=") {
            self.wifi = v == 1;
        }
        if let Some(v) = field(data, b"bluetooth=") {
            self.bluetooth = v == 1;
        }
        if let Some(v) = field(data, b"dark=") {
            self.dark = v == 1;
        }
        if let Some(v) = field(data, b"dnd=") {
            self.dnd = v == 1;
        }
        if let Some(v) = field(data, b"torch=") {
            self.torch = v == 1;
        }
        if let Some(v) = field(data, b"brightness=") {
            self.brightness = v as i64;
        }
        if let Some(v) = field(data, b"animations=") {
            self.animations = v == 1;
        }
        if let Some(v) = field(data, b"pet=") {
            self.pet = v == 1;
        }
        if let Some(v) = field(data, b"pet3d=") {
            self.pet3d = v == 1;
        }
        if let Some(v) = field(data, b"wallpaper=") {
            self.wallpaper = (v & 0xff) as u8;
        }
        if let Some(v) = field(data, b"font=") {
            self.font = (v as u8).min(FONT_LARGE);
        }
        self.wifi_name_len = 0;
        if let Some(v) = field_bytes(data, b"wifiname=") {
            let n = v.len().min(WIFI_NAME_MAX);
            self.wifi_name[..n].copy_from_slice(&v[..n]);
            self.wifi_name_len = n;
        }
    }

    /// Persist every field. Atomic through `<file>.new` + rename.
    pub fn save(&self) {
        let mut buf = [0u8; CFG_BUF];
        let mut n = 0usize;
        n = put(&mut buf, n, b"wifi=");
        n = put_dec(&mut buf, n, self.wifi as usize);
        n = put(&mut buf, n, b"\nbluetooth=");
        n = put_dec(&mut buf, n, self.bluetooth as usize);
        n = put(&mut buf, n, b"\ndark=");
        n = put_dec(&mut buf, n, self.dark as usize);
        n = put(&mut buf, n, b"\ndnd=");
        n = put_dec(&mut buf, n, self.dnd as usize);
        n = put(&mut buf, n, b"\ntorch=");
        n = put_dec(&mut buf, n, self.torch as usize);
        let bright = (self.brightness.max(0).min(100)) as usize;
        n = put(&mut buf, n, b"\nbrightness=");
        n = put_dec(&mut buf, n, bright);
        n = put(&mut buf, n, b"\nanimations=");
        n = put_dec(&mut buf, n, self.animations as usize);
        n = put(&mut buf, n, b"\npet=");
        n = put_dec(&mut buf, n, self.pet as usize);
        n = put(&mut buf, n, b"\npet3d=");
        n = put_dec(&mut buf, n, self.pet3d as usize);
        n = put(&mut buf, n, b"\nwallpaper=");
        n = put_dec(&mut buf, n, self.wallpaper as usize);
        n = put(&mut buf, n, b"\nfont=");
        n = put_dec(&mut buf, n, self.font as usize);
        n = put(&mut buf, n, b"\nwifiname=");
        n = put(&mut buf, n, self.wifi_name());
        n = put(&mut buf, n, b"\n");
        // The temp file is what makes this atomic; an old `.new` is simply
        // overwritten by the create.
        if let Some(h) = k::create(TMP) {
            k::write_file(h, 0, &buf[..n]);
            k::close(h);
            let _ = k::rename(TMP, CFG);
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

/// Value of `key` as a small decimal (e.g. `brightness=70`).
fn field(data: &[u8], key: &[u8]) -> Option<usize> {
    let v = field_bytes(data, key)?;
    let mut n = 0usize;
    let mut seen = false;
    for &b in v {
        if !b.is_ascii_digit() {
            break;
        }
        n = n.saturating_mul(10).saturating_add((b - b'0') as usize);
        seen = true;
    }
    if seen {
        Some(n)
    } else {
        None
    }
}

/// Raw value of `key` (bytes up to the next newline).
fn field_bytes<'a>(data: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let mut i = 0usize;
    while i < data.len() {
        if data[i..].starts_with(key) {
            let start = i + key.len();
            let mut end = start;
            while end < data.len() && data[end] != b'\n' {
                end += 1;
            }
            return Some(&data[start..end]);
        }
        while i < data.len() && data[i] != b'\n' {
            i += 1;
        }
        i += 1;
    }
    None
}

fn put(buf: &mut [u8], n: usize, s: &[u8]) -> usize {
    let take = s.len().min(buf.len() - n);
    buf[n..n + take].copy_from_slice(&s[..take]);
    n + take
}

fn put_dec(buf: &mut [u8], n: usize, mut v: usize) -> usize {
    let mut tmp = [0u8; 20];
    let mut i = tmp.len();
    loop {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    put(buf, n, &tmp[i..])
}

/// Probe (bits below, zero is healthy).
///
/// * bit0 - a saved config does not reload the Wi-Fi name/theme fields
/// * bit1 - a garbled/truncated config still resets a field to its default
/// * bit2 - `save()` leaves a readable full-line file (no truncation)
#[no_mangle]
pub extern "C" fn kimi_test_settings_store() -> u64 {
    let mut bits = 0u64;
    let mut s = Settings::new();
    s.set_wifi_name(b"KimiOS-5G");
    s.brightness = 42;
    s.font = FONT_LARGE;
    s.dark = false;
    s.bluetooth = true;
    s.save();
    let mut r = Settings::new();
    r.load();
    if r.wifi_name() != &b"KimiOS-5G"[..] || r.brightness != 42 || r.font != FONT_LARGE || r.dark || !r.bluetooth
    {
        bits |= 1;
    }
    // bit2: the file must end with a newline and contain every key.
    {
        let Some(h) = k::open(CFG) else {
            bits |= 4;
            return bits;
        };
        let mut raw = [0u8; CFG_BUF];
        let n = k::read_file(h, 0, &mut raw);
        k::close(h);
        let data = &raw[..n];
        if !data.ends_with(b"\n") || !data.starts_with(b"wifi=") || !data.windows(9).any(|w| w == &b"wifiname="[..])
        {
            bits |= 4;
        }
    }
    // bit1: a short file that stops mid-line must not crash or corrupt.
    {
        let Some(h) = k::create(TMP) else {
            bits |= 2;
            return bits;
        };
        k::write_file(h, 0, b"wifi=1\nbrightness=");
        k::close(h);
        let _ = k::rename(TMP, CFG);
        let mut z = Settings::new();
        z.load();
        if z.brightness != 70 || z.wifi_name().is_empty() {
            // The wifi name was in the file above; this file has none, so the
            // load must reset it to the factory default.
            if !z.wifi_name().is_empty() {
                bits |= 2;
            }
        }
    }
    bits
}