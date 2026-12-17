//! A small, persistent cookie jar.
//!
//! Enough of RFC 6265 to keep a session alive across page loads and app
//! restarts: `Set-Cookie` responses and `document.cookie` writes end up in this
//! one jar, matching cookies are sent back on later requests to the same host,
//! and the whole thing is persisted as a tab separated text file:
//!
//! ```text
//! <host>\t<name>=<value>\t<expires_epoch>\t<httponly 0/1>\t<secure 0/1>
//! ```
//!
//! `path` is ignored, expired entries are dropped on load and on access, and
//! `HttpOnly` cookies stay visible to the transport but never to
//! `document.cookie`.  Deliberately small and allocation free -- the jar is a
//! fixed array.

use libkimi as k;

use crate::web::engine::read_local;

/// Cookies kept in the jar.  Oldest entries are evicted when it fills up.
pub const MAX_COOKIES: usize = 24;
const HOST_LEN: usize = 64;
const NAME_LEN: usize = 24;
const VALUE_LEN: usize = 96;
/// Where the jar lives between launches.
pub const STORE_PATH: &str = "/disk/web/cookies.txt";

#[derive(Clone, Copy)]
pub struct Cookie {
    pub host: [u8; HOST_LEN],
    pub host_len: u8,
    pub name: [u8; NAME_LEN],
    pub name_len: u8,
    pub value: [u8; VALUE_LEN],
    pub value_len: u8,
    /// Expiry as Unix seconds, or 0 for a session cookie.
    pub expires: i64,
    pub httponly: bool,
    pub secure: bool,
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
        expires: 0,
        httponly: false,
        secure: false,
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

fn jar_count() -> usize {
    unsafe { *core::ptr::addr_of!(JAR_N) }
}

fn set_count(n: usize) {
    unsafe {
        *core::ptr::addr_of_mut!(JAR_N) = n.min(MAX_COOKIES);
    }
}

/// Current wall clock as Unix seconds, or 0 when the platform has no clock.
/// Expiry is ignored while the clock reads 0 so that a device without an RTC
/// keeps its session cookies instead of dropping everything.
fn now_secs() -> i64 {
    // `rtc()` fills [year, month, day, hour, minute, second, ...]; convert to
    // Unix seconds so `Expires`/`Max-Age` comparisons are meaningful.
    match k::rtc() {
        Some(f) => {
            let days = days_from_civil(f[0] as i64, f[1] as i64, f[2] as i64);
            let secs = (f[3] as i64)
                .saturating_mul(3600)
                .saturating_add((f[4] as i64).saturating_mul(60))
                .saturating_add(f[5] as i64);
            days.saturating_mul(86400).saturating_add(secs)
        }
        None => 0,
    }
}

fn is_expired(c: &Cookie) -> bool {
    let now = now_secs();
    c.expires > 0 && now > 0 && c.expires <= now
}

/// Drop every expired entry, compacting the array.
fn drop_expired() {
    let items = jar();
    let mut count = jar_count();
    let mut i = 0usize;
    while i < count {
        if !items[i].live || is_expired(&items[i]) {
            let mut j = i;
            while j + 1 < count {
                items[j] = items[j + 1];
                j += 1;
            }
            items[count - 1] = Cookie::EMPTY;
            count -= 1;
            continue;
        }
        i += 1;
    }
    set_count(count);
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
            if let Some(c) = parse_line(line) {
                if !c.live || is_expired(&c) {
                    continue;
                }
                items[count] = c;
                count += 1;
            }
        }
    }
    set_count(count);
}

/// Parse one persisted line: host, name=value, expires, httponly, secure.
/// Three-field lines from older builds are accepted with default flags.
fn parse_line(line: &[u8]) -> Option<Cookie> {
    let t1 = find_byte(line, b'\t')?;
    let rest = &line[t1 + 1..];
    let t2 = match find_byte(rest, b'\t') {
        Some(i) => i,
        None => rest.len(),
    };
    let host = &line[..t1];
    let pair = &rest[..t2];
    let mut c = Cookie::EMPTY;
    c.host_len = copy_into(&mut c.host, host) as u8;
    if c.host_len == 0 {
        return None;
    }
    let eq = find_byte(pair, b'=')?;
    c.name_len = copy_into(&mut c.name, &pair[..eq]) as u8;
    c.value_len = copy_into(&mut c.value, &pair[eq + 1..]) as u8;
    if c.name_len == 0 {
        return None;
    }
    // Optional attribute fields.
    let mut fields = rest.get(t2 + 1..).unwrap_or(&[]);
    let mut index = 0usize;
    while index < 3 {
        let end = match find_byte(fields, b'\t') {
            Some(i) => i,
            None => fields.len(),
        };
        let field = trim(&fields[..end]);
        match index {
            0 => c.expires = parse_i64(field),
            1 => c.httponly = !field.is_empty() && field[0] == b'1',
            _ => c.secure = !field.is_empty() && field[0] == b'1',
        }
        index += 1;
        if end >= fields.len() {
            break;
        }
        fields = &fields[end + 1..];
    }
    c.live = true;
    Some(c)
}

/// Persist the jar; best effort, like every other KimiOS cache.
pub fn save() {
    init();
    let mut buf = [0u8; 8192];
    let mut n = 0usize;
    let items = jar();
    let count = jar_count();
    let mut i = 0usize;
    while i < count && i < MAX_COOKIES {
        let c = &items[i];
        if c.live && !is_expired(c) {
            let before = n;
            n = push_bytes(&mut buf, n, c.host_str().as_bytes());
            n = push_byte(&mut buf, n, b'\t');
            n = push_bytes(&mut buf, n, c.name_str().as_bytes());
            n = push_byte(&mut buf, n, b'=');
            n = push_bytes(&mut buf, n, c.value_str().as_bytes());
            n = push_byte(&mut buf, n, b'\t');
            n = push_i64(&mut buf, n, c.expires);
            n = push_byte(&mut buf, n, b'\t');
            n = push_byte(
                &mut buf,
                n,
                if c.httponly { b'1' } else { b'0' },
            );
            n = push_byte(&mut buf, n, b'\t');
            n = push_byte(&mut buf, n, if c.secure { b'1' } else { b'0' });
            n = push_byte(&mut buf, n, b'\n');
            if n == before || n >= buf.len() - 2 {
                n = before;
                break;
            }
        }
        i += 1;
    }
    if n == 0 {
        let _ = k::unlink(STORE_PATH);
        return;
    }
    let _ = k::mkdir("/disk/web");
    if let Some(handle) = k::create(STORE_PATH) {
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

fn push_bytes(buf: &mut [u8], mut n: usize, src: &[u8]) -> usize {
    for &b in src {
        if n >= buf.len() {
            break;
        }
        buf[n] = b;
        n += 1;
    }
    n
}

fn push_i64(buf: &mut [u8], mut n: usize, v: i64) -> usize {
    let mut tmp = [0u8; 20];
    let mut used = 0usize;
    let mut x = if v < 0 { 0u64 } else { v as u64 };
    if x == 0 {
        return push_byte(buf, n, b'0');
    }
    while x > 0 && used < tmp.len() {
        tmp[used] = b'0' + (x % 10) as u8;
        x /= 10;
        used += 1;
    }
    while used > 0 {
        used -= 1;
        n = push_byte(buf, n, tmp[used]);
    }
    n
}

fn parse_i64(field: &[u8]) -> i64 {
    let mut v: i64 = 0;
    let mut i = 0usize;
    while i < field.len() && field[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((field[i] - b'0') as i64);
        i += 1;
    }
    v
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

/// True for `https:` URLs (the only scheme that may carry `Secure` cookies).
fn is_https(url: &str) -> bool {
    url.len() >= 6 && url[..6].eq_ignore_ascii_case("https:")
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
/// `HttpOnly` cookies are included on purpose: the restriction is only about
/// visibility to scripts.
pub fn header(url: &str, out: &mut [u8; 512]) -> usize {
    init();
    drop_expired();
    let host = host_of(url);
    let https = is_https(url);
    let items = jar();
    let count = jar_count();
    let mut n = 0usize;
    let mut i = 0usize;
    while i < count && i < MAX_COOKIES {
        let c = &items[i];
        if c.live && host_matches(c.host_str(), host) && (!c.secure || https) {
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

/// Host key for the JS surface. A document without a usable URL (the script
/// harness, `about:blank`, a `data:` URL) still gets a `document.cookie`
/// surface in real browsers under the opaque origin; we give it one stable
/// pseudo-host so setting and reading back a cookie in the same context works
/// instead of silently dropping the write.
fn js_host(url: &str) -> &str {
    let host = host_of(url);
    if host.is_empty() {
        "local"
    } else {
        host
    }
}

/// `document.cookie` view: every non-`HttpOnly` cookie for this page, as
/// `name=value; name=value`.
pub fn js_get(url: &str, out: &mut [u8; 512]) -> usize {
    init();
    drop_expired();
    let host = js_host(url);
    let https = is_https(url);
    let items = jar();
    let count = jar_count();
    let mut n = 0usize;
    let mut i = 0usize;
    while i < count && i < MAX_COOKIES {
        let c = &items[i];
        if c.live
            && !c.httponly
            && host_matches(c.host_str(), host)
            && (!c.secure || https)
        {
            let len = c.name_str().len() + 1 + c.value_str().len() + 2;
            if n + len >= out.len() {
                break;
            }
            if n > 0 {
                out[n] = b';';
                out[n + 1] = b' ';
                n += 2;
            }
            n = push_bytes(out, n, c.name_str().as_bytes());
            n = push_byte(out, n, b'=');
            n = push_bytes(out, n, c.value_str().as_bytes());
        }
        i += 1;
    }
    n
}

/// `document.cookie = "<one cookie>"`: parse the pair plus `Max-Age`,
/// `Expires`, `HttpOnly` and `Secure`; `path` (and any other attribute) is
/// ignored.  An empty value, `Max-Age<=0` or a past `Expires` deletes.
pub fn js_set(url: &str, raw: &[u8]) {
    init();
    let host = js_host(url);
    if host.is_empty() {
        return;
    }
    let semicolon = find_byte(raw, b';').unwrap_or(raw.len());
    let pair = trim(&raw[..semicolon]);
    let eq = match find_byte(pair, b'=') {
        Some(i) => i,
        None => return,
    };
    let name = trim(&pair[..eq]);
    let value = trim(&pair[eq + 1..]);
    if name.is_empty() {
        return;
    }
    let now = now_secs();
    let mut expires: i64 = 0;
    let mut delete = value.is_empty();
    let mut httponly = false;
    let mut secure = false;
    let mut a = semicolon + 1;
    while a < raw.len() {
        let start = a;
        while a < raw.len() && raw[a] != b';' {
            a += 1;
        }
        let attr = trim(&raw[start..a]);
        a += 1;
        if attr.len() > 8 && eq_bytes_ci(&attr[..8], b"max-age=") {
            let secs = parse_signed(&trim(&attr[8..]));
            if secs <= 0 {
                delete = true;
            } else {
                expires = now.saturating_add(secs);
            }
        } else if attr.len() > 8 && eq_bytes_ci(&attr[..8], b"expires=") {
            if let Some(t) = parse_http_date(&attr[8..]) {
                if now > 0 && t <= now {
                    delete = true;
                } else {
                    expires = t;
                }
            }
        } else if eq_bytes_ci(attr, b"httponly") {
            httponly = true;
        } else if eq_bytes_ci(attr, b"secure") {
            secure = true;
        }
    }
    if delete {
        remove(host, core::str::from_utf8(name).unwrap_or(""));
        save();
        return;
    }
    upsert(
        host,
        core::str::from_utf8(name).unwrap_or(""),
        core::str::from_utf8(value).unwrap_or(""),
        expires,
        httponly,
        secure,
    );
    save();
}

fn parse_signed(field: &[u8]) -> i64 {
    let neg = !field.is_empty() && field[0] == b'-';
    let v = parse_i64(field);
    if neg {
        -v
    } else {
        v
    }
}

fn remove(host: &str, name: &str) {
    let items = jar();
    let mut count = jar_count();
    let mut i = 0usize;
    while i < count {
        let c = &items[i];
        if c.live && eq_ci(c.host_str(), host) && c.name_str() == name {
            let mut j = i;
            while j + 1 < count {
                items[j] = items[j + 1];
                j += 1;
            }
            items[count - 1] = Cookie::EMPTY;
            count -= 1;
            continue;
        }
        i += 1;
    }
    set_count(count);
}

fn upsert(
    host: &str,
    name: &str,
    value: &str,
    expires: i64,
    httponly: bool,
    secure: bool,
) {
    let items = jar();
    let count = jar_count();
    let mut i = 0usize;
    while i < count && i < MAX_COOKIES {
        let c = &items[i];
        if c.live && eq_ci(c.host_str(), host) && c.name_str() == name {
            let mut updated = *c;
            updated.value_len = copy_str(&mut updated.value, value) as u8;
            updated.expires = expires;
            updated.httponly = httponly;
            updated.secure = secure;
            items[i] = updated;
            return;
        }
        i += 1;
    }
    if value.is_empty() {
        return;
    }
    let slot = if count < MAX_COOKIES {
        set_count(count + 1);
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
    c.expires = expires;
    c.httponly = httponly;
    c.secure = secure;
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
                    // is a suffix of the request host.  `Max-Age`/`Expires`
                    // decide the lifetime, `HttpOnly`/`Secure` the flags.
                    let mut scope = host;
                    let mut expires: i64 = 0;
                    let mut httponly = false;
                    let mut secure = false;
                    let now = now_secs();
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
                        } else if attr.len() > 8 && eq_bytes_ci(&attr[..8], b"max-age=") {
                            let secs = parse_signed(&trim(&attr[8..]));
                            expires = now.saturating_add(secs.max(0));
                        } else if attr.len() > 8 && eq_bytes_ci(&attr[..8], b"expires=") {
                            if let Some(t) = parse_http_date(&attr[8..]) {
                                expires = t;
                            }
                        } else if eq_bytes_ci(attr, b"httponly") {
                            httponly = true;
                        } else if eq_bytes_ci(attr, b"secure") {
                            secure = true;
                        }
                    }
                    if value.is_empty() {
                        remove(scope, name);
                    } else {
                        upsert(scope, name, value, expires, httponly, secure);
                    }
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

/// Parse an `Expires=` HTTP date ("Wdy, 06 Nov 1994 08:49:37 GMT" or the
/// RFC 850 variant with dashes) into Unix seconds.
fn parse_http_date(field: &[u8]) -> Option<i64> {
    let mut nums = [0i64; 5];
    let mut num_count = 0usize;
    let mut day = 0i64;
    let mut year = 0i64;
    let mut month = 0i64;
    let mut i = 0usize;
    while i < field.len() {
        let b = field[i];
        if b.is_ascii_digit() {
            let start = i;
            let mut v: i64 = 0;
            while i < field.len() && field[i].is_ascii_digit() {
                v = v.saturating_mul(10).saturating_add((field[i] - b'0') as i64);
                i += 1;
            }
            if i - start >= 3 {
                // A four digit year ends up in `year` no matter where it is.
                year = v;
            } else if num_count < nums.len() {
                nums[num_count] = v;
                num_count += 1;
            }
        } else if b.is_ascii_alphabetic() {
            let start = i;
            while i < field.len() && field[i].is_ascii_alphabetic() {
                i += 1;
            }
            if let Some(m) = month_index(&field[start..i]) {
                month = m;
            }
        } else {
            i += 1;
        }
    }
    // With "Wdy, DD Mon YYYY HH:MM:SS GMT" the numbers before the year are the
    // day, then hour/minute/second; a weekday number does not appear.
    day = nums[0];
    let hour = nums[1];
    let minute = nums[2];
    let second = nums[3];
    if day < 1 || day > 31 || month < 1 || month > 12 || year < 1970 {
        return None;
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

fn month_index(name: &[u8]) -> Option<i64> {
    const MONTHS: [&[u8]; 12] = [
        b"jan", b"feb", b"mar", b"apr", b"may", b"jun", b"jul", b"aug", b"sep", b"oct", b"nov",
        b"dec",
    ];
    let mut i = 0usize;
    while i < MONTHS.len() {
        let m = MONTHS[i];
        if name.len() >= 3 && eq_bytes_ci(&name[..3], m) {
            return Some(i as i64 + 1);
        }
        i += 1;
    }
    None
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`, integer only).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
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
    jar_count()
}

/// Drop the whole jar (settings action / tests).
pub fn clear() {
    set_count(0);
    save();
}

/// Test hook: flush, then forget the in-memory jar so the next access re-reads
/// `/disk/web/cookies.txt` (an app restart from the page's point of view).
pub fn forget_and_reload() {
    save();
    unsafe {
        *core::ptr::addr_of_mut!(JAR_N) = 0;
        *core::ptr::addr_of_mut!(JAR_LOADED) = false;
    }
}