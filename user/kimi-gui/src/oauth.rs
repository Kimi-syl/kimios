//! VRoid Hub OAuth: PKCE authorization-code flow, `no_std` and allocation-free.
//!
//! Everything here is string building and JSON picking, so it can be exercised
//! on the host without an emulator. The pieces that need the OS (opening a URL,
//! receiving the `kimios://oauth` redirect, storing the token) live in
//! `pet_remote` / the JNI layer.
//!
//! Credentials are injected at compile time from environment variables so they
//! ship inside the binary without ever being committed:
//!
//! ```text
//! KIMIOS_VROID_CLIENT_ID=...  KIMIOS_VROID_CLIENT_SECRET=...
//! ```
//!
//! With neither set the module still compiles and `configured()` returns false;
//! browsing keeps working, downloads report as unavailable. See
//! `docs/vroid-hub-api.md`.

/// Registered application ID. Empty when the build did not inject one.
pub const CLIENT_ID: &str = match option_env!("KIMIOS_VROID_CLIENT_ID") {
    Some(v) => v,
    None => "",
};

/// Registered application secret. Empty when the build did not inject one.
///
/// A public binary cannot keep this secret — PKCE is what actually protects the
/// flow. It is here because the token endpoint requires it.
pub const CLIENT_SECRET: &str = match option_env!("KIMIOS_VROID_CLIENT_SECRET") {
    Some(v) => v,
    None => "",
};

/// Whether this build carries usable credentials.
pub fn configured() -> bool {
    !CLIENT_ID.is_empty() && !CLIENT_SECRET.is_empty()
}

pub const AUTHORIZE_URL: &str = "https://hub.vroid.com/oauth/authorize";
pub const TOKEN_URL: &str = "https://hub.vroid.com/oauth/token";

/// Custom scheme registered on the application. Must match exactly.
pub const REDIRECT_URI: &str = "kimios://oauth";

/// Longest authorization URL we will build, including the terminator.
pub const AUTHORIZE_MAX: usize = 512;
/// Longest token request body we will build, including the terminator.
pub const TOKEN_BODY_MAX: usize = 512;

/// Percent-encode `src` into `out`, returning the number of bytes written.
///
/// Only RFC 3986 unreserved characters survive verbatim; everything else
/// becomes `%XX`. Returns 0 if the output would not fit.
fn pct(src: &[u8], out: &mut [u8]) -> usize {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut n = 0;
    for &b in src {
        let keep = b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'~';
        if keep {
            if n + 1 >= out.len() {
                return 0;
            }
            out[n] = b;
            n += 1;
        } else {
            if n + 3 >= out.len() {
                return 0;
            }
            out[n] = b'%';
            out[n + 1] = HEX[(b >> 4) as usize];
            out[n + 2] = HEX[(b & 0x0f) as usize];
            n += 3;
        }
    }
    n
}

/// Append `key=value` to `out` as a form field, percent-encoding `value`.
fn field(out: &mut [u8], n: usize, key: &str, value: &[u8]) -> usize {
    if n + key.len() + 1 >= out.len() {
        return 0;
    }
    out[n..n + key.len()].copy_from_slice(key.as_bytes());
    let mut m = n + key.len();
    out[m] = b'=';
    m += 1;
    let wrote = pct(value, &mut out[m..]);
    if wrote == 0 {
        return 0;
    }
    m + wrote
}

/// Append a literal (already-safe) fragment.
fn lit(out: &mut [u8], n: usize, s: &str) -> usize {
    if n + s.len() >= out.len() {
        return 0;
    }
    out[n..n + s.len()].copy_from_slice(s.as_bytes());
    n + s.len()
}

/// Build the URL to open in a browser to start the flow.
///
/// `state` and `challenge` are expected to be URL-safe already (hex and
/// base64url respectively) but are encoded anyway. Returns the length written,
/// excluding the terminator, or 0 on overflow.
pub fn build_authorize_url(state: &str, challenge: &str, out: &mut [u8]) -> usize {
    let mut n = lit(out, 0, AUTHORIZE_URL);
    n = lit(out, n, "?response_type=code");
    n = field(out, n, "&client_id", CLIENT_ID.as_bytes());
    n = field(out, n, "&redirect_uri", REDIRECT_URI.as_bytes());
    n = field(out, n, "&scope", b"default");
    n = field(out, n, "&state", state.as_bytes());
    n = field(out, n, "&code_challenge", challenge.as_bytes());
    n = lit(out, n, "&code_challenge_method=S256");
    if n == 0 || n >= out.len() {
        return 0;
    }
    out[n] = 0;
    n
}

/// Build the `application/x-www-form-urlencoded` body for the token exchange.
///
/// Returns the length written, excluding the terminator, or 0 on overflow.
pub fn build_token_body(code: &str, verifier: &str, out: &mut [u8]) -> usize {
    let mut n = field(out, 0, "client_id", CLIENT_ID.as_bytes());
    n = field(out, n, "&client_secret", CLIENT_SECRET.as_bytes());
    n = field(out, n, "&redirect_uri", REDIRECT_URI.as_bytes());
    n = lit(out, n, "&grant_type=authorization_code");
    n = field(out, n, "&code", code.as_bytes());
    n = field(out, n, "&code_verifier", verifier.as_bytes());
    if n == 0 || n >= out.len() {
        return 0;
    }
    out[n] = 0;
    n
}

/// Build the `application/x-www-form-urlencoded` body for a token refresh.
pub fn build_refresh_body(refresh: &str, out: &mut [u8]) -> usize {
    let mut n = field(out, 0, "client_id", CLIENT_ID.as_bytes());
    n = field(out, n, "&client_secret", CLIENT_SECRET.as_bytes());
    n = field(out, n, "&redirect_uri", REDIRECT_URI.as_bytes());
    n = field(out, n, "&grant_type", b"refresh_token");
    n = field(out, n, "&refresh_token", refresh.as_bytes());
    if n == 0 || n >= out.len() { return 0; }
    out[n] = 0;
    n
}

/// Pull the value of `key` out of a query string or full redirect URL.
///
/// Handles `kimios://oauth?code=abc&state=xyz`, `...&code=abc`, and a bare
/// pasted code. Returns `None` when absent or empty.
pub fn query_param<'a>(haystack: &'a str, key: &str) -> Option<&'a str> {
    let bytes = haystack.as_bytes();
    let mut i = 0;
    while i + key.len() < bytes.len() {
        // Match `key=` at a boundary (start, `?`, `&`, or `#`).
        let at_boundary = i == 0 || matches!(bytes[i - 1], b'?' | b'&' | b'#');
        if at_boundary && &bytes[i..i + key.len()] == key.as_bytes() && bytes[i + key.len()] == b'=' {
            let start = i + key.len() + 1;
            let mut end = start;
            while end < bytes.len() && !matches!(bytes[end], b'&' | b'#' | b' ' | b'\n' | b'\r') {
                end += 1;
            }
            if end > start {
                return Some(&haystack[start..end]);
            }
            return None;
        }
        i += 1;
    }
    None
}

/// Token storage. The strings are kept in fixed buffers because there is no
/// allocator.
#[derive(Clone)]
pub struct TokenStore {
    access: [u8; 256],
    access_len: usize,
    refresh: [u8; 256],
    refresh_len: usize,
    pub expires_in: u32,
    pub created_at: u64,
}

impl TokenStore {
    pub const fn new() -> Self {
        Self { access: [0; 256], access_len: 0, refresh: [0; 256], refresh_len: 0, expires_in: 0, created_at: 0 }
    }

    pub fn access(&self) -> &str {
        core::str::from_utf8(&self.access[..self.access_len]).unwrap_or("")
    }

    pub fn refresh(&self) -> &str {
        core::str::from_utf8(&self.refresh[..self.refresh_len]).unwrap_or("")
    }

    pub fn valid(&self) -> bool {
        self.access_len > 0
    }

    pub fn clear(&mut self) {
        self.access_len = 0;
        self.refresh_len = 0;
        self.expires_in = 0;
        self.created_at = 0;
    }

    pub fn stamp(&mut self, now_epoch: u64) { self.created_at = now_epoch; }

    pub fn expires_at(&self) -> Option<u64> {
        if self.created_at == 0 { None } else { self.created_at.checked_add(self.expires_in as u64) }
    }

    pub fn expiring(&self, now_epoch: u64, skew_secs: u64) -> bool {
        match self.expires_at() {
            None => true,
            Some(e) => now_epoch.saturating_add(skew_secs) >= e,
        }
    }

    /// Parse a token response into the store. Returns false if unusable.
    pub fn parse(&mut self, json: &str) -> bool {
        let access = match json_string(json, "access_token") {
            Some(v) => v,
            None => return false,
        };
        if access.len() >= self.access.len() {
            return false;
        }
        self.access[..access.len()].copy_from_slice(access.as_bytes());
        self.access_len = access.len();

        self.refresh_len = 0;
        if let Some(r) = json_string(json, "refresh_token") {
            if r.len() < self.refresh.len() {
                self.refresh[..r.len()].copy_from_slice(r.as_bytes());
                self.refresh_len = r.len();
            }
        }
        self.expires_in = json_u32(json, "expires_in").unwrap_or(3600);
        self.created_at = json_u64(json, "created_at").unwrap_or(0);
        true
    }

    /// Serialise the token back to canonical JSON, escaping quotes/backslashes.
    pub fn to_json(&self, out: &mut [u8]) -> usize {
        let mut n = 0usize;
        let prefix = b"{\"access_token\":\"";
        if n + prefix.len() >= out.len() { return 0; }
        out[n..n + prefix.len()].copy_from_slice(prefix); n += prefix.len();
        n = quote_into(out, n, self.access());
        let mid = b"\",\"refresh_token\":\"";
        if n == 0 || n + mid.len() >= out.len() { return 0; }
        out[n..n + mid.len()].copy_from_slice(mid); n += mid.len();
        n = quote_into(out, n, self.refresh());
        let tail = b"\",\"expires_in\":";
        if n == 0 || n + tail.len() + 32 >= out.len() { return 0; }
        out[n..n + tail.len()].copy_from_slice(tail); n += tail.len();
        let e = fmt_u64(&mut out[n..], self.expires_in as u64);
        if e == 0 { return 0; }
        n += e;
        if n + 15 >= out.len() { return 0; }
        out[n..n + 14].copy_from_slice(b",\"created_at\":");
        n += 14;
        let c = fmt_u64(&mut out[n..], self.created_at);
        if c == 0 { return 0; }
        n += c;
        if n >= out.len() { return 0; }
        out[n] = b'}';
        n += 1;
        n
    }
}

fn quote_into(out: &mut [u8], mut n: usize, value: &str) -> usize {
    for &b in value.as_bytes() {
        let esc: &[u8] = match b {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            _ => &[],
        };
        let need = if esc.is_empty() { 1 } else { esc.len() };
        if n + need >= out.len() { return 0; }
        if esc.is_empty() { out[n] = b; n += 1; }
        else { out[n..n + esc.len()].copy_from_slice(esc); n += esc.len(); }
    }
    n
}

fn fmt_u64(out: &mut [u8], mut v: u64) -> usize {
    if out.is_empty() { return 0; }
    let mut digits = [0u8; 20];
    let mut n = 0usize;
    if v == 0 { digits[0] = b'0'; n = 1; }
    while v > 0 {
        digits[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    for i in 0..n { out[i] = digits[n - 1 - i]; }
    n
}

/// Extract a string field from a flat JSON object, honouring `\"` escapes.
pub fn json_string<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let bytes = json.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut end = start;
        while end < bytes.len() && bytes[end] != b'"' {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        if end >= bytes.len() {
            return None;
        }
        if &json[start..end] == key {
            // Expect `:` then a value.
            let mut j = end + 1;
            while j < bytes.len() && bytes[j] != b':' {
                j += 1;
            }
            j += 1;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let vstart = j + 1;
                let mut vend = vstart;
                while vend < bytes.len() && bytes[vend] != b'"' {
                    vend += if bytes[vend] == b'\\' { 2 } else { 1 };
                }
                if vend < bytes.len() {
                    return Some(&json[vstart..vend]);
                }
            }
            return None;
        }
        i = end + 1;
    }
    None
}

/// Extract an unsigned integer field; `key` must be a quoted JSON key.
pub fn json_u64(json: &str, key: &str) -> Option<u64> {
    let bytes = json.as_bytes();
    let mut needle = [0u8; 40];
    if key.len() + 2 > needle.len() { return None; }
    needle[0] = b'"';
    needle[1..1 + key.len()].copy_from_slice(key.as_bytes());
    needle[1 + key.len()] = b'"';
    let needle = &needle[..key.len() + 2];
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let mut j = i + needle.len();
            while j < bytes.len() && bytes[j] != b':' { j += 1; }
            if j >= bytes.len() { return None; }
            j += 1;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r') { j += 1; }
            let mut v: u64 = 0;
            let mut any = false;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                v = v.saturating_mul(10).saturating_add((bytes[j] - b'0') as u64);
                j += 1;
                any = true;
            }
            if any { return Some(v); }
        }
        i += 1;
    }
    None
}

/// Extract an integer field from a flat JSON object.
pub fn json_u32(json: &str, key: &str) -> Option<u32> {
    let bytes = json.as_bytes();
    let needle = key.as_bytes();
    let mut i = 0;
    while i + needle.len() < bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let mut j = i + needle.len();
            // skip to colon
            while j < bytes.len() && bytes[j] != b':' {
                if !matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | b'"') {
                    break;
                }
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b':' {
                j += 1;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r') {
                    j += 1;
                }
                let mut v: u32 = 0;
                let mut any = false;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    v = v.saturating_mul(10).saturating_add((bytes[j] - b'0') as u32);
                    j += 1;
                    any = true;
                }
                if any {
                    return Some(v);
                }
            }
        }
        i += 1;
    }
    None
}
