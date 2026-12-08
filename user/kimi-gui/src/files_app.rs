//! A real file manager: browsable roots, sorted rows, image and text viewers.
//!
//! The shell owns the title strip, so everything here is drawn inside the
//! caller's `area` rect and nothing is assumed about what is above it.
//!
//! ## What it does
//!
//! * **Roots.** The app opens at `/disk` and offers a chip row for the roots
//!   that exist: `/disk`, `/disk/pet` and `/sdcard` (dropped from the row when
//!   `stat` cannot see it). A root is as far up as [`FilesApp::back`] goes.
//! * **Listing.** [`libkimi::listdir`] returns NUL-separated names where a
//!   directory ends in `/`, which is how directories are recognised without a
//!   second syscall; files get one `stat` for their size. Dotfiles are hidden.
//!   Rows are sorted directories-first, then case-insensitively by name.
//! * **Selection and viewing.** Tapping a row selects it; tapping the selected
//!   row again opens it. A directory opens in place. An image becomes a
//!   full-area picture ([`crate::web::image`] decode, aspect preserved), a
//!   text file becomes a wrapped, pageable mono view. The first tap on any
//!   file draws a small card with its name, byte size and kind.
//! * **Dates.** `libkimi::stat` reports `(kind, size)` only ??the kernel has no
//!   modification time ??so the subtitle parses a date out of the file name,
//!   exactly as `photos.rs` does (`IMG_20240117_101500.jpg` ??`2024-01-17`),
//!   and prints `--` when the name carries none. That is the honest limit of
//!   the current syscall set, not a placeholder.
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
//! * `STORE` ??one `ImageStore` (**16 MiB**), the same decode arena
//!   `photos.rs` and `maps.rs` each keep. BSS is virtual until touched, and a
//!   viewer image is the only thing that touches it.
//! * `FILE` ??512 KiB, the encoded image currently being decoded.
//! * `TEXT` ??64 KiB, the largest text file the viewer reads.
//! * `NAMES` ??4 KiB, one directory listing.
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
/// Height of the roots chip row at the top of the area.
const CHIP_H: i64 = 44;
/// Gap between chips.
const CHIP_GAP: i64 = 8;

/// Text that the viewer can show.
const TEXT_EXTS: [&[u8]; 6] = [b".txt", b".md", b".json", b".cfg", b".log", b".toml"];
/// Images the viewer can decode.
const IMAGE_EXTS: [&[u8]; 6] = [b".png", b".jpg", b".jpeg", b".webp", b".gif", b".bmp"];
/// Extensions that get the terminal glyph.
const CODE_EXTS: [&[u8]; 8] = [
    b".sh", b".rs", b".c", b".h", b".py", b".js", b".kt", b".java",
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
    } else if TEXT_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        Icon::Notes
    } else if CODE_EXTS.iter().any(|e| ends_with_ci(name, e)) {
        Icon::Terminal
    } else {
        Icon::Files
    }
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
}

impl Entry {
    const EMPTY: Entry = Entry {
        name: [0; NAME_MAX],
        len: 0,
        dir: false,
        size: 0,
    };

    fn name(&self) -> &[u8] {
        &self.name[..self.len as usize]
    }

    /// The display string; invalid UTF-8 degrades to `?` rather than panicking.
    fn text(&self) -> &str {
        core::str::from_utf8(self.name()).unwrap_or("?")
    }
}

/// Directories first, then case-insensitive by name, then raw bytes.
pub fn cmp_entries(a: &Entry, b: &Entry) -> i32 {
    if a.dir != b.dir {
        return if a.dir { -1 } else { 1 };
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
pub fn sort_entries(entries: &mut [Entry], n: usize) {
    let n = n.min(entries.len());
    let mut i = 1;
    while i < n {
        let mut j = i;
        while j > 0 && cmp_entries(&entries[j - 1], &entries[j]) > 0 {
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

/// The roots offered as chips, in order.
const ROOTS: [&str; 3] = ["/disk", "/disk/pet", "/sdcard"];

/// What the app is showing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Dir,
    Image,
    Text,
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

    view: View,
    /// Image viewer state.
    img_id: u16,
    img_w: i64,
    img_h: i64,
    img_pending: bool,
    img_failed: bool,
    /// Text viewer state.
    text_len: usize,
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
            view: View::Dir,
            img_id: 0,
            img_w: 0,
            img_h: 0,
            img_pending: false,
            img_failed: false,
            text_len: 0,
            text_top: 0,
            text_pending: false,
            area: Cell::new((0, 0, 480, 800)),
        };
        app.set_path("/disk");
        app.ensure_sdcard();
        app.rescan();
        app
    }

    fn ensure_sdcard(&mut self) {
        if !self.sdcard_checked {
            self.sdcard_checked = true;
            self.sdcard = k::stat("/sdcard").is_some();
        }
    }

    fn root_count(&mut self) -> usize {
        self.ensure_sdcard();
        2 + usize::from(self.sdcard)
    }

    fn root_at(&mut self, i: usize) -> &'static str {
        self.ensure_sdcard();
        match i {
            0 => ROOTS[0],
            1 => ROOTS[1],
            _ => ROOTS[2],
        }
    }

    /// True when the current path is a top-level entry point (so `back` cannot
/// pop). `/disk/pet` is *below* `/disk`, so it can still step up to `/disk`;
/// `/disk` and `/sdcard` are as far up as a listing can go.
    fn at_root(&mut self) -> bool {
        let mut pb = [0u8; PATH_MAX];
        let pl = self.path_copy(&mut pb);
        let here = &pb[..pl];
        if here == ROOTS[0].as_bytes() {
            return true;
        }
        self.ensure_sdcard();
        if self.sdcard && here == ROOTS[2].as_bytes() {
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

    /// Path used for the actual directory read. The loader maps a root such as
    /// `/disk` to the empty tail of its image path, which no `open` can name, so
    /// the directory itself is addressed as `<root>/.` ??`listdir("/disk")`
    /// fails while `listdir("/disk/.")` lists the same entries. The path shown
    /// to the user stays the plain root.
    fn listing_path(&self) -> &str {
        match self.path_str() {
            "/disk" => "/disk/.",
            "/sdcard" => "/sdcard/.",
            p => p,
        }
    }

    /// Re-read the current directory. Dotfiles are hidden; directories are
    /// recognised by the trailing `/` that `listdir` prints.
    fn rescan(&mut self) {
        self.count = 0;
        self.sel = -1;
        self.top = 0;
        let names = unsafe { &mut *addr_of_mut!(NAMES) };
        let got = match k::listdir(self.listing_path(), names) {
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
            let (name, dir) = if raw.last() == Some(&b'/') {
                (&raw[..raw.len() - 1], true)
            } else {
                (raw, false)
            };
            if name.is_empty() {
                continue;
            }
            let keep = name.len().min(NAME_MAX - 1);
            e.name[..keep].copy_from_slice(&name[..keep]);
            e.len = keep as u8;
            e.dir = dir;
            if !dir {
                let child = core::str::from_utf8(name).unwrap_or("");
                let mut buf = [0u8; PATH_MAX];
                let l = join_path(self.path_str(), child, &mut buf);
                if let Ok(p) = core::str::from_utf8(&buf[..l]) {
                    if let Some((_, size)) = k::stat(p) {
                        e.size = size;
                    }
                }
            }
            self.entries[self.count] = e;
            self.count += 1;
        }
        sort_entries(&mut self.entries, self.count);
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
        let cap = if which == 't' { TEXT_MAX } else { FILE_MAX };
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
            self.img_pending = true;
        } else if is_text(e.name()) {
            self.view = View::Text;
            self.text_len = 0;
            self.text_top = 0;
            self.text_pending = true;
        }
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
                        let dims = unsafe {
                            let store = &*addr_of_mut!(STORE);
                            store.get(id).map(|i| (i.src_w.max(1), i.src_h.max(1)))
                        };
                        let (w, h) = dims.unwrap_or((1, 1));
                        self.img_w = w as i64;
                        self.img_h = h as i64;
                    }
                    None => self.img_failed = true,
                }
            } else {
                self.img_failed = true;
            }
            return self.busy();
        }
        if self.text_pending {
            self.text_pending = false;
            self.text_len = self.read_selected('t');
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
        match self.view {
            View::Image => self.draw_image(screen, area),
            View::Text => self.draw_text(screen, area),
            View::Dir => {
                self.draw_chips(screen, area);
                self.draw_rows(screen, area);
                self.draw_card(screen, area);
            }
        }
    }

    fn chip_count(&self) -> usize {
        2 + usize::from(self.sdcard)
    }

    fn draw_chips(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, _) = area;
        let mut x = ax + 8;
        let n = self.chip_count();
        let mut i = 0;
        while i < n {
            let label = ROOTS[i];
            let tw = Screen::text_width(label, 1);
            let cw = tw + 24;
            if x + cw > ax + aw {
                break;
            }
            let here = self.path_str() == label;
            let bg = if here { theme::SURFACE_HI() } else { theme::SURFACE() };
            screen.round_rect(x, ay + 6, cw, 30, 15, bg);
            let ink = if here { theme::TEXT() } else { theme::MUTED() };
            screen.text(x + 12, ay + 14, label, 1, ink);
            x += cw + CHIP_GAP;
            i += 1;
        }
    }

    fn draw_rows(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        let top = ay + CHIP_H;
        let bottom = ay + ah;
        if self.count == 0 {
            screen.text(ax + 16, top + 24, "Empty folder", 1, theme::MUTED());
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
            icons::draw(screen, icon_for(e.name()), icon_x, icon_y, ICON_SIZE, theme::TEXT());
            let text_x = ax + 52;
            let avail = aw - 60;
            let name = self.truncated(e.text(), 2, avail);
            screen.text(text_x, y + 14, name, 2, theme::TEXT());
            let mut sub = [0u8; 64];
            let n = self.subtitle(e, &mut sub);
            if let Ok(s) = core::str::from_utf8(&sub[..n]) {
                screen.text(text_x, y + 42, s, 1, theme::MUTED());
            }
            y += ROW_H;
            i += 1;
        }
    }

    /// `size · date` (or `folder · date`).
    fn subtitle(&self, e: &Entry, out: &mut [u8; 64]) -> usize {
        let mut n = 0usize;
        if e.dir {
            for &b in b"folder" {
                out[n] = b;
                n += 1;
            }
        } else {
            let mut hs = [0u8; 16];
            let hn = human_size(e.size, &mut hs);
            for &b in &hs[..hn] {
                if n + 1 < out.len() {
                    out[n] = b;
                    n += 1;
                }
            }
        }
        for &b in b" | " {
            if n + 1 < out.len() {
                out[n] = b;
                n += 1;
            }
        }
        let mut d = [0u8; 10];
        let dn = crate::photos::entry_date(e.name(), &mut d);
        if dn > 0 {
            for &b in &d[..dn] {
                if n + 1 < out.len() {
                    out[n] = b;
                    n += 1;
                }
            }
        } else if n + 2 <= out.len() {
            out[n] = b'-';
            out[n + 1] = b'-';
            n += 2;
        }
        n
    }

    /// A `&str` prefix of `s` that fits `width` at `scale`. Widths are
    /// monotonic in length, so a backwards scan is exact.
    fn truncated<'a>(&self, s: &'a str, scale: i64, width: i64) -> &'a str {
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
        if e.dir {
            return;
        }
        let (ax, ay, aw, ah) = area;
        let cw = (aw - 32).min(360);
        let ch = 92i64;
        let cx = ax + (aw - cw) / 2;
        let cy = ay + ah - ch - 16;
        screen.round_rect(cx, cy, cw, ch, 14, theme::SURFACE());
        screen.round_rect(cx, cy, 4, ch, 2, theme::RED());
        let name = self.truncated(e.text(), 1, cw - 32);
        screen.text(cx + 16, cy + 12, name, 1, theme::TEXT());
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
        let label = match self.selected() {
            Some(e) => e.text(),
            None => "",
        };
        screen.fill(ax, ay, aw, ah, theme::BLACK());
        if self.img_id != 0 && self.img_w > 0 && self.img_h > 0 {
            let sx = aw * 1000 / self.img_w.max(1);
            let sy = (ah - 40).max(1) * 1000 / self.img_h.max(1);
            let s = sx.min(sy);
            let dw = (self.img_w * s / 1000).max(1);
            let dh = (self.img_h * s / 1000).max(1);
            let dx = ax + (aw - dw) / 2;
            let dy = ay + 40 + ((ah - 40) - dh) / 2;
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
        } else if self.img_failed {
            screen.text(ax + 16, ay + 60, "Cannot decode this image", 1, theme::MUTED());
        } else {
            screen.text(ax + 16, ay + 60, "Loading", 1, theme::MUTED());
        }
        screen.text(ax + 16, ay + 12, label, 1, theme::MUTED());
    }

    fn draw_text(&self, screen: &Screen, area: (i64, i64, i64, i64)) {
        let (ax, ay, aw, ah) = area;
        let label = match self.selected() {
            Some(e) => e.text(),
            None => "",
        };
        screen.text(ax + 16, ay + 12, label, 1, theme::MUTED());
        let top = ay + 36;
        let body = unsafe { &*addr_of_mut!(TEXT) };
        let len = self.text_len.min(TEXT_MAX);
        if len == 0 {
            screen.text(ax + 16, top, "Empty file", 1, theme::MUTED());
            return;
        }
        let lines = ((ay + ah - top) / LINE_H).max(1) as usize;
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
                    screen.text_mono(ax + 12, y, s, 1, theme::TEXT());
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
            screen.text(ax + aw - 60, ay + 12, "page", 1, theme::MUTED());
        }
    }

    /// Number of wrapped lines in the open text.
    fn line_count(&self) -> usize {
        let body = unsafe { &*addr_of_mut!(TEXT) };
        let len = self.text_len.min(TEXT_MAX);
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
        if rx < 0 || ry < 0 || rx >= aw || ry >= ah {
            return false;
        }
        match self.view {
            View::Image => {
                self.back();
                true
            }
            View::Text => {
                let lines = ((ah - 36) / LINE_H).max(1) as usize;
                let total = self.line_count();
                if ry > ah - 48 {
                    if self.text_top + lines < total {
                        self.text_top += lines;
                    }
                    return true;
                }
                if ry < 40 {
                    self.text_top = self.text_top.saturating_sub(lines);
                    return true;
                }
                false
            }
            View::Dir => {
                if ry < CHIP_H {
                    let mut x = 8i64;
                    let n = self.chip_count();
                    let mut i = 0;
                    while i < n {
                        let label = ROOTS[i];
                        let cw = Screen::text_width(label, 1) + 24;
                        if rx >= x && rx < x + cw {
                            self.set_path(label);
                            self.rescan();
                            return true;
                        }
                        x += cw + CHIP_GAP;
                        i += 1;
                    }
                    return false;
                }
                let top = ay + CHIP_H;
                let row = ((p.1 - top) / ROW_H).max(0) as usize;
                let idx = self.top + row;
                if idx >= self.count {
                    return false;
                }
                if self.sel == idx as i32 {
                    self.open_selected();
                } else {
                    self.sel = idx as i32;
                }
                true
            }
        }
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
                self.text_pending = false;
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
        let rows = (((ah - CHIP_H) / ROW_H).max(1)) as usize;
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
            && p.1 >= ay + CHIP_H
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
/// * bit 5 - `back()` at the root wrongly reports it can pop.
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
        sort_entries(&mut list, 4);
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

    bad
}
