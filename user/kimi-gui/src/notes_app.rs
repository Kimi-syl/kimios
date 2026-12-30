//! Notes: a small allocation-free notebook that keeps one file per note in
//! `/disk/notes/`.
//!
//! File format: the first line is the title; everything after the first
//! newline is the body. A file whose title line has no trailing newline has an
//! empty body and must round-trip byte for byte.
//!
//! Saving is atomic: bytes go to `<name>.new`, get closed, and only then are
//! renamed over the real file (`k::rename`), so a power loss cannot truncate a
//! note.
//!
//! Trash: deleting a note renames `<name>.note` to `<name>.note.trash`
//! (a sibling file in the same directory; no separate trash directory is
//! created). The list ignores `.trash` files; the trash view shows them and
//! can restore (rename back) or empty (unlink) them.
//!
//! Row timestamps live in `/disk/notes/.meta`, a plain text index with one
//! `<name> <epoch-seconds>` line per note, updated atomically on save. Notes
//! written before this index existed simply have no timestamp and render
//! "—" in the right-hand meta column.

use core::cell::Cell;

use libkimi as k;

use crate::draw::Screen;
use crate::theme;

const DIR: &str = "/disk/notes";
const META_NAME: &[u8] = b".meta";
const NOTE_SUFFIX: &[u8] = b".note";
const TRASH_SUFFIX: &[u8] = b".trash";
const TMP_SUFFIX: &[u8] = b".new";

const MAX_NOTES: usize = 48;
const MAX_TRASH: usize = 16;
const NAME_MAX: usize = 32;
const TITLE_MAX: usize = 64;
const PREVIEW_MAX: usize = 96;
/// The editor buffer (fixed, no allocation).
pub const BUF: usize = 4096;
const PATH_MAX: usize = 160;
const STATUS_MAX: usize = 32;
const QUERY_MAX: usize = 48;
const META_BUF: usize = 2048;

const ROW_H: i64 = 72;
const HEADER_H: i64 = 56;
const STATUS_H: i64 = 22;
const PAD: i64 = 12;
/// Width of the plus control.
const CTRL: i64 = 40;
/// Search field: y 150 is the Avatars-tab search row; the Notes draw area
/// starts at screen y 129, so this is 21 pixels into the area.
const SEARCH_Y_OFF: i64 = 21;
const SEARCH_H: i64 = 36;
/// Strip at the bottom of the list, above the status line.
const TRASH_STRIP_H: i64 = 30;

const DELETE_ARM_MS: u64 = 3000;
const STATUS_MS: u64 = 2500;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub const BIT_TITLE_SPLIT: u64 = 1 << 0;
pub const BIT_OVERFLOW: u64 = 1 << 1;
pub const BIT_BACKSPACE: u64 = 1 << 2;
pub const BIT_BOUNDARY: u64 = 1 << 3;
pub const BIT_ROUND_TRIP: u64 = 1 << 4;
pub const BIT_ORDER: u64 = 1 << 5;
pub const BIT_UNIQUE: u64 = 1 << 6;

/// Bits of [`kimi_test_notesapp`].
pub const APP_EMPTY_RENDER: u64 = 1 << 0;
pub const APP_ROUND_TRIP: u64 = 1 << 1;
pub const APP_TRASH: u64 = 1 << 2;
pub const APP_SEARCH: u64 = 1 << 3;
pub const APP_TIME: u64 = 1 << 4;

// ---------------------------------------------------------------- helpers

fn is_cont(b: u8) -> bool {
    b & 0xC0 == 0x80
}

/// Largest length `<= max` that ends on a UTF-8 code point boundary.
fn utf8_cut(bytes: &[u8], max: usize) -> usize {
    let mut n = max.min(bytes.len());
    while n > 0 && n < bytes.len() && is_cont(bytes[n]) {
        n -= 1;
    }
    n
}

/// Byte index that starts the code point before `at` (never below zero).
fn step_back(bytes: &[u8], at: usize) -> usize {
    let mut i = at.min(bytes.len());
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && is_cont(bytes[i]) {
        i -= 1;
    }
    i
}

fn find_byte(hay: &[u8], needle: u8) -> Option<usize> {
    let mut i = 0;
    while i < hay.len() {
        if hay[i] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn lower(b: u8) -> u8 {
    if b.is_ascii_uppercase() {
        b + 32
    } else {
        b
    }
}

/// Case-insensitive ASCII substring search.
fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        let mut j = 0;
        while j < needle.len() && lower(hay[i + j]) == lower(needle[j]) {
            j += 1;
        }
        if j == needle.len() {
            return true;
        }
        i += 1;
    }
    false
}

/// Split a note file into (title, body, had_newline). No allocation: the
/// slices point into `bytes`; `had` says whether the newline existed at all.
fn split_note(bytes: &[u8]) -> (&[u8], &[u8], bool) {
    match find_byte(bytes, b'\n') {
        Some(i) => (&bytes[..i], &bytes[i + 1..], true),
        None => (bytes, &[], false),
    }
}

/// Inverse of [`split_note`]: title, optional newline + body.
fn join_note(title: &[u8], body: &[u8], had: bool, out: &mut [u8]) -> Option<usize> {
    let mut n = 0usize;
    for &b in title {
        if n >= out.len() {
            return None;
        }
        out[n] = b;
        n += 1;
    }
    if had || !body.is_empty() {
        if n >= out.len() {
            return None;
        }
        out[n] = b'\n';
        n += 1;
        for &b in body {
            if n >= out.len() {
                return None;
            }
            out[n] = b;
            n += 1;
        }
    }
    Some(n)
}

/// First two non-empty body lines, UTF-8 safe, joined by '\n'.
fn build_preview(body: &[u8], out: &mut [u8; PREVIEW_MAX]) -> usize {
    let mut n = 0usize;
    let mut start = 0usize;
    let mut line = 0usize;
    while line < 2 {
        let end = match find_byte(&body[start..], b'\n') {
            Some(rel) => start + rel,
            None => body.len(),
        };
        if end > start && n < PREVIEW_MAX.saturating_sub(1) {
            if line > 0 && n < PREVIEW_MAX {
                out[n] = b'\n';
                n += 1;
            }
            let room = PREVIEW_MAX.saturating_sub(n).saturating_sub(1);
            let cut = utf8_cut(&body[start..end], room);
            out[n..n + cut].copy_from_slice(&body[start..start + cut]);
            n += cut;
            line += 1;
        }
        if end == body.len() {
            break;
        }
        start = end + 1;
    }
    n
}

fn prompt(out: &mut [u8; STATUS_MAX], text: &[u8]) -> u8 {
    let n = text.len().min(STATUS_MAX);
    out[..n].copy_from_slice(&text[..n]);
    n as u8
}

/// Write `digits` (decimal) at `out[*at..]`; returns the new position.
fn push_num(out: &mut [u8], at: usize, mut val: u64) -> usize {
    let mut tmp = [0u8; 20];
    let mut n = 0usize;
    loop {
        tmp[n] = b'0' + (val % 10) as u8;
        n += 1;
        val /= 10;
        if val == 0 || n == tmp.len() {
            break;
        }
    }
    let mut i = at;
    while n > 0 && i < out.len() {
        out[i] = tmp[n - 1];
        i += 1;
        n -= 1;
    }
    i
}

/// Days since 1970-01-01 -> (year, month 1..12, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// Compact relative timestamp: "now", "12m", "3h", else "Dec 3".
/// `then == 0` (or a future stamp) renders "—".
fn fmt_relative(now: u64, then: u64, out: &mut [u8; 16]) -> usize {
    if then == 0 || then > now {
        out[0] = b'-';
        out[1] = b'-';
        return 2;
    }
    let d = now - then;
    if d < 60 {
        out[..3].copy_from_slice(b"now");
        return 3;
    }
    if d < 3600 {
        let n = push_num(out, 0, d / 60);
        out[n] = b'm';
        return n + 1;
    }
    if d < 86_400 {
        let n = push_num(out, 0, d / 3600);
        out[n] = b'h';
        return n + 1;
    }
    let (_, month, day) = civil_from_days((then / 86_400) as i64);
    let mon = MONTHS[(month as usize).saturating_sub(1).min(11)];
    let mut n = 0usize;
    while n < mon.len() {
        out[n] = mon.as_bytes()[n];
        n += 1;
    }
    out[n] = b' ';
    n += 1;
    push_num(out, n, day as u64)
}

/// Current UTC clock in seconds (0 when the host clock is unavailable).
fn now_secs() -> u64 {
    match k::rtc() {
        Some(t) => t[0],
        None => 0,
    }
}

// ---------------------------------------------------------------- state

#[derive(Clone, Copy)]
struct Note {
    name: [u8; NAME_MAX],
    name_len: u8,
    title: [u8; TITLE_MAX],
    title_len: u8,
    preview: [u8; PREVIEW_MAX],
    preview_len: u8,
    /// Last-save epoch seconds from the `.meta` index; 0 = unknown.
    time: u64,
}

impl Note {
    const EMPTY: Note = Note {
        name: [0; NAME_MAX],
        name_len: 0,
        title: [0; TITLE_MAX],
        title_len: 0,
        preview: [0; PREVIEW_MAX],
        preview_len: 0,
        time: 0,
    };

    fn name(&self) -> &[u8] {
        &self.name[..self.name_len as usize]
    }

    fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len as usize]).unwrap_or("")
    }

    fn preview(&self) -> &str {
        core::str::from_utf8(&self.preview[..self.preview_len as usize]).unwrap_or("")
    }
}

/// One `.meta` line: note file name plus last save time.
#[derive(Clone, Copy)]
struct Stamp {
    name: [u8; NAME_MAX],
    name_len: u8,
    time: u64,
}

impl Stamp {
    const EMPTY: Stamp = Stamp {
        name: [0; NAME_MAX],
        name_len: 0,
        time: 0,
    };

    fn name(&self) -> &[u8] {
        &self.name[..self.name_len as usize]
    }
}

pub struct NotesApp {
    notes: [Note; MAX_NOTES],
    pub count: usize,
    trash: [Note; MAX_TRASH],
    trash_count: usize,
    trash_view: bool,
    scanned: bool,
    editing: bool,
    open: usize,
    /// Index of the first visible row; drag and the editor keep it clamped.
    pub scroll: usize,
    buf: [u8; BUF],
    len: usize,
    caret: usize,
    dirty: bool,
    status: [u8; STATUS_MAX],
    status_len: u8,
    status_until: u64,
    armed: Option<(usize, u64)>,
    next_id: u32,
    /// Search query, lowercased for matching.
    query: [u8; QUERY_MAX],
    query_len: u8,
    /// The search field is focused (the shell shows the OSK).
    searching: bool,
    /// Catalog indices passing the filter, in display order.
    shown: [usize; MAX_NOTES],
    shown_count: usize,
    stamps: [Stamp; MAX_NOTES],
    stamp_used: usize,
    /// Last draw area, so hit-testing in `tap` matches what was drawn.
    area: Cell<(i64, i64, i64, i64)>,
}

impl NotesApp {
    pub fn new() -> Self {
        let mut app = NotesApp {
            notes: [Note::EMPTY; MAX_NOTES],
            count: 0,
            trash: [Note::EMPTY; MAX_TRASH],
            trash_count: 0,
            trash_view: false,
            scanned: false,
            editing: false,
            open: 0,
            scroll: 0,
            buf: [0; BUF],
            len: 0,
            caret: 0,
            dirty: true,
            status: [0; STATUS_MAX],
            status_len: 0,
            status_until: 0,
            armed: None,
            next_id: 1,
            query: [0; QUERY_MAX],
            query_len: 0,
            searching: false,
            shown: [0; MAX_NOTES],
            shown_count: 0,
            stamps: [Stamp::EMPTY; MAX_NOTES],
            stamp_used: 0,
            area: Cell::new((0, 0, 0, 0)),
        };
        app.scan();
        app
    }

    /// Empty catalog for probes that do not touch the filesystem.
    fn blank() -> Self {
        NotesApp {
            notes: [Note::EMPTY; MAX_NOTES],
            count: 0,
            trash: [Note::EMPTY; MAX_TRASH],
            trash_count: 0,
            trash_view: false,
            scanned: true,
            editing: false,
            open: 0,
            scroll: 0,
            buf: [0; BUF],
            len: 0,
            caret: 0,
            dirty: false,
            status: [0; STATUS_MAX],
            status_len: 0,
            status_until: 0,
            armed: None,
            next_id: 1,
            query: [0; QUERY_MAX],
            query_len: 0,
            searching: false,
            shown: [0; MAX_NOTES],
            shown_count: 0,
            stamps: [Stamp::EMPTY; MAX_NOTES],
            stamp_used: 0,
            area: Cell::new((0, 0, 0, 0)),
        }
    }

    // ------------------------------------------------------------ files

    fn path_of(name: &[u8], suffix: &[u8]) -> Option<[u8; PATH_MAX]> {
        let mut p = [0u8; PATH_MAX];
        let mut n = 0usize;
        for &b in DIR.as_bytes() {
            if n + 1 >= PATH_MAX {
                return None;
            }
            p[n] = b;
            n += 1;
        }
        if n + 1 >= PATH_MAX {
            return None;
        }
        p[n] = b'/';
        n += 1;
        for &b in name {
            if n + 1 >= PATH_MAX {
                return None;
            }
            p[n] = b;
            n += 1;
        }
        for &b in suffix {
            if n + 1 >= PATH_MAX {
                return None;
            }
            p[n] = b;
            n += 1;
        }
        p[n] = 0;
        Some(p)
    }

    fn cstr(p: &[u8; PATH_MAX]) -> Option<&str> {
        let end = p.iter().position(|&b| b == 0).unwrap_or(PATH_MAX);
        core::str::from_utf8(&p[..end]).ok()
    }

    fn path_str(name: &[u8], suffix: &[u8]) -> Option<[u8; PATH_MAX]> {
        Self::path_of(name, suffix)
    }

    fn read_head(name: &[u8], out: &mut [u8], cap: usize) -> usize {
        let p = match Self::path_str(name, b"") {
            Some(p) => p,
            None => return 0,
        };
        let path = match Self::cstr(&p) {
            Some(s) => s,
            None => return 0,
        };
        let h = match k::open(path) {
            Some(h) => h,
            None => return 0,
        };
        let want = cap.min(out.len());
        let mut n = k::read_file(h, 0, &mut out[..want]);
        // Avoid a truncated code point at the read edge: only pull back while
        // the next byte (which we cannot see) would continue it.
        while n > 0 && n == want && out[n - 1] & 0x80 != 0 {
            let t = utf8_cut(&out[..n], n);
            if t == n {
                break;
            }
            n = t;
        }
        k::close(h);
        n
    }

    fn read_full(name: &[u8], out: &mut [u8]) -> usize {
        let p = match Self::path_str(name, b"") {
            Some(p) => p,
            None => return 0,
        };
        let path = match Self::cstr(&p) {
            Some(s) => s,
            None => return 0,
        };
        let h = match k::open(path) {
            Some(h) => h,
            None => return 0,
        };
        let mut total = 0usize;
        while total < out.len() {
            let n = k::read_file(h, total, &mut out[total..]);
            if n == 0 {
                break;
            }
            total += n;
        }
        k::close(h);
        total
    }

    /// Write `title` + body to `<name>.new`, close it, then rename. Returns
    /// true only when the rename (the commit point) succeeded.
    fn write_atomic(name: &[u8], title: &[u8], body: &[u8], had_nl: bool) -> bool {
        let tmp = match Self::path_str(name, TMP_SUFFIX) {
            Some(p) => p,
            None => return false,
        };
        let dst = match Self::path_str(name, b"") {
            Some(p) => p,
            None => return false,
        };
        let tpath = match Self::cstr(&tmp) {
            Some(s) => s,
            None => return false,
        };
        let dpath = match Self::cstr(&dst) {
            Some(s) => s,
            None => return false,
        };
        let mut buf = [0u8; BUF + TITLE_MAX + 2];
        let n = match join_note(title, body, had_nl, &mut buf) {
            Some(n) => n,
            None => return false,
        };
        let h = match k::create(tpath) {
            Some(h) => h,
            None => return false,
        };
        let mut off = 0usize;
        while off < n {
            let w = k::write_file(h, off, &buf[off..n]);
            if w == 0 {
                k::close(h);
                let _ = k::unlink(tpath);
                return false;
            }
            off += w;
        }
        k::close(h);
        if !k::rename(tpath, dpath) {
            let _ = k::unlink(tpath);
            return false;
        }
        true
    }

    /// Rename `from` (a note file name) to the trash sibling and back.
    fn move_to_trash(name: &[u8]) -> bool {
        let src = match Self::path_str(name, b"") {
            Some(p) => p,
            None => return false,
        };
        let dst = match Self::path_str(name, TRASH_SUFFIX) {
            Some(p) => p,
            None => return false,
        };
        match (Self::cstr(&src), Self::cstr(&dst)) {
            (Some(a), Some(b)) => k::rename(a, b),
            _ => false,
        }
    }

    fn move_from_trash(name: &[u8]) -> bool {
        let src = match Self::path_str(name, TRASH_SUFFIX) {
            Some(p) => p,
            None => return false,
        };
        let dst = match Self::path_str(name, b"") {
            Some(p) => p,
            None => return false,
        };
        match (Self::cstr(&src), Self::cstr(&dst)) {
            (Some(a), Some(b)) => k::rename(a, b),
            _ => false,
        }
    }

    // ------------------------------------------------------------ stamps

    fn load_stamps(&mut self) {
        self.stamp_used = 0;
        let p = match Self::path_str(META_NAME, b"") {
            Some(p) => p,
            None => return,
        };
        let path = match Self::cstr(&p) {
            Some(s) => s,
            None => return,
        };
        let h = match k::open(path) {
            Some(h) => h,
            None => return,
        };
        let mut raw = [0u8; META_BUF];
        let mut total = 0usize;
        while total < raw.len() {
            let n = k::read_file(h, total, &mut raw[total..]);
            if n == 0 {
                break;
            }
            total += n;
        }
        k::close(h);
        let mut it = 0usize;
        while it < total && self.stamp_used < MAX_NOTES {
            let start = it;
            while it < total && raw[it] != b'\n' {
                it += 1;
            }
            let line = &raw[start..it];
            it += 1;
            if let Some(sp) = find_byte(line, b' ') {
                let name = &line[..sp];
                let mut val = 0u64;
                let mut ok = true;
                let mut j = sp + 1;
                while j < line.len() {
                    if !line[j].is_ascii_digit() {
                        ok = false;
                        break;
                    }
                    val = val.saturating_mul(10).saturating_add((line[j] - b'0') as u64);
                    j += 1;
                }
                if ok && !name.is_empty() && name.len() < NAME_MAX {
                    let mut st = Stamp::EMPTY;
                    st.name[..name.len()].copy_from_slice(name);
                    st.name_len = name.len() as u8;
                    st.time = val;
                    self.stamps[self.stamp_used] = st;
                    self.stamp_used += 1;
                }
            }
        }
    }

    fn stamp_of(&self, name: &[u8]) -> u64 {
        let mut i = 0;
        while i < self.stamp_used {
            if self.stamps[i].name() == name {
                return self.stamps[i].time;
            }
            i += 1;
        }
        0
    }

    fn set_stamp(&mut self, name: &[u8], time: u64) {
        let mut i = 0;
        while i < self.stamp_used {
            if self.stamps[i].name() == name {
                self.stamps[i].time = time;
                return;
            }
            i += 1;
        }
        if self.stamp_used < MAX_NOTES && name.len() < NAME_MAX {
            let mut st = Stamp::EMPTY;
            st.name[..name.len()].copy_from_slice(name);
            st.name_len = name.len() as u8;
            st.time = time;
            self.stamps[self.stamp_used] = st;
            self.stamp_used += 1;
        }
    }

    fn drop_stamp(&mut self, name: &[u8]) {
        let mut i = 0;
        while i < self.stamp_used {
            if self.stamps[i].name() == name {
                let mut j = i;
                while j + 1 < self.stamp_used {
                    self.stamps[j] = self.stamps[j + 1];
                    j += 1;
                }
                self.stamp_used = self.stamp_used.saturating_sub(1);
                return;
            }
            i += 1;
        }
    }

    /// Persist the stamp index (rewritten whole; at most 48 short lines).
    fn write_stamps(&self) {
        let tmp = match Self::path_str(META_NAME, TMP_SUFFIX) {
            Some(p) => p,
            None => return,
        };
        let dst = match Self::path_str(META_NAME, b"") {
            Some(p) => p,
            None => return,
        };
        let mut buf = [0u8; META_BUF];
        let mut n = 0usize;
        let mut i = 0;
        while i < self.stamp_used && n + NAME_MAX + 24 < META_BUF {
            let name = self.stamps[i].name();
            if !name.is_empty() {
                buf[n..n + name.len()].copy_from_slice(name);
                n += name.len();
                buf[n] = b' ';
                n += 1;
                n = push_num(&mut buf, n, self.stamps[i].time);
                if n < META_BUF {
                    buf[n] = b'\n';
                    n += 1;
                }
            }
            i += 1;
        }
        match (Self::cstr(&tmp), Self::cstr(&dst)) {
            (Some(tpath), Some(dpath)) => {
                if let Some(h) = k::create(tpath) {
                    let mut off = 0usize;
                    let mut ok = true;
                    while off < n {
                        let w = k::write_file(h, off, &buf[off..n]);
                        if w == 0 {
                            ok = false;
                            break;
                        }
                        off += w;
                    }
                    k::close(h);
                    if !ok || !k::rename(tpath, dpath) {
                        let _ = k::unlink(tpath);
                    }
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ scan

    /// Refresh the catalogue and the trash from the directory.
    fn scan(&mut self) {
        // The directory is created lazily so a fresh guest gets a working app.
        let _ = k::mkdir(DIR);
        self.load_stamps();
        self.count = 0;
        self.trash_count = 0;
        self.scanned = true;
        let mut names = [0u8; 4096];
        let n = match k::listdir(DIR, &mut names) {
            Some(n) => n,
            None => {
                self.recompute_filter();
                return;
            }
        };
        let mut max_id = 0u32;
        let mut it = 0usize;
        while it < n {
            let start = it;
            while it < n && names[it] != 0 {
                it += 1;
            }
            let raw = &names[start..it];
            it += 1; // skip the NUL
            if raw.len() <= NOTE_SUFFIX.len() || raw.len() >= NAME_MAX {
                continue;
            }
            let is_trash = raw.ends_with(TRASH_SUFFIX)
                && raw.len() > NOTE_SUFFIX.len() + TRASH_SUFFIX.len()
                && raw[..raw.len() - TRASH_SUFFIX.len()].ends_with(NOTE_SUFFIX);
            let note_file = if is_trash {
                &raw[..raw.len() - TRASH_SUFFIX.len()]
            } else {
                raw
            };
            if !note_file.ends_with(NOTE_SUFFIX) {
                continue;
            }
            let base = &note_file[..note_file.len() - NOTE_SUFFIX.len()];
            if !valid_note_name(base) {
                continue;
            }
            let mut note = Note::EMPTY;
            note.name[..note_file.len()].copy_from_slice(note_file);
            note.name_len = note_file.len() as u8;
            let mut head = [0u8; 512];
            let cap = head.len();
            let got = if is_trash {
                // Trash titles come from the trash sibling.
                let p = match Self::path_str(note_file, TRASH_SUFFIX) {
                    Some(p) => p,
                    None => continue,
                };
                match Self::cstr(&p) {
                    Some(path) => {
                        let mut n2 = 0usize;
                        if let Some(h) = k::open(path) {
                            let want = cap.min(head.len());
                            n2 = k::read_file(h, 0, &mut head[..want]);
                            k::close(h);
                        }
                        n2
                    }
                    None => 0,
                }
            } else {
                Self::read_head(note_file, &mut head, cap)
            };
            let (title, body, _had) = split_note(&head[..got]);
            let tl = utf8_cut(title, TITLE_MAX - 1);
            note.title[..tl].copy_from_slice(&title[..tl]);
            note.title_len = tl as u8;
            if !is_trash {
                note.preview_len = build_preview(body, &mut note.preview) as u8;
            }
            note.time = self.stamp_of(note_file);

            if is_trash {
                if self.trash_count < MAX_TRASH {
                    self.trash[self.trash_count] = note;
                    self.trash_count += 1;
                }
            } else {
                if self.count < MAX_NOTES {
                    self.insert_note(note);
                }
                if let Some(id) = id_from_name(base) {
                    if id + 1 > max_id {
                        max_id = id + 1;
                    }
                }
            }
        }
        // Trash: newest first by name so the view is predictable.
        let mut i = 1;
        while i < self.trash_count {
            let mut j = i;
            while j > 0 && cmp_names(self.trash[j - 1].name(), self.trash[j].name()) < 0 {
                self.trash.swap(j - 1, j);
                j -= 1;
            }
            i += 1;
        }
        if self.next_id <= max_id {
            self.next_id = max_id.max(1);
        }
        if self.scroll >= self.shown_count {
            self.scroll = self.shown_count.saturating_sub(1);
        }
        self.recompute_filter();
    }

    /// Insertion sort into `notes` (stable, name-ascending).
    fn insert_note(&mut self, note: Note) {
        let mut at = self.count;
        while at > 0 && cmp_names(self.notes[at - 1].name(), note.name()) > 0 {
            at -= 1;
        }
        if at < self.count {
            let mut j = self.count;
            while j > at {
                self.notes[j] = self.notes[j - 1];
                j -= 1;
            }
        }
        self.notes[at] = note;
        self.count += 1;
    }

    /// Rebuild `shown` from the catalog and the current query.
    fn recompute_filter(&mut self) {
        self.shown_count = 0;
        let mut i = 0;
        while i < self.count && self.shown_count < MAX_NOTES {
            if self.note_matches(i) {
                self.shown[self.shown_count] = i;
                self.shown_count += 1;
            }
            i += 1;
        }
        if self.scroll >= self.shown_count {
            self.scroll = self.shown_count.saturating_sub(1);
        }
    }

    fn note_matches(&self, i: usize) -> bool {
        if self.query_len == 0 {
            return true;
        }
        let needle = &self.query[..self.query_len as usize];
        let note = &self.notes[i];
        if contains_ci(note.title().as_bytes(), needle) {
            return true;
        }
        let mut raw = [0u8; BUF + TITLE_MAX + 2];
        let n = Self::read_full(note.name(), &mut raw);
        contains_ci(&raw[..n], needle)
    }

    /// Public: apply a search query (already lowercased by the caller).
    fn set_query(&mut self, q: &[u8]) -> bool {
        let n = q.len().min(QUERY_MAX);
        if q[..n] != self.query[..self.query_len as usize] {
            self.query[..n].copy_from_slice(&q[..n]);
            self.query_len = n as u8;
            self.scroll = 0;
            self.recompute_filter();
            self.dirty = true;
            return true;
        }
        false
    }

    fn push_query(&mut self, ch: u8) -> bool {
        if self.query_len as usize >= QUERY_MAX {
            return false;
        }
        let n = self.query_len as usize;
        self.query[n] = lower(ch);
        self.query_len = (n + 1) as u8;
        self.scroll = 0;
        self.recompute_filter();
        self.dirty = true;
        true
    }

    fn pop_query(&mut self) -> bool {
        if self.query_len == 0 {
            return false;
        }
        self.query_len -= 1;
        self.recompute_filter();
        self.dirty = true;
        true
    }

    // ------------------------------------------------------------ actions

    fn delete_at(&mut self, idx: usize) {
        if idx >= self.count {
            return;
        }
        let mut name = [0u8; NAME_MAX];
        let nl = self.notes[idx].name_len as usize;
        name[..nl].copy_from_slice(self.notes[idx].name());
        self.armed = None;
        let moved = Self::move_to_trash(&name[..nl]);
        if !moved {
            // A rename can fail (trash name already taken); fall back to
            // deleting, so a note never resurrects unexpectedly.
            if let Some(p) = Self::path_str(&name[..nl], b"") {
                if let Some(path) = Self::cstr(&p) {
                    let _ = k::unlink(path);
                }
            }
            self.drop_stamp(&name[..nl]);
            self.write_stamps();
        }
        self.scan();
        self.status_len = prompt(&mut self.status, b"Moved to trash");
        self.status_until = k::uptime_ms().saturating_add(STATUS_MS);
        self.dirty = true;
    }

    /// Delete the note open in the editor and return to the list.
    pub fn delete_current(&mut self) -> bool {
        if !self.editing {
            return false;
        }
        let idx = self.open;
        self.editing = false;
        self.delete_at(idx);
        true
    }

    /// Restore trash entry `idx` back into the list.
    pub fn restore_at(&mut self, idx: usize) -> bool {
        if idx >= self.trash_count {
            return false;
        }
        let mut name = [0u8; NAME_MAX];
        let nl = self.trash[idx].name_len as usize;
        name[..nl].copy_from_slice(self.trash[idx].name());
        let ok = Self::move_from_trash(&name[..nl]);
        self.scan();
        if ok {
            self.status_len = prompt(&mut self.status, b"Restored");
        } else {
            self.status_len = prompt(&mut self.status, b"Restore failed");
        }
        self.status_until = k::uptime_ms().saturating_add(STATUS_MS);
        self.dirty = true;
        ok
    }

    /// Unlink every trashed note.
    pub fn empty_trash(&mut self) -> bool {
        if self.trash_count == 0 {
            return false;
        }
        let mut i = 0;
        while i < self.trash_count {
            let mut name = [0u8; NAME_MAX];
            let nl = self.trash[i].name_len as usize;
            name[..nl].copy_from_slice(self.trash[i].name());
            if let Some(p) = Self::path_str(&name[..nl], TRASH_SUFFIX) {
                if let Some(path) = Self::cstr(&p) {
                    let _ = k::unlink(path);
                }
            }
            self.drop_stamp(&name[..nl]);
            i += 1;
        }
        self.write_stamps();
        self.trash_view = false;
        self.scan();
        self.status_len = prompt(&mut self.status, b"Trash emptied");
        self.status_until = k::uptime_ms().saturating_add(STATUS_MS);
        self.dirty = true;
        true
    }

    /// Allocate the next unique note name and create the file. Two taps in
    /// one second get different names because `next_id` only ever grows.
    fn create_note(&mut self) -> bool {
        let mut tries = 0u32;
        while tries < 10000 {
            let mut name = [0u8; NAME_MAX];
            let n = format_name(self.next_id, &mut name);
            self.next_id = self.next_id.wrapping_add(1);
            if n == 0 || self.name_taken(&name[..n]) {
                tries += 1;
                continue;
            }
            let ok = Self::write_atomic(&name[..n], b"Untitled", b"", false);
            if ok {
                self.set_stamp(&name[..n], now_secs());
                self.write_stamps();
                self.scan();
                // Open the new note straight in the editor so the user starts
                // typing without a second tap (NEW -> editor).
                self.open_note(self.count.saturating_sub(1));
                self.status_len = prompt(&mut self.status, b"Saved");
                self.status_until = k::uptime_ms().saturating_add(STATUS_MS);
                self.dirty = true;
                return true;
            }
            tries += 1;
        }
        self.status_len = prompt(&mut self.status, b"Save failed");
        self.status_until = k::uptime_ms().saturating_add(STATUS_MS);
        self.dirty = true;
        false
    }

    fn name_taken(&self, name: &[u8]) -> bool {
        let mut i = 0;
        while i < self.count {
            if self.notes[i].name() == name {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Open note `idx` in the editor, loading its whole body up to [`BUF`].
    fn open_note(&mut self, idx: usize) {
        if idx >= self.count {
            return;
        }
        let mut name = [0u8; NAME_MAX];
        let nl = self.notes[idx].name_len as usize;
        name[..nl].copy_from_slice(self.notes[idx].name());
        let mut raw = [0u8; BUF + TITLE_MAX + 2];
        let n = Self::read_full(&name[..nl], &mut raw);
        let (title, body, _had) = split_note(&raw[..n]);
        let start = if n == 0 {
            0
        } else {
            title.len() + if n > title.len() { 1 } else { 0 }
        };
        let blen = if n == 0 { 0 } else { n - start.min(n) };
        self.buf[..blen].copy_from_slice(&body[..blen.min(body.len())]);
        self.len = blen;
        self.caret = self.len;
        self.open = idx;
        self.editing = true;
        self.searching = false;
        self.armed = None;
        self.status_len = 0;
        self.dirty = true;
    }

    /// Flush the editor buffer through the atomic writer. The buffer is kept
    /// whatever happens, and the status line says what did.
    fn save(&mut self) -> bool {
        if !self.editing {
            return true;
        }
        let mut name = [0u8; NAME_MAX];
        let nl = self.notes[self.open].name_len as usize;
        name[..nl].copy_from_slice(self.notes[self.open].name());
        let mut title = [0u8; TITLE_MAX];
        let tlen = self.notes[self.open].title_len as usize;
        title[..tlen].copy_from_slice(&self.notes[self.open].title[..tlen]);
        let had = self.len > 0 || self.notes[self.open].preview_len > 0;
        let ok = Self::write_atomic(&name[..nl], &title[..tlen], &self.buf[..self.len], had);
        if ok {
            // The row is shown as soon as the editor closes, so refresh its
            // preview and timestamp from what we just wrote instead of waiting
            // for the next scan.
            let body = &self.buf[..self.len];
            let pl = build_preview(body, &mut self.notes[self.open].preview);
            self.notes[self.open].preview_len = pl as u8;
            self.notes[self.open].time = now_secs();
            self.set_stamp(&name[..nl], now_secs());
            self.write_stamps();
            self.status_len = prompt(&mut self.status, b"Saved");
        } else {
            self.status_len = prompt(&mut self.status, b"Save failed");
        }
        self.status_until = k::uptime_ms().saturating_add(STATUS_MS);
        self.dirty = true;
        ok
    }

    fn note_status(&mut self) {
        let mut tmp = [0u8; STATUS_MAX];
        let mut n = 0usize;
        let mut val = self.len;
        let mut digits = [0u8; 12];
        let mut d = 0usize;
        loop {
            digits[d] = b'0' + (val % 10) as u8;
            d += 1;
            val /= 10;
            if val == 0 || d == digits.len() {
                break;
            }
        }
        while d > 0 && n + 1 < STATUS_MAX {
            tmp[n] = digits[d - 1];
            n += 1;
            d -= 1;
        }
        if n + 6 <= STATUS_MAX {
            tmp[n..n + 6].copy_from_slice(b" bytes");
            n += 6;
        }
        self.status[..n].copy_from_slice(&tmp[..n]);
        self.status_len = n as u8;
        self.status_until = k::uptime_ms().saturating_add(STATUS_MS);
    }

    // ------------------------------------------------------------ public

    pub fn poll(&mut self) -> bool {
        let now = k::uptime_ms();
        let mut redraw = false;
        if self.status_len > 0 && now > self.status_until {
            self.status_len = 0;
            redraw = true;
        }
        if let Some((_, until)) = self.armed {
            if now > until {
                self.armed = None;
                redraw = true;
            }
        }
        if redraw {
            self.dirty = true;
        }
        let d = self.dirty;
        self.dirty = false;
        d
    }

    pub fn editing(&self) -> bool {
        self.editing
    }

    /// The search field has focus (the shell routes OSK/hardware keys here).
    pub fn searching(&self) -> bool {
        self.searching
    }

    /// True while any text field in this app wants the cursor: the note editor
    /// or the search box. This is what `apps.rs::text_focused` should return.
    pub fn text_field_open(&self) -> bool {
        self.editing || self.searching
    }

    /// True when `p` lands on the search field (screen coordinates). The shell
    /// uses this for `field_hit` so a tap on the field can raise the OSK.
    pub fn hit_search(&self, p: (i64, i64)) -> bool {
        let (ax, ay, aw, _ah) = self.area.get();
        if aw <= 0 {
            return false;
        }
        if self.editing || self.trash_view {
            return false;
        }
        let sy = ay + SEARCH_Y_OFF;
        let sx = ax + 20;
        let sw = self.search_width();
        p.0 >= sx && p.0 <= sx + sw && p.1 >= sy && p.1 <= sy + SEARCH_H
    }

    /// Number of notes in the catalogue (drives the caller's header count).
    /// Number of rows the current filter leaves visible (search + trash).
    pub fn visible_count(&self) -> usize {
        self.shown_count
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// Number of notes currently in the trash.
    pub fn trash_count(&self) -> usize {
        self.trash_count
    }

    /// The notes app never has asynchronous work owed: every action is local.
    pub fn busy(&self) -> bool {
        false
    }

    fn search_width(&self) -> i64 {
        let (_, _, aw, _) = self.area.get();
        let plus_x = aw - PAD - CTRL;
        (plus_x - 8 - 20).max(80)
    }

    /// Drag-scroll the list by `dy` pixels (positive = towards older notes).
    /// Whole rows only, clamped to the catalogue.
    pub fn drag(&mut self, dy: i64) -> bool {
        if self.editing || self.trash_view {
            return false;
        }
        let (_, _, aw, ah) = self.area.get();
        if aw <= 0 || ah <= 0 {
            return false;
        }
        let visible = ((ah - HEADER_H - TRASH_STRIP_H - 8 - STATUS_H) / ROW_H).max(1) as usize;
        let max = self.shown_count.saturating_sub(visible);
        let rows = dy / ROW_H;
        let before = self.scroll;
        if rows > 0 {
            self.scroll = (self.scroll + rows as usize).min(max);
        } else if rows < 0 {
            self.scroll = self.scroll.saturating_sub(rows.unsigned_abs() as usize);
        }
        if self.scroll != before {
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn key(&mut self, ch: u8) -> bool {
        if self.editing {
            if ch == b'\n' || (b' '..=b'~').contains(&ch) {
                if self.len >= BUF {
                    self.note_status();
                    self.dirty = true;
                    return false;
                }
                if self.caret > self.len {
                    self.caret = self.len;
                }
                let mut i = self.len;
                while i > self.caret {
                    self.buf[i] = self.buf[i - 1];
                    i -= 1;
                }
                self.buf[self.caret] = ch;
                self.len += 1;
                self.caret += 1;
                self.dirty = true;
                return true;
            }
            return false;
        }
        if self.searching && !self.trash_view {
            if ch == b'\n' {
                self.searching = false;
                self.dirty = true;
                return true;
            }
            if (b' '..=b'~').contains(&ch) {
                return self.push_query(ch);
            }
        }
        false
    }

    pub fn backspace(&mut self) -> bool {
        if self.editing {
            if self.caret == 0 || self.len == 0 {
                return false;
            }
            let from = step_back(&self.buf[..self.len], self.caret);
            let mut i = from;
            while i < self.len {
                self.buf[i] = if i + (self.caret - from) < self.len {
                    self.buf[i + (self.caret - from)]
                } else {
                    0
                };
                i += 1;
            }
            self.len = self.len.saturating_sub(self.caret - from);
            self.caret = from;
            self.dirty = true;
            return true;
        }
        if self.searching && !self.trash_view {
            return self.pop_query();
        }
        false
    }

    pub fn back(&mut self) -> bool {
        if self.editing {
            self.save();
            self.editing = false;
            self.dirty = true;
            return true;
        }
        if self.trash_view {
            self.trash_view = false;
            self.dirty = true;
            return true;
        }
        if self.searching {
            self.searching = false;
            self.dirty = true;
            return true;
        }
        false
    }

    pub fn tap(&mut self, p: (i64, i64)) -> bool {
        let (ax, ay, aw, ah) = self.area.get();
        if aw <= 0 || ah <= 0 {
            return false;
        }
        let (x, y) = p;
        if self.editing {
            let bw = 72i64;
            let bh = 36i64;
            let bx = ax + aw - PAD - bw;
            let by = ay + ah - STATUS_H - bh - 8;
            if x >= bx && x <= bx + bw && y >= by && y <= by + bh {
                self.save();
                self.editing = false;
                self.dirty = true;
                return true;
            }
            return false;
        }
        if self.trash_view {
            return self.tap_trash(p);
        }
        // Search field.
        let sy = ay + SEARCH_Y_OFF;
        let sx = ax + 20;
        let sw = self.search_width();
        if x >= sx && x <= sx + sw && y >= sy && y <= sy + SEARCH_H {
            self.searching = true;
            self.dirty = true;
            return true;
        }
        // "+" control on the search row.
        let bx = ax + aw - PAD - CTRL;
        let by = sy - 2;
        if x >= bx && x <= bx + CTRL && y >= by && y <= by + CTRL {
            return self.create_note();
        }
        // Trash strip at the bottom of the list (only while it has something in
        // it, matching what the draw path shows).
        let tsy = ay + ah - STATUS_H - TRASH_STRIP_H - 2;
        if self.trash_count > 0
            && y >= tsy
            && y <= tsy + TRASH_STRIP_H
            && x >= ax + PAD
            && x <= ax + PAD + 176
        {
            self.trash_view = true;
            self.searching = false;
            self.dirty = true;
            return true;
        }
        // Rows and their trash controls.
        let top = ay + HEADER_H + 8;
        let mut row = 0usize;
        while row < self.shown_count {
            let idx = self.shown[self.scroll + row];
            let ry = top + (row as i64) * ROW_H;
            if ry + ROW_H > ay + ah - STATUS_H - TRASH_STRIP_H {
                break;
            }
            if y >= ry && y < ry + ROW_H && x >= ax + 8 && x < ax + aw - 8 {
                let tx = ax + aw - 8 - PAD - CTRL;
                let ty = ry + (ROW_H - CTRL) / 2;
                if x >= tx && x <= tx + CTRL && y >= ty && y <= ty + CTRL {
                    let now = k::uptime_ms();
                    let confirm = match self.armed {
                        Some((armed, until)) => armed == idx && now <= until,
                        None => false,
                    };
                    if confirm {
                        self.delete_at(idx);
                        return true;
                    }
                    self.armed = Some((idx, now.saturating_add(DELETE_ARM_MS)));
                    self.dirty = true;
                    return true;
                }
                self.open_note(idx);
                return true;
            }
            row += 1;
        }
        false
    }

    fn tap_trash(&mut self, p: (i64, i64)) -> bool {
        let (ax, ay, aw, ah) = self.area.get();
        let (x, y) = p;
        // Empty button in the trash header row.
        let bx = ax + aw - PAD - 96;
        let by = ay + SEARCH_Y_OFF - 2;
        if x >= bx && x <= bx + 96 && y >= by && y <= by + CTRL {
            return self.empty_trash();
        }
        let top = ay + HEADER_H + 8;
        let mut i = 0usize;
        while i < self.trash_count {
            let ry = top + (i as i64) * ROW_H;
            if ry + ROW_H > ay + ah - STATUS_H {
                break;
            }
            if y >= ry && y < ry + ROW_H && x >= ax + 8 && x < ax + aw - 8 {
                return self.restore_at(i);
            }
            i += 1;
        }
        false
    }

    pub fn draw(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        if aw <= 0 || ah <= 0 {
            return;
        }
        self.area.set(area);
        screen.fill(ax, ay, aw, ah, theme::BLACK());
        if self.trash_view {
            self.draw_trash(screen, area);
        } else if self.editing {
            self.draw_editor(screen, area);
        } else {
            self.draw_list(screen, area);
        }
        if self.status_len > 0 {
            let text = core::str::from_utf8(&self.status[..self.status_len as usize]).unwrap_or("");
            let y = ay + ah - STATUS_H - 2;
            screen.text(ax + PAD, y, text, 1, theme::MUTED());
        }
    }

    /// Search field plus the "+" control on one row (Avatars-tab geometry).
    fn draw_toolbar(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, _) = area;
        let sy = ay + SEARCH_Y_OFF;
        let sx = ax + 20;
        let sw = self.search_width();
        screen.round_rect(
            sx,
            sy,
            sw,
            SEARCH_H,
            18,
            if self.searching {
                theme::SURFACE_HI()
            } else {
                theme::SURFACE()
            },
        );
        let label: &[u8] = if self.searching {
            b"|"
        } else {
            b"Search notes"
        };
        let n = self.query_len as usize;
        let mut text = [0u8; QUERY_MAX + 2];
        let mut tn: usize;
        if n == 0 {
            let cut = utf8_cut(label, (sw - 64).max(1) as usize);
            text[..cut].copy_from_slice(&label[..cut]);
            tn = cut;
        } else {
            // Query (already lowercased) plus a caret while focused.
            let cut = utf8_cut(&self.query[..n], (sw - 32).max(1) as usize);
            text[..cut].copy_from_slice(&self.query[..cut]);
            tn = cut;
            if self.searching && tn < text.len() {
                text[tn] = b'|';
                tn += 1;
            }
        }
        let s = core::str::from_utf8(&text[..tn]).unwrap_or("");
        let col = if n > 0 {
            theme::TEXT()
        } else {
            theme::MUTED()
        };
        screen.text(sx + 16, sy + 7, s, 2, col);
        // "+" control (highlighted as primary action).
        let bx = ax + aw - PAD - CTRL;
        let by = sy - 2;
        screen.round_rect(bx, by, CTRL, CTRL, 14, theme::ACCENT());
        let cx = bx + CTRL / 2;
        let cy = by + CTRL / 2;
        screen.fill(cx - 8, cy - 1, 16, 3, theme::ON_ACCENT());
        screen.fill(cx - 1, cy - 8, 3, 16, theme::ON_ACCENT());
    }

    fn draw_list(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        self.draw_toolbar(screen, area);
        if self.shown_count == 0 {
            let cy = ay + ah / 2 - 42;
            screen.round_rect(ax + 20, cy - 54, aw - 40, 176, 26, theme::SURFACE());
            screen.square(cy, |sy| {
                screen.circle(ax + aw / 2, sy, 28, theme::ACCENT_DIM());
                crate::icons::draw(screen, crate::icons::Icon::Notes, ax + aw / 2 - 14, sy - 14, 28, theme::ACCENT());
            });
            if self.query_len > 0 {
                screen.centered(ax + aw / 2, cy + 52, "No matching notes", 19, theme::TEXT());
                screen.centered(ax + aw / 2, cy + 80, "Try a different keyword", 15, theme::MUTED());
            } else {
                screen.centered(ax + aw / 2, cy + 52, "No notes yet", 20, theme::TEXT());
                screen.centered(ax + aw / 2, cy + 80, "Tap + above to start writing", 15, theme::MUTED());
            }
            self.draw_trash_strip(screen, area);
            return;
        }
        let top = ay + HEADER_H + 8;
        let now = now_secs();
        let mut row = 0usize;
        while row < self.shown_count {
            let i = self.shown[self.scroll + row];
            let ry = top + (row as i64) * ROW_H;
            if ry + ROW_H > ay + ah - STATUS_H - TRASH_STRIP_H {
                break;
            }
            screen.round_rect(ax + 8, ry + 4, aw - 16, ROW_H - 8, 12, theme::SURFACE());
            let tx = ax + 8 + PAD;
            let title = self.notes[i].title();
            let shown = if title.is_empty() { "Untitled" } else { title };
            screen.text(tx, ry + 12, shown, 2, theme::TEXT());
            let preview = self.notes[i].preview().as_bytes();
            let mut line = 0;
            let mut start = 0usize;
            let mut drawn_preview = false;
            while line < 2 {
                let end = match find_byte(&preview[start..], b'\n') {
                    Some(rel) => start + rel,
                    None => preview.len(),
                };
                if end > start {
                    let cut = utf8_cut(&preview[start..end], (aw - 120).max(0) as usize);
                    let s = core::str::from_utf8(&preview[start..start + cut]).unwrap_or("");
                    screen.text(tx, ry + 38 + line * 14, s, 1, theme::MUTED());
                    line += 1;
                    drawn_preview = true;
                }
                if end == preview.len() {
                    break;
                }
                start = end + 1;
            }
            let _ = drawn_preview;
            // Trash control: plate plus a real can (handle, lid, rim, base,
            // two slots cut out of the body). CTRL=40, so a 24x26 glyph fits.
            let bx = ax + aw - 8 - PAD - CTRL;
            let by = ry + (ROW_H - CTRL) / 2;
            // Right-aligned relative time, just left of the trash plate.
            let mut meta = [0u8; 16];
            let mn = fmt_relative(now, self.notes[i].time, &mut meta);
            let ms = core::str::from_utf8(&meta[..mn]).unwrap_or("");
            let mw = Screen::text_width(ms, 1);
            if bx - 10 - mw > tx {
                screen.text(bx - 10 - mw, ry + 14, ms, 1, theme::MUTED());
            }
            screen.round_rect(bx, by, CTRL, CTRL, 10, theme::SURFACE_HI());
            let gx = bx + (CTRL - 24) / 2;
            let gy = by + (CTRL - 26) / 2;
            let red = theme::RED();
            screen.fill(gx + 8, gy + 1, 8, 3, red); // handle
            screen.fill(gx + 3, gy + 5, 18, 3, red); // lid
            screen.fill(gx + 4, gy + 9, 2, 15, red); // left rim
            screen.fill(gx + 18, gy + 9, 2, 15, red); // right rim
            screen.fill(gx + 6, gy + 23, 12, 2, red); // base
            screen.fill(gx + 9, gy + 12, 2, 9, theme::SURFACE()); // slot 1
            screen.fill(gx + 14, gy + 12, 2, 9, theme::SURFACE()); // slot 2
            if let Some((armed, _)) = self.armed {
                if armed == i {
                    screen.text(tx, ry + ROW_H - 16, "Tap again to delete", 1, theme::RED());
                }
            }
            row += 1;
        }
        self.draw_trash_strip(screen, area);
    }

    fn draw_trash_strip(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        // Nothing to recover: the row keeps its space (the list maths depend on
        // it) but a permanent "Trash: 0" chip is noise.
        if self.trash_count == 0 {
            return;
        }
        let (ax, ay, aw, ah) = area;
        let sy = ay + ah - STATUS_H - TRASH_STRIP_H - 2;
        let mut line = [0u8; 24];
        let mut n = 0usize;
        line[n..n + 7].copy_from_slice(b"Trash: ");
        n += 7;
        n = push_num(&mut line, n, self.trash_count as u64);
        let s = core::str::from_utf8(&line[..n]).unwrap_or("");
        screen.round_rect(ax + 8, sy, 168, TRASH_STRIP_H, 15, theme::SURFACE());
        screen.text(ax + 20, sy + 5, s, 2, theme::MUTED());
        let _ = aw;
    }

    fn draw_trash(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        // Header row: "Trash" label plus the Empty button.
        let sy = ay + SEARCH_Y_OFF;
        screen.text(ax + 20, sy + 8, "Trash", 2, theme::TEXT());
        let bx = ax + aw - PAD - 96;
        screen.round_rect(bx, sy - 2, 96, CTRL, 12, theme::RED_DIM());
        screen.text_centered(bx + 48, sy + 9, "Empty", 1, theme::TEXT());
        if self.trash_count == 0 {
            screen.text_centered(
                ax + aw / 2,
                ay + ah / 2 - 12,
                "Trash is empty",
                2,
                theme::TEXT(),
            );
            return;
        }
        let top = ay + HEADER_H + 8;
        let mut i = 0usize;
        while i < self.trash_count {
            let ry = top + (i as i64) * ROW_H;
            if ry + ROW_H > ay + ah - STATUS_H {
                break;
            }
            screen.round_rect(ax + 8, ry + 4, aw - 16, ROW_H - 8, 12, theme::SURFACE());
            let tx = ax + 8 + PAD;
            let title = self.trash[i].title();
            let shown = if title.is_empty() { "Untitled" } else { title };
            screen.text(tx, ry + 22, shown, 2, theme::MUTED());
            let bx = ax + aw - 8 - PAD - 88;
            let by = ry + (ROW_H - 30) / 2;
            screen.round_rect(bx, by, 88, 30, 10, theme::SURFACE_HI());
            screen.text_centered(bx + 44, by + 8, "Restore", 1, theme::TEXT());
            i += 1;
        }
    }

    fn draw_editor(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        let tx = ax + PAD;
        let mut y = ay + PAD;
        let wrapw = aw - 2 * PAD;
        let line_h = 24i64;
        let mut x = tx;
        let mut i = 0usize;
        while i < self.len {
            if y + line_h > ay + ah - STATUS_H - 8 {
                break;
            }
            let b = self.buf[i];
            if b == b'\n' {
                // Caret at end of line.
                if i == self.caret {
                    screen.fill(x, y, 2, line_h - 4, theme::RED());
                }
                x = tx;
                y += line_h;
                i += 1;
                continue;
            }
            // One code point (input is ASCII, be safe anyway).
            let mut j = i + 1;
            while j < self.len && is_cont(self.buf[j]) {
                j += 1;
            }
            let s = match core::str::from_utf8(&self.buf[i..j]) {
                Ok(s) => s,
                Err(_) => {
                    i = j;
                    continue;
                }
            };
            let w = Screen::text_width(s, 2);
            if x + w > tx + wrapw {
                x = tx;
                y += line_h;
                if y + line_h > ay + ah - STATUS_H - 8 {
                    break;
                }
            }
            if i == self.caret {
                screen.fill(x, y, 2, line_h - 4, theme::RED());
            }
            screen.text(x, y, s, 2, theme::TEXT());
            x += w;
            i = j;
        }
        if self.caret >= self.len {
            screen.fill(x, y, 2, line_h - 4, theme::RED());
        }
        // "Done" button.
        let bw = 72i64;
        let bh = 36i64;
        let bx = ax + aw - PAD - bw;
        let by = ay + ah - STATUS_H - bh - 8;
        screen.round_rect(bx, by, bw, bh, 10, theme::SURFACE_MAX());
        screen.text_centered(bx + bw / 2, by + 10, "Done", 1, theme::TEXT());
    }
}

// ---------------------------------------------------------- name plumbing

fn valid_note_name(name: &[u8]) -> bool {
    if name.len() < 2 || name[0] != b'n' {
        return false;
    }
    let mut i = 1;
    while i < name.len() {
        if !name[i].is_ascii_digit() {
            return false;
        }
        i += 1;
    }
    true
}

fn id_from_name(name: &[u8]) -> Option<u32> {
    if !valid_note_name(name) {
        return None;
    }
    let digits = &name[1..];
    let mut v = 0u32;
    for &d in digits {
        v = v.checked_mul(10)?.checked_add((d - b'0') as u32)?;
    }
    Some(v)
}

fn format_name(id: u32, out: &mut [u8; NAME_MAX]) -> usize {
    let mut tmp = [0u8; 16];
    let mut n = 0usize;
    let mut v = id;
    loop {
        tmp[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 || n == tmp.len() {
            break;
        }
    }
    // Four-digit zero padding keeps byte order equal to numeric order, so a
    // lexical sort of the directory listing is also the id order.
    let pad = if n < 4 { 4 - n } else { 0 };
    if 1 + pad + n + 5 > out.len() {
        return 0;
    }
    out[0] = b'n';
    let mut i = 1;
    for _ in 0..pad {
        out[i] = b'0';
        i += 1;
    }
    while n > 0 {
        out[i] = tmp[n - 1];
        i += 1;
        n -= 1;
    }
    out[i..i + 5].copy_from_slice(b".note");
    i + 5
}

fn cmp_names(a: &[u8], b: &[u8]) -> i32 {
    let mut i = 0;
    while i < a.len() && i < b.len() {
        if a[i] != b[i] {
            return a[i] as i32 - b[i] as i32;
        }
        i += 1;
    }
    a.len() as i32 - b.len() as i32
}

// ---------------------------------------------------------------- probe

/// Host probe: one bit per contract that is broken (zero is healthy).
///
/// * bit0 - splitting title/body loses a byte when the first line has no newline
/// * bit1 - the 4 KiB buffer overflows on a 5000-byte paste
/// * bit2 - backspace at position 0 underflows
/// * bit3 - the body preview splits a UTF-8 code point
/// * bit4 - save-then-load round trip differs
/// * bit5 - note ordering is unstable
/// * bit6 - two "new note" taps produce the same file name
#[no_mangle]
pub extern "C" fn kimi_test_notes() -> u64 {
    let mut bits = 0u64;

    // bit0: the no-newline title must round-trip unchanged.
    {
        let raw = b"only a title";
        let (title, body, had) = split_note(raw);
        let mut out = [0u8; 64];
        let n = join_note(title, body, had, &mut out).unwrap_or(0);
        if out[..n] != raw[..] {
            bits |= BIT_TITLE_SPLIT;
        }
        let with_nl = b"title\nbody";
        let (t2, b2, h2) = split_note(with_nl);
        let n2 = join_note(t2, b2, h2, &mut out).unwrap_or(0);
        if out[..n2] != with_nl[..] {
            bits |= BIT_TITLE_SPLIT;
        }
    }

    // bit1: a 5000-byte paste into the fixed buffer must clamp, not overflow.
    {
        let mut app = NotesApp::blank();
        app.editing = true;
        let mut i = 0;
        while i < 5000 {
            let _ = app.key(b'x');
            i += 1;
        }
        if app.len > BUF {
            bits |= BIT_OVERFLOW;
        }
    }

    // bit2: backspace at 0 is a no-op.
    {
        let mut app = NotesApp::blank();
        app.editing = true;
        if app.backspace() {
            bits |= BIT_BACKSPACE;
        }
        if app.len != 0 || app.caret != 0 {
            bits |= BIT_BACKSPACE;
        }
    }

    // bit3: preview truncation keeps code points whole.
    {
        let mut body = [0u8; 128];
        let src = "éééééééééééééééééééééééééééééééééééé".as_bytes();
        body[..src.len()].copy_from_slice(src);
        let mut prev = [0u8; PREVIEW_MAX];
        let n = build_preview(&body[..src.len()], &mut prev);
        if core::str::from_utf8(&prev[..n]).is_err() {
            bits |= BIT_BOUNDARY;
        }
        // A cut that would split a two-byte sequence must pull back.
        let cut = utf8_cut(&[0xC3, 0xA9, 0xC3, 0xA9], 1);
        if cut != 0 {
            bits |= BIT_BOUNDARY;
        }
    }

    // bit4: save-then-load round trip through the same encoder/decoder.
    {
        let body: &[u8] = b"line one\nline two";
        let mut file = [0u8; BUF + TITLE_MAX + 2];
        let n = join_note(b"Trip", body, true, &mut file).unwrap_or(0);
        let (title2, body2, _had2) = split_note(&file[..n]);
        let mut back = [0u8; BUF + TITLE_MAX + 2];
        let m = join_note(title2, body2, true, &mut back).unwrap_or(0);
        if file[..n] != back[..m] || title2 != &b"Trip"[..] || body2 != body {
            bits |= BIT_ROUND_TRIP;
        }
    }

    // bit5: ordering is name-ascending and stable regardless of input order.
    {
        let mut notes = [Note::EMPTY; 4];
        let names: [&[u8]; 4] = [
            b"n0002.note",
            b"n0010.note",
            b"n0001.note",
            b"n0003.note",
        ];
        let mut i = 0;
        while i < 4 {
            notes[i].name[..names[i].len()].copy_from_slice(names[i]);
            notes[i].name_len = names[i].len() as u8;
            i += 1;
        }
        // Insertion sort exactly like scan().
        let mut count = 0usize;
        while count < 4 {
            let mut at = count;
            while at > 0 && cmp_names(notes[at - 1].name(), notes[count].name()) > 0 {
                at -= 1;
            }
            if at < count {
                let moved = notes[count];
                let mut j = count;
                while j > at {
                    notes[j] = notes[j - 1];
                    j -= 1;
                }
                notes[at] = moved;
            }
            count += 1;
        }
        let mut k = 1;
        while k < 4 {
            if cmp_names(notes[k - 1].name(), notes[k].name()) > 0 {
                bits |= BIT_ORDER;
            }
            k += 1;
        }
    }

    // bit6: two new names in a row are distinct.
    {
        let mut a = [0u8; NAME_MAX];
        let mut b = [0u8; NAME_MAX];
        let na = format_name(1, &mut a);
        let nb = format_name(2, &mut b);
        if na == 0 || nb == 0 || a[..na] == b[..nb] {
            bits |= BIT_UNIQUE;
        }
    }

    bits
}

/// Probe for the finished Notes surface (bits below; zero is healthy).
///
/// * bit0 - an empty catalogue does not render (no pixels painted)
/// * bit1 - new note round trip through /disk/notes loses the title/body
/// * bit2 - trash does not hide the note or restore does not bring it back
/// * bit3 - the search filter keeps non-matching notes (or drops matches)
/// * bit4 - the timestamp formatter is wrong
#[no_mangle]
pub extern "C" fn kimi_test_notesapp() -> u64 {
    let mut bits = 0u64;

    // bit0: draw an empty catalogue into a small headless framebuffer.
    {
        static mut FB: [u32; 240 * 320] = [0; 240 * 320];
        let fb = unsafe { &mut *core::ptr::addr_of_mut!(FB) };
        let screen = Screen::new(fb.as_mut_ptr() as u64, 240, 320, 240 * 4);
        let app = NotesApp::blank();
        app.draw(&screen, (0, 0, 240, 320));
        let mut lit = 0usize;
        for &px in fb.iter() {
            if px != 0 {
                lit += 1;
            }
        }
        if app.count != 0 || app.trash_count != 0 || lit == 0 {
            bits |= APP_EMPTY_RENDER;
        }
    }

    // bit1: create, type, save, read back from disk.
    let mut app = NotesApp::new();
    let before = app.count;
    let mut name = [0u8; NAME_MAX];
    let mut name_len = 0usize;
    let created = app.create_note();
    if created && app.count == before + 1 {
        let n = app.notes[app.count - 1].name_len as usize;
        name[..n].copy_from_slice(app.notes[app.count - 1].name());
        name_len = n;
    }
    if !created || name_len == 0 {
        bits |= APP_ROUND_TRIP;
    } else {
        let idx = app.count - 1;
        app.open_note(idx);
        for &b in b"hello\nworld" {
            let _ = app.key(b);
        }
        let _ = app.back();
        let mut raw = [0u8; 128];
        let n = NotesApp::read_full(&name[..name_len], &mut raw);
        if &raw[..n] != b"Untitled\nhello\nworld" {
            bits |= APP_ROUND_TRIP;
        }
    }

    // bit2: trash hides it and restore brings it back.
    if name_len > 0 {
        let mut idx = None;
        let mut i = 0;
        while i < app.count {
            if app.notes[i].name() == &name[..name_len] {
                idx = Some(i);
            }
            i += 1;
        }
        if let Some(d) = idx {
            let trash_before = app.trash_count;
            app.delete_at(d);
            let mut found = false;
            let mut i = 0;
            while i < app.count {
                if app.notes[i].name() == &name[..name_len] {
                    found = true;
                }
                i += 1;
            }
            let mut trashed = false;
            let mut i = 0;
            while i < app.trash_count {
                if app.trash[i].name() == &name[..name_len] {
                    trashed = true;
                }
                i += 1;
            }
            if found || !trashed || app.trash_count != trash_before + 1 {
                bits |= APP_TRASH;
            }
            // Restore the entry we just moved.
            let mut ti = None;
            let mut i = 0;
            while i < app.trash_count {
                if app.trash[i].name() == &name[..name_len] {
                    ti = Some(i);
                }
                i += 1;
            }
            if let Some(t) = ti {
                let _ = app.restore_at(t);
            }
            let mut back_again = false;
            let mut i = 0;
            while i < app.count {
                if app.notes[i].name() == &name[..name_len] {
                    back_again = true;
                }
                i += 1;
            }
            if !back_again || app.trash_count != trash_before {
                bits |= APP_TRASH;
            }
        } else {
            bits |= APP_TRASH;
        }
    } else {
        bits |= APP_TRASH;
    }

    // bit3: search filters by title+body, case-insensitively.
    if name_len > 0 {
        let mut idx = None;
        let mut i = 0;
        while i < app.count {
            if app.notes[i].name() == &name[..name_len] {
                idx = Some(i);
            }
            i += 1;
        }
        if let Some(i) = idx {
            app.scan();
            app.set_query(b"HELLO");
            let mut kept_self = false;
            let mut j = 0;
            while j < app.shown_count {
                if app.shown[j] == i {
                    kept_self = true;
                }
                j += 1;
            }
            if app.shown_count != 1 || !kept_self {
                bits |= APP_SEARCH;
            }
            app.set_query(b"zzz-nomatch");
            if app.shown_count != 0 {
                bits |= APP_SEARCH;
            }
            app.set_query(b"");
            if app.shown_count != app.count {
                bits |= APP_SEARCH;
            }
        } else {
            bits |= APP_SEARCH;
        }
    } else {
        bits |= APP_SEARCH;
    }

    // bit4: the formatter, with a fixed clock (2025-12-03 00:00 UTC).
    {
        let now: u64 = 1_764_720_000;
        let mut out = [0u8; 16];
        let check = |now: u64, then: u64, want: &[u8], out: &mut [u8; 16]| -> bool {
            let n = fmt_relative(now, then, out);
            &out[..n] == want
        };
        if !check(now, now - 90, b"1m", &mut out)
            || !check(now, now - 5_400, b"1h", &mut out)
            || !check(now, now - 144_000, b"Dec 1", &mut out)
            || !check(now, 0, b"--", &mut out)
        {
            bits |= APP_TIME;
        }
    }

    // Clean up: empty the trash and delete the probe note so the device list
    // is unchanged.
    if name_len > 0 {
        let _ = app.empty_trash();
        if let Some(p) = NotesApp::path_str(&name[..name_len], b"") {
            if let Some(path) = NotesApp::cstr(&p) {
                let _ = k::unlink(path);
            }
        }
        app.drop_stamp(&name[..name_len]);
        app.write_stamps();
        app.scan();
    }

    bits
}

// ------------------------------------------------------- host filesystem probe

/// Read at most 256 bytes of a note file; returns (buffer, length).
fn read_note_file(name: &[u8]) -> ([u8; 256], usize) {
    let mut out = [0u8; 256];
    let p = match NotesApp::path_str(name, b"") {
        Some(p) => p,
        None => return (out, 0),
    };
    let end = p.iter().position(|&b| b == 0).unwrap_or(p.len());
    let path = match core::str::from_utf8(&p[..end]) {
        Ok(s) => s,
        Err(_) => return (out, 0),
    };
    let h = match k::open(path) {
        Some(h) => h,
        None => return (out, 0),
    };
    let n = k::read_file(h, 0, &mut out);
    k::close(h);
    (out, n)
}

fn note_file_exists(name: &[u8]) -> bool {
    let p = match NotesApp::path_str(name, b"") {
        Some(p) => p,
        None => return false,
    };
    let end = p.iter().position(|&b| b == 0).unwrap_or(p.len());
    let path = match core::str::from_utf8(&p[..end]) {
        Ok(s) => s,
        Err(_) => return false,
    };
    match k::open(path) {
        Some(h) => {
            k::close(h);
            true
        }
        None => false,
    }
}

fn trash_file_exists(name: &[u8]) -> bool {
    let p = match NotesApp::path_str(name, TRASH_SUFFIX) {
        Some(p) => p,
        None => return false,
    };
    let end = p.iter().position(|&b| b == 0).unwrap_or(p.len());
    let path = match core::str::from_utf8(&p[..end]) {
        Ok(s) => s,
        Err(_) => return false,
    };
    match k::open(path) {
        Some(h) => {
            k::close(h);
            true
        }
        None => false,
    }
}

fn has_tmp_leftover() -> bool {
    let mut names = [0u8; 4096];
    let n = match k::listdir(DIR, &mut names) {
        Some(n) => n,
        None => return false,
    };
    let mut it = 0usize;
    while it < n {
        let start = it;
        while it < n && names[it] != 0 {
            it += 1;
        }
        let raw = &names[start..it];
        it += 1;
        if raw.ends_with(b".new") {
            return true;
        }
    }
    false
}

/// Host probe for the real `/disk/notes/` round trip (runs under the harness
/// filesystem bridge). Bitmask of broken steps:
///
/// * bit0 - create did not add a file/catalog entry
/// * bit1 - loading the new note did not open an empty editor
/// * bit2 - typed text did not survive save (or the file layout was wrong)
/// * bit3 - a fresh catalog did not list the note with a body preview
/// * bit4 - the second note was not unique or not on disk
/// * bit5 - editing the second note did not persist
/// * bit6 - delete did not remove the file/catalog entry
/// * bit7 - a `.new` staging file was left behind
#[no_mangle]
pub extern "C" fn kimi_test_notes_fs() -> u64 {
    let mut bits = 0u64;
    let before = NotesApp::new().count;

    // bit0: create writes the file and catalogues it.
    let mut app = NotesApp::new();
    let created = app.create_note();
    let mut name1 = [0u8; NAME_MAX];
    let mut name1_len = 0usize;
    if app.count > before {
        let n = app.notes[app.count - 1].name_len as usize;
        name1[..n].copy_from_slice(app.notes[app.count - 1].name());
        name1_len = n;
    }
    if !created || app.count != before + 1 || name1_len == 0 {
        bits |= 1 << 0;
    }
    if name1_len == 0 || !note_file_exists(&name1[..name1_len]) {
        bits |= 1 << 0;
    }

    // bit1: the new note opens as an empty editor.
    let idx = app.count.saturating_sub(1);
    app.open_note(idx);
    if !app.editing || app.len != 0 || app.caret != 0 {
        bits |= 1 << 1;
    }

    // bit2: typing then leaving the editor saves "title\nbody".
    for &b in b"hello\nworld" {
        let _ = app.key(b);
    }
    let _ = app.back();
    let (buf, n) = read_note_file(&name1[..name1_len]);
    if &buf[..n] != b"Untitled\nhello\nworld" {
        bits |= 1 << 2;
    }

    // bit3: a fresh catalog lists it with the body preview.
    let app2 = NotesApp::new();
    let mut found = false;
    let mut i = 0;
    while i < app2.count {
        if app2.notes[i].name() == &name1[..name1_len] {
            found = app2.notes[i].preview().starts_with("hello");
        }
        i += 1;
    }
    if app2.count != before + 1 || !found {
        bits |= 1 << 3;
    }

    // bit4: a second note gets its own name and file.
    let mut app3 = app2;
    let _ = app3.create_note();
    let mut name2 = [0u8; NAME_MAX];
    let mut name2_len = 0usize;
    if app3.count > 1 {
        let n = app3.notes[app3.count - 1].name_len as usize;
        name2[..n].copy_from_slice(app3.notes[app3.count - 1].name());
        name2_len = n;
    }
    if app3.count != before + 2 || name2_len == 0 || name2[..name2_len] == name1[..name1_len] {
        bits |= 1 << 4;
    }
    if name2_len == 0 || !note_file_exists(&name2[..name2_len]) {
        bits |= 1 << 4;
    }

    // bit5: editing the second note persists under its own name.
    let idx2 = app3.count.saturating_sub(1);
    app3.open_note(idx2);
    let _ = app3.key(b'x');
    let _ = app3.back();
    let (buf2, n2) = read_note_file(&name2[..name2_len]);
    if &buf2[..n2] != b"Untitled\nx" {
        bits |= 1 << 5;
    }
    let (buf1, n1) = read_note_file(&name1[..name1_len]);
    if &buf1[..n1] != b"Untitled\nhello\nworld" {
        bits |= 1 << 5;
    }

    // bit6: deleting the first note moves it out of the catalogue.
    let mut del = None;
    let mut i = 0;
    while i < app3.count {
        if app3.notes[i].name() == &name1[..name1_len] {
            del = Some(i);
        }
        i += 1;
    }
    if let Some(d) = del {
        app3.delete_at(d);
    }
    if note_file_exists(&name1[..name1_len]) || app3.count != before + 1 {
        bits |= 1 << 6;
    }
    // The trash sibling is where a delete lands now.
    if name1_len > 0 && !trash_file_exists(&name1[..name1_len]) {
        bits |= 1 << 6;
    }

    // bit7: no staging file survives a save.
    if has_tmp_staging_leftover() {
        bits |= 1 << 7;
    }
    bits
}

fn has_tmp_staging_leftover() -> bool {
    has_tmp_leftover()
}