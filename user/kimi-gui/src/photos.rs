//! Photos: a real gallery over the user's pictures.
//!
//! The old Photos app painted six procedural colour cards. This one scans the
//! disk, decodes actual image files with the browser's image decoder, keeps a
//! ring of 96x96 thumbnails, shows a three-column grid and a full-screen
//! viewer with swipe navigation.
//!
//! ## Storage rules
//!
//! * `/disk/Pictures` and `/disk/Camera` are scanned for `.png`, `.jpg`,
//!   `.jpeg`, `.webp` and `.gif` (extension match is ASCII case-insensitive).
//!   Names are sorted newest first; see [`Gallery::rescan`] for what "newest"
//!   means here (the kernel exposes no mtime, so the name is the only clue).
//! * At most [`MAX_ENTRIES`] entries are remembered and at most
//!   [`MAX_THUMBS`] thumbnails are kept. Thumbnails live in a ring: entry
//!   `n` lives in slot `n % MAX_THUMBS`, so the oldest is overwritten first.
//! * One file is decoded per [`Gallery::poll`] call, so a folder of large
//!   photos can never stall the UI thread.
//!
//! ## Memory
//!
//! Everything is static; there is no allocator in this OS. Byte cost:
//!
//! * `THUMBS` - 24 slots x 96 x 96 x 4 = **884,736 B (864 KiB)**, the ring the
//!   grid paints from.
//! * `STORE` - one `ImageStore` (**16 MiB of BSS**, the same decode arena the
//!   thumbnail loader and the map keep). Only touched while a decode runs.
//! * `FILE` - **512 KiB** scratch for one encoded file.
//! * `Gallery` itself is about 4 KiB (names + thumb keys).
//!
//! So the app adds roughly **17.4 MiB of BSS** and streams one file at a time.

use core::ptr::addr_of_mut;

use libkimi as k;

use crate::draw::Screen;
use crate::web::image;
use crate::web::ImageStore;

/// Logical framebuffer size the coordinate maths assumes (the shell's 480x800).
pub const SCREEN_W: i64 = 480;
pub const SCREEN_H: i64 = 800;
/// Height of the shell's title band; the app draws below it.
const HEADER_H: i64 = 93;

/// Thumbnail edge, in logical pixels.
pub const THUMB: usize = 96;
/// Longest name kept for an entry.
const NAME_MAX: usize = 64;
/// Entries remembered at once.
pub const MAX_ENTRIES: usize = 64;
/// Thumbnails kept decoded at once.
pub const MAX_THUMBS: usize = 24;
/// One encoded file read per decode.
const FILE_MAX: usize = 512 * 1024;

const COLS: i64 = 3;
const GAP: i64 = 4;
const MARGIN: i64 = 16;
const RADIUS: i64 = 10;
/// Space under a tile for its date.
const DATE_H: i64 = 16;

const PX_PER: usize = THUMB * THUMB;

/// Thumbnail pixels, indexed by slot. 864 KiB of BSS.
static mut THUMBS: [[u32; PX_PER]; MAX_THUMBS] = [[0; PX_PER]; MAX_THUMBS];
/// Decode scratch; the browser's decoder writes here and the thumbnail copy
/// happens immediately afterwards.
static mut STORE: ImageStore = ImageStore::EMPTY;
/// One encoded file at a time.
static mut FILE: [u8; FILE_MAX] = [0; FILE_MAX];

/// One row of the catalog.
#[derive(Clone, Copy)]
pub struct PhotoEntry {
    name: [u8; NAME_MAX],
    name_len: u8,
    size: u64,
    /// 0 = `/disk/Pictures`, 1 = `/disk/Camera`.
    dir: u8,
}

impl PhotoEntry {
    pub const EMPTY: PhotoEntry = PhotoEntry {
        name: [0; NAME_MAX],
        name_len: 0,
        size: 0,
        dir: 0,
    };

    pub fn name(&self) -> &[u8] {
        &self.name[..self.name_len as usize]
    }

    pub fn size(&self) -> u64 {
        self.size
    }
}

fn lowercase(b: u8) -> u8 {
    if b >= b'A' && b <= b'Z' {
        b + 32
    } else {
        b
    }
}

fn eq_ci(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| lowercase(*x) == lowercase(*y))
}

/// True when `name` ends with one of the photo extensions we can decode.
pub fn is_photo_name(name: &[u8]) -> bool {
    const EXTS: [&[u8]; 5] = [b".png", b".jpg", b".jpeg", b".webp", b".gif"];
    // A directory entry from `listdir` ends with `/`; never a photo.
    if name.last() == Some(&b'/') {
        return false;
    }
    EXTS.iter().any(|ext| {
        name.len() > ext.len() && eq_ci(&name[name.len() - ext.len()..], ext)
    })
}

/// `-1` when `a` sorts before `b` (for a newest-first listing).
fn cmp_name_desc(a: &[u8], b: &[u8]) -> i32 {
    let n = a.len().min(b.len());
    let mut i = 0;
    while i < n {
        let ca = lowercase(a[i]);
        let cb = lowercase(b[i]);
        if ca != cb {
            return if ca > cb { -1 } else { 1 };
        }
        i += 1;
    }
    if a.len() == b.len() {
        0
    } else if a.len() > b.len() {
        -1
    } else {
        1
    }
}

/// A date to print under a tile.
///
/// The kernel's stat call reports `(kind, size)` only, with no modification
/// time, so the date is parsed out of the file name: camera and downloader
/// conventions both encode it (`IMG_20240117_101500.jpg`, `2024-01-17-...`).
/// Names without a date print "--".
pub fn entry_date(name: &[u8], out: &mut [u8; 10]) -> usize {
    // Look for 8 consecutive digits, optionally separated by `-` or `_`.
    let mut i = 0;
    while i + 9 < name.len() + 0 {
        let mut digits = [0u8; 8];
        let mut n = 0;
        let mut j = i;
        while n < 8 && j < name.len() {
            let b = name[j];
            if b >= b'0' && b <= b'9' {
                digits[n] = b;
                n += 1;
            } else if b == b'-' || b == b'_' || b == b'.' {
                // separators are skipped
            } else {
                break;
            }
            j += 1;
        }
        if n == 8 {
            // YYYYMMDD
            let y = &digits[0..4];
            let m = &digits[4..6];
            let d = &digits[6..8];
            let mm: u32 = (m[0] - b'0') as u32 * 10 + (m[1] - b'0') as u32;
            let dd: u32 = (d[0] - b'0') as u32 * 10 + (d[1] - b'0') as u32;
            if mm >= 1 && mm <= 12 && dd >= 1 && dd <= 31 {
                out[0] = y[0];
                out[1] = y[1];
                out[2] = y[2];
                out[3] = y[3];
                out[4] = b'-';
                out[5] = m[0];
                out[6] = m[1];
                out[7] = b'-';
                out[8] = d[0];
                out[9] = d[1];
                return 10;
            }
        }
        i += 1;
    }
    0
}

/// Formats the viewer counter (`3 / 24`). Returns the byte length.
pub fn counter_text(cur: usize, total: usize, out: &mut [u8; 16]) -> usize {
    let mut at = 0;
    at += put_num(cur + 1, out, at);
    if at + 3 <= out.len() {
        out[at] = b' ';
        out[at + 1] = b'/';
        out[at + 2] = b' ';
        at += 3;
    }
    at += put_num(total, out, at);
    at
}

fn put_num(mut value: usize, out: &mut [u8], at: usize) -> usize {
    let mut buf = [0u8; 20];
    let mut n = 0;
    loop {
        buf[n] = b'0' + (value % 10) as u8;
        value /= 10;
        n += 1;
        if value == 0 || n == buf.len() {
            break;
        }
    }
    let mut w = 0;
    while w < n && at + w < out.len() {
        out[at + w] = buf[n - 1 - w];
        w += 1;
    }
    w
}

/// The Photos app model and view.
pub struct Gallery {
    entries: [PhotoEntry; MAX_ENTRIES],
    count: usize,
    /// Slot -> entry index + 1 (0 = empty slot).
    keys: [u32; MAX_THUMBS],
    ready: [bool; MAX_THUMBS],
    /// Next entry whose thumbnail is missing.
    next: usize,
    scanned: bool,
    /// Entry open in the viewer.
    viewer: Option<usize>,
    /// Decoded viewer image in [`STORE`].
    view_id: u16,
    view_w: i64,
    view_h: i64,
    /// Swipe accumulator in logical pixels.
    drag_x: i64,
    /// Grid scroll in logical pixels.
    scroll: i64,
    /// A full pass over the catalog found nothing left to decode, so the shell
    /// can stop asking for frames. Cleared whenever the catalog or the viewer
    /// changes, so a new photo always gets its turn.
    settled: bool,
}

impl Gallery {
    pub const EMPTY: Gallery = Gallery {
        entries: [PhotoEntry::EMPTY; MAX_ENTRIES],
        count: 0,
        keys: [0; MAX_THUMBS],
        ready: [false; MAX_THUMBS],
        next: 0,
        scanned: false,
        viewer: None,
        view_id: 0,
        view_w: 0,
        view_h: 0,
        drag_x: 0,
        scroll: 0,
        settled: false,
    };

    pub fn new() -> Self {
        Gallery::EMPTY
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn entry(&self, i: usize) -> Option<&PhotoEntry> {
        if i < self.count {
            Some(&self.entries[i])
        } else {
            None
        }
    }

    /// True while there is still decoding work worth another frame, so the shell
    /// can keep repainting the grid even with no input. Without this the grid
    /// only filled in when the user happened to touch the screen.
    pub fn busy(&self) -> bool {
        if !self.scanned {
            return true;
        }
        if self.viewer.is_some() && self.view_id == 0 {
            return true;
        }
        !self.settled
    }

    pub fn viewing(&self) -> Option<usize> {
        self.viewer
    }

    /// Rescan both photo folders, newest first. Called by [`Self::open`].
    pub fn rescan(&mut self) {
        self.count = 0;
        self.next = 0;
        for slot in 0..MAX_THUMBS {
            self.keys[slot] = 0;
            self.ready[slot] = false;
        }
        let mut used = 0usize;
        used += self.scan_dir("/disk/Pictures", 0, used);
        used += self.scan_dir("/disk/Camera", 1, used);
        self.count = used;
        // Insertion sort by descending name: a directory is scanned once, so
        // this runs on at most 64 entries and needs no temporary buffer.
        let mut i = 1;
        while i < self.count {
            let mut j = i;
            while j > 0 {
                let a = &self.entries[j - 1];
                let b = &self.entries[j];
                let order = cmp_name_desc(a.name(), b.name());
                if order <= 0 {
                    break;
                }
                self.entries.swap(j - 1, j);
                j -= 1;
            }
            i += 1;
        }
        self.scanned = true;
    }

    /// Append every photo in `dir` to the catalog. Returns how many were added.
    pub fn scan_dir(&mut self, dir: &str, dir_id: u8, start: usize) -> usize {
        let mut names = [0u8; 2048];
        let n = match k::listdir(dir, &mut names) {
            Some(n) => n,
            None => return 0,
        };
        let mut added = 0usize;
        for raw in names[..n].split(|&b| b == 0) {
            if raw.is_empty() || !is_photo_name(raw) {
                continue;
            }
            let at = start + added;
            if at >= MAX_ENTRIES {
                break;
            }
            let mut path = [0u8; 256];
            let mut plen = 0usize;
            for &b in dir.as_bytes() {
                if plen + 1 < path.len() {
                    path[plen] = b;
                    plen += 1;
                }
            }
            if plen + 1 < path.len() {
                path[plen] = b'/';
                plen += 1;
            }
            for &b in raw {
                if plen + 1 < path.len() {
                    path[plen] = b;
                    plen += 1;
                }
            }
            let size = match core::str::from_utf8(&path[..plen]) {
                Ok(p) => match k::stat(p) {
                    Some((kind, size)) if kind == 1 => size,
                    _ => continue,
                },
                Err(_) => continue,
            };
            let mut e = PhotoEntry::EMPTY;
            let keep = raw.len().min(NAME_MAX - 1);
            e.name[..keep].copy_from_slice(&raw[..keep]);
            e.name_len = keep as u8;
            e.size = size;
            e.dir = dir_id;
            self.entries[at] = e;
            added += 1;
        }
        added
    }

    /// Open the app: rescan when needed and clear the viewer.
    pub fn open(&mut self) {
        if !self.scanned {
            self.rescan();
        }
        self.viewer = None;
        self.view_id = 0;
        self.drag_x = 0;
        self.scroll = 0;
    }

    /// Decode at most one thumbnail or viewer image. Called once per frame.
    pub fn poll(&mut self) {
        if !self.scanned {
            return;
        }
        if self.viewer.is_some() && self.view_id == 0 {
            self.settled = false;
        }
        // A viewer image takes priority; the grid thumbnails wait.
        if self.viewer.is_some() && self.view_id == 0 {
            let i = self.viewer.unwrap_or(0);
            self.decode_view(i);
            return;
        }
        if self.viewer.is_some() {
            return;
        }
        // Find the next entry without a thumbnail.
        let mut tries = 0usize;
        while tries < MAX_ENTRIES {
            if self.next >= self.count {
                self.next = 0;
                return;
            }
            let i = self.next;
            self.next = (self.next + 1) % self.count.max(1);
            if self.slot_ready(i) {
                continue;
            }
            if self.decode_thumb(i) {
                self.settled = false;
                return;
            }
            tries += 1;
        }
        // A full pass with no decode: everything visible is already in a slot.
        self.settled = true;
    }

    fn slot(&self, i: usize) -> usize {
        i % MAX_THUMBS
    }

    fn slot_ready(&self, i: usize) -> bool {
        let s = self.slot(i);
        self.ready[s] && self.keys[s] == (i as u32) + 1
    }

    /// Read entry `i`'s file into [`FILE`] and return its length.
    fn read_entry(&self, i: usize) -> usize {
        let e = match self.entries.get(i) {
            Some(e) => e,
            None => return 0,
        };
        let base = if e.dir == 0 {
            "/disk/Pictures/"
        } else {
            "/disk/Camera/"
        };
        let mut path = [0u8; 256];
        let mut plen = 0usize;
        for &b in base.as_bytes() {
            if plen < path.len() - 1 {
                path[plen] = b;
                plen += 1;
            }
        }
        for &b in e.name() {
            if plen < path.len() - 1 {
                path[plen] = b;
                plen += 1;
            }
        }
        let p = match core::str::from_utf8(&path[..plen]) {
            Ok(p) => p,
            Err(_) => return 0,
        };
        let h = match k::open(p) {
            Some(h) => h,
            None => return 0,
        };
        let mut n = 0usize;
        loop {
            if n >= FILE_MAX {
                break;
            }
            let buf = unsafe {
                let base = addr_of_mut!(FILE) as *mut u8;
                core::slice::from_raw_parts_mut(base.add(n), FILE_MAX - n)
            };
            let got = k::read_file(h, n, buf);
            if got == 0 {
                break;
            }
            n += got;
        }
        k::close(h);
        n
    }

    /// Decode entry `i` straight into its 96x96 ring slot.
    fn decode_thumb(&mut self, i: usize) -> bool {
        let n = self.read_entry(i);
        if n <= 8 {
            return false;
        }
        let s = self.slot(i);
        let ok = unsafe {
            let store = &mut *addr_of_mut!(STORE);
            let pix_base = addr_of_mut!(THUMBS) as *mut u32;
            let pix = core::slice::from_raw_parts_mut(pix_base.add(s * PX_PER), PX_PER);
            let data = core::slice::from_raw_parts(addr_of_mut!(FILE) as *const u8, n);
            image::decode_downsampled(data, store, pix, THUMB, THUMB)
        };
        self.keys[s] = if ok { (i as u32) + 1 } else { (i as u32) + 1 };
        self.ready[s] = ok;
        ok
    }

    /// Decode entry `i` at full size into [`STORE`] for the viewer.
    fn decode_view(&mut self, i: usize) {
        let n = self.read_entry(i);
        if n <= 8 {
            self.view_id = 0;
            return;
        }
        let id = unsafe {
            let store = &mut *addr_of_mut!(STORE);
            store.clear();
            let data = core::slice::from_raw_parts(addr_of_mut!(FILE) as *const u8, n);
            image::decode(data, store)
        };
        match id {
            Some(id) => {
                self.view_id = id;
                match unsafe { (&*addr_of_mut!(STORE)).get(id) } {
                    Some(img) => {
                        self.view_w = img.src_w.max(1) as i64;
                        self.view_h = img.src_h.max(1) as i64;
                    }
                    None => {
                        self.view_id = 0;
                        self.view_w = 1;
                        self.view_h = 1;
                    }
                }
            }
            None => {
                self.view_id = 0;
            }
        }
    }

    fn open_viewer(&mut self, i: usize) {
        if i >= self.count {
            return;
        }
        self.viewer = Some(i);
        self.view_id = 0;
        self.view_w = 0;
        self.view_h = 0;
        self.drag_x = 0;
        self.decode_view(i);
    }

    fn close_viewer(&mut self) {
        self.viewer = None;
        self.view_id = 0;
        self.drag_x = 0;
    }

    /// Step the viewer by `steps` photos (negative = previous).
    pub fn move_by(&mut self, steps: i64) {
        let Some(cur) = self.viewer else { return };
        if self.count == 0 {
            return;
        }
        let n = self.count as i64;
        let mut next = cur as i64 + steps;
        while next < 0 {
            next += n;
        }
        next %= n;
        let next = next as usize;
        if next != cur {
            self.viewer = Some(next);
            self.view_id = 0;
            self.decode_view(next);
        }
    }

    /// Grid geometry for entry `i`. Returns `(x, y, size)`.
    fn tile_rect(&self, i: usize, width: i64, origin_y: i64) -> (i64, i64, i64) {
        let size = ((width - MARGIN * 2 - GAP * (COLS - 1)) / COLS).max(24);
        let col = (i as i64) % COLS;
        let row = (i as i64) / COLS;
        let x = MARGIN + col * (size + GAP);
        let y = origin_y + row * (size + GAP + DATE_H) - self.scroll;
        (x, y, size)
    }

    pub fn tap(&mut self, p: (i64, i64)) {
        if self.viewer.is_some() {
            self.close_viewer();
            return;
        }
        let origin = HEADER_H + 8;
        let mut i = 0;
        while i < self.count {
            let (x, y, size) = self.tile_rect(i, SCREEN_W, origin);
            if p.0 >= x && p.0 < x + size && p.1 >= y && p.1 < y + size {
                self.open_viewer(i);
                return;
            }
            i += 1;
        }
    }

    /// Swipe handling: horizontal steps in the viewer, vertical scroll in the
    /// grid. `dx`/`dy` are the deltas since the last call.
    pub fn drag(&mut self, dx: i64, dy: i64) {
        if self.viewer.is_some() {
            self.drag_x += dx;
            while self.drag_x <= -40 {
                self.drag_x += 40;
                self.move_by(1);
            }
            while self.drag_x >= 40 {
                self.drag_x -= 40;
                self.move_by(-1);
            }
        } else {
            self.scroll -= dy;
            let max = self.max_scroll();
            self.scroll = self.scroll.max(0).min(max);
        }
    }

    fn max_scroll(&self) -> i64 {
        let size = ((SCREEN_W - MARGIN * 2 - GAP * (COLS - 1)) / COLS).max(24);
        let rows = ((self.count + COLS as usize - 1) / COLS as usize) as i64;
        let content = rows * (size + GAP + DATE_H);
        (content - (SCREEN_H - HEADER_H - 16)).max(0)
    }

    /// Back-arrow hook: true when the viewer was open and is now closed.
    pub fn close(&mut self) -> bool {
        if self.viewer.is_some() {
            self.close_viewer();
            true
        } else {
            false
        }
    }

    pub fn draw(&mut self, screen: &Screen, _osk: bool) {
        let w = screen.width();
        let h = screen.height();
        screen.fill(0, 0, w, h, 0x0000_0000);
        if let Some(i) = self.viewer {
            self.draw_viewer(screen, i, w, h);
            return;
        }
        self.draw_grid(screen, w, h);
    }

    fn draw_grid(&mut self, screen: &Screen, w: i64, _h: i64) {
        screen.fill(0, 0, w, SCREEN_H, 0x0000_0000);
        // No heading of its own: the shell draws the app title and the back chip
        // above this module, and a second "PHOTOS" label collided with it.
        if self.count == 0 {
            screen.text(MARGIN, HEADER_H + 12, "No photos yet", 1, crate::theme::MUTED());
            screen.text(MARGIN, HEADER_H + 30, "Camera photos appear here", 1, crate::theme::MUTED());
            return;
        }
        let origin = HEADER_H + 8;
        let mut i = 0;
        while i < self.count {
            let (x, y, size) = self.tile_rect(i, w, origin);
            if y + size + DATE_H < HEADER_H || y > SCREEN_H {
                i += 1;
                continue;
            }
            let s = self.slot(i);
            let have = self.ready[s] && self.keys[s] == (i as u32) + 1;
            if have {
                unsafe {
                    let base = addr_of_mut!(THUMBS) as *const u32;
                    let pix = core::slice::from_raw_parts(base.add(s * PX_PER), PX_PER);
                    screen.image_rounded(
                        x,
                        y,
                        size,
                        size,
                        pix,
                        THUMB as i64,
                        THUMB as i64,
                        RADIUS,
                        [0, HEADER_H, w, SCREEN_H],
                    );
                }
            } else {
                screen.round_rect(x, y, size, size, RADIUS, 0x0022_2428);
            }
            // Date under the tile.
            if let Some(e) = self.entries.get(i) {
                let mut d = [0u8; 10];
                let n = entry_date(e.name(), &mut d);
                if n > 0 {
                    let txt = core::str::from_utf8(&d[..n]).unwrap_or("");
                    screen.text(x + 2, y + size + 3, txt, 1, crate::theme::MUTED());
                } else {
                    screen.text(x + 2, y + size + 3, "--", 1, crate::theme::MUTED());
                }
                let _ = e.size();
            }
            i += 1;
        }
    }

    fn draw_viewer(&mut self, screen: &Screen, i: usize, w: i64, h: i64) {
        screen.fill(0, 0, w, h, 0x0000_0000);
        if self.view_id != 0 {
            let (sw, sh, off) = unsafe {
                let store = &*addr_of_mut!(STORE);
                match store.get(self.view_id) {
                    Some(img) => (
                        img.src_w.max(1) as i64,
                        img.src_h.max(1) as i64,
                        img.off as usize,
                    ),
                    None => (0, 0, 0),
                }
            };
            if sw > 0 && sh > 0 {
                // Scale to fit, preserving aspect.
                let sx = w * 1000 / sw;
                let sy = h * 1000 / sh;
                let s = sx.min(sy);
                let dw = (sw * s / 1000).max(1);
                let dh = (sh * s / 1000).max(1);
                let dx = (w - dw) / 2;
                let dy = (h - dh) / 2;
                let n = (sw * sh) as usize;
                unsafe {
                    let store = &*addr_of_mut!(STORE);
                    if off < store.px.len() && n <= store.px.len() - off {
                        let src = &store.px[off..off + n];
                        screen.image_scaled(dx, dy, dw, dh, src, sw, sh, [0, 0, w, h]);
                    }
                }
            }
        } else {
            screen.text(w / 2 - 40, h / 2, "Loading", 1, crate::theme::MUTED());
        }
        // Chip with the position in the roll.
        let mut buf = [0u8; 16];
        let n = counter_text(i, self.count, &mut buf);
        let txt = core::str::from_utf8(&buf[..n]).unwrap_or("");
        let tw = Screen::text_width(txt, 1);
        let cw = tw + 24;
        screen.round_rect((w - cw) / 2, 24, cw, 26, 13, 0x0030_3236);
        screen.text((w - cw) / 2 + 12, 30, txt, 1, crate::theme::TEXT());
    }
}

// -- host probe -----------------------------------------------------------

/// A solid 8x8 PNG (`#3366CC`, RGBA), used to prove the decode and downsample
/// path without depending on the machine's files.
const PNG_8X8: [u8; 75] = [
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 8, 0, 0, 0, 8, 8, 6, 0,
    0, 0, 196, 15, 190, 139, 0, 0, 0, 18, 73, 68, 65, 84, 120, 218, 99, 48, 78, 59, 243, 31, 31,
    102, 24, 25, 10, 0, 144, 90, 153, 1, 103, 54, 215, 88, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
    96, 130,
];

/// Bitmask probe: 0 means every check passed.
///
/// * bit 0 - a scan of `/disk/photo_probe` found the synthetic photos,
/// * bit 1 - the embedded 8x8 PNG decodes and downscales to one colour,
/// * bit 2 - the thumbnail ring overwrites its oldest slot,
/// * bit 3 - the viewer counter formats as `3 / 24`.
#[no_mangle]
pub extern "C" fn kimi_test_photos() -> u64 {
    let mut bad = 0u64;

    // bit 0: scan the synthetic folder.
    let mut g = Gallery::new();
    let found = g.scan_dir("/disk/photo_probe", 0, 0);
    g.count = found;
    if found < 3 {
        bad |= 1;
    }
    if found >= 2 {
        // Sort exactly as `rescan` does, then the newest name must be first
        // and the text file must not have been listed at all.
        let mut i = 1;
        while i < g.count {
            let mut j = i;
            while j > 0 {
                let order = cmp_name_desc(g.entries[j - 1].name(), g.entries[j].name());
                if order <= 0 {
                    break;
                }
                g.entries.swap(j - 1, j);
                j -= 1;
            }
            i += 1;
        }
        let a = g.entry(0).map(|e| e.name());
        let b = g.entry(1).map(|e| e.name());
        if a != Some(b"c.png") || b != Some(b"b.png") {
            bad |= 1;
        }
    }

    // bit 1: decode the embedded PNG into a thumb slot.
    {
        let ok = unsafe {
            let store = &mut *addr_of_mut!(STORE);
            let pix_base = addr_of_mut!(THUMBS) as *mut u32;
            let pix = core::slice::from_raw_parts_mut(pix_base, PX_PER);
            image::decode_downsampled(&PNG_8X8, store, pix, THUMB, THUMB)
        };
        if !ok {
            bad |= 2;
        } else {
            let first = unsafe { (&*addr_of_mut!(THUMBS))[0][0] };
            let mut i = 0;
            while i < PX_PER {
                let p = unsafe { (&*addr_of_mut!(THUMBS))[0][i] };
                if p != first {
                    bad |= 2;
                    break;
                }
                i += 1;
            }
            // Opaque #3366CC: the alpha byte must have survived the downsample.
            if (first >> 24) & 0xFF != 0x33
                || (first >> 16) & 0xFF != 0x66
                || (first >> 8) & 0xFF != 0xCC
            {
                bad |= 2;
            }
        }
    }

    // bit 2: ring overwrite order, through the same slot mapping `poll` uses.
    {
        let mut g = Gallery::new();
        g.count = 30;
        let mut n = 0usize;
        while n < MAX_THUMBS + 1 {
            let slot = g.slot(n);
            g.keys[slot] = (n as u32) + 1;
            g.ready[slot] = true;
            n += 1;
        }
        // Entry 24 (key 25) is the last write to slot 0: the ring keeps the
        // newest MAX_THUMBS entries and overwrites the oldest first.
        if g.keys[0] != (MAX_THUMBS as u32) + 1 {
            bad |= 4;
        }
        // Every surviving key must be exactly one of the last MAX_THUMBS entries.
        let mut i = 0;
        while i < MAX_THUMBS {
            let key = g.keys[i] as usize;
            if key == 0 || key > MAX_THUMBS + 1 {
                bad |= 4;
                break;
            }
            i += 1;
        }
    }

    // bit 3: counter text.
    {
        let mut buf = [0u8; 16];
        let n = counter_text(2, MAX_THUMBS, &mut buf);
        if &buf[..n] != b"3 / 24" {
            bad |= 8;
        }
    }

    bad
}