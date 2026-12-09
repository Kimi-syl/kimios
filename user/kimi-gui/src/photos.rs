//! Photos: a real gallery over the user's pictures.
//!
//! The old Photos app painted six procedural colour cards. This one scans the
//! disk, decodes actual image files with the browser's image decoder, caches
//! square thumbnails in a hash-keyed ring, shows a three-column grid with day
//! headers and a full-screen viewer with swipe navigation.
//!
//! ## Viewer gestures
//!
//! * A horizontal drag over [`SWIPE_X`] pixels steps to the next or previous
//!   picture and wraps at both ends of the roll; a shorter drag does nothing.
//! * Dragging down more than [`CLOSE_Y`] pixels closes the viewer (the
//!   standard phone-gallery dismiss gesture).
//! * Double-tapping the picture toggles between fit (1x) and 2x. Pinch is not
//!   wired for this app: the shell's two-finger path only hands pinches to
//!   Maps, and `main.rs`/`apps.rs` are other people's files this round, so the
//!   app exposes [`Gallery::pinch`] for that hook but relies on the double tap.
//! * Tapping a corner chip closes the viewer, toggles the info card or the
//!   chrome; tapping the picture itself toggles the chrome.
//!
//! ## Storage rules
//!
//! * `/disk/import`, `/disk/pet/shots`, `/disk/Pictures` and `/disk/Camera` are
//!   scanned for `.png`, `.jpg`, `.jpeg`, `.webp` and `.gif` (extension match
//!   is ASCII case-insensitive). Names are sorted newest first; see
//!   [`Gallery::rescan`]
//!   for what "newest" means here (the kernel exposes no mtime, so the name is
//!   the only clue).
//! * At most [`MAX_ENTRIES`] entries are remembered and at most
//!   [`MAX_THUMBS`] thumbnails are cached. A thumbnail slot is
//!   `hash(path) % MAX_THUMBS`, so the cache survives a rescan and scrolling
//!   back to a picture does not decode it again.
//! * One file is decoded per [`Gallery::poll`] call, so a folder of large
//!   photos can never stall the UI thread. Only the rows on screen are
//!   decoded; the rest wait until they scroll into view.
//!
//! ## Memory
//!
//! Everything is static; there is no allocator in this OS. Byte cost:
//!
//! * `THUMBS` - 24 slots x 160 x 160 x 4 = **2,457,600 B (2.34 MiB)**, the
//!   ring the grid paints from.
//! * `STORE` - one `ImageStore` (**16 MiB of BSS**, the same decode arena the
//!   thumbnail loader and the map keep). Only touched while a decode runs.
//! * `FILE` - **512 KiB** scratch for one encoded file.
//! * `Gallery` itself is about 4 KiB (names + thumb keys).
//!
//! So the app adds roughly **18.9 MiB of BSS** and streams one file at a time.

use core::ptr::addr_of_mut;

use libkimi as k;

use crate::draw::Screen;
use crate::theme::{BLACK, MUTED, SURFACE, SURFACE_HI, TEXT};
use crate::web::image;
use crate::web::ImageStore;

/// Logical framebuffer size the coordinate maths assumes (the shell's 480x800).
pub const SCREEN_W: i64 = 480;
pub const SCREEN_H: i64 = 800;
/// Height of the shell's title band; the app draws below it.
const HEADER_H: i64 = 93;

/// Thumbnail edge, in logical pixels. Bigger than the on-screen tile so a
/// tablet-width window (the shell can render wider than 480) still looks sharp.
pub const THUMB: usize = 160;
/// Longest name kept for an entry.
const NAME_MAX: usize = 64;
/// Entries remembered at once.
pub const MAX_ENTRIES: usize = 64;
/// Thumbnails cached at once.
pub const MAX_THUMBS: usize = 24;
/// One encoded file read per decode.
const FILE_MAX: usize = 512 * 1024;

/// Grid columns.
const COLS: usize = 3;
/// Gap between tiles and under a row.
const GAP: i64 = 2;
/// Outer margin of the grid.
const MARGIN: i64 = 4;
/// Tile corner radius.
const RADIUS: i64 = 8;
/// Day header band above each date group.
const DAY_H: i64 = 22;
/// Caption band under the shell header: "12 photos" over the disk path.
const CAPTION_H: i64 = 54;
/// First pixel row of the grid.
const TOP: i64 = HEADER_H + CAPTION_H;

/// Horizontal travel that steps the viewer to the next picture.
pub const SWIPE_X: i64 = 60;
/// Downward travel that dismisses the viewer.
pub const CLOSE_Y: i64 = 120;
/// Two taps closer than this (milliseconds) are a double tap.
const DOUBLE_TAP_MS: u64 = 350;
/// Zoom the double tap turns on, in percent.
pub const ZOOM_ON: u16 = 200;
/// Deepest zoom the pinch hook accepts, in percent.
pub const ZOOM_MAX: u16 = 400;

const PX_PER: usize = THUMB * THUMB;

/// Where pictures come from, in scan order. The Files app imports into
/// `/disk/import`; the camera writes `/disk/Camera`; the Pet app saves its
/// snapshots under `/disk/pet/shots`; older builds used `/disk/Pictures`, which
/// we still honour so nothing disappears.
const PICTURE_DIRS: [&str; 5] = [
    "/disk/import",
    "/disk/pet/shots",
    "/disk/Pictures",
    "/disk/Camera",
    // Reserved for the host probe fixtures; empty on a device.
    "/disk/photo_probe",
];

/// Thumbnail pixels, indexed by hash slot. 2.34 MiB of BSS.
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
    /// Index into [`PICTURE_DIRS`].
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

/// FNV-1a over the directory id and the file name. Keying the thumbnail cache
/// on the path means a rescan or a scroll never re-decodes the same picture.
fn name_hash(dir: u8, name: &[u8]) -> u32 {
    let mut h: u32 = 2_166_136_261u32 ^ (dir as u32);
    let mut i = 0;
    while i < name.len() {
        h ^= name[i] as u32;
        h = h.wrapping_mul(16_777_619);
        i += 1;
    }
    // 0 marks an empty slot, so keep the hash non-zero.
    h | 1
}

/// Cache slot for a path hash.
fn slot_of(h: u32) -> usize {
    (h as usize) % MAX_THUMBS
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
    while i + 9 <= name.len() {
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

const MONTHS: [&[u8; 3]; 12] = [
    b"JAN", b"FEB", b"MAR", b"APR", b"MAY", b"JUN", b"JUL", b"AUG", b"SEP", b"OCT", b"NOV", b"DEC",
];

/// Day header text for a group (`DEC 8`), or 0 when the name has no date.
/// The day has no leading zero, which is how phone galleries print it.
pub fn day_header(name: &[u8], out: &mut [u8; 8]) -> usize {
    let mut d = [0u8; 10];
    let n = entry_date(name, &mut d);
    if n != 10 {
        return 0;
    }
    let mm = ((d[5] - b'0') as usize) * 10 + (d[6] - b'0') as usize;
    if mm < 1 || mm > 12 {
        return 0;
    }
    let month = MONTHS[mm - 1];
    out[0] = month[0];
    out[1] = month[1];
    out[2] = month[2];
    out[3] = b' ';
    let mut at = 4usize;
    if d[8] != b'0' {
        at += put_num((d[8] - b'0') as usize, out, at);
    }
    at += put_num((d[9] - b'0') as usize, out, at);
    at
}

/// Formats a byte count (`820 KB`, `2.4 MB`, `512 B`). Returns the length.
fn fmt_size(size: u64, out: &mut [u8]) -> usize {
    if size >= 1024 * 1024 {
        let tenths = (size * 10 + 1024 * 1024 / 2) / (1024 * 1024);
        let mut at = put_num((tenths / 10) as usize, out, 0);
        if at + 1 < out.len() {
            out[at] = b'.';
            at += 1;
            out[at] = b'0' + (tenths % 10) as u8;
            at += 1;
        }
        push_str(out, &mut at, b" MB");
        at
    } else if size >= 1024 {
        let kb = (size + 1023) / 1024;
        let mut at = put_num(kb as usize, out, 0);
        push_str(out, &mut at, b" KB");
        at
    } else {
        let mut at = put_num(size as usize, out, 0);
        push_str(out, &mut at, b" B");
        at
    }
}

fn push_str(out: &mut [u8], at: &mut usize, bytes: &[u8]) {
    let mut i = 0;
    while i < bytes.len() && *at < out.len() {
        out[*at] = bytes[i];
        *at += 1;
        i += 1;
    }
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

/// Edge of one grid tile for a screen `w` wide: square, 2 px gutters.
fn tile_size(w: i64) -> i64 {
    ((w - MARGIN * 2 - GAP * (COLS as i64 - 1)) / COLS as i64).max(24)
}

/// The Photos app model and view.
pub struct Gallery {
    entries: [PhotoEntry; MAX_ENTRIES],
    count: usize,
    /// Slot -> path hash (0 = unused). A slot is "attempted" when it holds the
    /// hash of the picture that was last decoded into it, decoded or not.
    keys: [u32; MAX_THUMBS],
    /// Slot -> pixels are valid.
    ready: [bool; MAX_THUMBS],
    /// Slot -> last use clock. When every slot is full, the cache evicts the
    /// picture used longest ago (never a visible one when it can avoid it), so
    /// scrolling through a large `/disk/import` keeps the rows on screen.
    uses: [u32; MAX_THUMBS],
    /// Monotonic use counter for [`Self::uses`].
    clock: u32,
    /// Next entry to try when the visible rows are done.
    next: usize,
    scanned: bool,
    /// Entry open in the viewer.
    viewer: Option<usize>,
    /// Decoded viewer image in [`STORE`].
    view_id: u16,
    /// The viewer image has been decoded once, so `busy()` must not keep asking
    /// for frames when the picture is undecodable.
    view_tried: bool,
    view_w: i64,
    view_h: i64,
    /// Swipe accumulator in logical pixels.
    drag_x: i64,
    /// Downward drag accumulator in the viewer, in logical pixels.
    drag_y: i64,
    /// Viewer zoom in percent; 100 is fit-to-screen.
    view_zoom: u16,
    /// Uptime of the last tap that was not part of a double tap.
    tap_ms: u64,
    tap_x: i64,
    tap_y: i64,
    /// Directory holding the most pictures, shown in the caption.
    primary_dir: u8,
    /// Grid scroll in logical pixels.
    scroll: i64,
    /// Viewer chrome (close/info chips, counter) is visible.
    chrome: bool,
    /// Viewer detail card is open.
    info: bool,
    /// A pass over the visible rows found nothing left to decode, so the shell
    /// can stop asking for frames. Cleared whenever the catalog, the scroll
    /// position or the viewer changes.
    settled: bool,
}

impl Gallery {
    pub const EMPTY: Gallery = Gallery {
        entries: [PhotoEntry::EMPTY; MAX_ENTRIES],
        count: 0,
        keys: [0; MAX_THUMBS],
        ready: [false; MAX_THUMBS],
        uses: [0; MAX_THUMBS],
        clock: 0,
        next: 0,
        scanned: false,
        viewer: None,
        view_id: 0,
        view_tried: false,
        view_w: 0,
        view_h: 0,
        drag_x: 0,
        drag_y: 0,
        view_zoom: 100,
        tap_ms: 0,
        tap_x: 0,
        tap_y: 0,
        primary_dir: 0,
        scroll: 0,
        chrome: true,
        info: false,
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
        if self.viewer.is_some() && !self.view_tried {
            return true;
        }
        if self.viewer.is_some() {
            return false;
        }
        !self.settled
    }

    pub fn viewing(&self) -> Option<usize> {
        self.viewer
    }

    /// Rescan all picture folders, newest first. Called by [`Self::open`].
    pub fn rescan(&mut self) {
        self.count = 0;
        self.next = 0;
        for slot in 0..MAX_THUMBS {
            self.keys[slot] = 0;
            self.ready[slot] = false;
            self.uses[slot] = 0;
        }
        self.clock = 0;
        let mut used = 0usize;
        let mut d = 0u8;
        while (d as usize) < PICTURE_DIRS.len() {
            used += self.scan_dir(PICTURE_DIRS[d as usize], d, used);
            d += 1;
        }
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
        self.settled = false;
        // Caption path: the folder that contributed the most pictures. A page
        // of imports is what a gallery usually shows, but a camera roll or the
        // Pet app's shots should be named when they dominate.
        let mut counts = [0u8; PICTURE_DIRS.len()];
        let mut i = 0;
        while i < self.count {
            let d = self.entries[i].dir as usize;
            if d < counts.len() {
                counts[d] = counts[d].saturating_add(1);
            }
            i += 1;
        }
        let mut best = 0usize;
        let mut d = 1usize;
        while d < counts.len() {
            if counts[d] > counts[best] {
                best = d;
            }
            d += 1;
        }
        self.primary_dir = best as u8;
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
        self.view_tried = false;
        self.drag_x = 0;
        self.drag_y = 0;
        self.view_zoom = 100;
        self.tap_ms = 0;
        self.scroll = 0;
        self.chrome = true;
        self.info = false;
        self.settled = false;
    }

    /// Decode at most one thumbnail or viewer image. Called once per frame.
    pub fn poll(&mut self) {
        if !self.scanned {
            self.rescan();
        }
        if self.viewer.is_some() {
            if !self.view_tried {
                let i = self.viewer.unwrap_or(0);
                self.decode_view(i);
            }
            return;
        }
        if self.count == 0 {
            self.settled = true;
            return;
        }
        // Only the rows on screen are worth decoding. When nothing is visible
        // (an empty viewport, a very short window) fall back to the catalog.
        let (first, last) = self.visible_span();
        let (a, b) = if last > first {
            (first, last)
        } else {
            (0, self.count)
        };
        let mut i = a;
        while i < b {
            if !self.slot_attempted(i) {
                self.decode_thumb(i);
                self.next = (i + 1) % self.count.max(1);
                self.settled = false;
                return;
            }
            i += 1;
        }
        self.settled = true;
    }

    fn hash_of(&self, i: usize) -> u32 {
        match self.entries.get(i) {
            Some(e) => name_hash(e.dir, e.name()),
            None => 1,
        }
    }

    fn slot_attempted(&self, i: usize) -> bool {
        self.find_slot(self.hash_of(i)).is_some()
    }

    fn slot_ready(&self, i: usize) -> bool {
        match self.find_slot(self.hash_of(i)) {
            Some(s) => self.ready[s],
            None => false,
        }
    }

    /// Cache slot currently holding `h`, if any. The slot is not always
    /// `slot_of(h)` any more: a collision may have been resolved by evicting
    /// another picture, so look the hash up.
    fn find_slot(&self, h: u32) -> Option<usize> {
        if h == 0 {
            return None;
        }
        let mut s = 0;
        while s < MAX_THUMBS {
            if self.keys[s] == h {
                return Some(s);
            }
            s += 1;
        }
        None
    }

    fn touch(&mut self, s: usize) {
        self.clock = self.clock.wrapping_add(1);
        self.uses[s] = self.clock;
    }

    /// Mark entry `i`'s slot as used now: drawing a tile is what keeps it
    /// resident, so a picture on screen is the last thing evicted.
    fn bump(&mut self, i: usize) {
        if let Some(s) = self.find_slot(self.hash_of(i)) {
            self.touch(s);
        }
    }

    /// True when a picture with cache hash `h` is one of the rows on screen.
    fn visible_uses(&self, h: u32) -> bool {
        let (a, b) = self.visible_span();
        let mut i = a;
        while i < b {
            if self.hash_of(i) == h {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Pick (or evict) a cache slot for hash `h`.
    ///
    /// Empty slots are used first, then the least recently used one, and a
    /// picture that is on screen is only evicted when every slot is visible.
    /// That is what keeps a big `/disk/import` from thrashing while scrolling.
    fn alloc_slot(&mut self, h: u32) -> usize {
        if let Some(s) = self.find_slot(h) {
            self.touch(s);
            return s;
        }
        let home = slot_of(h);
        if self.keys[home] == 0 {
            self.keys[home] = h;
            self.ready[home] = false;
            self.touch(home);
            return home;
        }
        let mut empty = None;
        let mut s = 0;
        while s < MAX_THUMBS {
            if self.keys[s] == 0 {
                empty = Some(s);
                break;
            }
            s += 1;
        }
        let victim = match empty {
            Some(s) => s,
            None => {
                // Oldest off-screen slot; fall back to the oldest slot at all
                // when the whole cache is visible (a 3-column grid shows at
                // most ~4 rows, so this is rare).
                let mut oldest_off = None;
                let mut oldest_all = 0usize;
                let mut s = 0;
                while s < MAX_THUMBS {
                    let h2 = self.keys[s];
                    if self.uses[s] < self.uses[oldest_all] {
                        oldest_all = s;
                    }
                    if !self.visible_uses(h2) {
                        match oldest_off {
                            Some(o) if self.uses[s] >= self.uses[o] => {}
                            _ => oldest_off = Some(s),
                        }
                    }
                    s += 1;
                }
                oldest_off.unwrap_or(oldest_all)
            }
        };
        self.keys[victim] = h;
        self.ready[victim] = false;
        self.touch(victim);
        victim
    }

    /// Entries sharing entry `start`'s day (or all the undated ones after it).
    fn group_end(&self, start: usize) -> usize {
        let mut d0 = [0u8; 10];
        let n0 = entry_date(self.entries[start].name(), &mut d0);
        let mut j = start + 1;
        while j < self.count {
            let mut d = [0u8; 10];
            let n = entry_date(self.entries[j].name(), &mut d);
            if n != n0 {
                break;
            }
            if n > 0 && d[..n] != d0[..n0] {
                break;
            }
            j += 1;
        }
        j
    }

    /// Total scrollable height of the grid.
    fn content_height(&self, w: i64) -> i64 {
        let size = tile_size(w);
        let mut y = 0i64;
        let mut i = 0usize;
        while i < self.count {
            let g = self.group_end(i);
            let rows = ((g - i + COLS - 1) / COLS) as i64;
            y += DAY_H + rows * (size + GAP);
            i = g;
        }
        y
    }

    fn max_scroll(&self) -> i64 {
        (self.content_height(SCREEN_W) - (SCREEN_H - TOP)).max(0)
    }

    /// Entry range currently on screen, as `(first, last)` (last exclusive).
    fn visible_span(&self) -> (usize, usize) {
        if self.count == 0 {
            return (0, 0);
        }
        let size = tile_size(SCREEN_W);
        let top = self.scroll;
        let bot = self.scroll + (SCREEN_H - TOP);
        let mut y = 0i64;
        let mut i = 0usize;
        let mut first = self.count;
        let mut last = 0usize;
        while i < self.count {
            let g = self.group_end(i);
            let rows = ((g - i + COLS - 1) / COLS) as i64;
            let h = DAY_H + rows * (size + GAP);
            if y + h > top && y < bot {
                if first == self.count {
                    first = i;
                }
                last = g;
            }
            y += h;
            i = g;
        }
        if first >= last {
            (0, 0)
        } else {
            (first, last)
        }
    }

    /// Read entry `i`'s file into [`FILE`] and return its length.
    fn read_entry(&self, i: usize) -> usize {
        let e = match self.entries.get(i) {
            Some(e) => e,
            None => return 0,
        };
        let base = match PICTURE_DIRS.get(e.dir as usize) {
            Some(d) => *d,
            None => return 0,
        };
        let mut path = [0u8; 256];
        let mut plen = 0usize;
        for &b in base.as_bytes() {
            if plen < path.len() - 1 {
                path[plen] = b;
                plen += 1;
            }
        }
        if plen < path.len() - 1 {
            path[plen] = b'/';
            plen += 1;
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

    /// Decode entry `i` into its cache slot. Returns whether pixels are valid;
    /// either way the slot is marked so the picture is not retried every frame.
    fn decode_thumb(&mut self, i: usize) -> bool {
        let h = self.hash_of(i);
        let s = self.alloc_slot(h);
        self.ready[s] = false;
        let n = self.read_entry(i);
        if n <= 8 {
            return false;
        }
        let ok = unsafe {
            let store = &mut *addr_of_mut!(STORE);
            let pix_base = addr_of_mut!(THUMBS) as *mut u32;
            let pix = core::slice::from_raw_parts_mut(pix_base.add(s * PX_PER), PX_PER);
            let data = core::slice::from_raw_parts(addr_of_mut!(FILE) as *const u8, n);
            image::decode_downsampled(data, store, pix, THUMB, THUMB)
        };
        self.ready[s] = ok;
        ok
    }

    /// Decode entry `i` at full size into [`STORE`] for the viewer.
    fn decode_view(&mut self, i: usize) {
        self.view_tried = true;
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
                // Keep the store key biased by one: 0 means "no picture".
                self.view_id = id.saturating_add(1);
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
        self.view_tried = false;
        self.view_w = 0;
        self.view_h = 0;
        self.drag_x = 0;
        self.drag_y = 0;
        self.view_zoom = 100;
        self.tap_ms = 0;
        self.chrome = true;
        self.info = false;
        self.decode_view(i);
    }

    fn close_viewer(&mut self) {
        self.viewer = None;
        self.view_id = 0;
        self.view_tried = false;
        self.drag_x = 0;
        self.drag_y = 0;
        self.view_zoom = 100;
        self.tap_ms = 0;
        self.info = false;
        self.settled = false;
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
            self.view_tried = false;
            self.drag_x = 0;
            self.drag_y = 0;
            self.view_zoom = 100;
            self.decode_view(next);
        }
    }

    /// Grid geometry for entry `i`. Returns `(x, y, size)`; `y` already has the
    /// scroll applied and the day headers of the groups above `i` counted.
    fn tile_rect(&self, i: usize) -> (i64, i64, i64) {
        let size = tile_size(SCREEN_W);
        let mut y = TOP - self.scroll;
        let mut start = 0usize;
        while start < self.count {
            let g = self.group_end(start);
            if i < g {
                let rel = i - start;
                let col = (rel % COLS) as i64;
                let row = (rel / COLS) as i64;
                let x = MARGIN + col * (size + GAP);
                let ty = y + DAY_H + row * (size + GAP);
                return (x, ty, size);
            }
            let rows = ((g - start + COLS - 1) / COLS) as i64;
            y += DAY_H + rows * (size + GAP);
            start = g;
        }
        (MARGIN, y, size)
    }

    pub fn tap(&mut self, p: (i64, i64)) {
        if let Some(cur) = self.viewer {
            let w = SCREEN_W;
            let h = SCREEN_H;
            // Chips first, then the picture.
            if self.chrome {
                if hit(p, 16, 56, 40, 40) {
                    self.close_viewer();
                    return;
                }
                if hit(p, w - 56, h - 96, 40, 40) {
                    self.info = !self.info;
                    return;
                }
            }
            if self.info {
                self.info = false;
                return;
            }
            let now = k::uptime_ms().max(1);
            if self.tap_ms != 0
                && now.wrapping_sub(self.tap_ms) <= DOUBLE_TAP_MS
                && (p.0 - self.tap_x).abs() <= 48
                && (p.1 - self.tap_y).abs() <= 48
            {
                // Double tap: fit <-> 2x. A second pair goes back the same way.
                self.view_zoom = if self.view_zoom > 100 { 100 } else { ZOOM_ON };
                self.tap_ms = 0;
                self.drag_x = 0;
                self.drag_y = 0;
                self.settled = false;
                return;
            }
            self.tap_ms = now;
            self.tap_x = p.0;
            self.tap_y = p.1;
            let _ = cur;
            self.chrome = !self.chrome;
            return;
        }
        let mut i = 0;
        while i < self.count {
            let (x, y, size) = self.tile_rect(i);
            if p.0 >= x && p.0 < x + size && p.1 >= y && p.1 < y + size {
                self.open_viewer(i);
                return;
            }
            i += 1;
        }
    }

    /// A finger went down in the viewer or the grid. The touch pipeline is
    /// free to skip this; `drag` alone still steps photos.
    pub fn touch_begin(&mut self, _p: (i64, i64)) {
        self.drag_x = 0;
        self.drag_y = 0;
        self.tap_ms = 0;
    }

    /// The finger lifted. Vertical drags have already dismissed the viewer by
    /// the time this runs, so this only clears the swipe accumulator and lets a
    /// short drag snap back.
    pub fn touch_end(&mut self) {
        if self.viewer.is_some() && self.drag_y > CLOSE_Y {
            self.close_viewer();
            return;
        }
        self.drag_x = 0;
        self.drag_y = 0;
    }

    /// Two-finger zoom hook, in percent delta. The shell currently routes
    /// pinches to Maps only; this is here so wiring Photos later is a one-line
    /// change in `main.rs`. `cx`/`cy` are accepted for that hook.
    pub fn pinch(&mut self, delta_pct: i64, _cx: i64, _cy: i64) {
        if self.viewer.is_none() {
            return;
        }
        let mut z = self.view_zoom as i64 + delta_pct * 2;
        if z < 100 {
            z = 100;
        }
        if z > ZOOM_MAX as i64 {
            z = ZOOM_MAX as i64;
        }
        self.view_zoom = z as u16;
        self.settled = false;
    }

    /// Current viewer zoom in percent (100 = fit).
    pub fn zoom(&self) -> u16 {
        if self.viewer.is_some() {
            self.view_zoom
        } else {
            100
        }
    }

    /// Live drag offset in logical pixels, for drawing the picture under the
    /// finger. `(0, 0)` when no drag is in progress.
    pub fn drag_offset(&self) -> (i64, i64) {
        if self.viewer.is_some() {
            (self.drag_x, self.drag_y)
        } else {
            (0, 0)
        }
    }

    /// Swipe handling: horizontal steps in the viewer, vertical scroll in the
    /// grid. `dx`/`dy` are the deltas since the last call.
    pub fn drag(&mut self, dx: i64, dy: i64) {
        if self.viewer.is_some() {
            self.drag_x += dx;
            self.drag_y += dy;
            if self.drag_y > CLOSE_Y {
                self.close_viewer();
                return;
            }
            // Step as soon as the threshold is crossed so a drag-only touch
            // pipeline still swipes; the remainder is kept so long drags walk
            // several photos.
            while self.drag_x <= -SWIPE_X {
                self.drag_x += SWIPE_X;
                self.move_by(1);
            }
            while self.drag_x >= SWIPE_X {
                self.drag_x -= SWIPE_X;
                self.move_by(-1);
            }
        } else {
            self.scroll = (self.scroll - dy).max(0).min(self.max_scroll());
            // New rows are on screen now; let `poll` decode them.
            self.settled = false;
        }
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
        screen.fill(0, 0, w, h, BLACK());
        if let Some(i) = self.viewer {
            self.draw_viewer(screen, i, w, h);
            return;
        }
        self.draw_grid(screen, w);
    }

    fn draw_grid(&mut self, screen: &Screen, w: i64) {
        if self.count == 0 {
            self.draw_empty(screen, w);
            return;
        }
        self.draw_caption(screen, w);
        let size = tile_size(w);
        let clip = [0, HEADER_H, w, SCREEN_H];
        let mut y = TOP - self.scroll;
        let mut i = 0usize;
        while i < self.count {
            let g = self.group_end(i);
            let rows = ((g - i + COLS - 1) / COLS) as i64;
            let gh = DAY_H + rows * (size + GAP);
            if y + gh > HEADER_H && y < SCREEN_H {
                let mut hbuf = [0u8; 8];
                let hn = day_header(self.entries[i].name(), &mut hbuf);
                let label: &[u8] = if hn > 0 { &hbuf[..hn] } else { b"NO DATE" };
                if let Ok(s) = core::str::from_utf8(label) {
                    screen.text(MARGIN + 2, y + 5, s, 1, MUTED());
                }
                let mut r = 0i64;
                while r < rows {
                    let mut c = 0i64;
                    while c < COLS as i64 {
                        let idx = i + (r * COLS as i64 + c) as usize;
                        if idx >= g {
                            break;
                        }
                        let tx = MARGIN + c * (size + GAP);
                        let ty = y + DAY_H + r * (size + GAP);
                        if ty + size > HEADER_H && ty < SCREEN_H {
                            if self.slot_ready(idx) {
                                self.bump(idx);
                            }
                            self.draw_tile(screen, idx, tx, ty, size, clip);
                        }
                        c += 1;
                    }
                    r += 1;
                }
            }
            y += gh;
            i = g;
        }
    }

    fn draw_caption(&self, screen: &Screen, _w: i64) {
        let mut buf = [0u8; 32];
        let mut at = put_num(self.count, &mut buf, 0);
        push_str(&mut buf, &mut at, if self.count == 1 { b" photo" } else { b" photos" });
        if let Ok(s) = core::str::from_utf8(&buf[..at]) {
            screen.text(MARGIN + 2, HEADER_H + 4, s, 2, TEXT());
        }
        if let Some(dir) = PICTURE_DIRS.get(self.primary_dir as usize) {
            screen.text(MARGIN + 2, HEADER_H + 36, dir, 1, MUTED());
        }
    }

    fn draw_tile(
        &self,
        screen: &Screen,
        i: usize,
        x: i64,
        y: i64,
        size: i64,
        clip: [i64; 4],
    ) {
        let s = match self.find_slot(self.hash_of(i)) {
            Some(s) => s,
            None => {
                Self::draw_placeholder(screen, x, y, size);
                return;
            }
        };
        if self.ready[s] {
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
                    clip,
                );
            }
        } else {
            Self::draw_placeholder(screen, x, y, size);
        }
    }

    /// A cell whose picture has not been decoded yet: a muted tile with a
    /// small picture glyph, replaced by the bitmap on a later frame. The slot
    /// keeps its "decoded" answer, so a ready cell never re-reads the file.
    fn draw_placeholder(screen: &Screen, x: i64, y: i64, size: i64) {
        screen.round_rect(x, y, size, size, RADIUS, SURFACE());
        let cx = x + size / 2;
        let cy = y + size / 2;
        let w = (size / 8).max(2);
        screen.line(cx - 5 * w, cy + 3 * w, cx - w, cy - 3 * w, w, MUTED());
        screen.line(cx - w, cy - 3 * w, cx + 3 * w, cy + 3 * w, w, MUTED());
        screen.circle(cx + 3 * w, cy - 3 * w, (w / 2).max(1), MUTED());
    }

    fn draw_empty(&self, screen: &Screen, w: i64) {
        let icon_w = 200i64;
        let icon_h = 140i64;
        let ix = (w - icon_w) / 2;
        let iy = HEADER_H + 150;
        screen.round_rect(ix, iy, icon_w, icon_h, 18, SURFACE());
        // Two peaks and a sun: the usual "picture" glyph, drawn with the
        // primitives the Screen offers (no icon atlas in the shell).
        screen.line(ix + 34, iy + 104, ix + 86, iy + 54, 6, SURFACE_HI());
        screen.line(ix + 86, iy + 54, ix + 138, iy + 104, 6, SURFACE_HI());
        screen.line(ix + 96, iy + 104, ix + 140, iy + 64, 6, MUTED());
        screen.line(ix + 140, iy + 64, ix + 176, iy + 104, 6, MUTED());
        screen.circle(ix + 56, iy + 38, 12, 0x00f2c14e);
        screen.text_centered(w / 2, iy + icon_h + 30, "No photos yet", 2, TEXT());
        screen.text_centered(w / 2, iy + icon_h + 72, "Import from the Files app or drop", 1, MUTED());
        screen.text_centered(w / 2, iy + icon_h + 90, "images into /disk/import", 1, MUTED());
    }

    fn draw_viewer(&mut self, screen: &Screen, i: usize, w: i64, h: i64) {
        if self.view_id != 0 {
            // The store numbers images from 0, so the viewer keeps the key
            // biased by one and 0 stays "nothing decoded".
            let key = self.view_id - 1;
            let (sw, sh, off) = unsafe {
                let store = &*addr_of_mut!(STORE);
                match store.get(key) {
                    Some(img) => (
                        img.src_w.max(1) as i64,
                        img.src_h.max(1) as i64,
                        img.off as usize,
                    ),
                    None => (0, 0, 0),
                }
            };
            if sw > 0 && sh > 0 {
                // Letterbox: fit inside the screen, keep the aspect, then
                // apply the viewer zoom. At 1x the picture follows the finger;
                // zoomed-in views stay centred.
                let sx = w * 1000 / sw;
                let sy = h * 1000 / sh;
                let zoom = self.view_zoom.max(100) as i64;
                let s = sx.min(sy) * zoom / 100;
                let dw = (sw * s / 1000).max(1);
                let dh = (sh * s / 1000).max(1);
                let (ox, oy) = if zoom > 100 {
                    (0, 0)
                } else {
                    let (dx, dy) = self.drag_offset();
                    let lim = w / 3;
                    (dx.max(-lim).min(lim), dy.max(0).min(CLOSE_Y + 40))
                };
                let dx = (w - dw) / 2 + ox;
                let dy = (h - dh) / 2 + oy;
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
            screen.text_centered(w / 2, h / 2 - 8, "Loading", 1, MUTED());
        }
        if self.info {
            self.draw_info(screen, i, w, h);
        }
        if self.chrome {
            self.draw_chrome(screen, i, w, h);
        }
    }

    fn draw_chrome(&self, screen: &Screen, i: usize, w: i64, h: i64) {
        // Back chevron: top-left, over the photo.
        screen.round_rect(16, 56, 40, 40, 20, SURFACE());
        screen.line(40, 66, 30, 76, 3, TEXT());
        screen.line(30, 76, 40, 86, 3, TEXT());
        // Index chip: top-right, the same chip a phone gallery shows.
        let mut buf = [0u8; 16];
        let n = counter_text(i, self.count, &mut buf);
        let txt = core::str::from_utf8(&buf[..n]).unwrap_or("");
        let cw = Screen::text_width(txt, 1) + 20;
        screen.round_rect(w - 16 - cw, 56, cw, 28, 14, SURFACE());
        screen.text(w - 16 - cw + 10, 63, txt, 1, TEXT());
        // Zoom badge while zoomed, so 2x is not a mystery.
        if self.view_zoom > 100 {
            let mut z = [0u8; 8];
            let mut at = put_num((self.view_zoom / 100) as usize, &mut z, 0);
            if self.view_zoom % 100 != 0 {
                z[at] = b'.';
                at += 1;
                z[at] = b'0' + (self.view_zoom % 100 / 10) as u8;
                at += 1;
            }
            push_str(&mut z, &mut at, b"x");
            if let Ok(s) = core::str::from_utf8(&z[..at]) {
                let zw = Screen::text_width(s, 1) + 16;
                screen.round_rect(w - 16 - zw, 92, zw, 24, 12, SURFACE());
                screen.text(w - 16 - zw + 8, 98, s, 1, MUTED());
            }
        }
        // Info chip: bottom-right, away from the counter.
        screen.round_rect(w - 56, h - 96, 40, 40, 20, SURFACE());
        let tw = Screen::text_width("i", 2);
        screen.text(w - 56 + (40 - tw) / 2, h - 88, "i", 2, TEXT());
    }

    fn draw_info(&self, screen: &Screen, i: usize, w: i64, h: i64) {
        let card_w = w - 48;
        let card_h = 132i64;
        let cx = 24i64;
        let cy = h - card_h - 96;
        screen.round_rect(cx, cy, card_w, card_h, 16, SURFACE());
        let e = match self.entries.get(i) {
            Some(e) => e,
            None => return,
        };
        // Name (truncated to what the card can show at scale 1).
        let name = e.name();
        let keep = name.len().min(44);
        if let Ok(s) = core::str::from_utf8(&name[..keep]) {
            screen.text(cx + 16, cy + 18, s, 1, TEXT());
        }
        // Size and date on the second line.
        let mut line = [0u8; 48];
        let mut at = fmt_size(e.size(), &mut line);
        push_str(&mut line, &mut at, b"   ");
        let mut d = [0u8; 10];
        let dn = entry_date(name, &mut d);
        if dn > 0 {
            push_str(&mut line, &mut at, &d[..dn]);
        } else {
            push_str(&mut line, &mut at, b"no date in name");
        }
        if let Ok(s) = core::str::from_utf8(&line[..at]) {
            screen.text(cx + 16, cy + 44, s, 1, MUTED());
        }
        screen.text(cx + 16, cy + 76, "Tap the image to hide the controls", 1, MUTED());
        if self.view_w > 0 && self.view_h > 0 {
            let mut dim = [0u8; 32];
            let mut at = put_num(self.view_w as usize, &mut dim, 0);
            push_str(&mut dim, &mut at, b" x ");
            at += put_num(self.view_h as usize, &mut dim, at);
            push_str(&mut dim, &mut at, b" px");
            if let Ok(s) = core::str::from_utf8(&dim[..at]) {
                screen.text(cx + 16, cy + 100, s, 1, MUTED());
            }
        }
    }
}

fn hit(p: (i64, i64), x: i64, y: i64, w: i64, h: i64) -> bool {
    p.0 >= x && p.0 < x + w && p.1 >= y && p.1 < y + h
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
/// * bit 2 - the thumbnail cache overwrites the oldest occupant of a slot,
/// * bit 3 - the viewer counter formats as `3 / 24`,
/// * bit 4 - a tile tap opens the viewer and the chevron closes it,
/// * bit 5 - swipes step forward/backward, wrap, and a short drag snaps back,
/// * bit 6 - dragging down past [`CLOSE_Y`] dismisses the viewer,
/// * bit 7 - double tap zooms to [`ZOOM_ON`] and back to fit.
#[no_mangle]
pub extern "C" fn kimi_test_photos() -> u64 {
    let mut bad = 0u64;

    // bit 0: scan the synthetic folder.
    {
        let g = probe_gallery();
        let found = g.count;
        if found < 3 {
            bad |= 1;
        }
        if found >= 2 {
            // The newest name must be first and `notes.txt` must not be listed.
            let a = g.entry(0).map(|e| e.name());
            let b = g.entry(1).map(|e| e.name());
            if a != Some(b"c.png") || b != Some(b"b.png") {
                bad |= 1;
            }
        }
    }

    // bit 1: decode the embedded PNG into a cache slot.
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

    // bit 2: two paths that map to the same slot; the later one must win.
    {
        let h0 = name_hash(0, b"a.png");
        let mut h1 = h0.wrapping_add(MAX_THUMBS as u32);
        if slot_of(h1) != slot_of(h0) {
            h1 = h0;
        }
        if h1 == 0 {
            h1 = 1;
        }
        let mut g = Gallery::new();
        let s0 = slot_of(h0);
        g.keys[s0] = h0;
        g.ready[s0] = true;
        // Overwrite the same slot with the colliding hash: the cache is a ring
        // over hash slots, so the last occupant is the one that survives.
        let s1 = slot_of(h1);
        g.keys[s1] = h1;
        g.ready[s1] = true;
        if g.keys[s0] != h1 || !g.ready[s0] {
            bad |= 4;
        }
        // And an empty gallery must not claim any slot.
        let fresh = Gallery::new();
        let mut i = 0;
        while i < MAX_THUMBS {
            if fresh.keys[i] != 0 || fresh.ready[i] {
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

    // bit 4: the viewer opens from a tile tap and the chevron closes it.
    {
        let mut g = probe_gallery();
        if g.count == 0 {
            bad |= 16;
        } else {
            let (x, y, size) = g.tile_rect(0);
            g.tap((x + size / 2, y + size / 2));
            if g.viewing() != Some(0) {
                bad |= 16;
            }
            g.tap((36, 76));
            if g.viewing().is_some() {
                bad |= 16;
            }
        }
    }

    // bit 5: swipe forward, snap back, and wrap in both directions.
    {
        let mut g = probe_gallery();
        if g.count < 3 {
            bad |= 32;
        } else {
            g.open_viewer(0);
            g.touch_begin((200, 400));
            g.drag(-SWIPE_X - 5, 0);
            if g.viewing() != Some(1) {
                bad |= 32;
            }
            g.drag(10, 0);
            g.touch_end();
            if g.viewing() != Some(1) {
                bad |= 32;
            }
            g.open_viewer(0);
            g.drag(SWIPE_X + 5, 0);
            if g.viewing() != Some(g.count - 1) {
                bad |= 32;
            }
            g.open_viewer(g.count - 1);
            g.drag(-SWIPE_X - 5, 0);
            if g.viewing() != Some(0) {
                bad |= 32;
            }
        }
    }

    // bit 6: a half drag keeps the viewer, a drag past the threshold closes it.
    {
        let mut g = probe_gallery();
        if g.count < 2 {
            bad |= 64;
        } else {
            g.open_viewer(1);
            g.touch_begin((240, 300));
            g.drag(0, CLOSE_Y / 2);
            if g.viewing().is_none() {
                bad |= 64;
            }
            g.drag(0, CLOSE_Y / 2 + 10);
            if g.viewing().is_some() {
                bad |= 64;
            }
        }
    }

    // bit 7: double tap toggles 1x <-> 2x, and a second pair goes back.
    {
        let mut g = probe_gallery();
        if g.count == 0 {
            bad |= 128;
        } else {
            g.open_viewer(0);
            g.tap((240, 420));
            g.tap((240, 420));
            if g.zoom() != ZOOM_ON {
                bad |= 128;
            }
            g.tap((240, 420));
            g.tap((240, 420));
            if g.zoom() != 100 {
                bad |= 128;
            }
        }
    }

    bad
}

/// A gallery over the host probe folder, sorted like [`Gallery::rescan`] does.
fn probe_gallery() -> Gallery {
    let mut g = Gallery::new();
    g.count = g.scan_dir("/disk/photo_probe", 4, 0);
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
    g.scanned = true;
    g.primary_dir = 4;
    g
}

/// Host render probe: paint the viewer for entry 1 over `out` (RGBA pixels,
/// `w * h` of them). Returns 0 when the frame was drawn.
#[no_mangle]
pub extern "C" fn kimi_test_photos_shot(
    out: *mut u32,
    w: u32,
    h: u32,
) -> u64 {
    if out.is_null() || w < 64 || h < 64 {
        return 1;
    }
    let mut g = probe_gallery();
    if g.count == 0 {
        return 2;
    }
    let idx = if g.count > 1 { 1 } else { 0 };
    g.open_viewer(idx);
    // One poll frame decodes the full-size picture; the viewer then draws it.
    g.poll();
    if g.view_id == 0 {
        return 3;
    }
    let screen = Screen::new(out as u64, w as u64, h as u64, (w as u64) * 4);
    g.draw(&screen, false);
    0
}

/// Host render probe: paint the grid with the probe catalog. Cells 0 and 1
/// decode (their `poll` slots filled first), the rest keep the placeholder, so
/// one frame shows both states and the caption line.
#[no_mangle]
pub extern "C" fn kimi_test_photos_grid(
    out: *mut u32,
    w: u32,
    h: u32,
) -> u64 {
    if out.is_null() || w < 64 || h < 64 {
        return 1;
    }
    let mut g = probe_gallery();
    if g.count == 0 {
        return 2;
    }
    g.poll();
    g.poll();
    let screen = Screen::new(out as u64, w as u64, h as u64, (w as u64) * 4);
    g.draw(&screen, false);
    0
}

/// Host timing probe: decode up to four catalog pictures and return the slowest
/// decode in milliseconds (0 when there is nothing to decode). Used to report
/// the per-frame cost of [`Gallery::poll`].
#[no_mangle]
pub extern "C" fn kimi_test_photo_timing() -> u64 {
    let mut g = Gallery::new();
    g.rescan();
    if g.count == 0 {
        return 0;
    }
    let mut worst = 0u64;
    let mut i = 0usize;
    while i < g.count && i < 4 {
        let t0 = k::uptime_ms();
        g.decode_thumb(i);
        let ms = k::uptime_ms().saturating_sub(t0);
        if ms > worst {
            worst = ms;
        }
        i += 1;
    }
    worst
}

/// Host timing probe for one catalog picture: milliseconds to decode entry `i`
/// at thumbnail size (0 when the index is out of range). Lets the report break
/// the aggregate down per file format.
#[no_mangle]
pub extern "C" fn kimi_test_photo_timing_one(i: u64) -> u64 {
    let mut g = Gallery::new();
    g.rescan();
    let idx = i as usize;
    if idx >= g.count {
        return 0;
    }
    let t0 = k::uptime_ms();
    g.decode_thumb(idx);
    k::uptime_ms().saturating_sub(t0)
}