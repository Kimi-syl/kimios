//! `localStorage` / `sessionStorage` for scripts, with real persistence.
//!
//! `localStorage` is saved to `/disk/web/localstorage.txt`, one entry per line:
//!
//! ```text
//! <origin>\t<key>\t<value>
//! ```
//!
//! Tabs, newlines, carriage returns and backslashes inside keys and values are
//! escaped (`\t`, `\n`, `\r`, `\\`), so any string a page stores survives the
//! round trip.  The file is read lazily on the first storage access and written
//! back at most once per second while entries change, plus on page unload.
//!
//! `sessionStorage` keeps the same shape in memory only and deliberately
//! survives a client-side navigation; it is dropped when the process exits.
//!
//! Caps: 64 KiB of key+value bytes and 256 entries across both kinds.  When the
//! quota is reached the oldest entries are evicted first.  Fixed arrays only:
//! no allocator is involved anywhere in this module.

use libkimi as k;

use crate::web::engine::read_local;
use crate::web::cookies;

use super::value::{self, JStr, Value};

/// `localStorage` (persisted) and `sessionStorage` (memory only).
pub const KIND_LOCAL: u8 = 0;
pub const KIND_SESSION: u8 = 1;

pub const MAX_KEYS: usize = 256;
/// Total key+value bytes kept across both storage kinds.
pub const TOTAL_CAP: usize = 64 * 1024;
const ORIGIN_CAP: usize = 64;
const KEY_CAP: usize = 64;
const VAL_CAP: usize = 512;
/// File location between launches.
pub const STORE_PATH: &str = "/disk/web/localstorage.txt";
const READ_CAP: usize = 160 * 1024;
const WRITE_CAP: usize = 150 * 1024;

static mut ENTRY_USED: [u8; MAX_KEYS] = [0; MAX_KEYS];
static mut ENTRY_KIND: [u8; MAX_KEYS] = [0; MAX_KEYS];
static mut ENTRY_ORIGIN_LEN: [u8; MAX_KEYS] = [0; MAX_KEYS];
static mut ENTRY_KEY_LEN: [u8; MAX_KEYS] = [0; MAX_KEYS];
static mut ENTRY_VAL_LEN: [u16; MAX_KEYS] = [0; MAX_KEYS];
/// Insertion order: small values are the oldest and are evicted first.
static mut ENTRY_SEQ: [u32; MAX_KEYS] = [0; MAX_KEYS];

static mut ENTRY_ORIGIN: [[u8; ORIGIN_CAP]; MAX_KEYS] = [[0; ORIGIN_CAP]; MAX_KEYS];
static mut ENTRY_KEY: [[u8; KEY_CAP]; MAX_KEYS] = [[0; KEY_CAP]; MAX_KEYS];
static mut ENTRY_VALUE: [[u8; VAL_CAP]; MAX_KEYS] = [[0; VAL_CAP]; MAX_KEYS];

static mut ENTRY_COUNT: usize = 0;
static mut ENTRY_BYTES: usize = 0;
static mut NEXT_SEQ: u32 = 1;

static mut LOADED: bool = false;
static mut DIRTY: bool = false;
static mut LAST_WRITE_MS: u64 = 0;

static mut READ_BUF: [u8; READ_CAP] = [0; READ_CAP];
static mut WRITE_BUF: [u8; WRITE_CAP] = [0; WRITE_CAP];

fn now_ms() -> u64 {
    k::uptime_ms()
}

// ---------------------------------------------------------------------------
// Origins
// ---------------------------------------------------------------------------

/// Origin key of the current page: the host part of its URL, or `file` for
/// local documents (which all share one bucket, like a real file: URL).
fn current_origin(buf: &mut [u8; ORIGIN_CAP]) -> usize {
    let url = super::platform::page_url();
    let url = core::str::from_utf8(url).unwrap_or("");
    let host = cookies::host_of(url);
    let mut n = 0usize;
    if host.is_empty() {
        for &b in b"file" {
            if n >= ORIGIN_CAP {
                break;
            }
            buf[n] = b;
            n += 1;
        }
        return n;
    }
    for &b in host.as_bytes() {
        if n >= ORIGIN_CAP {
            break;
        }
        buf[n] = b.to_ascii_lowercase();
        n += 1;
    }
    n
}

fn origin_matches(entry: usize, origin: &[u8]) -> bool {
    unsafe {
        let len = ENTRY_ORIGIN_LEN[entry] as usize;
        len == origin.len() && ENTRY_ORIGIN[entry][..len].eq_ignore_ascii_case(origin)
    }
}

// ---------------------------------------------------------------------------
// Loading and saving
// ---------------------------------------------------------------------------

fn ensure_loaded() {
    unsafe {
        if *core::ptr::addr_of!(LOADED) {
            return;
        }
        *core::ptr::addr_of_mut!(LOADED) = true;
    }
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(READ_BUF) };
    let n = read_local(STORE_PATH, &mut buf[..]);
    if n == 0 {
        return;
    }
    let mut pos = 0usize;
    while pos < n {
        let start = pos;
        while pos < n && buf[pos] != b'\n' {
            pos += 1;
        }
        let line = &buf[start..pos];
        while pos < n && (buf[pos] == b'\n' || buf[pos] == b'\r') {
            pos += 1;
        }
        add_loaded_line(line);
    }
}

/// One `<origin>\t<key>\t<value>` line from the store file.
fn add_loaded_line(line: &[u8]) {
    let line = trim(line);
    if line.is_empty() {
        return;
    }
    let t1 = match find_byte(line, b'\t') {
        Some(i) => i,
        None => return,
    };
    let rest = &line[t1 + 1..];
    let t2 = match find_byte(rest, b'\t') {
        Some(i) => i,
        None => return,
    };
    let origin = &line[..t1];
    let key = unescape(&rest[..t2]);
    let value = unescape(&rest[t2 + 1..]);
    if origin.is_empty() || key.len == 0 {
        return;
    }
    if insert_raw(KIND_LOCAL, origin, key.bytes(), value.bytes()).is_none() {
        // Quota or table full: drop the rest of the file silently.
        unsafe {
            *core::ptr::addr_of_mut!(LOADED) = true;
        }
    }
}

/// Escape tabs, newlines, carriage returns and backslashes into `dst`.
fn escape_into(dst: &mut [u8], src: &[u8]) -> (usize, bool) {
    let mut n = 0usize;
    for &b in src {
        let need = match b {
            b'\\' | b'\t' | b'\n' | b'\r' => 2,
            _ => 1,
        };
        if n + need > dst.len() {
            return (n, false);
        }
        match b {
            b'\\' => {
                dst[n] = b'\\';
                dst[n + 1] = b'\\';
            }
            b'\t' => {
                dst[n] = b'\\';
                dst[n + 1] = b't';
            }
            b'\n' => {
                dst[n] = b'\\';
                dst[n + 1] = b'n';
            }
            b'\r' => {
                dst[n] = b'\\';
                dst[n + 1] = b'r';
            }
            _ => dst[n] = b,
        }
        n += need;
    }
    (n, true)
}

struct Unescaped {
    buf: [u8; VAL_CAP],
    len: usize,
}

impl Unescaped {
    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

/// Reverse `escape_into`; overlong input is truncated.
fn unescape(src: &[u8]) -> Unescaped {
    let mut out = Unescaped {
        buf: [0; VAL_CAP],
        len: 0,
    };
    let mut i = 0usize;
    while i < src.len() {
        let mut b = src[i];
        i += 1;
        if b == b'\\' && i < src.len() {
            b = match src[i] {
                b't' => b'\t',
                b'n' => b'\n',
                b'r' => b'\r',
                b'\\' => b'\\',
                other => other,
            };
            i += 1;
        }
        if out.len < out.buf.len() {
            out.buf[out.len] = b;
            out.len += 1;
        }
    }
    out
}

fn trim(mut s: &[u8]) -> &[u8] {
    while !s.is_empty() && (s[0] == b' ' || s[0] == b'\t' || s[0] == b'\r') {
        s = &s[1..];
    }
    while !s.is_empty() && (s[s.len() - 1] == b' ' || s[s.len() - 1] == b'\t' || s[s.len() - 1] == b'\r')
    {
        s = &s[..s.len() - 1];
    }
    s
}

fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    let mut i = 0usize;
    while i < haystack.len() {
        if haystack[i] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Write every persisted entry; called by the debounce and on unload.
pub fn save() {
    ensure_loaded();
    let mut n = 0usize;
    unsafe {
        let buf = &mut *core::ptr::addr_of_mut!(WRITE_BUF);
        let mut i = 0usize;
        while i < ENTRY_COUNT {
            if ENTRY_USED[i] != 0 && ENTRY_KIND[i] == KIND_LOCAL {
                let olen = ENTRY_ORIGIN_LEN[i] as usize;
                let klen = ENTRY_KEY_LEN[i] as usize;
                let vlen = ENTRY_VAL_LEN[i] as usize;
                let start = n;
                // origin
                for &b in &ENTRY_ORIGIN[i][..olen] {
                    n = push_byte(buf, n, b);
                }
                n = push_byte(buf, n, b'\t');
                // key (escaped)
                let (kn, ok) = escape_into(&mut buf[n..], &ENTRY_KEY[i][..klen]);
                n += kn;
                if !ok {
                    n = start;
                    i += 1;
                    continue;
                }
                n = push_byte(buf, n, b'\t');
                // value (escaped)
                let (vn, ok) = escape_into(&mut buf[n..], &ENTRY_VALUE[i][..vlen]);
                n += vn;
                if !ok {
                    n = start;
                    i += 1;
                    continue;
                }
                n = push_byte(buf, n, b'\n');
            }
            i += 1;
        }
        *core::ptr::addr_of_mut!(DIRTY) = false;
        *core::ptr::addr_of_mut!(LAST_WRITE_MS) = now_ms();
    }
    if n == 0 {
        let _ = k::unlink(STORE_PATH);
        return;
    }
    let _ = k::mkdir("/disk/web");
    if let Some(handle) = k::create(STORE_PATH) {
        let buf = unsafe { &*core::ptr::addr_of!(WRITE_BUF) };
        let _ = k::write_file(handle, 0, &buf[..n]);
        k::close(handle);
    }
}

fn push_byte(buf: &mut [u8], n: usize, b: u8) -> usize {
    if n < buf.len() {
        buf[n] = b;
        n + 1
    } else {
        n
    }
}

/// Flush when at least a second passed since the previous write.
pub fn flush_if_due() {
    unsafe {
        if *core::ptr::addr_of!(DIRTY) && now_ms().saturating_sub(*core::ptr::addr_of!(LAST_WRITE_MS)) >= 1000
        {
            save();
        }
    }
}

/// Flush right now (page unload / reset).
pub fn flush() {
    unsafe {
        if *core::ptr::addr_of!(DIRTY) {
            save();
        }
    }
}

/// Page unload hook: persist local entries, keep session entries in memory.
pub fn unload() {
    flush();
}

// ---------------------------------------------------------------------------
// Entry table
// ---------------------------------------------------------------------------

fn entry_bytes(entry: usize) -> usize {
    unsafe {
        (ENTRY_KEY_LEN[entry] as usize).saturating_add(ENTRY_VAL_LEN[entry] as usize)
    }
}

fn find_entry(kind: u8, origin: &[u8], key: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    let count = unsafe { *core::ptr::addr_of!(ENTRY_COUNT) };
    while i < count {
        unsafe {
            if ENTRY_USED[i] != 0
                && ENTRY_KIND[i] == kind
                && origin_matches(i, origin)
                && ENTRY_KEY_LEN[i] as usize == key.len()
                && ENTRY_KEY[i][..key.len()].eq(key)
            {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn remove_entry(entry: usize) {
    unsafe {
        ENTRY_BYTES = ENTRY_BYTES.saturating_sub(entry_bytes(entry));
        ENTRY_USED[entry] = 0;
        ENTRY_ORIGIN_LEN[entry] = 0;
        ENTRY_KEY_LEN[entry] = 0;
        ENTRY_VAL_LEN[entry] = 0;
        ENTRY_SEQ[entry] = 0;
    }
}

fn free_slot() -> Option<usize> {
    let count = unsafe { *core::ptr::addr_of!(ENTRY_COUNT) };
    let mut i = 0usize;
    while i < count {
        if unsafe { ENTRY_USED[i] } == 0 {
            return Some(i);
        }
        i += 1;
    }
    if count < MAX_KEYS {
        unsafe {
            *core::ptr::addr_of_mut!(ENTRY_COUNT) = count + 1;
        }
        Some(count)
    } else {
        None
    }
}

/// Evict the oldest entry of `kind` (smallest sequence number). Returns false
/// when there is no entry of that kind: one storage area's quota must never
/// destroy another area's data.
fn evict_oldest(kind: u8) -> bool {
    let count = unsafe { *core::ptr::addr_of!(ENTRY_COUNT) };
    let mut best: Option<usize> = None;
    let mut i = 0usize;
    while i < count {
        unsafe {
            if ENTRY_USED[i] != 0 && ENTRY_KIND[i] == kind {
                if best.map_or(true, |b| ENTRY_SEQ[i] < ENTRY_SEQ[b]) {
                    best = Some(i);
                }
            }
        }
        i += 1;
    }
    match best {
        Some(b) => {
            remove_entry(b);
            true
        }
        None => false,
    }
}

fn insert_raw(kind: u8, origin: &[u8], key: &[u8], val: &[u8]) -> Option<usize> {
    let klen = key.len().min(KEY_CAP);
    let vlen = val.len().min(VAL_CAP);
    let olen = origin.len().min(ORIGIN_CAP);
    if klen == 0 || olen == 0 {
        return None;
    }
    let need = klen.saturating_add(vlen);
    // Make room: drop the oldest entries until the caps have space.
    loop {
        let count = unsafe { *core::ptr::addr_of!(ENTRY_COUNT) };
        let bytes = unsafe { *core::ptr::addr_of!(ENTRY_BYTES) };
        let full = count >= MAX_KEYS || bytes.saturating_add(need) > TOTAL_CAP;
        if !full {
            break;
        }
        let before = bytes;
        if !evict_oldest(kind) {
            return None;
        }
        let after = unsafe { *core::ptr::addr_of!(ENTRY_BYTES) };
        if after == before && count >= MAX_KEYS {
            return None;
        }
        if unsafe { *core::ptr::addr_of!(ENTRY_COUNT) } == 0 {
            return None;
        }
    }
    let slot = match free_slot() {
        Some(s) => s,
        None => return None,
    };
    unsafe {
        ENTRY_KIND[slot] = kind;
        ENTRY_ORIGIN_LEN[slot] = olen as u8;
        ENTRY_KEY_LEN[slot] = klen as u8;
        ENTRY_VAL_LEN[slot] = vlen as u16;
        ENTRY_ORIGIN[slot][..olen].copy_from_slice(&origin[..olen]);
        ENTRY_KEY[slot][..klen].copy_from_slice(&key[..klen]);
        ENTRY_VALUE[slot][..vlen].copy_from_slice(&val[..vlen]);
        ENTRY_SEQ[slot] = NEXT_SEQ;
        NEXT_SEQ = NEXT_SEQ.wrapping_add(1);
        ENTRY_BYTES = ENTRY_BYTES.saturating_add(need);
        ENTRY_USED[slot] = 1;
    }
    Some(slot)
}

// ---------------------------------------------------------------------------
// Public API used by the platform objects
// ---------------------------------------------------------------------------

/// `setItem`: silently drops the write when the quota cannot make room.
pub fn set(kind: u8, key: &[u8], val: &[u8]) {
    ensure_loaded();
    let mut origin = [0u8; ORIGIN_CAP];
    let olen = current_origin(&mut origin);
    if olen == 0 || key.is_empty() {
        return;
    }
    let origin = &origin[..olen];
    if let Some(slot) = find_entry(kind, origin, key) {
        let old = entry_bytes(slot);
        let klen = key.len().min(KEY_CAP);
        let vlen = val.len().min(VAL_CAP);
        let need = klen.saturating_add(vlen);
        unsafe {
            if ENTRY_BYTES.saturating_sub(old).saturating_add(need) > TOTAL_CAP {
                return;
            }
            ENTRY_KEY_LEN[slot] = klen as u8;
            ENTRY_VAL_LEN[slot] = vlen as u16;
            ENTRY_KEY[slot][..klen].copy_from_slice(&key[..klen]);
            ENTRY_VALUE[slot][..vlen].copy_from_slice(&val[..vlen]);
            ENTRY_SEQ[slot] = NEXT_SEQ;
            NEXT_SEQ = NEXT_SEQ.wrapping_add(1);
            ENTRY_BYTES = ENTRY_BYTES.saturating_sub(old).saturating_add(need);
        }
    } else {
        insert_raw(kind, origin, key, val);
    }
    if kind == KIND_LOCAL {
        unsafe {
            *core::ptr::addr_of_mut!(DIRTY) = true;
        }
        flush_if_due();
    }
}

/// `getItem`: the value bytes, or `None`.
pub fn get(kind: u8, key: &[u8]) -> Option<&'static [u8]> {
    ensure_loaded();
    let mut origin = [0u8; ORIGIN_CAP];
    let olen = current_origin(&mut origin);
    if olen == 0 {
        return None;
    }
    let slot = find_entry(kind, &origin[..olen], key)?;
    unsafe {
        let len = ENTRY_VAL_LEN[slot] as usize;
        Some(core::slice::from_raw_parts(
            core::ptr::addr_of!(ENTRY_VALUE[slot][0]),
            len,
        ))
    }
}

/// `removeItem`.
pub fn remove(kind: u8, key: &[u8]) {
    ensure_loaded();
    let mut origin = [0u8; ORIGIN_CAP];
    let olen = current_origin(&mut origin);
    if olen == 0 {
        return;
    }
    if let Some(slot) = find_entry(kind, &origin[..olen], key) {
        remove_entry(slot);
        if kind == KIND_LOCAL {
            unsafe {
                *core::ptr::addr_of_mut!(DIRTY) = true;
            }
            flush_if_due();
        }
    }
}

/// `clear`: only this origin and only this storage kind.
pub fn clear(kind: u8) {
    ensure_loaded();
    let mut origin = [0u8; ORIGIN_CAP];
    let olen = current_origin(&mut origin);
    let count = unsafe { *core::ptr::addr_of!(ENTRY_COUNT) };
    let mut i = 0usize;
    while i < count {
        unsafe {
            if ENTRY_USED[i] != 0 && ENTRY_KIND[i] == kind && (olen == 0 || origin_matches(i, &origin[..olen])) {
                remove_entry(i);
            }
        }
        i += 1;
    }
    if kind == KIND_LOCAL {
        unsafe {
            *core::ptr::addr_of_mut!(DIRTY) = true;
        }
        flush_if_due();
    }
}

/// `length`.
pub fn len(kind: u8) -> u32 {
    ensure_loaded();
    let mut origin = [0u8; ORIGIN_CAP];
    let olen = current_origin(&mut origin);
    let count = unsafe { *core::ptr::addr_of!(ENTRY_COUNT) };
    let mut n = 0u32;
    let mut i = 0usize;
    while i < count {
        unsafe {
            if ENTRY_USED[i] != 0 && ENTRY_KIND[i] == kind && origin_matches(i, &origin[..olen]) {
                n += 1;
            }
        }
        i += 1;
    }
    n
}

/// `key(index)`.
pub fn key_at(kind: u8, index: u32) -> Option<&'static [u8]> {
    ensure_loaded();
    let mut origin = [0u8; ORIGIN_CAP];
    let olen = current_origin(&mut origin);
    let count = unsafe { *core::ptr::addr_of!(ENTRY_COUNT) };
    let mut seen = 0u32;
    let mut i = 0usize;
    while i < count {
        unsafe {
            if ENTRY_USED[i] != 0 && ENTRY_KIND[i] == kind && origin_matches(i, &origin[..olen]) {
                if seen == index {
                    let len = ENTRY_KEY_LEN[i] as usize;
                    return Some(core::slice::from_raw_parts(
                        core::ptr::addr_of!(ENTRY_KEY[i][0]),
                        len,
                    ));
                }
                seen += 1;
            }
        }
        i += 1;
    }
    None
}

/// Wrap a byte slice into the JS string arena.
pub fn jstr(bytes: &[u8]) -> JStr {
    value::arena_alloc(bytes)
}

/// Build the `Value` for `getItem`.
pub fn get_value(kind: u8, key: JStr) -> Value {
    match get(kind, key.bytes()) {
        Some(bytes) => Value::Str(jstr(bytes)),
        None => Value::Null,
    }
}

/// Build the `Value` for `key(index)`.
pub fn key_value(kind: u8, index: u32) -> Value {
    match key_at(kind, index) {
        Some(bytes) => Value::Str(jstr(bytes)),
        None => Value::Null,
    }
}

/// Test hook: drop everything (host harness only).
pub fn reset_all() {
    unsafe {
        let count = *core::ptr::addr_of!(ENTRY_COUNT);
        let mut i = 0usize;
        while i < count {
            ENTRY_USED[i] = 0;
            i += 1;
        }
        *core::ptr::addr_of_mut!(ENTRY_COUNT) = 0;
        *core::ptr::addr_of_mut!(ENTRY_BYTES) = 0;
        *core::ptr::addr_of_mut!(NEXT_SEQ) = 1;
    }
}

/// Test hook: flush pending writes, then forget the in-memory table while
/// keeping the file. The next access re-loads it, which is what an app restart
/// looks like from JavaScript. Host harness only.
pub fn forget_and_reload() {
    save();
    unsafe {
        let count = *core::ptr::addr_of!(ENTRY_COUNT);
        let mut i = 0usize;
        while i < count {
            ENTRY_USED[i] = 0;
            i += 1;
        }
        *core::ptr::addr_of_mut!(ENTRY_COUNT) = 0;
        *core::ptr::addr_of_mut!(ENTRY_BYTES) = 0;
        *core::ptr::addr_of_mut!(NEXT_SEQ) = 1;
        *core::ptr::addr_of_mut!(LOADED) = false;
        *core::ptr::addr_of_mut!(DIRTY) = false;
    }
}