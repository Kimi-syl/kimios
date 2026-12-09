//! Page-scoped platform objects the browser exposes to scripts.
//!
//! Everything here is in memory only: `localStorage` survives a page load inside
//! one document, then `reset()` drops it. Nothing is written to disk, so a
//! navigation starts with empty storage again (documented browser limitation).
//!
//! The objects are deliberately dumb: strings live in the JavaScript string
//! arena, the maps are fixed arrays, and there is no persistence, no quota
//! negotiation and no cross-tab synchronisation.

use super::value::{self, JStr, Value};
use super::eval;

pub const STORE_LOCAL: u8 = 0;
pub const STORE_SESSION: u8 = 1;

const MAX_KEYS: usize = 64;
const STORE_BUDGET: usize = 8 * 1024;
const MAX_TIMERS: usize = 32;

const TIMER_TIMEOUT: u8 = 0;
const TIMER_RAF: u8 = 1;

#[derive(Clone, Copy)]
struct Entry {
    key: JStr,
    val: JStr,
    kind: u8,
    used: bool,
}

const ENTRY_EMPTY: Entry = Entry {
    key: JStr::EMPTY,
    val: JStr::EMPTY,
    kind: 0,
    used: false,
};

static mut ENTRIES: [Entry; MAX_KEYS] = [ENTRY_EMPTY; MAX_KEYS];
static mut ENTRY_BYTES: usize = 0;

#[derive(Clone, Copy)]
struct Timer {
    func: u16,
    kind: u8,
    used: bool,
}

const TIMER_EMPTY: Timer = Timer {
    func: 0,
    kind: 0,
    used: false,
};

static mut TIMERS: [Timer; MAX_TIMERS] = [TIMER_EMPTY; MAX_TIMERS];

/// Page cookies as one `name=value; name=value` string.
static mut COOKIE: JStr = JStr::EMPTY;

/// URL recorded by `history.pushState`/`replaceState`, when one was set.
static mut NAV_HREF: JStr = JStr::EMPTY;

/// The document URL, so `location` parts are meaningful even when the host
/// supplies no URL of its own. Set by the engine at the start of a page load.
/// Stored as raw bytes (not arena data) because it is written before the first
/// script resets the string arena.
static mut PAGE_URL: [u8; 512] = [0; 512];
static mut PAGE_LEN: usize = 0;

/// Last URL a script asked the browser to navigate to. The shell can honour it
/// after the load pass; it is never fetched here.
static mut PENDING_NAV: JStr = JStr::EMPTY;

/// Cached singleton objects (0xFFFF = not built yet).
static mut NAV_OBJ: u16 = 0xFFFF;
static mut LOC_OBJ: u16 = 0xFFFF;
static mut HIST_OBJ: u16 = 0xFFFF;
static mut PERF_OBJ: u16 = 0xFFFF;
static mut LOCAL_OBJ: u16 = 0xFFFF;
static mut SESSION_OBJ: u16 = 0xFFFF;

/// Drop every page-scoped object. Called from `js::reset()` on page load.
pub fn reset() {
    unsafe {
        ENTRIES = [ENTRY_EMPTY; MAX_KEYS];
        ENTRY_BYTES = 0;
        TIMERS = [TIMER_EMPTY; MAX_TIMERS];
        COOKIE = JStr::EMPTY;
        NAV_HREF = JStr::EMPTY;
        PENDING_NAV = JStr::EMPTY;
        // `PAGE_URL` is owned by the engine and set before the script pass, so
        // it deliberately survives `reset()`.
        NAV_OBJ = 0xFFFF;
        LOC_OBJ = 0xFFFF;
        HIST_OBJ = 0xFFFF;
        PERF_OBJ = 0xFFFF;
        LOCAL_OBJ = 0xFFFF;
        SESSION_OBJ = 0xFFFF;
    }
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

fn entry_slot(kind: u8, key: JStr) -> Option<usize> {
    let kb = key.bytes();
    let mut i = 0usize;
    while i < MAX_KEYS {
        let e = unsafe { ENTRIES[i] };
        if e.used && e.kind == kind && e.key.eq_ascii(kb) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn free_slot() -> Option<usize> {
    let mut i = 0usize;
    while i < MAX_KEYS {
        if !unsafe { ENTRIES[i] }.used {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// `localStorage.setItem`/`sessionStorage.setItem`. Silent when full: the
/// platform must never turn a quota problem into a script exception.
pub fn storage_set(kind: u8, key: JStr, val: JStr) {
    let need = key.bytes().len() + val.bytes().len() + 16;
    let have = unsafe { ENTRY_BYTES };
    if have.saturating_add(need) > STORE_BUDGET {
        return;
    }
    let slot = match entry_slot(kind, key).or_else(free_slot) {
        Some(s) => s,
        None => return,
    };
    let prev = unsafe { ENTRIES[slot] };
    let mut bytes = if prev.used {
        prev.key.bytes().len() + prev.val.bytes().len()
    } else {
        0
    };
    unsafe {
        ENTRIES[slot] = Entry {
            key,
            val,
            kind,
            used: true,
        };
        bytes = have - bytes.min(have) + key.bytes().len() + val.bytes().len();
        ENTRY_BYTES = bytes;
    }
}

pub fn storage_get(kind: u8, key: JStr) -> Value {
    match entry_slot(kind, key) {
        Some(s) => Value::Str(unsafe { ENTRIES[s] }.val),
        None => Value::Null,
    }
}

pub fn storage_remove(kind: u8, key: JStr) {
    if let Some(s) = entry_slot(kind, key) {
        let e = unsafe { ENTRIES[s] };
        let bytes = e.key.bytes().len() + e.val.bytes().len();
        unsafe {
            ENTRIES[s] = ENTRY_EMPTY;
            ENTRY_BYTES = ENTRY_BYTES.saturating_sub(bytes);
        }
    }
}

pub fn storage_clear(kind: u8) {
    let mut i = 0usize;
    while i < MAX_KEYS {
        let e = unsafe { ENTRIES[i] };
        if e.used && e.kind == kind {
            unsafe {
                ENTRIES[i] = ENTRY_EMPTY;
                ENTRY_BYTES = ENTRY_BYTES
                    .saturating_sub(e.key.bytes().len() + e.val.bytes().len());
            }
        }
        i += 1;
    }
}

pub fn storage_len(kind: u8) -> u32 {
    let mut n = 0u32;
    let mut i = 0usize;
    while i < MAX_KEYS {
        let e = unsafe { ENTRIES[i] };
        if e.used && e.kind == kind {
            n += 1;
        }
        i += 1;
    }
    n
}

pub fn storage_key(kind: u8, index: u32) -> Value {
    let mut seen = 0u32;
    let mut i = 0usize;
    while i < MAX_KEYS {
        let e = unsafe { ENTRIES[i] };
        if e.used && e.kind == kind {
            if seen == index {
                return Value::Str(e.key);
            }
            seen += 1;
        }
        i += 1;
    }
    Value::Null
}

pub fn storage_object(kind: u8) -> Value {
    let cached = unsafe {
        if kind == STORE_LOCAL {
            LOCAL_OBJ
        } else {
            SESSION_OBJ
        }
    };
    if cached != 0xFFFF {
        return Value::Obj(cached);
    }
    let o = value::obj_new_aux(value::OBJ_STORAGE, kind as u16);
    unsafe {
        if kind == STORE_LOCAL {
            LOCAL_OBJ = o;
        } else {
            SESSION_OBJ = o;
        }
    }
    Value::Obj(o)
}

// ---------------------------------------------------------------------------
// Cookies
// ---------------------------------------------------------------------------

pub fn cookie() -> JStr {
    unsafe { COOKIE }
}

/// Append one `name=value` pair. No path/domain filtering, no expiry: this is a
/// page-scoped string, exactly enough for the feature-detection checks scripts
/// do before touching cookies for real.
pub fn cookie_append(pair: JStr) {
    if pair.bytes().is_empty() {
        return;
    }
    let prev = unsafe { COOKIE };
    if prev.bytes().is_empty() {
        unsafe {
            COOKIE = pair;
        }
    } else {
        unsafe {
            let with_sep = value::jstr_concat(prev, value::arena_str("; "));
            COOKIE = value::jstr_concat(with_sep, pair);
        }
    }
}

// ---------------------------------------------------------------------------
// Location / history
// ---------------------------------------------------------------------------

pub fn nav_href() -> JStr {
    unsafe { NAV_HREF }
}

pub fn nav_set(url: JStr) {
    unsafe {
        NAV_HREF = url;
    }
}

fn set_prop(o: u16, name: &[u8], v: Value) {
    value::prop_set(o, value::arena_alloc(name), v);
}

fn set_str(o: u16, name: &[u8], s: &[u8]) {
    set_prop(o, name, Value::Str(value::arena_alloc(s)));
}

fn find(hay: &[u8], needle: u8, from: usize) -> Option<usize> {
    let mut i = from;
    while i < hay.len() {
        if hay[i] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn split_url(url: &[u8], o: u16) {
    set_str(o, b"href", url);
    // protocol
    let colon = find(url, b':', 0).unwrap_or(0);
    let proto = if colon > 0 && colon < 16 {
        &url[..colon + 1]
    } else {
        b""
    };
    set_str(o, b"protocol", proto);
    // host after "//"
    let mut host = &b""[..];
    let mut after = url.len();
    let mut has_authority = false;
    let mut i = colon + 1;
    while i + 1 < url.len() {
        if url[i] == b'/' && url[i + 1] == b'/' {
            let start = i + 2;
            let end = find(url, b'/', start)
                .or_else(|| find(url, b'?', start))
                .or_else(|| find(url, b'#', start))
                .unwrap_or(url.len());
            host = &url[start..end];
            after = end;
            has_authority = true;
            break;
        }
        i += 1;
    }
    if !has_authority {
        // A relative URL (`/next`) has no scheme: its path starts at byte 0.
        // A scheme with no authority (`about:blank`) starts right after colon.
        after = if colon > 0 { colon + 1 } else { 0 };
    }
    set_str(o, b"host", host);
    let colon_in_host = find(host, b':', 0);
    let (hostname, port) = match colon_in_host {
        Some(c) => (&host[..c], &host[c + 1..]),
        None => (host, &b""[..]),
    };
    set_str(o, b"hostname", hostname);
    set_str(o, b"port", port);
    // path / search / hash
    let q = find(url, b'?', after).unwrap_or(url.len());
    let h = find(url, b'#', after).unwrap_or(url.len());
    let path_end = q.min(h);
    let path = if path_end > after && url[after] == b'/' {
        &url[after..path_end]
    } else if after < url.len() {
        &url[after..path_end]
    } else {
        b"/"
    };
    set_str(o, b"pathname", path);
    let search = if q < url.len() {
        &url[q..h.min(url.len())]
    } else {
        b""
    };
    set_str(o, b"search", search);
    let hash = if h < url.len() { &url[h..] } else { b"" };
    set_str(o, b"hash", hash);
    // origin = protocol + "//" + host
    let mut origin = [0u8; 128];
    let mut n = 0usize;
    let mut k = 0usize;
    while k < proto.len() && n < origin.len() {
        origin[n] = proto[k];
        n += 1;
        k += 1;
    }
    if !host.is_empty() {
        while n < origin.len() && n < proto.len() + 2 {
            origin[n] = b'/';
            n += 1;
        }
        let mut k = 0usize;
        while k < host.len() && n < origin.len() {
            origin[n] = host[k];
            n += 1;
            k += 1;
        }
    }
    set_str(o, b"origin", &origin[..n]);
}

/// The `location` singleton, built from the current document URL.
pub fn location_object(url: &[u8]) -> Value {
    let cached = unsafe { LOC_OBJ };
    if cached != 0xFFFF {
        return Value::Obj(cached);
    }
    let o = value::obj_new(value::OBJ_LOCATION);
    split_url(if url.is_empty() { b"about:blank" } else { url }, o);
    unsafe {
        LOC_OBJ = o;
    }
    Value::Obj(o)
}

pub fn location_update(url: &[u8]) {
    let cached = unsafe { LOC_OBJ };
    if cached != 0xFFFF {
        split_url(url, cached);
    }
    nav_set(value::arena_alloc(url));
}

pub fn history_object() -> Value {
    let cached = unsafe { HIST_OBJ };
    if cached != 0xFFFF {
        return Value::Obj(cached);
    }
    let o = value::obj_new(value::OBJ_PLAIN);
    set_prop(o, b"length", Value::Num(1.0));
    set_prop(o, b"pushState", eval::native_value(eval::N_HIST_PUSH));
    set_prop(o, b"replaceState", eval::native_value(eval::N_HIST_REPLACE));
    set_prop(o, b"back", eval::native_value(eval::N_HIST_BACK));
    set_prop(o, b"forward", eval::native_value(eval::N_HIST_FORWARD));
    set_prop(o, b"go", eval::native_value(eval::N_HIST_GO));
    unsafe {
        HIST_OBJ = o;
    }
    Value::Obj(o)
}

pub fn performance_object() -> Value {
    let cached = unsafe { PERF_OBJ };
    if cached != 0xFFFF {
        return Value::Obj(cached);
    }
    let o = value::obj_new(value::OBJ_PLAIN);
    set_prop(o, b"now", eval::native_value(eval::N_PERF_NOW));
    set_prop(o, b"timeOrigin", Value::Num(0.0));
    unsafe {
        PERF_OBJ = o;
    }
    Value::Obj(o)
}

pub fn navigator_object() -> Value {
    let cached = unsafe { NAV_OBJ };
    if cached != 0xFFFF {
        return Value::Obj(cached);
    }
    let o = value::obj_new(value::OBJ_PLAIN);
    set_str(o, b"userAgent", b"KimiOS/1.0 (Linux; Android) KimiBrowser");
    set_str(o, b"appName", b"Netscape");
    set_str(o, b"appVersion", b"5.0 (KimiOS; Linux; Android) KimiBrowser");
    set_str(o, b"platform", b"Linux arm64");
    set_str(o, b"language", b"en-US");
    let langs = value::arr_new();
    value::arr_push(langs, Value::Str(value::arena_str("en-US")));
    value::arr_push(langs, Value::Str(value::arena_str("en")));
    set_prop(o, b"languages", Value::Obj(langs));
    set_prop(o, b"onLine", Value::Bool(true));
    set_prop(o, b"cookieEnabled", Value::Bool(true));
    set_prop(o, b"maxTouchPoints", Value::Num(5.0));
    set_prop(o, b"hardwareConcurrency", Value::Num(4.0));
    set_prop(o, b"vendor", Value::Str(JStr::EMPTY));
    unsafe {
        NAV_OBJ = o;
    }
    Value::Obj(o)
}

// ---------------------------------------------------------------------------
// Timers
// ---------------------------------------------------------------------------

/// Queue `func` to run once, before the current script batch leaves the
/// interpreter. Returns an id usable with `clearTimeout`.
pub fn timer_set(func: u16, kind: u8) -> u32 {
    let mut i = 0usize;
    while i < MAX_TIMERS {
        if !unsafe { TIMERS[i] }.used {
            unsafe {
                TIMERS[i] = Timer {
                    func,
                    kind,
                    used: true,
                };
            }
            return (i + 1) as u32;
        }
        i += 1;
    }
    // Budget exceeded: log once at the call site (the caller has the io).
    0
}

pub fn timer_clear(id: u32) {
    if id >= 1 && (id as usize) <= MAX_TIMERS {
        unsafe {
            TIMERS[id as usize - 1].used = false;
        }
    }
}

/// Take the next queued callback, if any.
pub fn timer_take() -> Option<u16> {
    let mut i = 0usize;
    while i < MAX_TIMERS {
        if unsafe { TIMERS[i] }.used {
            let f = unsafe { TIMERS[i] }.func;
            unsafe {
                TIMERS[i].used = false;
            }
            return Some(f);
        }
        i += 1;
    }
    None
}

pub fn timer_is_raf(id: u32) -> bool {
    if id >= 1 && (id as usize) <= MAX_TIMERS {
        let t = unsafe { TIMERS[id as usize - 1] };
        return t.used && t.kind == TIMER_RAF;
    }
    false
}

pub fn raf_kind() -> u8 {
    TIMER_RAF
}

pub fn timeout_kind() -> u8 {
    TIMER_TIMEOUT
}

/// Take the next queued timer callback (`timer_take` under the name the
/// interpreter uses).
pub fn timer_pop() -> Option<u16> {
    timer_take()
}

// ---------------------------------------------------------------------------
// Page URL and navigation
// ---------------------------------------------------------------------------

/// Record the URL of the page being loaded so `location` can be useful on
/// pages whose host passes no URL (probes, fragments).
pub fn set_page_url(url: &[u8]) {
    unsafe {
        let n = url.len().min(PAGE_URL.len());
        PAGE_URL[..n].copy_from_slice(&url[..n]);
        PAGE_LEN = n;
    }
}

pub fn page_url() -> &'static [u8] {
    unsafe { &PAGE_URL[..PAGE_LEN] }
}

/// The last navigation request, for the shell. Empty when none was made.
pub fn pending_navigation() -> JStr {
    unsafe { PENDING_NAV }
}

/// Remember a navigation request. Absolute URLs also update `location` parts
/// and the recorded `history` URL; relative URLs resolve against the page URL's
/// directory so `history.pushState('/a')` still reports the new href.
pub fn record_navigation(verb: &[u8], url: &[u8]) {
    let _ = verb;
    if url.is_empty() {
        return;
    }
    // An absolute URL has a scheme before the first `/`, `?` or `#`.
    let mut scheme = None;
    let mut i = 0usize;
    while i < url.len() && i < 16 {
        match url[i] {
            b':' => {
                scheme = Some(i);
                break;
            }
            b'/' | b'?' | b'#' => break,
            _ => {}
        }
        i += 1;
    }
    let resolved: JStr;
    if scheme.is_some() {
        resolved = value::arena_alloc(url);
    } else {
        let b = page_url();
        // Keep the URL through the last '/' of the authority + path.
        let mut cut = 0usize;
        let mut n = 0usize;
        while n < b.len() {
            if b[n] == b'/' {
                cut = n + 1;
            }
            n += 1;
        }
        let mut buf = [0u8; 512];
        let mut len = 0usize;
        let head = &b[..cut];
        let mut k = 0usize;
        while k < head.len() && len < buf.len() {
            buf[len] = head[k];
            len += 1;
            k += 1;
        }
        let mut k = 0usize;
        while k < url.len() && len < buf.len() {
            buf[len] = url[k];
            len += 1;
            k += 1;
        }
        resolved = value::arena_alloc(&buf[..len]);
    }
    unsafe {
        PENDING_NAV = resolved;
    }
    location_update(resolved.bytes());
}

// ---------------------------------------------------------------------------
// matchMedia
// ---------------------------------------------------------------------------

/// A `matchMedia(query)` result. Feature detection only needs the object to
/// exist and not throw; neither matches nor listeners are evaluated.
pub fn media_object(query: JStr) -> Value {
    let o = value::obj_new(value::OBJ_MEDIA);
    set_prop(o, b"matches", Value::Bool(false));
    set_str(o, b"media", query.bytes());
    Value::Obj(o)
}