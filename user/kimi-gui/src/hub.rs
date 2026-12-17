//! VRoid Hub catalog browsing.
//!
//! `GET https://hub.vroid.com/api/character_models` is readable without
//! authentication, but demands an `X-Api-Version` header ??hence
//! `k::fetch_hdr`. The response is a flat JSON array of model objects; this
//! module scans it into a fixed table so the Avatars tab can list and filter it.
//!
//! Server-side search is not available (the `word`/`q`/`query` parameters are
//! ignored), so filtering happens here.

use libkimi as k;

/// Background thumbnail ring for the Avatars tab (`hub/thumbs.rs`).
pub mod thumbs;

/// Page size requested per call. Each entry is ~4.7 KB of JSON.
const PAGE: usize = 20;
/// Entries kept at once across pages.
pub const MAX_HUB: usize = 60;
const ID_LEN: usize = 24;
const NAME_LEN: usize = 72;
const NEXT_LEN: usize = 96;
/// A `portrait_image.sq150.url` runs to ~120 characters; 144 leaves room for a
/// CDN host change without silently truncating the middle of a URL.
pub const ICON_LEN: usize = 144;

pub const API: &str = "https://hub.vroid.com/api/character_models";
const CACHE: &str = "/disk/pet/hub.json";

#[derive(Clone, Copy)]
pub struct Entry {
    pub id: [u8; ID_LEN],
    pub id_len: usize,
    pub name: [u8; NAME_LEN],
    pub name_len: usize,
    pub downloadable: bool,
    /// Triangle count from the model version, 0 when unknown.
    pub triangles: u32,
    /// Thumbnail URL, empty on a cache written before icons were captured.
    pub icon: [u8; ICON_LEN],
    pub icon_len: usize,
}

const EMPTY: Entry = Entry {
    id: [0; ID_LEN],
    id_len: 0,
    name: [0; NAME_LEN],
    name_len: 0,
    downloadable: false,
    triangles: 0,
    icon: [0; ICON_LEN],
    icon_len: 0,
};

static mut HUB: [Entry; MAX_HUB] = [EMPTY; MAX_HUB];
static mut HUB_COUNT: usize = 0;
/// `max_id` cursor for the next page (empty when the catalog is exhausted).
static mut NEXT: [u8; NEXT_LEN] = [0; NEXT_LEN];
static mut NEXT_LEN_USED: usize = 0;
/// Scratch for one page of JSON (~96 KB for 20 entries).
static mut BUF: [u8; 192 * 1024] = [0; 192 * 1024];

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

/// Copy a JSON string body starting at `i` (just past the opening quote) into
/// `out`, decoding the escapes that matter for names. Returns (next index, len).
fn read_string(buf: &[u8], mut i: usize, out: &mut [u8]) -> (usize, usize) {
    let mut n = 0usize;
    while i < buf.len() {
        let b = buf[i];
        if b == b'"' {
            i += 1;
            break;
        }
        if b == b'\\' && i + 1 < buf.len() {
            let e = buf[i + 1];
            let ch = match e {
                b'n' => b' ',
                b't' => b' ',
                b'r' => b' ',
                b'"' => b'"',
                b'\\' => b'\\',
                b'/' => b'/',
                _ => b' ',
            };
            if n < out.len() {
                out[n] = ch;
                n += 1;
            }
            i += 2;
            continue;
        }
        // Keep the bytes verbatim so multi-byte UTF-8 names (most VRoid Hub
        // names are Japanese) survive intact; only control characters are
        // normalised, since a raw tab or newline would break the row layout.
        if b >= 0x20 && n < out.len() {
            out[n] = b;
            n += 1;
        } else if n < out.len() && (b == b'\t' || b == b'\n' || b == b'\r') {
            out[n] = b' ';
            n += 1;
        }
        i += 1;
    }
    (i, n)
}

/// Skip one JSON value starting at `i`, returning the index just past it.
fn skip_value(buf: &[u8], i: usize) -> usize {
    let i = skip_ws(buf, i);
    if i >= buf.len() {
        return i;
    }
    match buf[i] {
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
            j
        }
        b'{' | b'[' => {
            let mut depth = 0i32;
            let mut j = i;
            let mut in_str = false;
            while j < buf.len() {
                let b = buf[j];
                if in_str {
                    if b == b'\\' {
                        j += 2;
                        continue;
                    }
                    if b == b'"' {
                        in_str = false;
                    }
                } else {
                    match b {
                        b'"' => in_str = true,
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            if depth == 0 {
                                return j + 1;
                            }
                        }
                        _ => {}
                    }
                }
                j += 1;
            }
            j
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

/// Parse one model object starting at `i` (which must be `{`).
fn parse_entry(buf: &[u8], i: usize) -> (Entry, usize) {
    let mut e = EMPTY;
    let mut i = skip_ws(buf, i);
    if i >= buf.len() || buf[i] != b'{' {
        return (e, i);
    }
    i += 1;
    loop {
        i = skip_ws(buf, i);
        if i >= buf.len() {
            break;
        }
        if buf[i] == b'}' {
            i += 1;
            break;
        }
        if buf[i] == b',' {
            i += 1;
            continue;
        }
        if buf[i] != b'"' {
            break;
        }
        let mut key = [0u8; 40];
        let (j, kn) = read_string(buf, i + 1, &mut key);
        let mut j = skip_ws(buf, j);
        if j >= buf.len() || buf[j] != b':' {
            break;
        }
        j = skip_ws(buf, j + 1);
        let key = &key[..kn];
        if key == b"id" && j < buf.len() && buf[j] == b'"' {
            let (nj, n) = read_string(buf, j + 1, &mut e.id);
            e.id_len = n;
            i = nj;
        } else if key == b"name" && j < buf.len() && buf[j] == b'"' {
            let (nj, n) = read_string(buf, j + 1, &mut e.name);
            e.name_len = n;
            i = nj;
        } else if key == b"is_downloadable" {
            e.downloadable = find(buf, j, b"true").map_or(false, |t| t == j);
            i = skip_value(buf, j);
        } else if key == b"latest_character_model_version" {
            // Only the triangle count matters; it gates the renderer's budget.
            let end = skip_value(buf, j);
            if let Some(t) = find(buf, j, b"\"triangle_count\":") {
                if t < end {
                    let mut n = t + 17;
                    let mut v = 0u32;
                    while n < end && buf[n].is_ascii_digit() {
                        v = v.saturating_mul(10).saturating_add((buf[n] - b'0') as u32);
                        n += 1;
                    }
                    e.triangles = v;
                }
            }
            i = end;
        } else if key == b"portrait_image" {
            // The one image a 56 px row can use is `portrait_image.sq150.url`:
            // a 150x150 PNG on `vroid-hub.pximg.net/c/150x150_...` costing
            // 10-20 KB. `sq300`, `w600` and `original` are the same picture at
            // 4-16x the bytes, so the smallest sibling is the only one kept.
            let end = skip_value(buf, j).min(buf.len());
            // Resume past the *whole* object, not past the URL string: the
            // branch above walks one object per key, so stopping inside
            // `sq150` would let its closing brace end the entry and truncate
            // the page to a single row.
            if let Some(sq) = find(&buf[j..end], 0, b"\"sq150\":") {
                let sq = j + sq;
                if let Some(u) = find(&buf[sq..end], 0, b"\"url\":\"") {
                    let (_nj, n) = read_string(buf, sq + u + 7, &mut e.icon);
                    e.icon_len = n;
                }
            }
            i = end;
        } else {
            i = skip_value(buf, j);
        }
    }
    // The Hub returns `"name": null` for a fair share of models. A short stable
    // id reads far better in the list than several rows of "(untitled)".
    if e.name_len == 0 && e.id_len > 0 {
        let mut tail = [0u8; 6];
        let take = e.id_len.min(6);
        tail[..take].copy_from_slice(&e.id[e.id_len - take..e.id_len]);
        let mut n = 0usize;
        for &b in b"Model " {
            e.name[n] = b;
            n += 1;
        }
        for &b in &tail[..take] {
            if n < NAME_LEN {
                e.name[n] = b;
                n += 1;
            }
        }
        e.name_len = n;
    }
    (e, i)
}

/// Parse the cached page, appending entries and recording the next cursor.
/// Returns how many entries were added.
fn parse_page() -> usize {
    // Load the cached page into the scratch buffer. `fetch_page` writes the file;
    // the scan below works on this copy.
    let filled = {
        let Some(h) = k::open(CACHE) else {
            return 0;
        };
        let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
        let n = k::read_file(h, 0, buf);
        k::close(h);
        n
    };
    if filled == 0 {
        return 0;
    }
    let buf = unsafe { &*core::ptr::addr_of!(BUF) };
    let len = filled.min(buf.len());
    let buf = &buf[..len];
    let Some(mut i) = find(buf, 0, b"\"data\":[") else {
        return 0;
    };
    i += 8;
    let mut added = 0usize;
    loop {
        i = skip_ws(buf, i);
        if i >= buf.len() || buf[i] == b']' {
            break;
        }
        if buf[i] == b',' {
            i += 1;
            continue;
        }
        if buf[i] != b'{' {
            break;
        }
        let (e, next) = parse_entry(buf, i);
        i = next;
        if e.id_len == 0 {
            continue;
        }
        unsafe {
            if HUB_COUNT >= MAX_HUB {
                break;
            }
            HUB[HUB_COUNT] = e;
            HUB_COUNT += 1;
        }
        added += 1;
    }
    // `_links.next.href` carries the max_id cursor for the following page.
    unsafe {
        NEXT_LEN_USED = 0;
    }
    if let Some(l) = find(buf, 0, b"\"next\":") {
        if let Some(h) = find(buf, l, b"\"href\":\"") {
            let start = h + 8;
            let mut n = 0usize;
            let mut j = start;
            unsafe {
                while j < buf.len() && buf[j] != b'"' && n < NEXT_LEN {
                    NEXT[n] = buf[j];
                    n += 1;
                    j += 1;
                }
                NEXT_LEN_USED = n;
            }
        }
    }
    added
}

fn fetch_page(query: &str) -> bool {
    let mut url = [0u8; 160];
    let mut n = 0usize;
    for &b in API.as_bytes() {
        if n >= url.len() {
            return false;
        }
        url[n] = b;
        n += 1;
    }
    for &b in query.as_bytes() {
        if n >= url.len() {
            return false;
        }
        url[n] = b;
        n += 1;
    }
    let Ok(url) = core::str::from_utf8(&url[..n]) else {
        return false;
    };
    let _ = k::fetch_ex(
        "GET", url, CACHE, "", &[("X-Api-Version", "11")], false, "",
    ).is_some();
    parse_page() > 0
}

/// Parse the on-disk cache without touching the network. Used at startup so the
/// list is populated instantly; `load_first_page` then refreshes it.
pub fn load_cached() -> bool {
    unsafe {
        HUB_COUNT = 0;
    }
    parse_page() > 0
}

/// Fetch the first page of the Hub catalog, replacing whatever was loaded.
pub fn load_first_page() -> bool {
    unsafe {
        HUB_COUNT = 0;
    }
    let mut q = [0u8; 32];
    let mut n = 0usize;
    for &b in b"?count=" {
        q[n] = b;
        n += 1;
    }
    let mut v = PAGE;
    let mut digits = [0u8; 4];
    let mut dn = 0usize;
    while v > 0 {
        digits[dn] = b'0' + (v % 10) as u8;
        v /= 10;
        dn += 1;
    }
    while dn > 0 {
        dn -= 1;
        q[n] = digits[dn];
        n += 1;
    }
    let Ok(q) = core::str::from_utf8(&q[..n]) else {
        return false;
    };
    if !fetch_page(q) {
        return false;
    }
    parse_page() > 0
}

/// Append the next page, if the catalog has one.
pub fn load_next_page() -> bool {
    let n = unsafe { NEXT_LEN_USED };
    if n == 0 {
        return false;
    }
    let mut next = [0u8; NEXT_LEN];
    unsafe {
        next[..n].copy_from_slice(&NEXT[..n]);
    }
    let Ok(path) = core::str::from_utf8(&next[..n]) else {
        return false;
    };
    // The cursor is an API path like `/api/character_models?count=20&max_id=?圳;
    // keep only the query so the host stays on the documented endpoint.
    let query = match path.find('?') {
        Some(p) => &path[p..],
        None => return false,
    };
    if !fetch_page(query) {
        return false;
    }
    parse_page() > 0
}

/// Entries currently loaded.
pub fn count() -> usize {
    unsafe { HUB_COUNT }
}

/// `(name, downloadable, triangles)` for entry `i`.
pub fn entry(i: usize) -> Option<(&'static str, bool, u32)> {
    unsafe {
        if i >= HUB_COUNT {
            return None;
        }
        let e = &HUB[i];
        let name = core::str::from_utf8(&e.name[..e.name_len]).ok()?;
        Some((name, e.downloadable, e.triangles))
    }
}

/// Numeric id of entry `i`, used by the download-licence call.
pub fn entry_id(i: usize) -> Option<&'static str> {
    unsafe {
        if i >= HUB_COUNT {
            return None;
        }
        let e = &HUB[i];
        core::str::from_utf8(&e.id[..e.id_len]).ok()
    }
}

/// Thumbnail URL of entry `i`, or `""` when the cache predates icon capture.
pub fn icon_url(i: usize) -> &'static str {
    unsafe {
        if i >= HUB_COUNT {
            return "";
        }
        let e = &HUB[i];
        match core::str::from_utf8(&e.icon[..e.icon_len]) {
            Ok(s) => s,
            Err(_) => "",
        }
    }
}

/// True when another page is available.
pub fn has_more() -> bool {
    unsafe { NEXT_LEN_USED > 0 }
}
