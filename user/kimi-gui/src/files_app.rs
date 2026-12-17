//! A real file manager: browsable roots, sorted rows, image and text viewers.
//!
//! The shell owns the title strip, so everything here is drawn inside the
//! caller's `area` rect and nothing is assumed about what is above it.
//!
//! ## What it does
//!
//! * **Roots.** The app opens at `/disk`; `/sdcard` is used instead when
//!   `stat` can see it. Either is as far up as [`FilesApp::back`] goes, so a
//!   host path can never be reached by climbing out of the mount.
//! * **Listing.** [`libkimi::listdir`] returns NUL-separated names; a
//!   directory normally ends in `/`, and every entry gets one `stat` so a
//!   directory is also recognised by its stat kind (the host harness prints
//!   bare names) and a file reports its size. Dotfiles are hidden.
//! * **Rows.** A row is glyph + name + a right-aligned `size` (or `Folder`) at
//!   scale 1. The glyph comes from [`icon_for`]: folder/file, image, archive,
//!   terminal, music and video. Directories always sort before files.
//! * **Sort chips.** The line under the breadcrumb shows the item count and
//!   three chips, "Name | Size | Date", the active one filled. Tapping a chip
//!   picks that order directly; a tap elsewhere on the line still cycles.
//!   The choice is persisted as `filesort=` in `/disk/files.cfg` \u{2014}
//!   `theme::save` rewrites `/disk/config.cfg` wholesale, so a key there would
//!   not survive a theme change.
//! * **Empty state.** An empty folder draws a centred glyph, "This folder is
//!   empty" and where imported files land, instead of a blank list.
//! * **Breadcrumb.** The shell's title strip is redrawn as a surface pill
//!   holding "Home / import / img", trailing segment in `TEXT()` and the rest
//!   `MUTED()`; tapping the pill goes up one level (same as the back chip).
//!   The separator is ASCII on purpose: the UI font has no `\u{203a}` glyph and
//!   drew it as `?`.
//! * **Dates.** `libkimi::stat` reports `(kind, size)` only, so the kernel has
//!   no modification time; the date is parsed out of the filename exactly as
//!   `photos.rs` does and drawn under the size in the right column, and names
//!   without one simply have no date line. Sorting by date orders those last.
//! * **Selection and viewing.** Tapping a row selects it; tapping the selected
//!   row again opens it. A directory opens in place. An image becomes a
//!   full-area picture ([`crate::web::image`] decode, aspect preserved), a
//!   text file becomes a wrapped, pageable mono view. The first tap on any
//!   file draws a small card with its name, byte size and kind; a directory
//!   card counts its immediate entries ("Folder \u{b7} 3 items") with one
//!   `listdir` per selection, never per row.
//!
//! ## Decode discipline
//!
//! [`FilesApp::poll`] does **one** unit of work per call: either reads and
//! decodes the pending image, or reads the pending text file. It returns
//! `true` while work remains and [`FilesApp::busy`] mirrors that, so the shell
//! can keep repainting without ever decoding two images in one frame.
//!
//! ## BSS
//!
//! Everything is static; there is no allocator.
//!
//! * `STORE` - one `ImageStore` (**16 MiB**), the same decode arena
//!   `photos.rs` and `maps.rs` each keep. BSS is virtual until touched, and a
//!   viewer image is the only thing that touches it.
//! * `FILE` - 512 KiB, the encoded image currently being decoded.
//! * `TEXT` - 64 KiB, the largest text file the viewer reads.
//! * `NAMES` - 4 KiB, one directory listing.
//!
//! `FilesApp` itself is about 25 KiB of BSS (128 entries x ~112 bytes, a
//! 512-byte path, and the view state).

#![allow(static_mut_refs)]

use core::cell::Cell;
use core::ptr::addr_of_mut;

use libkimi as k;

use crate::draw::Screen;
use crate::icons::{self, Icon};
use crate::theme;
use crate::web::image;
use crate::web::ImageStore;

/// Row height, logical pixels.
pub const ROW_H: i64 = 64;
/// Icon edge inside a row.
pub const ICON_SIZE: i64 = 24;
/// Longest name kept for an entry (byte length, not characters).
const NAME_MAX: usize = 96;
/// Entries remembered at once.
pub const MAX_ENTRIES: usize = 128;
/// Longest path the app builds.
const PATH_MAX: usize = 512;
/// One directory listing.
const NAMES_CAP: usize = 4096;
/// One encoded image read per decode.
const FILE_MAX: usize = 512 * 1024;
/// Text viewer limit (the requirement's cap).
pub const TEXT_MAX: usize = 64 * 1024;
/// Wrap width for the text viewer, in mono columns.
pub const WRAP_COLS: usize = 72;
/// Line advance in the text viewer.
const LINE_H: i64 = 20;
/// The preview sheet sits this far inside the app area on every side.
const SHEET_PAD: i64 = 12;
/// Header height inside the sheet (name, type line, close).
const SHEET_HEAD: i64 = 72;
/// Bytes of a text file shown by the preview (the rest is only summarised).
const PREVIEW_TEXT: usize = 1024;
/// Longest image edge the preview decodes; bigger files say so instead.
const PREVIEW_PX: i64 = 512;
/// Height of the count/sort header line at the top of `area`.
const HEADER_H: i64 = 26;
/// Height of the shell's title strip, redrawn with the breadcrumb.
const STRIP_H: i64 = 36;
/// Where `filesort=` lives. Its own file because `theme::save` rewrites
/// `/disk/config.cfg` with only the theme keys.
const SORT_CFG: &str = "/disk/files.cfg";
/// Read second, so a future theme-owned key still wins.
const CONFIG_CFG: &str = "/disk/config.cfg";
/// Sort orders, in cycle order.
const SORT_NAME: u8 = 0;
const SORT_SIZE: u8 = 1;
const SORT_DATE: u8 = 2;

/// Text that the viewer can show.
const TEXT_EXTS: [&[u8]; 6] = [b".txt", b".md", b".json", b".cfg", b".log", b".toml"];
/// Images the viewer can decode.
const IMAGE_EXTS: [&[u8]; 6] = [b".png", b".jpg", b".jpeg", b".webp", b".gif", b".bmp"];
/// Extensions that get the terminal glyph.
const CODE_EXTS: [&[u8]; 8] = [
    b".sh", b".rs", b".c", b".h", b".py", b".js", b".kt", b".java",
];
/// Extensions that get the music glyph.
const MUSIC_EXTS: [&[u8]; 5] = [b".mp3", b".ogg", b".flac", b".wav", b".m4a"];
/// Extensions that get the camera (video) glyph.
const VIDEO_EXTS: [&[u8]; 5] = [b".mp4", b".mkv", b".webm", b".mov", b".avi"];
/// Extensions that get the package (archive) glyph.
const ARCHIVE_EXTS: [&[u8]; 7] = [
    b".zip", b".tar", b".gz", b".xz", b".7z", b".apk", b".tgz",
];

/// Decoded-bitmap arena; see the module docs for the cost.
static mut STORE: ImageStore = ImageStore::EMPTY;
/// The encoded file being decoded.
static mut FILE: [u8; FILE_MAX] = [0; FILE_MAX];
/// The text file currently open (paged straight out of here).
static mut TEXT: [u8; TEXT_MAX] = [0; TEXT_MAX];
/// One directory listing, NUL separated.
static mut NAMES: [u8; NAMES_CAP] = [0; NAMES_CAP];

fn lower(b: u8) -> u8 {
    if b.is_ascii_uppercase() {
        b + 32
    } else {
        b
    }
}

fn eq_ci(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| lower(*x) == lower(*y))
}

fn ends_with_ci(name: &[u8], ext: &[u8]) -> bool {
    name.len() > ext.len() && eq_ci(&name[name.len() - ext.len()..], ext)
}

/// The icon a name gets. Total by construction: anything unrecognised is a
/// plain file, so the mapping can never fall through to nothing.
pub fn icon_for(name: &[u8]) -> Icon {
    if IMAGE_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        Icon::Photos
    } else if MUSIC_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        Icon::Music
    } else if VIDEO_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        Icon::Camera
    } else if ARCHIVE_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        Icon::Market
    } else if TEXT_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        Icon::Notes
    } else if CODE_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        Icon::Terminal
    } else {
        Icon::Files
    }
}

/// The date a name carries as `YYYYMMDD` digits, or 0 when it carries none.
fn date_of(name: &[u8]) -> u32 {
    let mut d = [0u8; 10];
    let n = crate::photos::entry_date(name, &mut d);
    let mut v = 0u32;
    for &b in &d[..n] {
        if b.is_ascii_digit() {
            v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
        }
    }
    v
}

/// True when the name opens in the image viewer.
pub fn is_image(name: &[u8]) -> bool {
    IMAGE_EXTS.iter().any(|e| ends_with_ci(name, e))
}

/// True when the name opens in the text viewer.
pub fn is_text(name: &[u8]) -> bool {
    TEXT_EXTS.iter().any(|e| ends_with_ci(name, e))
}

/// The kind label the detail card shows.
fn kind_label(name: &[u8]) -> &'static str {
    if is_image(name) {
        "image"
    } else if is_text(name) {
        "text"
    } else if CODE_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        "source"
    } else {
        "file"
    }
}

/// Case-insensitive three-way compare of two names (`-1`, `0`, `1`).
fn cmp_ci(a: &[u8], b: &[u8]) -> i32 {
    let n = a.len().min(b.len());
    let mut i = 0;
    while i < n {
        let ca = lower(a[i]);
        let cb = lower(b[i]);
        if ca != cb {
            return if ca < cb { -1 } else { 1 };
        }
        i += 1;
    }
    if a.len() == b.len() {
        0
    } else if a.len() < b.len() {
        -1
    } else {
        1
    }
}

/// One directory entry.
#[derive(Clone, Copy)]
struct Entry {
    name: [u8; NAME_MAX],
    len: u8,
    dir: bool,
    size: u64,
    /// Parsed out of the name; 0 = none (sorts last under by-date).
    date: u32,
}

impl Entry {
    const EMPTY: Entry = Entry {
        name: [0; NAME_MAX],
        len: 0,
        dir: false,
        size: 0,
        date: 0,
    };

    fn name(&self) -> &[u8] {
        &self.name[..self.len as usize]
    }

    /// The display string; invalid UTF-8 degrades to `?` rather than panicking.
    fn text(&self) -> &str {
        core::str::from_utf8(self.name()).unwrap_or("?")
    }
}

/// Directories first, then by the active order (`SORT_NAME`/`SIZE`/`DATE`),
/// with the case-insensitive name and raw bytes as deterministic tie-breaks.
/// Size and date sort descending, which is what a browser does.
fn cmp_rows(a: &Entry, b: &Entry, mode: u8) -> i32 {
    if a.dir != b.dir {
        return if a.dir { -1 } else { 1 };
    }
    if mode == SORT_SIZE && a.size != b.size {
        return if a.size > b.size { -1 } else { 1 };
    }
    if mode == SORT_DATE && a.date != b.date {
        return if a.date > b.date { -1 } else { 1 };
    }
    let c = cmp_ci(a.name(), b.name());
    if c != 0 {
        return c;
    }
    // Deterministic tie-break so a sort never swaps equal keys forever.
    let na = a.name();
    let nb = b.name();
    let n = na.len().min(nb.len());
    let mut i = 0;
    while i < n {
        if na[i] != nb[i] {
            return if na[i] < nb[i] { -1 } else { 1 };
        }
        i += 1;
    }
    0
}

/// Insertion sort over the first `n` entries: n is at most `MAX_ENTRIES`, so
/// an in-place sort costs nothing and needs no scratch buffer.
fn sort_entries(entries: &mut [Entry], n: usize, mode: u8) {
    let n = n.min(entries.len());
    let mut i = 1;
    while i < n {
        let mut j = i;
        while j > 0 && cmp_rows(&entries[j - 1], &entries[j], mode) > 0 {
            entries.swap(j - 1, j);
            j -= 1;
        }
        i += 1;
    }
}

/// Join `parent` and `child` with exactly one slash. Returns the byte length.
pub fn join_path(parent: &str, child: &str, out: &mut [u8; PATH_MAX]) -> usize {
    let mut n = 0usize;
    for &b in parent.as_bytes() {
        if n < out.len() - 1 {
            out[n] = b;
            n += 1;
        }
    }
    // Drop trailing slashes from the parent (never from a bare "/").
    while n > 1 && out[n - 1] == b'/' {
        n -= 1;
    }
    if child.is_empty() {
        out[n] = 0;
        return n;
    }
    if n == 0 || out[n - 1] != b'/' {
        if n < out.len() - 1 {
            out[n] = b'/';
            n += 1;
        }
    }
    for &b in child.as_bytes() {
        if n < out.len() - 1 {
            out[n] = b;
            n += 1;
        }
    }
    out[n] = 0;
    n
}

/// The byte length of the parent of an absolute path, or `None` at `/`.
pub fn parent_path(path: &str) -> Option<usize> {
    let b = path.as_bytes();
    if b.len() <= 1 {
        return None;
    }
    let mut end = b.len();
    while end > 1 && b[end - 1] == b'/' {
        end -= 1;
    }
    let mut cut = end;
    while cut > 1 && b[cut - 1] != b'/' {
        cut -= 1;
    }
    // `cut` is one past the parent's last slash; "/x" has parent "/".
    let mut n = cut.saturating_sub(1);
    if n == 0 {
        n = 1;
    }
    if n >= b.len() {
        return None;
    }
    Some(n)
}

/// `0 B`, `999 B`, `1.0 KB`, `1.5 MB`, `2.0 GB`. Returns the byte length.
pub fn human_size(bytes: u64, out: &mut [u8; 16]) -> usize {
    let (div, unit): (u64, &[u8]) = if bytes < 1024 {
        (1, b" B")
    } else if bytes < 1024 * 1024 {
        (1024, b" KB")
    } else if bytes < 1024 * 1024 * 1024 {
        (1024 * 1024, b" MB")
    } else {
        (1024 * 1024 * 1024, b" GB")
    };
    let mut at = 0usize;
    if div == 1 {
        at += put_u64(bytes, out, at);
    } else {
        let whole = bytes / div;
        let tenth = (bytes % div).saturating_mul(10) / div;
        at += put_u64(whole, out, at);
        if at + 2 < out.len() {
            out[at] = b'.';
            out[at + 1] = b'0' + tenth as u8;
            at += 2;
        }
    }
    for &b in unit {
        if at + 1 < out.len() {
            out[at] = b;
            at += 1;
        }
    }
    at
}

fn put_u64(mut value: u64, out: &mut [u8; 16], at: usize) -> usize {
    let mut buf = [0u8; 20];
    let mut n = 0usize;
    loop {
        buf[n] = b'0' + (value % 10) as u8;
        value /= 10;
        n += 1;
        if value == 0 || n == buf.len() {
            break;
        }
    }
    let mut at = at;
    for k in (0..n).rev() {
        if at + 1 < out.len() {
            out[at] = buf[k];
            at += 1;
        }
    }
    at
}

/// One wrapped line of `text` from `start`: returns `(line_end, next_start)`.
///
/// A line is at most `cols` bytes. It prefers to break after the last space
/// inside the window (the space is consumed, so it is not drawn), and hard
/// breaks a word longer than the window. `next_start` never moves backwards,
/// so iterating this function terminates.
pub fn next_line(text: &[u8], start: usize, cols: usize) -> (usize, usize) {
    let cols = cols.max(1);
    let len = text.len();
    if start >= len {
        return (len, len);
    }
    let mut i = start;
    while i < len && (text[i] == b'\n' || text[i] == b'\r') {
        i += 1;
    }
    if i >= len {
        return (len, len);
    }
    // \n always ends a line, whatever the width.
    let mut j = i;
    while j < len && text[j] != b'\n' && j - i < cols {
        j += 1;
    }
    if j < len && text[j] == b'\n' {
        return (j, (j + 1).min(len));
    }
    if j - i < cols || j >= len {
        if j >= len {
            return (len, len);
        }
        return (j, j);
    }
    // Exactly `cols` bytes: prefer the last space in the window.
    let mut k = j;
    while k > i && text[k - 1] != b' ' {
        k -= 1;
    }
    if k > i {
        return (k - 1, k);
    }
    (j, j)
}

/// Split a guest path into breadcrumb labels: `/disk` becomes `Home` and
/// empty segments are dropped. Returns the label count (at most the array).
pub fn crumb_labels<'a>(path: &'a [u8], out: &mut [&'a [u8]; 8]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i < path.len() && n < out.len() {
        while i < path.len() && path[i] == b'/' {
            i += 1;
        }
        let start = i;
        while i < path.len() && path[i] != b'/' {
            i += 1;
        }
        if i > start {
            out[n] = &path[start..i];
            n += 1;
        }
    }
    if n > 0 && out[0] == b"disk" {
        out[0] = b"Home";
    }
    n
}

/// "N items \u{b7} sorted by name|size|date". Returns the byte length.
pub fn header_text(count: usize, sort: u8, out: &mut [u8; 64]) -> usize {
    let mut n = put_u64_into(count as u64, out, 0);
    let tail: &[u8] = if count == 1 {
        b" item \xc2\xb7 sorted by "
    } else {
        b" items \xc2\xb7 sorted by "
    };
    n = put_bytes(out, n, tail);
    let order: &[u8] = match sort {
        SORT_SIZE => b"size",
        SORT_DATE => b"date",
        _ => b"name",
    };
    put_bytes(out, n, order)
}

/// "N items" / "1 item" — the count alone, so the chips can carry the mode.
pub fn count_text(count: usize, out: &mut [u8; 24]) -> usize {
    let mut n = put_u64_into(count as u64, out, 0);
    let tail: &[u8] = if count == 1 { b" item" } else { b" items" };
    put_bytes(out, n, tail)
}

/// Right-aligned "Name / Size / Date" chips in the header band. Rects are
/// `(x, y, w, h)` in drawing order: name, size, date.
pub fn sort_chip_rects(ax: i64, ay: i64, aw: i64) -> [(i64, i64, i64, i64); 3] {
    const H: i64 = 20;
    const GAP: i64 = 6;
    const PAD: i64 = 12;
    let labels = ["Name", "Size", "Date"];
    let mut w = [0i64; 3];
    let mut i = 0;
    while i < 3 {
        w[i] = Screen::text_width(labels[i], 1) + 2 * PAD;
        i += 1;
    }
    let total = w[0] + w[1] + w[2] + 2 * GAP;
    let mut x = ax + aw - 12 - total;
    let y = ay + 3;
    let mut out = [(0i64, 0i64, 0i64, 0i64); 3];
    let mut i = 0;
    while i < 3 {
        out[i] = (x, y, w[i], H);
        x += w[i] + GAP;
        i += 1;
    }
    out
}

/// Which chip contains `p` (0 name, 1 size, 2 date), or `None`.
pub fn sort_chip_hit(ax: i64, ay: i64, aw: i64, p: (i64, i64)) -> Option<u8> {
    let rects = sort_chip_rects(ax, ay, aw);
    let mut i = 0;
    while i < 3 {
        let (x, y, w, h) = rects[i];
        if p.0 >= x && p.0 < x + w && p.1 >= y && p.1 < y + h {
            return Some(i as u8);
        }
        i += 1;
    }
    None
}

/// "Folder \u{b7} 3 items" for the detail card of a directory.
pub fn folder_line(items: u32, out: &mut [u8; 32]) -> usize {
    let mut n = put_bytes(out, 0, b"Folder \xc2\xb7 ");
    n = put_u64_into(items as u64, out, n);
    let tail: &[u8] = if items == 1 { b" item" } else { b" items" };
    put_bytes(out, n, tail)
}

/// Decimal digits of `value` into `out` at `at`; returns the new offset.
fn put_u64_into(mut value: u64, out: &mut [u8], at: usize) -> usize {
    let mut buf = [0u8; 20];
    let mut n = 0usize;
    loop {
        buf[n] = b'0' + (value % 10) as u8;
        value /= 10;
        n += 1;
        if value == 0 || n == buf.len() {
            break;
        }
    }
    let mut at = at;
    for k in (0..n).rev() {
        if at < out.len() {
            out[at] = buf[k];
            at += 1;
        }
    }
    at
}

fn put_bytes(out: &mut [u8], at: usize, s: &[u8]) -> usize {
    let mut at = at;
    for &b in s {
        if at < out.len() {
            out[at] = b;
            at += 1;
        }
    }
    at
}

/// The integer after `key` in a `key=value` file, or `None`.
fn cfg_value(data: &[u8], key: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    while i + key.len() <= data.len() {
        if &data[i..i + key.len()] == key {
            let mut v = 0usize;
            let mut digits = 0usize;
            let mut j = i + key.len();
            while j < data.len() && data[j].is_ascii_digit() && digits < 6 {
                v = v * 10 + (data[j] - b'0') as usize;
                j += 1;
                digits += 1;
            }
            return if digits > 0 { Some(v) } else { None };
        }
        i += 1;
    }
    None
}

/// The width of a byte label at `scale`, 0 when it is not UTF-8.
fn label_width(b: &[u8], scale: i64) -> i64 {
    match core::str::from_utf8(b) {
        Ok(s) => Screen::text_width(s, scale),
        Err(_) => 0,
    }
}

/// A `&str` prefix of `s` that fits `width` at `scale`. Widths are monotonic
/// in length, so a backwards scan is exact.
pub fn truncate_to<'a>(s: &'a str, scale: i64, width: i64) -> &'a str {
    if Screen::text_width(s, scale) <= width {
        return s;
    }
    let mut end = s.len();
    while end > 0 {
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        let cut = &s[..end];
        if Screen::text_width(cut, scale) <= width {
            return cut;
        }
        end -= 1;
    }
    ""
}

/// What the app is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Dir,
    Image,
    Text,
    /// The preview sheet for a file the app cannot render.
    Other,
}

/// The preview sheet inside `area` = `(x, y, w, h)`.
fn sheet_rect(area: (i64, i64, i64, i64)) -> (i64, i64, i64, i64) {
    let (ax, ay, aw, ah) = area;
    let x = ax + SHEET_PAD;
    let y = ay + SHEET_PAD / 2;
    let w = (aw - 2 * SHEET_PAD).max(0);
    let h = (ah - SHEET_PAD).max(0);
    (x, y, w, h)
}

/// The Close chevron in the sheet header, in absolute coordinates.
fn close_rect(area: (i64, i64, i64, i64)) -> (i64, i64, i64, i64) {
    let (sx, sy, sw, _) = sheet_rect(area);
    (sx + sw - 84, sy + 12, 68, 30)
}

/// The extension of `name` including the dot, or `None`.
fn ext_of(name: &[u8]) -> Option<&[u8]> {
    let mut dot = None;
    let mut i = 0usize;
    while i < name.len() {
        if name[i] == b'.' {
            dot = Some(i);
        }
        i += 1;
    }
    match dot {
        Some(d) if d + 1 < name.len() => Some(&name[d..]),
        _ => None,
    }
}

/// True when the name is a PNG, so its header can be checked before decode.
fn is_png(name: &[u8]) -> bool {
    ends_with_ci(name, b".png")
}

/// One-line type description for the sheet header: "PNG image · 240 KB".
fn type_line(name: &[u8], size: u64, out: &mut [u8; 48]) -> usize {
    let mut n = 0usize;
    let label: &[u8] = if is_image(name) {
        match ext_of(name).map(|e| &e[1..]) {
            Some(b"png") => b"PNG image",
            Some(b"jpg") | Some(b"jpeg") => b"JPEG image",
            Some(b"gif") => b"GIF image",
            Some(b"webp") => b"WebP image",
            Some(b"bmp") => b"BMP image",
            _ => b"Image",
        }
    } else if is_text(name) {
        b"Text file"
    } else if MUSIC_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        b"Audio"
    } else if VIDEO_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        b"Video"
    } else if ARCHIVE_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        b"Archive"
    } else {
        b"File"
    };
    n = put_bytes(out, n, label);
    n = put_bytes(out, n, b" \xc2\xb7 ");
    let mut hs = [0u8; 16];
    let hn = human_size(size, &mut hs);
    n = put_bytes(out, n, &hs[..hn]);
    n
}

/// "…976 more bytes" for a preview cut at [`PREVIEW_TEXT`].
fn more_line(more: usize, out: &mut [u8; 32]) -> usize {
    let mut n = put_bytes(out, 0, b"\xe2\x80\xa6");
    let mut digits = [0u8; 20];
    let dn = digits_of(more as u64, &mut digits);
    n = put_bytes(out, n, &digits[..dn]);
    n = put_bytes(out, n, if more == 1 { b" more byte" } else { b" more bytes" });
    n
}

/// One "Open with" row: the app name, then what it handles.
fn open_with_line(screen: &Screen, x: i64, y: i64, app: &str, what: &str) {
    screen.round_rect(x, y - 6, 300, 44, 12, theme::SURFACE_HI());
    screen.text(x + 14, y + 4, app, 2, theme::TEXT());
    let aw = Screen::text_width(app, 2);
    screen.text(x + 14 + aw + 30, y + 8, what, 1, theme::MUTED());
}

/// Decimal digits of `v`, in order (empty for 0).
fn digits_of(mut v: u64, out: &mut [u8; 20]) -> usize {
    let mut tmp = [0u8; 20];
    let mut n = 0usize;
    loop {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
        if v == 0 || n == tmp.len() {
            break;
        }
    }
    let mut at = 0usize;
    for k in (0..n).rev() {
        if at < out.len() {
            out[at] = tmp[k];
            at += 1;
        }
    }
    at
}

/// The app. Self-contained: the shell calls `poll`, `draw`, `tap`, `back`.
pub struct FilesApp {
    path: [u8; PATH_MAX],
    path_len: usize,
    /// The `/sdcard` chip, checked once.
    sdcard: bool,
    sdcard_checked: bool,

    entries: [Entry; MAX_ENTRIES],
    count: usize,
    /// Index into `entries`, or -1 when nothing is selected.
    sel: i32,
    /// First row drawn (list scrolling).
    top: usize,
    /// `SORT_NAME` / `SORT_SIZE` / `SORT_DATE`.
    sort: u8,

    view: View,
    /// Entries inside the selected directory, or 0 when it was not counted.
    sel_items: u32,
    /// Image viewer state.
    img_id: u16,
    img_w: i64,
    img_h: i64,
    img_pending: bool,
    img_failed: bool,
    img_ready: bool,
    /// True when the image header exceeded [`PREVIEW_PX`].
    img_large: bool,
    /// Text viewer state.
    text_len: usize,
    /// Size of the file on disk when the sheet opened (for "…N more bytes").
    text_total: i64,
    /// Bytes of the file beyond the [`PREVIEW_TEXT`] shown.
    text_more: usize,
    text_top: usize,
    text_pending: bool,

    /// Where the last draw happened, so `tap` can map coordinates.
    area: Cell<(i64, i64, i64, i64)>,
}

impl FilesApp {
    pub fn new() -> Self {
        let mut app = FilesApp {
            path: [0; PATH_MAX],
            path_len: 0,
            sdcard: false,
            sdcard_checked: false,
            entries: [Entry::EMPTY; MAX_ENTRIES],
            count: 0,
            sel: -1,
            top: 0,
            sort: SORT_NAME,
            view: View::Dir,
            sel_items: 0,
            img_id: 0,
            img_w: 0,
            img_h: 0,
            img_pending: false,
            img_failed: false,
            img_ready: false,
            img_large: false,
            text_len: 0,
            text_total: 0,
            text_more: 0,
            text_top: 0,
            text_pending: false,
            area: Cell::new((0, 0, 480, 800)),
        };
        app.set_path("/disk");
        app.ensure_sdcard();
        app.load_sort();
        app.rescan();
        app
    }

    /// Restore `filesort=`; a missing or malformed value keeps by-name.
    fn load_sort(&mut self) {
        let mut buf = [0u8; 64];
        for file in [SORT_CFG, CONFIG_CFG] {
            let Some((_, size)) = k::stat(file) else { continue };
            let Some(h) = k::open(file) else { continue };
            let want = (size as usize).min(buf.len());
            let got = k::read_file(h, 0, &mut buf[..want]);
            k::close(h);
            if let Some(v) = cfg_value(&buf[..got], b"filesort=") {
                self.sort = (v % 3) as u8;
                return;
            }
        }
    }

    /// Write `filesort=N`; the file is tiny, so it is rewritten whole.
    fn save_sort(&self) {
        let mut buf = [0u8; 16];
        let mut n = put_bytes(&mut buf, 0, b"filesort=");
        if n < buf.len() {
            buf[n] = b'0' + self.sort;
            n += 1;
        }
        if n < buf.len() {
            buf[n] = b'\n';
            n += 1;
        }
        if let Some(h) = k::create(SORT_CFG) {
            k::write_file(h, 0, &buf[..n]);
            k::close(h);
        }
    }

    /// Cycle name -> size -> date -> name, persist, and re-sort in place.
    fn cycle_sort(&mut self) {
        self.sort = match self.sort {
            SORT_NAME => SORT_SIZE,
            SORT_SIZE => SORT_DATE,
            _ => SORT_NAME,
        };
        self.save_sort();
        self.rescan();
    }

    fn ensure_sdcard(&mut self) {
        if !self.sdcard_checked {
            self.sdcard_checked = true;
            self.sdcard = k::stat("/sdcard").is_some();
        }
    }

    /// True when the current path is a top-level entry point (so `back` cannot
/// pop). `/disk/pet` is *below* `/disk`, so it can still step up to `/disk`;
/// `/disk` and `/sdcard` are as far up as a listing can go.
    fn at_root(&mut self) -> bool {
        let mut pb = [0u8; PATH_MAX];
        let pl = self.path_copy(&mut pb);
        let here = &pb[..pl];
        if here == b"/disk" {
            return true;
        }
        self.ensure_sdcard();
        if self.sdcard && here == b"/sdcard" {
            return true;
        }
        false
    }

    /// The current path as a `&str`.
    fn path_str(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_len]).unwrap_or("/disk")
    }

    /// Copy the current path into `out` and return its length, so callers can
    /// use it while mutating `self`.
    fn path_copy(&self, out: &mut [u8; PATH_MAX]) -> usize {
        let n = self.path_len.min(PATH_MAX - 1);
        out[..n].copy_from_slice(&self.path[..n]);
        out[n] = 0;
        n
    }

    fn set_path(&mut self, p: &str) {
        self.set_path_bytes(p.as_bytes());
    }

    fn set_path_bytes(&mut self, p: &[u8]) {
        let n = p.len().min(PATH_MAX - 1);
        self.path[..n].copy_from_slice(&p[..n]);
        self.path[n] = 0;
        self.path_len = n;
    }

    /// Re-read the current directory. Dotfiles are hidden; directories are
    /// recognised by the trailing `/` that `listdir` prints.
    fn rescan(&mut self) {
        self.count = 0;
        self.sel = -1;
        self.sel_items = 0;
        self.top = 0;
        let names = unsafe { &mut *addr_of_mut!(NAMES) };
        let got = match k::listdir(self.path_str(), names) {
            Some(g) => g.min(names.len()),
            None => return,
        };
        let mut start = 0usize;
        while start < got && self.count < MAX_ENTRIES {
            let mut end = start;
            while end < got && names[end] != 0 {
                end += 1;
            }
            let raw = &names[start..end];
            start = end + 1;
            if raw.is_empty() || raw[0] == b'.' {
                continue;
            }
            let mut e = Entry::EMPTY;
            let mut dir = raw.last() == Some(&b'/');
            let name = if dir { &raw[..raw.len() - 1] } else { raw };
            if name.is_empty() {
                continue;
            }
            let keep = name.len().min(NAME_MAX - 1);
            e.name[..keep].copy_from_slice(&name[..keep]);
            e.len = keep as u8;
            let child = core::str::from_utf8(name).unwrap_or("");
            let mut buf = [0u8; PATH_MAX];
            let l = join_path(self.path_str(), child, &mut buf);
            if let Ok(p) = core::str::from_utf8(&buf[..l]) {
                if let Some((kind, size)) = k::stat(p) {
                    if kind == 2 {
                        dir = true;
                    }
                    e.size = size;
                }
            }
            e.dir = dir;
            e.date = if dir { 0 } else { date_of(name) };
            if dir {
                e.size = 0;
            }
            self.entries[self.count] = e;
            self.count += 1;
        }
        sort_entries(&mut self.entries, self.count, self.sort);
    }

    /// Enter a directory by name.
    fn enter(&mut self, name: &str) {
        if name.is_empty() {
            return;
        }
        let mut buf = [0u8; PATH_MAX];
        let l = join_path(self.path_str(), name, &mut buf);
        let mut owned = [0u8; PATH_MAX];
        owned[..l].copy_from_slice(&buf[..l]);
        let mut inner = [0u8; PATH_MAX];
        let n = l.min(PATH_MAX - 1);
        inner[..n].copy_from_slice(&owned[..n]);
        if let Ok(s) = core::str::from_utf8(&inner[..n]) {
            self.set_path(s);
        }
        self.rescan();
    }

    /// Enter the parent directory. Returns false at a root.
    fn pop(&mut self) -> bool {
        if self.at_root() {
            return false;
        }
        let mut pb = [0u8; PATH_MAX];
        let pl = self.path_copy(&mut pb);
        let Some(n) = parent_path(core::str::from_utf8(&pb[..pl]).unwrap_or("/disk")) else {
            return false;
        };
        let mut inner = [0u8; PATH_MAX];
        inner[..n].copy_from_slice(&pb[..n]);
        if let Ok(s) = core::str::from_utf8(&inner[..n]) {
            self.set_path(s);
        }
        self.rescan();
        true
    }

    /// Count the entries in child directory `name`, hiding dotfiles like the
    /// list does. One `listdir` per selection, never per row.
    fn count_children(&self, name: &str) -> u32 {
        let mut buf = [0u8; PATH_MAX];
        let l = join_path(self.path_str(), name, &mut buf);
        let Ok(p) = core::str::from_utf8(&buf[..l]) else {
            return 0;
        };
        let names = unsafe { &mut *addr_of_mut!(NAMES) };
        let Some(got) = k::listdir(p, names) else {
            return 0;
        };
        let mut count = 0u32;
        let mut i = 0usize;
        while i < got {
            let start = i;
            while i < got && names[i] != 0 {
                i += 1;
            }
            if i > start && names[start] != b'.' {
                count += 1;
            }
            i += 1;
        }
        count
    }

    /// Select row `idx`; a directory also counts its immediate entries so the
    /// card can say "3 items" without a second pass while drawing.
    fn select(&mut self, idx: usize) {
        self.sel = idx as i32;
        self.sel_items = 0;
        let Some(e) = self.selected().copied() else {
            return;
        };
        if !e.dir {
            return;
        }
        let mut name = [0u8; NAME_MAX];
        let n = (e.len as usize).min(NAME_MAX);
        name[..n].copy_from_slice(&e.name[..n]);
        if let Ok(s) = core::str::from_utf8(&name[..n]) {
            self.sel_items = self.count_children(s);
        }
    }

    fn selected(&self) -> Option<&Entry> {
        if self.sel >= 0 && (self.sel as usize) < self.count {
            Some(&self.entries[self.sel as usize])
        } else {
            None
        }
    }

    /// Read the selected file into a static buffer, returning its length.
    fn read_selected(&mut self, which: char) -> usize {
        let Some(e) = self.selected().copied() else {
            return 0;
        };
        if e.dir {
            return 0;
        }
        let mut buf = [0u8; PATH_MAX];
        let l = join_path(self.path_str(), e.text(), &mut buf);
        let Ok(p) = core::str::from_utf8(&buf[..l]) else {
            return 0;
        };
        let Some(h) = k::open(p) else { return 0 };
        let cap = if which == 't' { PREVIEW_TEXT } else { FILE_MAX };
        let mut n = 0usize;
        loop {
            if n >= cap {
                break;
            }
            let dst = unsafe {
                let base = if which == 't' {
                    addr_of_mut!(TEXT) as *mut u8
                } else {
                    addr_of_mut!(FILE) as *mut u8
                };
                core::slice::from_raw_parts_mut(base.add(n), cap - n)
            };
            let got = k::read_file(h, n, dst);
            if got == 0 {
                break;
            }
            n += got;
        }
        k::close(h);
        n
    }

    fn open_selected(&mut self) {
        let Some(e) = self.selected().copied() else {
            return;
        };
        if e.dir {
            self.enter(e.text());
            return;
        }
        if is_image(e.name()) {
            self.view = View::Image;
            self.img_id = 0;
            self.img_w = 0;
            self.img_h = 0;
            self.img_failed = false;
            self.img_ready = false;
            self.img_large = false;
            self.img_pending = true;
            // A PNG header tells the size before any pixel is decoded; a
            // bigger file is reported, never truncated or half-drawn.
            if is_png(e.name()) {
                if let Some((w, h)) = self.png_dims_selected() {
                    if w > PREVIEW_PX || h > PREVIEW_PX {
                        self.img_large = true;
                        self.img_pending = false;
                    }
                }
            }
        } else if is_text(e.name()) {
            self.view = View::Text;
            self.text_len = 0;
            self.text_total = e.size as i64;
            self.text_more = 0;
            self.text_top = 0;
            self.text_pending = true;
        } else {
            self.view = View::Other;
            self.img_id = 0;
            self.img_large = false;
            self.img_pending = false;
            self.text_len = 0;
            self.text_total = e.size as i64;
            self.text_more = 0;
            self.text_pending = false;
        }
    }

    /// Size from the selected PNG's IHDR, without decoding it.
    fn png_dims_selected(&mut self) -> Option<(i64, i64)> {
        let e = self.selected().copied()?;
        let mut buf = [0u8; PATH_MAX];
        let l = join_path(self.path_str(), e.text(), &mut buf);
        let p = core::str::from_utf8(&buf[..l]).ok()?;
        let h = k::open(p)?;
        let mut hdr = [0u8; 33];
        let got = k::read_file(h, 0, &mut hdr);
        k::close(h);
        if got < 24 || &hdr[..8] != b"\x89PNG\r\n\x1a\n" || &hdr[12..16] != b"IHDR" {
            return None;
        }
        let w = u32::from_be_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]) as i64;
        let hh = u32::from_be_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]) as i64;
        Some((w, hh))
    }

    /// One unit of decode/read work. Returns true while work remains.
    pub fn poll(&mut self) -> bool {
        if self.img_pending {
            self.img_pending = false;
            let n = self.read_selected('i');
            if n > 8 {
                let id = unsafe {
                    let store = &mut *addr_of_mut!(STORE);
                    store.clear();
                    let data = core::slice::from_raw_parts(addr_of_mut!(FILE) as *const u8, n);
                    image::decode(data, store)
                };
                match id {
                    Some(id) => {
                        self.img_id = id;
                        self.img_ready = true;
                        let dims = unsafe {
                            let store = &*addr_of_mut!(STORE);
                            store.get(id).map(|i| (i.src_w.max(1), i.src_h.max(1)))
                        };
                        let (w, h) = dims.unwrap_or((1, 1));
                        self.img_w = w as i64;
                        self.img_h = h as i64;
                        if self.img_w > PREVIEW_PX || self.img_h > PREVIEW_PX {
                            self.img_large = true;
                            self.img_id = 0;
                            self.img_ready = false;
                        }
                    }
                    None => {
                        self.img_ready = false;
                        self.img_failed = true;
                    }
                }
            } else {
                self.img_failed = true;
                self.img_ready = false;
            }
            return self.busy();
        }
        if self.text_pending {
            self.text_pending = false;
            self.text_len = self.read_selected('t');
            self.text_more = (self.text_total - self.text_len as i64).max(0) as usize;
            self.text_top = 0;
            return self.busy();
        }
        false
    }

    /// True while a decode or read is still owed to the view.
    pub fn busy(&self) -> bool {
        self.img_pending || self.text_pending
    }

    /// Draw inside `area` = `(x, y, width, height)`.
    pub fn draw(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        self.area.set(area);
        let (ax, ay, aw, ah) = area;
        if aw <= 0 || ah <= 0 {
            return;
        }
        screen.fill(ax, ay, aw, ah, theme::BLACK());
        if self.view == View::Dir {
            self.draw_chrome(screen, area);
            self.draw_rows(screen, area);
            self.draw_card(screen, area);
            return;
        }
        // The preview is a sheet over the list: the list stays drawn behind it
        // so dismissing the sheet lands back where the tap started.
        self.draw_chrome(screen, area);
        self.draw_rows(screen, area);
        let (sx, sy, sw, sh) = sheet_rect(area);
        screen.round_rect(sx, sy, sw, sh, 18, theme::SURFACE());
        self.draw_sheet_header(screen, area);
        let body = (
            sx + 12,
            sy + SHEET_HEAD,
            (sw - 24).max(0),
            (sh - SHEET_HEAD - 12).max(0),
        );
        match self.view {
            View::Image => self.draw_image(screen, body),
            View::Text => self.draw_text(screen, body),
            _ => self.draw_other(screen, body),
        }
    }

    /// Name, type line and the Close chevron of the preview sheet.
    fn draw_sheet_header(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (sx, sy, sw, _) = sheet_rect(area);
        let (cx, cy, cw, ch) = close_rect(area);
        screen.round_rect(cx, cy, cw, ch, 15, theme::SURFACE_HI());
        let close = "Close";
        let tw = Screen::text_width(close, 1);
        screen.text(cx + (cw - tw) / 2, cy + 9, close, 1, theme::TEXT());
        let (name, size) = match self.selected() {
            Some(e) => (e.text(), e.size),
            None => ("", 0),
        };
        screen.text(
            sx + 16,
            sy + 12,
            truncate_to(name, 2, (sw - 120).max(40)),
            2,
            theme::TEXT(),
        );
        let mut tl = [0u8; 48];
        let n = type_line(name.as_bytes(), size, &mut tl);
        if let Ok(s) = core::str::from_utf8(&tl[..n]) {
            screen.text(sx + 16, sy + 40, s, 1, theme::MUTED());
        }
        if sw > 30 {
            screen.fill(sx + 12, sy + SHEET_HEAD - 8, sw - 24, 1, theme::OUTLINE());
        }
    }

    /// The body for a file type the app cannot render.
    fn draw_other(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, _ah) = area;
        let cx = ax + aw / 2;
        icons::draw(screen, Icon::Files, cx - 24, ay + 36, 48, theme::MUTED());
        let msg = "No preview for this type";
        let tw = Screen::text_width(msg, 2);
        screen.text(cx - tw / 2, ay + 104, msg, 2, theme::TEXT());
        screen.text(ax + 16, ay + 164, "Open with", 1, theme::MUTED());
        open_with_line(screen, ax + 16, ay + 190, "Browser", "html, txt");
        open_with_line(screen, ax + 16, ay + 220, "Photos", "images");
    }

    fn draw_rows(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        let top = ay + HEADER_H;
        let bottom = ay + ah;
        if self.count == 0 {
            self.draw_empty(screen, area);
            return;
        }
        let first = self.top.min(self.count.saturating_sub(1));
        let mut i = first;
        let mut y = top;
        while i < self.count && y + ROW_H <= bottom {
            let e = &self.entries[i];
            if self.sel == i as i32 {
                screen.round_rect(ax + 6, y + 2, aw - 12, ROW_H - 4, 12, theme::SURFACE_HI());
            }
            let icon_x = ax + 18;
            let icon_y = y + (ROW_H - ICON_SIZE) / 2;
            let glyph = if e.dir { Icon::Files } else { icon_for(e.name()) };
            icons::draw(screen, glyph, icon_x, icon_y, ICON_SIZE, theme::TEXT());
            // Right column: the byte size, or the word "Folder".
            let mut meta = [0u8; 16];
            let mlen = if e.dir {
                meta[..6].copy_from_slice(b"Folder");
                6
            } else {
                let mut hs = [0u8; 16];
                let hn = human_size(e.size, &mut hs);
                meta[..hn].copy_from_slice(&hs[..hn]);
                hn
            };
            let mut mw = 0i64;
            if let Ok(ms) = core::str::from_utf8(&meta[..mlen]) {
                mw = Screen::text_width(ms, 1);
                screen.text(ax + aw - 16 - mw, y + 26, ms, 1, theme::MUTED());
            }
            let text_x = ax + 52;
            let avail = (aw - 60 - mw - 8).max(24);
            let name = self.truncated(e.text(), 2, avail);
            screen.text(text_x, y + 14, name, 2, theme::TEXT());
            // The date parsed out of the name (the kernel exposes no mtime);
            // it sits in the right column, under the size.
            if !e.dir && e.date != 0 {
                let mut d = [0u8; 10];
                let dn = crate::photos::entry_date(e.name(), &mut d);
                if let Ok(ds) = core::str::from_utf8(&d[..dn]) {
                    let dw = Screen::text_width(ds, 1);
                    screen.text(ax + aw - 16 - dw, y + 42, ds, 1, theme::MUTED());
                }
            }
            // A hairline between rows keeps the list from floating; it starts
            // at x=88 so the selection pill's left edge stays clean.
            if y + ROW_H < bottom {
                screen.fill(ax + 88, y + ROW_H - 1, (aw - 88 - 16).max(0), 1, theme::OUTLINE());
            }
            y += ROW_H;
            i += 1;
        }
    }

    /// The breadcrumb pill plus the count/sort line.
    ///
    /// The shell paints a light title strip just above `area`; filling it black
    /// first keeps that strip from reading as a second title bar, and the pill
    /// carries the trail. The strip sits above `area`; painting it also keeps
    /// the shell's own title text (drawn before this) out of the way, so the
    /// app owns its header.
    fn draw_chrome(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, _) = area;
        let strip_y = ay - STRIP_H;
        if strip_y >= 0 && aw > 40 {
            screen.fill(ax, strip_y, aw, STRIP_H, theme::BLACK());
            let pill_w = aw - 40;
            let pill_h = 34;
            let pill_x = ax + 20;
            let pill_y = strip_y + 3;
            screen.round_rect(pill_x, pill_y, pill_w, pill_h, 17, theme::SURFACE());
            self.draw_breadcrumb(screen, pill_x + 14, pill_y + 7, pill_w - 28);
        }
        let mut line = [0u8; 24];
        let n = count_text(self.count, &mut line);
        if let Ok(s) = core::str::from_utf8(&line[..n]) {
            screen.text(ax + 16, ay + 8, s, 1, theme::MUTED());
        }
        // The mode lives in three chips so it can be seen and picked directly;
        // the count text stays separate, so the label never has to explain it.
        let labels = ["Name", "Size", "Date"];
        let rects = sort_chip_rects(ax, ay, aw);
        let mut i = 0usize;
        while i < 3 {
            let (x, y, w, h) = rects[i];
            if x >= ax + 12 {
                let active = self.sort as usize == i;
                if active {
                    screen.round_rect(x, y, w, h, 10, theme::SURFACE_HI());
                }
                let ink = if active { theme::TEXT() } else { theme::MUTED() };
                let tw = Screen::text_width(labels[i], 1);
                screen.text(x + (w - tw) / 2, y + 5, labels[i], 1, ink);
            }
            i += 1;
        }
    }

    /// "Home / import / img": everything but the tail is muted.
    fn draw_breadcrumb(&self, screen: &Screen, x0: i64, y: i64, avail: i64) {
        let mut segs: [&[u8]; 8] = [b""; 8];
        let n = crumb_labels(&self.path[..self.path_len], &mut segs);
        if n == 0 {
            return;
        }
        const SEP: &str = " / ";
        let sw = Screen::text_width(SEP, 2);
        let mut w = 0i64;
        let mut i = 0usize;
        while i < n {
            if i > 0 {
                w += sw;
            }
            w += label_width(segs[i], 2);
            i += 1;
        }
        let mut start = 0usize;
        while w > avail && start + 1 < n {
            w -= label_width(segs[start], 2) + sw;
            start += 1;
        }
        let mut x = x0;
        i = start;
        while i < n {
            if i > start {
                screen.text(x, y, SEP, 2, theme::MUTED());
                x += sw;
            }
            let ink = if i + 1 == n { theme::TEXT() } else { theme::MUTED() };
            let s = core::str::from_utf8(segs[i]).unwrap_or("?");
            let budget = (avail - (x - x0)).max(16);
            let shown = truncate_to(s, 2, budget);
            screen.text(x, y, shown, 2, ink);
            x += Screen::text_width(shown, 2);
            i += 1;
        }
    }

    /// Centred "this folder is empty" state under the header line.
    fn draw_empty(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        let top = ay + HEADER_H;
        let bottom = ay + ah;
        let mid = top + (bottom - top) / 2;
        let icon = 72i64;
        icons::draw(
            screen,
            Icon::Files,
            ax + (aw - icon) / 2,
            mid - 96,
            icon,
            theme::MUTED(),
        );
        let line = "This folder is empty";
        let w = Screen::text_width(line, 2);
        screen.text(ax + (aw - w) / 2, mid - 8, line, 2, theme::TEXT());
        let hint = "Files you import land in /disk/import";
        let hw = Screen::text_width(hint, 1);
        screen.text(ax + (aw - hw) / 2, mid + 28, hint, 1, theme::MUTED());
    }

    /// A `&str` prefix of `s` that fits `width` at `scale`. Widths are
    /// monotonic in length, so a backwards scan is exact.
    fn truncated<'a>(&self, s: &'a str, scale: i64, width: i64) -> &'a str {
        truncate_to(s, scale, width)
    }

    #[allow(dead_code)]
    fn truncated_old<'a>(&self, s: &'a str, scale: i64, width: i64) -> &'a str {
        if Screen::text_width(s, scale) <= width {
            return s;
        }
        let mut end = s.len();
        while end > 0 {
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            let cut = &s[..end];
            if Screen::text_width(cut, scale) <= width {
                return cut;
            }
            end -= 1;
        }
        ""
    }

    fn draw_card(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let Some(e) = self.selected() else { return };
        let (ax, ay, aw, ah) = area;
        let cw = (aw - 32).min(360);
        let ch = 92i64;
        let cx = ax + (aw - cw) / 2;
        let cy = ay + ah - ch - 16;
        screen.round_rect(cx, cy, cw, ch, 14, theme::SURFACE());
        screen.round_rect(cx, cy, 4, ch, 2, theme::RED());
        let name = self.truncated(e.text(), 1, cw - 32);
        screen.text(cx + 16, cy + 12, name, 1, theme::TEXT());
        if e.dir {
            let mut line = [0u8; 32];
            let n = folder_line(self.sel_items, &mut line);
            if let Ok(s) = core::str::from_utf8(&line[..n]) {
                screen.text(cx + 16, cy + 40, s, 1, theme::MUTED());
            }
            screen.text(cx + 16, cy + 62, "tap again to open", 1, theme::MUTED());
            return;
        }
        let mut hs = [0u8; 16];
        let hn = human_size(e.size, &mut hs);
        let mut line = [0u8; 48];
        let mut n = 0usize;
        for &b in &hs[..hn] {
            line[n] = b;
            n += 1;
        }
        for &b in b"  |  " {
            line[n] = b;
            n += 1;
        }
        for &b in kind_label(e.name()).as_bytes() {
            line[n] = b;
            n += 1;
        }
        if let Ok(s) = core::str::from_utf8(&line[..n]) {
            screen.text(cx + 16, cy + 40, s, 1, theme::MUTED());
        }
        screen.text(cx + 16, cy + 62, "tap again to open", 1, theme::MUTED());
    }

    fn draw_image(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        if self.img_large {
            let msg = "Image too large to preview";
            let tw = Screen::text_width(msg, 2);
            screen.text(ax + (aw - tw) / 2, ay + 24, msg, 2, theme::MUTED());
            return;
        }
        if !self.img_ready || self.img_w <= 0 || self.img_h <= 0 {
            let msg = if self.img_failed { "Cannot decode this image" } else { "Loading" };
            let tw = Screen::text_width(msg, 1);
            screen.text(ax + (aw - tw) / 2, ay + ah / 2, msg, 1, theme::MUTED());
            return;
        }
        let sx = aw * 1000 / self.img_w.max(1);
        let sy = ah * 1000 / self.img_h.max(1);
        let s = sx.min(sy);
        let dw = (self.img_w * s / 1000).max(1);
        let dh = (self.img_h * s / 1000).max(1);
        let dx = ax + (aw - dw) / 2;
        let dy = ay + (ah - dh) / 2;
        unsafe {
            let store = &*addr_of_mut!(STORE);
            if let Some(img) = store.get(self.img_id) {
                let n = (img.src_w.max(1) as usize).saturating_mul(img.src_h.max(1) as usize);
                let off = img.off as usize;
                if off < store.px.len() && n <= store.px.len() - off {
                    let src = &store.px[off..off + n];
                    screen.image_scaled(
                        dx,
                        dy,
                        dw,
                        dh,
                        src,
                        img.src_w.max(1) as i64,
                        img.src_h.max(1) as i64,
                        [ax, ay, ax + aw, ay + ah],
                    );
                }
            }
        }
    }

    fn draw_text(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        let top = ay + 4;
        let body = unsafe { &*addr_of_mut!(TEXT) };
        let len = self.text_len.min(PREVIEW_TEXT);
        if len == 0 {
            screen.text(ax + 16, top, "Empty file", 1, theme::MUTED());
        } else {
            let lines = (((ay + ah - top - 24) / LINE_H).max(1)) as usize;
            let mut at = 0usize;
            let mut idx = 0usize;
            while idx < self.text_top && at < len {
                let (_, next) = next_line(&body[..len], at, WRAP_COLS);
                if next <= at {
                    break;
                }
                at = next;
                idx += 1;
            }
            let mut y = top;
            let mut drawn = 0usize;
            while at < len && drawn < lines {
                let (end, next) = next_line(&body[..len], at, WRAP_COLS);
                if end > at {
                    if let Ok(s) = core::str::from_utf8(&body[at..end]) {
                        screen.text_mono(ax + 4, y, s, 1, theme::TEXT());
                    }
                }
                if next <= at {
                    break;
                }
                at = next;
                y += LINE_H;
                drawn += 1;
            }
            if self.line_count() > lines {
                screen.text(ax + aw - 60, top, "page", 1, theme::MUTED());
            }
        }
        // The cut is reported, never silent.
        if self.text_more > 0 && ah > 30 {
            let mut ml = [0u8; 32];
            let n = more_line(self.text_more, &mut ml);
            if let Ok(s) = core::str::from_utf8(&ml[..n]) {
                screen.text(ax + 4, ay + ah - 22, s, 1, theme::MUTED());
            }
        }
    }

    /// Number of wrapped lines in the open text.
    fn line_count(&self) -> usize {
        let body = unsafe { &*addr_of_mut!(TEXT) };
        let len = self.text_len.min(PREVIEW_TEXT);
        let mut at = 0usize;
        let mut n = 0usize;
        while at < len && n < 100_000 {
            let (_, next) = next_line(&body[..len], at, WRAP_COLS);
            if next <= at {
                break;
            }
            at = next;
            n += 1;
        }
        n
    }

    /// Handle a tap at `p` (same coordinate space as `draw`). Returns true
    /// when the tap was consumed.
    pub fn tap(&mut self, p: (i64, i64)) -> bool {
        let (ax, ay, aw, ah) = self.area.get();
        if aw <= 0 || ah <= 0 {
            return false;
        }
        let rx = p.0 - ax;
        let ry = p.1 - ay;
        // With a sheet open, a tap outside it or on the Close chevron dismisses
        // it; everything else belongs to the sheet, never the list behind it.
        if self.view != View::Dir {
            let (sx, sy, sw, sh) = sheet_rect((ax, ay, aw, ah));
            let (cx, cy, cw, ch) = close_rect((ax, ay, aw, ah));
            let inside = p.0 >= sx && p.0 < sx + sw && p.1 >= sy && p.1 < sy + sh;
            let on_close = p.0 >= cx && p.0 < cx + cw && p.1 >= cy && p.1 < cy + ch;
            if on_close || !inside {
                self.back();
                return true;
            }
            if self.view == View::Text {
                let body_top = sy + SHEET_HEAD;
                let body_bot = sy + sh - 12;
                let lines = ((body_bot - body_top - 24) / LINE_H).max(1) as usize;
                let total = self.line_count();
                if p.1 > body_bot - 40 {
                    if self.text_top + lines < total {
                        self.text_top += lines;
                    }
                    return true;
                }
                if p.1 < body_top + 24 {
                    self.text_top = self.text_top.saturating_sub(lines);
                    return true;
                }
            }
            return true;
        }
        // The breadcrumb strip sits above `area`; tapping it pops one level.
        if p.1 >= ay - STRIP_H && p.1 < ay && p.0 >= ax && p.0 < ax + aw {
            let _ = self.pop();
            return true;
        }
        if rx < 0 || ry < 0 || rx >= aw || ry >= ah {
            return false;
        }
        if ry < HEADER_H {
            match sort_chip_hit(ax, ay, aw, p) {
                Some(k) => {
                    if self.sort != k {
                        self.sort = k;
                        self.save_sort();
                        self.rescan();
                    }
                }
                None => self.cycle_sort(),
            }
            return true;
        }
        let top = ay + HEADER_H;
        let row = ((p.1 - top) / ROW_H).max(0) as usize;
        let idx = self.top + row;
        if idx >= self.count {
            return false;
        }
        if self.sel == idx as i32 {
            self.open_selected();
        } else {
            self.select(idx);
        }
        true
    }

    /// Leave the viewer, then the directory. Returns false when the app has
    /// nowhere left to go (the caller closes it).
    pub fn back(&mut self) -> bool {
        match self.view {
            View::Image => {
                self.view = View::Dir;
                self.img_id = 0;
                self.img_pending = false;
                true
            }
            View::Text => {
                self.view = View::Dir;
                self.text_len = 0;
                self.text_more = 0;
                self.text_pending = false;
                true
            }
            View::Other => {
                self.view = View::Dir;
                true
            }
            View::Dir => self.pop(),
        }
    }

    /// Finger drag over the list: positive `dy` (finger moved up) scrolls to
    /// later items. Returns true when the first visible row changed.
    pub fn drag(&mut self, dy: i64) -> bool {
        if self.view != View::Dir || dy == 0 {
            return false;
        }
        let (_, _, _, ah) = self.area.get();
        let rows = (((ah - HEADER_H) / ROW_H).max(1)) as usize;
        let step = dy / ROW_H;
        if step == 0 {
            return false;
        }
        let max = self.count.saturating_sub(rows);
        let before = self.top;
        let next = self.top as i64 + step;
        self.top = next.clamp(0, max as i64) as usize;
        self.top != before
    }

    /// True when `p` is inside the list region, so the shell may drag-scroll it.
    pub fn list_hit(&self, p: (i64, i64)) -> bool {
        let (ax, ay, aw, ah) = self.area.get();
        self.view == View::Dir
            && p.0 >= ax
            && p.0 < ax + aw
            && p.1 >= ay + HEADER_H
            && p.1 < ay + ah
    }

    /// First visible row, for the shell's scroll test hook.
    pub fn scroll_top(&self) -> usize {
        self.top
    }

    /// Current path, for the caller-owned header strip.
    pub fn path_label(&self) -> &str {
        self.path_str()
    }

    /// Number of entries in the current directory.
    pub fn item_count(&self) -> usize {
        self.count
    }

    /// Open the entry named `name` and finish its decode (probe helper).
    fn open_named(&mut self, name: &[u8]) -> bool {
        let mut i = 0usize;
        while i < self.count {
            if self.entries[i].name() == name {
                self.select(i);
                self.open_selected();
                let mut guard = 0;
                while self.busy() && guard < 4 {
                    self.poll();
                    guard += 1;
                }
                return true;
            }
            i += 1;
        }
        false
    }

    /// True while the preview sheet is up (any type).
    pub fn preview_open(&self) -> bool {
        self.view != View::Dir
    }

    /// 0 = no sheet, 1 = image, 2 = text, 3 = other (no preview).
    pub fn preview_kind(&self) -> u8 {
        match self.view {
            View::Dir => 0,
            View::Image => 1,
            View::Text => 2,
            View::Other => 3,
        }
    }

    /// True when the open image was refused for being bigger than the cap.
    pub fn preview_large(&self) -> bool {
        self.img_large
    }

    /// Bytes of the open text file beyond what the sheet shows.
    pub fn preview_more(&self) -> usize {
        self.text_more
    }

    /// Bytes of the open text file actually shown.
    pub fn preview_text_len(&self) -> usize {
        self.text_len
    }

    /// Decoded image id of the open preview (0 when none).
    /// True when the open sheet has a decoded image to show.
    pub fn preview_ready(&self) -> bool {
        self.img_ready
    }

    pub fn preview_image(&self) -> (u16, i64, i64) {
        (self.img_id, self.img_w, self.img_h)
    }
}

// -- host probe -----------------------------------------------------------

/// Bitmask probe for the host harness: 0 means every check passed.
///
/// * bit 0 - `sort_entries` does not put a directory after a file,
/// * bit 1 - `icon_for` is total (always one of Files/Photos/Terminal/Notes)
///   and never claims a non-image is a photo,
/// * bit 2 - wrapping a 300-byte sample produces no line longer than
///   [`WRAP_COLS`] and loses no bytes,
/// * bit 3 - `human_size` is right for 0, 999, 1024 and 1_048_576,
/// * bit 4 - `join_path` neither drops nor doubles a slash,
/// * bit 5 - `back()` at the root wrongly reports it can pop,
/// * bit 6 - by-size sorts descending with directories still first,
/// * bit 7 - by-date sorts newest first and leaves undated files last,
/// * bit 8 - the breadcrumb maps `/disk` to `Home` and keeps subdirectories,
/// * bit 9 - the header line counts items and names the active order,
/// * bit 10 - tapping the breadcrumb strip pops one directory,
/// * bit 11 - tapping the header row cycles the sort order,
/// * bit 12 - a directory is recognised from its stat kind even when the
///   name carries no trailing `/`.
#[no_mangle]
pub extern "C" fn kimi_test_files() -> u64 {
    let mut bad = 0u64;

    // bit 0: directories first, case-insensitive.
    {
        let mut list = [Entry::EMPTY; 4];
        let names: [(&[u8], bool); 4] = [
            (b"zeta.txt", false),
            (b"Beta/", true),
            (b"alpha.txt", false),
            (b"Apple/", true),
        ];
        let mut i = 0;
        while i < 4 {
            let (n, d) = names[i];
            list[i].name[..n.len()].copy_from_slice(n);
            list[i].len = n.len() as u8;
            list[i].dir = d;
            i += 1;
        }
        sort_entries(&mut list, 4, SORT_NAME);
        let order: [&[u8]; 4] = [b"Apple/", b"Beta/", b"alpha.txt", b"zeta.txt"];
        let mut seen_file = false;
        let mut i = 0;
        while i < 4 {
            if list[i].name() != order[i] {
                bad |= 1;
            }
            if !list[i].dir {
                seen_file = true;
            } else if seen_file {
                bad |= 1;
            }
            i += 1;
        }
    }

    // bit 1: total icon mapping.
    {
        let samples: [&[u8]; 12] = [
            b"a.png", b"b.JPG", b"c.jpeg", b"d.webp", b"e.gif", b"f.txt", b"g.md", b"h.json",
            b"i.cfg", b"j.log", b"k.sh", b"noext",
        ];
        let mut i = 0;
        while i < samples.len() {
            let ic = icon_for(samples[i]);
            let ok = matches!(ic, Icon::Files | Icon::Photos | Icon::Terminal | Icon::Notes);
            if !ok {
                bad |= 2;
            }
            if (ic == Icon::Photos) != is_image(samples[i]) {
                bad |= 2;
            }
            i += 1;
        }
    }

    // bit 2: wrapping never exceeds the column budget.
    {
        let mut sample = [b'a'; 300];
        let mut i = 0;
        while i < sample.len() {
            if i % 23 == 22 {
                sample[i] = b' ';
            }
            if i % 71 == 70 {
                sample[i] = b'\n';
            }
            i += 1;
        }
        let mut at = 0usize;
        let mut guard = 0usize;
        while at < sample.len() && guard < 400 {
            let (end, next) = next_line(&sample, at, WRAP_COLS);
            if end - at > WRAP_COLS {
                bad |= 4;
            }
            if next <= at && at < sample.len() {
                bad |= 4;
                break;
            }
            at = next;
            guard += 1;
        }
        if at < sample.len() {
            bad |= 4;
        }
    }

    // bit 3: human sizes.
    {
        let cases: [(u64, &[u8]); 4] = [
            (0, b"0 B"),
            (999, b"999 B"),
            (1024, b"1.0 KB"),
            (1_048_576, b"1.0 MB"),
        ];
        for (v, want) in cases {
            let mut out = [0u8; 16];
            let n = human_size(v, &mut out);
            if &out[..n] != want {
                bad |= 8;
            }
        }
    }

    // bit 4: path joins and parents.
    {
        let mut buf = [0u8; PATH_MAX];
        let cases: [(&str, &str, &str); 4] = [
            ("/disk", "pet", "/disk/pet"),
            ("/disk/", "pet", "/disk/pet"),
            ("/", "x", "/x"),
            ("/disk", "", "/disk"),
        ];
        for (p, c, want) in cases {
            let n = join_path(p, c, &mut buf);
            let got = core::str::from_utf8(&buf[..n]).unwrap_or("<bad>");
            if got != want {
                bad |= 16;
            }
        }
        if parent_path("/disk/pet/x") != Some("/disk/pet".len()) {
            bad |= 16;
        }
        if parent_path("/disk") != Some(1) {
            bad |= 16;
        }
    }

    // bit 5: back() at the root must refuse; in a subdirectory it must pop.
    {
        let mut app = FilesApp::new();
        if app.back() {
            bad |= 32;
        }
        app.set_path("/disk/pet");
        app.rescan();
        if !app.back() {
            bad |= 32;
        }
        if app.path_str() != "/disk" {
            bad |= 32;
        }
        let _ = app.tap((0, 0));
        let _ = app.poll();
        let _ = app.busy();
    }

    // bit 6: by size, biggest first, directories still first.
    {
        let mut list = [Entry::EMPTY; 3];
        let names: [&[u8]; 3] = [b"small.bin", b"big.bin", b"dir/"];
        let sizes = [100u64, 5000, 0];
        let mut i = 0;
        while i < 3 {
            list[i].name[..names[i].len()].copy_from_slice(names[i]);
            list[i].len = names[i].len() as u8;
            list[i].dir = i == 2;
            list[i].size = sizes[i];
            i += 1;
        }
        sort_entries(&mut list, 3, SORT_SIZE);
        if list[0].name() != b"dir/" || list[1].name() != b"big.bin" || list[2].name() != b"small.bin" {
            bad |= 64;
        }
    }

    // bit 7: by date, newest first, undated last, directories still first.
    {
        let mut list = [Entry::EMPTY; 4];
        let names: [&[u8]; 4] = [b"old_20230102.txt", b"new_20240506.txt", b"nodate.txt", b"z/"];
        let dates = [20230102u32, 20240506, 0, 0];
        let mut i = 0;
        while i < 4 {
            list[i].name[..names[i].len()].copy_from_slice(names[i]);
            list[i].len = names[i].len() as u8;
            list[i].dir = i == 3;
            list[i].date = dates[i];
            i += 1;
        }
        sort_entries(&mut list, 4, SORT_DATE);
        if list[0].name() != b"z/"
            || list[1].name() != b"new_20240506.txt"
            || list[2].name() != b"old_20230102.txt"
            || list[3].name() != b"nodate.txt"
        {
            bad |= 128;
        }
    }

    // bit 8: breadcrumb labels.
    {
        let mut out: [&[u8]; 8] = [b""; 8];
        let n = crumb_labels(b"/disk", &mut out);
        if n != 1 || out[0] != b"Home" {
            bad |= 256;
        }
        let n = crumb_labels(b"/disk/import/img", &mut out);
        if n != 3 || out[0] != b"Home" || out[1] != b"import" || out[2] != b"img" {
            bad |= 256;
        }
        let n = crumb_labels(b"/sdcard/a", &mut out);
        if n != 2 || out[0] != b"sdcard" || out[1] != b"a" {
            bad |= 256;
        }
        if crumb_labels(b"/", &mut out) != 0 {
            bad |= 256;
        }
    }

    // bit 9: header line.
    {
        let mut buf = [0u8; 64];
        let n = header_text(3, SORT_NAME, &mut buf);
        if &buf[..n] != b"3 items \xc2\xb7 sorted by name" {
            bad |= 512;
        }
        let n = header_text(1, SORT_DATE, &mut buf);
        if &buf[..n] != b"1 item \xc2\xb7 sorted by date" {
            bad |= 512;
        }
        let n = header_text(12, SORT_SIZE, &mut buf);
        if &buf[..n] != b"12 items \xc2\xb7 sorted by size" {
            bad |= 512;
        }
    }

    // bit 10: tapping the breadcrumb strip pops one level.
    {
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk/photos");
        app.rescan();
        app.area.set((0, 129, 480, 600));
        if !app.tap((100, 110)) || app.path_str() != "/disk" {
            bad |= 1024;
        }
    }

    // bit 11: tapping the header row cycles the sort order.
    {
        let mut app = FilesApp::new();
        app.area.set((0, 129, 480, 600));
        let before = app.sort;
        if !app.tap((20, 135)) || app.sort != (before + 1) % 3 {
            bad |= 2048;
        }
    }

    // bit 12: a directory is recognised from the stat kind even when listdir
    // printed it without the trailing '/'.
    {
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk");
        app.rescan();
        let mut i = 0;
        let mut saw_dir = false;
        while i < app.count {
            let e = &app.entries[i];
            if e.name() == b"Beta" {
                saw_dir = e.dir;
            }
            i += 1;
        }
        if !saw_dir {
            bad |= 4096;
        }
    }

    // bit 13: count line and the three sort chips (layout, hit-test, direct
    // pick). A pick persists, and a fresh app comes up in that order.
    {
        let mut out = [0u8; 24];
        let n = count_text(1, &mut out);
        if &out[..n] != b"1 item" {
            bad |= 8192;
        }
        let n = count_text(4, &mut out);
        if &out[..n] != b"4 items" {
            bad |= 8192;
        }
        let ax = 0i64;
        let ay = 129i64;
        let aw = 480i64;
        let rects = sort_chip_rects(ax, ay, aw);
        let mut i = 0usize;
        while i < 3 {
            let (x, y, w, h) = rects[i];
            if w <= 0 || h <= 0 || x < ax || x + w > ax + aw || y < ay - STRIP_H || y + h > ay + HEADER_H
            {
                bad |= 8192;
            }
            if i > 0 && x <= rects[i - 1].0 {
                bad |= 8192;
            }
            if sort_chip_hit(ax, ay, aw, (x + w / 2, y + h / 2)) != Some(i as u8) {
                bad |= 8192;
            }
            i += 1;
        }
        if sort_chip_hit(ax, ay, aw, (4, 4)).is_some()
            || sort_chip_hit(ax, ay, aw, (ax + aw + 40, ay + 10)).is_some()
        {
            bad |= 8192;
        }
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk");
        app.rescan();
        app.area.set((0, 129, 480, 600));
        app.sort = SORT_NAME;
        let (sx, sy, sw, sh) = rects[1];
        if !app.tap((sx + sw / 2, sy + sh / 2)) || app.sort != SORT_SIZE {
            bad |= 8192;
        }
        let mut again = FilesApp::new();
        if again.sort != SORT_SIZE {
            bad |= 8192;
        }
        // Leave by-name behind so later checks start from the default.
        again.sort = SORT_NAME;
        again.save_sort();
    }

    // bit 14: a directory card counts its entries; selecting one fills it.
    {
        let mut out = [0u8; 32];
        let n = folder_line(1, &mut out);
        if &out[..n] != b"Folder \xc2\xb7 1 item" {
            bad |= 16384;
        }
        let n = folder_line(12, &mut out);
        if &out[..n] != b"Folder \xc2\xb7 12 items" {
            bad |= 16384;
        }
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk");
        app.rescan();
        app.area.set((0, 129, 480, 600));
        let mut idx = None;
        let mut i = 0usize;
        while i < app.count {
            if app.entries[i].dir && app.entries[i].name() == b"Beta" {
                idx = Some(i);
            }
            i += 1;
        }
        if let Some(idx) = idx {
            let y = 129 + HEADER_H + idx as i64 * ROW_H + ROW_H / 2;
            if !app.tap((100, y)) || app.sel_items != 1 {
                bad |= 16384;
            }
        } else {
            bad |= 16384;
        }
    }

    bad
}

/// A 16x16 RGB PNG (the same fixture the Photos probe uses), written by the
/// preview probe so the sheet has a real image to decode.
const TINY_PNG: [u8; 79] = [
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 16, 0, 0, 0, 16, 8, 2,
    0, 0, 0, 144, 145, 104, 54, 0, 0, 0, 22, 73, 68, 65, 84, 120, 218, 99, 248, 207, 192, 64, 18,
    98, 24, 213, 48, 170, 97, 248, 106, 0, 0, 144, 249, 255, 1, 242, 238, 232, 87, 0, 0, 0, 0,
    73, 69, 78, 68, 174, 66, 96, 130,
];

/// Write `data` to `path`, replacing whatever is there.
fn write_fixture(path: &str, data: &[u8]) -> bool {
    let Some(h) = k::create(path) else { return false };
    let mut off = 0usize;
    while off < data.len() {
        let n = k::write_file(h, off, &data[off..]);
        if n == 0 {
            break;
        }
        off += n;
    }
    k::close(h);
    off == data.len()
}

/// A PNG header claiming `w`x`h` (enough for the size check, no pixels).
fn big_png_header(w: u32, h: u32, out: &mut [u8; 33]) -> usize {
    let sig = [137u8, 80, 78, 71, 13, 10, 26, 10];
    out[..8].copy_from_slice(&sig);
    out[8..12].copy_from_slice(&13u32.to_be_bytes());
    out[12..16].copy_from_slice(b"IHDR");
    out[16..20].copy_from_slice(&w.to_be_bytes());
    out[20..24].copy_from_slice(&h.to_be_bytes());
    let mut i = 24usize;
    while i < 33 {
        out[i] = 8;
        i += 1;
    }
    33
}

/// Preview-sheet probe for the host harness: 0 means every check passed.
///
/// * bit 0 - a text file opens a text sheet with its bytes and no cut line,
/// * bit 1 - a real 4x4 PNG decodes into the sheet (image kind),
/// * bit 2 - a 2000-byte file shows 1024 bytes and "\u{2026}976 more bytes",
/// * bit 3 - an audio file opens the "no preview" sheet with an Audio type,
/// * bit 4 - a PNG header over 512 px is refused, never decoded,
/// * bit 5 - Close, a tap outside, and back() all dismiss the sheet,
/// * bit 6 - the type line spells "PNG image \u{b7} 240 KB" and friends.
#[no_mangle]
pub extern "C" fn kimi_test_files_preview() -> u64 {
    let mut bad = 0u64;
    // Fixtures the probe needs beyond the harness's own tree.
    let mut hdr = [0u8; 33];
    let n = big_png_header(1000, 10, &mut hdr);
    let mut big = [b'a'; 2000];
    big[0] = b'h';
    let mut png = [0u8; 79];
    png.copy_from_slice(&TINY_PNG);
    let made = write_fixture("/disk/tiny.png", &png)
        && write_fixture("/disk/huge.png", &hdr[..n])
        && write_fixture("/disk/big.txt", &big)
        && write_fixture("/disk/song.mp3", b"ID3fake-audio");
    if !made {
        bad |= 1;
    }

    // bit 0: text sheet.
    {
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk");
        app.rescan();
        app.area.set((0, 129, 480, 600));
        if !app.open_named(b"zeta.txt") {
            bad |= 1;
        }
        if !app.preview_open() || app.preview_kind() != 2 {
            bad |= 1;
        }
        if app.preview_text_len() != 12 || app.preview_more() != 0 {
            bad |= 1;
        }
    }

    // bit 1: PNG decodes.
    {
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk");
        app.rescan();
        app.area.set((0, 129, 480, 600));
        if !app.open_named(b"tiny.png") || app.preview_kind() != 1 {
            bad |= 2;
        }
        if !app.preview_ready() || app.preview_image().1 != 16 || app.preview_image().2 != 16 {
            bad |= 2;
        }
    }

    // bit 2: truncation line.
    {
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk");
        app.rescan();
        app.area.set((0, 129, 480, 600));
        if !app.open_named(b"big.txt") || app.preview_kind() != 2 {
            bad |= 4;
        }
        if app.preview_text_len() != PREVIEW_TEXT || app.preview_more() != 976 {
            bad |= 4;
        }
        let mut ml = [0u8; 32];
        let n = more_line(app.preview_more(), &mut ml);
        if &ml[..n] != b"\xe2\x80\xa6976 more bytes" {
            bad |= 4;
        }
    }

    // bit 3: unsupported type opens the "no preview" sheet.
    {
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk");
        app.rescan();
        app.area.set((0, 129, 480, 600));
        if !app.open_named(b"song.mp3") || app.preview_kind() != 3 {
            bad |= 8;
        }
        let mut tl = [0u8; 48];
        let n = type_line(b"song.mp3", 2048, &mut tl);
        if &tl[..n] != b"Audio \xc2\xb7 2.0 KB" {
            bad |= 8;
        }
    }

    // bit 4: oversize image refused.
    {
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk");
        app.rescan();
        app.area.set((0, 129, 480, 600));
        if !app.open_named(b"huge.png") || app.preview_kind() != 1 {
            bad |= 16;
        }
        if !app.preview_large() || app.preview_ready() {
            bad |= 16;
        }
    }

    // bit 5: dismissal paths.
    {
        let mut app = FilesApp::new();
        app.set_path_bytes(b"/disk");
        app.rescan();
        app.area.set((0, 129, 480, 600));
        let (cx, cy, cw, ch) = close_rect((0, 129, 480, 600));
        let _ = app.open_named(b"zeta.txt");
        if !app.preview_open() {
            bad |= 32;
        }
        if !app.tap((cx + cw / 2, cy + ch / 2)) || app.preview_open() {
            bad |= 32;
        }
        let _ = app.open_named(b"zeta.txt");
        if !app.tap((4, 133)) || app.preview_open() {
            bad |= 32;
        }
        let _ = app.open_named(b"zeta.txt");
        if !app.back() || app.preview_open() {
            bad |= 32;
        }
        if app.back() {
            bad |= 32;
        }
    }

    // bit 6: type lines.
    {
        let cases: [(&[u8], u64, &[u8]); 4] = [
            (b"pic.png", 245760, b"PNG image \xc2\xb7 240.0 KB"),
            (b"note.txt", 12, b"Text file \xc2\xb7 12 B"),
            (b"clip.mp4", 1024, b"Video \xc2\xb7 1.0 KB"),
            (b"data.bin", 0, b"File \xc2\xb7 0 B"),
        ];
        let mut i = 0usize;
        let mut tl = [0u8; 48];
        while i < cases.len() {
            let (name, size, want) = cases[i];
            let n = type_line(name, size, &mut tl);
            if &tl[..n] != want {
                bad |= 64;
            }
            i += 1;
        }
    }

    bad
}
