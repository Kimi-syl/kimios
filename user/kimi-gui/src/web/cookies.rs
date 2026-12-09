//! A small cookie jar.
//!
//! Enough of RFC 6265 to keep a session alive: `Set-Cookie` responses are
//! collected, and matching cookies are sent back on later requests to the same
//! host (or a parent domain).  Deliberately small and allocation free — the jar
//! is a fixed array persisted as a tab separated text file.

use libkimi as k;

use crate::web::engine::read_local;

/// Cookies kept in the jar.  Oldest entries are evicted when it fills up.
pub const MAX_COOKIES: usize = 24;
const HOST_LEN: usize = 64;
const NAME_LEN: usize = 24;
const VALUE_LEN: usize = 96;
/// Where the jar lives between launches.
pub const STORE_PATH: &str = "/disk/web_cookies.txt";

#[derive(Clone, Copy)]
pub struct Cookie {
    pub host: [u8; HOST_LEN],
    pub host_len: u8,
    pub name: [u8; NAME_LEN],
    pub name_len: u8,
    pub value: [u8; VALUE_LEN],
    pub value_len: u8,
    pub live: bool,
}

impl Cookie {
    pub const EMPTY: Cookie = Cookie {
        host: [0; HOST_LEN],
        host_len: 0,
        name: [0; NAME_LEN],
        name_len: 0,
        value: [0; VALUE_LEN],
        value_len: 0,
        live: false,
    };

    fn host_str(&self) -> &str {
        core::str::from_utf8(&self.host[..self.host_len as usize]).unwrap_or("")
    }
    fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len as usize]).unwrap_or("")
    }
    fn value_str(&self) -> &str {
        core::str::from_utf8(&self.value[..self.value_len as usize]).unwrap_or("")
    }
}

static mut JAR: [Cookie; MAX_COOKIES] = [Cookie::EMPTY; MAX_COOKIES];
static mut JAR_N: usize = 0;
static mut JAR_LOADED: bool = false;

fn jar() -> &'static mut [Cookie; MAX_COOKIES] {
    unsafe { &mut *core::ptr::addr_of_mut!(JAR) }
}

/// Read the persisted jar once per launch.
pub fn init() {
    unsafe {
        if *core::ptr::addr_of!(JAR_LOADED) {
            return;
        }
        *core::ptr::addr_of_mut!(JAR_LOADED) = true;
    }
    let mut buf = [0u8; 8192];
    let n = read_local(STORE_PATH, &mut buf);
    if n == 0 {
        return;
    }
    let mut pos = 0usize;
    let mut count = 0usize;
    let items = jar();
    while pos < n && count < MAX_COOKIES {
        let start = pos;
        while pos < n && buf[pos] != b'\n' && buf[pos] != b'\r' {
            pos += 1;
        }
        let line = &buf[start..pos];
        while pos < n && (buf[pos] == b'\n' || buf[pos] == b'\r') {
            pos += 1;
        }
        if !line.is_empty() {
            if let Some(host_end) = find_byte(line, b'\t') {
                let rest = &line[host_end + 1..];
                if let Some(name_end) = find_byte(rest, b'\t') {
                    let host = &line[..host_end];
                    let name = &rest[..name_end];
                    let value = &rest[name_end + 1..];
                    if !host.is_empty() && !name.is_empty() {
                        let mut c = Cookie::EMPTY;
                        c.host_len = copy_into(&mut c.host, host) as u8;
                        c.name_len = copy_into(&mut c.name, name) as u8;
                        c.value_len = copy_into(&mut c.value, value) as u8;
                        c.live = c.name_len > 0;
                        items[count] = c;
                        count += 1;
                    }
                }
            }
        }
    }
    unsafe {
        *core::ptr::addr_of_mut!(JAR_N) = count;
    }
}

/// Persist the jar; best effort, like every other KimiOS cache.
pub fn save() {
    let mut buf = [0u8; 8192];
    let mut n = 0usize;
    let items = jar();
    let count = unsafe { *core::ptr::addr_of!(JAR_N) };
    let mut i = 0usize;
    while i < count && i < MAX_COOKIES {
        let c = &items[i];
        if c.live && n + 300 < buf.len() {
            for b in c.host_str().bytes() {
                buf[n] = b;
                n += 1;
            }
            buf[n] = b'\t';
            n += 1;
            for b in c.name_str().bytes() {
                buf[n] = b;
                n += 1;
            }
            buf[n] = b'\t';
            n += 1;
            for b in c.value_str().bytes() {
                if b == b'\n' || b == b'\r' || b == b'\t' {
                    break;
                }
                buf[n] = b;
                n += 1;
            }
            buf[n] = b'\n';
            n += 1;
        }
        i += 1;
    }
    if n == 0 {
        let _ = k::unlink(STORE_PATH);
        return;
    }
    if let Some(handle) = k::create(STORE_PATH) {
        let _ = k::write_file(handle, 0, &buf[..n]);
        k::close(handle);
    }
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

fn copy_into(dst: &mut [u8], src: &[u8]) -> usize {
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
    n
}

fn copy_str(dst: &mut [u8], src: &str) -> usize {
    copy_into(dst, src.as_bytes())
}

/// Host part of a URL, without userinfo and port.
pub fn host_of(url: &str) -> &str {
    let rest = match url.find("://") {
        Some(i) => &url[i + 3..],
        None => url,
    };
    let end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = &rest[..end];
    // Strip userinfo.
    let authority = match authority.rfind('@') {
        Some(i) => &authority[i + 1..],
        None => authority,
    };
    // Strip a port, but keep IPv6 literals intact.
    if authority.starts_with('[') {
        return match authority.find(']') {
            Some(i) => &authority[..=i],
            None => authority,
        };
    }
    match authority.rfind(':') {
        Some(i) => &authority[..i],
        None => authority,
    }
}

/// True when `cookie_host` applies to `request_host`: exact match, or a
/// domain suffix on a label boundary.
fn host_matches(cookie_host: &str, request_host: &str) -> bool {
    if cookie_host.is_empty() || request_host.is_empty() {
        return false;
    }
    if eq_ci(cookie_host, request_host) {
        return true;
    }
    let ch = cookie_host.as_bytes();
    let rh = request_host.as_bytes();
    if ch.len() >= rh.len() || !eq_ci(&cookie_host[..], &request_host[rh.len() - ch.len()..]) {
        return false;
    }
    // Only a leading dot or a label boundary may join the two.
    let boundary = rh[rh.len() - ch.len() - 1];
    boundary == b'.' || ch[0] == b'.'
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).all(|(x, y)| x.eq_ignore_ascii_case(&y))
}

fn eq_bytes_ci(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

/// Build a `Cookie:` header value for `url`, or 0 when nothing matches.
pub fn header(url: &str, out: &mut [u8; 512]) -> usize {
    init();
    let host = host_of(url);
    let items = jar();
    let count = unsafe { *core::ptr::addr_of!(JAR_N) };
    let mut n = 0usize;
    let mut i = 0usize;
    while i < count && i < MAX_COOKIES {
        let c = &items[i];
        if c.live && host_matches(c.host_str(), host) {
            let pair = c.name_str();
            let len = pair.len() + 1 + c.value_str().len() + 2;
            if n + len >= out.len() {
                break;
            }
            if n > 0 {
                out[n] = b';';
                out[n + 1] = b' ';
                n += 2;
            }
            for b in pair.bytes() {
                out[n] = b;
                n += 1;
            }
            out[n] = b'=';
            n += 1;
            for b in c.value_str().bytes() {
                out[n] = b;
                n += 1;
            }
        }
        i += 1;
    }
    n
}

fn upsert(host: &str, name: &str, value: &str) {
    let items = jar();
    let count = unsafe { *core::ptr::addr_of!(JAR_N) };
    let mut i = 0usize;
    while i < count && i < MAX_COOKIES {
        let c = &items[i];
        if c.live && eq_ci(c.host_str(), host) && c.name_str() == name {
            let mut updated = *c;
            updated.value_len = copy_str(&mut updated.value, value) as u8;
            items[i] = updated;
            return;
        }
        i += 1;
    }
    // A cookie with an empty value deletes, whether or not it existed.
    if value.is_empty() {
        return;
    }
    let slot = if count < MAX_COOKIES {
        unsafe {
            *core::ptr::addr_of_mut!(JAR_N) = count + 1;
        }
        count
    } else {
        // Evict the oldest entry, keeping the jar bounded.
        let mut j = 0usize;
        while j + 1 < MAX_COOKIES {
            items[j] = items[j + 1];
            j += 1;
        }
        MAX_COOKIES - 1
    };
    let mut c = Cookie::EMPTY;
    c.host_len = copy_str(&mut c.host, host) as u8;
    c.name_len = copy_str(&mut c.name, name) as u8;
    c.value_len = copy_str(&mut c.value, value) as u8;
    c.live = c.name_len > 0 && c.host_len > 0;
    items[slot] = c;
}

/// Store every `Set-Cookie` line from a raw response header block.
pub fn store_from(url: &str, headers: &[u8]) -> usize {
    init();
    let host = host_of(url);
    if host.is_empty() {
        return 0;
    }
    let mut stored = 0usize;
    let mut pos = 0usize;
    while pos < headers.len() {
        let start = pos;
        while pos < headers.len() && headers[pos] != b'\n' {
            pos += 1;
        }
        let line = &headers[start..pos];
        while pos < headers.len() && (headers[pos] == b'\n' || headers[pos] == b'\r') {
            pos += 1;
        }
        let line = trim(line);
        if line.len() > 11 && eq_bytes_ci(&line[..11], b"set-cookie:") {
            let body = trim(&line[11..]);
            let end = match find_byte(body, b';') {
                Some(i) => i,
                None => body.len(),
            };
            let pair = &body[..end];
            if let Some(eq) = find_byte(pair, b'=') {
                let name = core::str::from_utf8(&pair[..eq]).unwrap_or("");
                let value = core::str::from_utf8(&pair[eq + 1..]).unwrap_or("");
                if !name.is_empty() {
                    // A `Domain=` attribute widens the scope; honour it when it
                    // is a suffix of the request host.
                    let mut scope = host;
                    let mut a = end + 1;
                    while a < body.len() {
                        let seg_start = a;
                        while a < body.len() && body[a] != b';' {
                            a += 1;
                        }
                        let attr = trim(&body[seg_start..a]);
                        a += 1;
                        if attr.len() > 7 && eq_bytes_ci(&attr[..7], b"domain=") {
                            let cand = trim(&attr[7..]);
                            if let Ok(cand) = core::str::from_utf8(cand) {
                                if host_matches(cand, host) {
                                    scope = cand;
                                }
                            }
                        }
                    }
                    upsert(scope, name, value);
                    stored += 1;
                }
            }
        }
    }
    if stored > 0 {
        save();
    }
    stored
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

/// Live cookie count, for the host harness.
pub fn count() -> usize {
    unsafe { *core::ptr::addr_of!(JAR_N) }
}

/// Drop the whole jar (settings action / tests).
pub fn clear() {
    unsafe {
        *core::ptr::addr_of_mut!(JAR_N) = 0;
    }
    save();
}