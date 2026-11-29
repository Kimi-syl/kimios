//! VRoid Hub model download state machine.
//!
//! A download is four steps, each with a different trust boundary:
//!   1. POST /api/download_licenses with the bearer token (3 headers, no redirect)
//!   2. GET /api/download_licenses/{id}/download with no redirect, capturing the
//!      `Location` header into a file. The bearer token must NOT follow the 302.
//!   3. GET the presigned CDN URL with no headers at all — this is an 8 MB gzip
//!      stream, so progress comes from the Java-side async fetch.
//!   4. gunzip the GLB from disk into /disk/pet/models, then activate it.
//!
//! Only one download runs at a time. The UI polls `status()`/`progress()`.

use core::sync::atomic::AtomicBool;

use libkimi as k;

const LICENSE: &str = "/disk/pet/dl_license.json";
const HEADERS: &str = "/disk/pet/dl_headers.txt";
const GZIP: &str = "/disk/pet/dl_model.gz";
const RAW: &str = "/disk/pet/dl_model.glb";

const API: &str = "https://hub.vroid.com/api/download_licenses";
const VERSION: &str = "X-Api-Version";
const V: &str = "11";
const AUTH: &str = "Authorization";
const JSON: &str = "Content-Type";
const APPJSON: &str = "application/json";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Licensing,
    Locating,
    Downloading,
    Inflating,
    Done,
    Failed,
}

const P_IDLE: u32 = 0;
const P_LICENSING: u32 = 1;
const P_LOCATING: u32 = 2;
const P_DOWNLOADING: u32 = 3;
const P_INFLATING: u32 = 4;
const P_DONE: u32 = 5;
const P_FAILED: u32 = 6;

static PHASE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(P_IDLE);
static ERR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static mut NAME: [u8; 72] = [0; 72];
static mut NAME_LEN: usize = 0;
static mut ID: [u8; 32] = [0; 32];
static mut ID_LEN: usize = 0;
static mut URL: [u8; 512] = [0; 512];
static mut URL_LEN: usize = 0;
static mut MODEL: [u8; 64] = [0; 64];
static mut MODEL_LEN: usize = 0;
static AUTH_RETRIED: AtomicBool = AtomicBool::new(false);

/// Clear a completed/failed state so the UI stops showing its toast.
pub fn acknowledge() {
    ERR.store(0, core::sync::atomic::Ordering::Relaxed);
    set(P_IDLE);
}

fn set(p: u32) { PHASE.store(p, core::sync::atomic::Ordering::Relaxed); }
fn err(code: u32) { ERR.store(code, core::sync::atomic::Ordering::Relaxed); set(P_FAILED); }

pub fn phase() -> Phase {
    match PHASE.load(core::sync::atomic::Ordering::Relaxed) {
        P_LICENSING => Phase::Licensing,
        P_LOCATING => Phase::Locating,
        P_DOWNLOADING => Phase::Downloading,
        P_INFLATING => Phase::Inflating,
        P_DONE => Phase::Done,
        P_FAILED => Phase::Failed,
        _ => Phase::Idle,
    }
}

pub fn busy() -> bool {
    matches!(phase(), Phase::Licensing | Phase::Locating | Phase::Downloading | Phase::Inflating)
}

pub fn error_code() -> u32 { ERR.load(core::sync::atomic::Ordering::Relaxed) }

/// Short human-readable status for the Avatars tab.
pub fn status_text(buf: &mut [u8]) -> usize {
    let text: &[u8] = match phase() {
        Phase::Idle => b"Idle",
        Phase::Licensing => b"Requesting licence...",
        Phase::Locating => b"Resolving download...",
        Phase::Downloading => b"Downloading model...",
        Phase::Inflating => b"Unpacking model...",
        Phase::Done => unsafe { &NAME[..NAME_LEN] },
        Phase::Failed => match error_code() {
            1 => b"Sign in required",
            2 => b"Download disabled by creator",
            3 => b"Licence request failed",
            4 => b"No download URL",
            5 => b"Download failed",
            6 => b"Unpack failed",
            _ => b"Download failed",
        },
    };
    let n = text.len().min(buf.len());
    buf[..n].copy_from_slice(&text[..n]);
    n
}

/// `[done, total]` for the progress bar; total is 0 until known.
pub fn progress(out: &mut [u64; 2]) -> bool {
    if phase() != Phase::Downloading { return false; }
    let mut p = [0u64; 3];
    if !k::fetch_progress(&mut p) { return false; }
    out[0] = p[0];
    out[1] = p[1];
    true
}

fn read_all(path: &str, buf: &mut [u8]) -> usize {
    let Some(h) = k::open(path) else { return 0 };
    let n = k::read_file(h, 0, buf);
    k::close(h);
    if n <= buf.len() { n } else { 0 }
}

fn json_string<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let bytes = json.as_bytes();
    let key = key.as_bytes();
    let mut at = 0;
    while at + key.len() + 2 <= bytes.len() {
        if bytes[at] == b'"' && &bytes[at + 1..at + 1 + key.len()] == key && bytes[at + 1 + key.len()] == b'"' {
            let mut i = at + key.len() + 2;
            while i < bytes.len() && (bytes[i] as char).is_whitespace() { i += 1; }
            if i < bytes.len() && bytes[i] == b':' {
                i += 1;
                while i < bytes.len() && (bytes[i] as char).is_whitespace() { i += 1; }
                if i < bytes.len() && bytes[i] == b'"' {
                    let start = i + 1;
                    let mut end = start;
                    while end < bytes.len() && bytes[end] != b'"' { end += 1; }
                    if end > start { return Some(&json[start..end]); }
                }
            }
        }
        at += 1;
    }
    None
}

fn copy_str(dst: &mut [u8], len: &mut usize, text: &str) -> bool {
    if text.len() > dst.len() { return false; }
    dst[..text.len()].copy_from_slice(text.as_bytes());
    *len = text.len();
    true
}

/// Start a Hub download for entry `id` from `hub::entry_id`.
pub fn begin(id: &str, name: &str) -> bool {
    if busy() { return false; }
    if !crate::oauthflow::signed_in() { err(1); return false; }
    if id.is_empty() || name.is_empty() { err(2); return false; }
    unsafe {
        copy_str(&mut NAME, &mut NAME_LEN, name);
        copy_str(&mut ID, &mut ID_LEN, id);
    }
    ERR.store(0, core::sync::atomic::Ordering::Relaxed);
    AUTH_RETRIED.store(false, core::sync::atomic::Ordering::Relaxed);
    set(P_LICENSING);

    let mut body = [0u8; 96];
    let mut n = 0usize;
    for &b in b"{\"character_model_id\":\"" {
        body[n] = b; n += 1;
    }
    for &b in id.as_bytes() {
        if n + 2 >= body.len() { err(3); return false; }
        body[n] = b; n += 1;
    }
    for &b in b"\"}" {
        body[n] = b; n += 1;
    }
    let Ok(body) = core::str::from_utf8(&body[..n]) else { err(3); return false; };
    let token = crate::oauthflow::access_token();
    if token.is_empty() { err(1); return false; }
    let mut bearer = [0u8; 320];
    let bl = if token.len() + 7 <= bearer.len() {
        bearer[..7].copy_from_slice(b"Bearer ");
        bearer[7..7 + token.len()].copy_from_slice(token.as_bytes());
        7 + token.len()
    } else { err(1); return false; };
    let Ok(bearer) = core::str::from_utf8(&bearer[..bl]) else { err(1); return false; };

    let r = k::fetch_ex(
        "POST", API, LICENSE, body,
        &[(AUTH, bearer), (VERSION, V), (JSON, APPJSON)],
        false, "",
    );
    if r.is_none() { err(3); return false; }
    true
}

fn find_location(hdr: &str) -> Option<&str> {
    for line in hdr.lines() {
        // HTTP header names are case-insensitive; VRoid's CDN redirect arrived
        // as lowercase `location:` in a live capture.
        let rest = line.trim_start();
        if rest.len() >= 9 && rest[..8].eq_ignore_ascii_case("location") && rest.as_bytes()[8] == b':' {
            let v = rest[9..].trim();
            if !v.is_empty() { return Some(v); }
        }
    }
    None
}

/// Called every second from the frame loop.
pub fn poll() -> bool {
    match phase() {
        Phase::Licensing => {
            let mut buf = [0u8; 2048];
            let n = read_all(LICENSE, &mut buf);
            let json = core::str::from_utf8(&buf[..n]).unwrap_or("");
            if json.is_empty() { return false; }
            if json_string(json, "error").is_some() { err(3); return true; }
            let Some(id) = json_string(json, "id") else { err(3); return true; };
            unsafe {
                if !copy_str(&mut ID, &mut ID_LEN, id) { err(3); return true; }
            }
            let mut url = [0u8; 256];
            let m = unsafe { core::str::from_utf8(&ID[..ID_LEN]).unwrap_or("") };
            let used = {
                let mut at = 0;
                for part in [API, "/", m, "/download"] {
                    if at + part.len() > url.len() { err(4); return true; }
                    url[at..at + part.len()].copy_from_slice(part.as_bytes());
                    at += part.len();
                }
                at
            };
            unsafe {
                if !copy_str(&mut URL, &mut URL_LEN,
                             core::str::from_utf8(&url[..used]).unwrap_or("")) { err(4); return true; }
            }
            set(P_LOCATING);
            true
        }
        Phase::Locating => {
            let url = unsafe { core::str::from_utf8(&URL[..URL_LEN]).unwrap_or("") };
            if url.is_empty() { err(4); return true; }
            let token = crate::oauthflow::access_token();
            if token.is_empty() { err(1); return true; }
            let mut bearer = [0u8; 320];
            let bl = token.len() + 7;
            if bl > bearer.len() { err(1); return true; }
            bearer[..7].copy_from_slice(b"Bearer ");
            bearer[7..bl].copy_from_slice(token.as_bytes());
            let Ok(bearer) = core::str::from_utf8(&bearer[..bl]) else { err(1); return true; };

            k::unlink(HEADERS);
            let _ = k::fetch_ex(
                "GET", url, GZIP, "", &[(AUTH, bearer), (VERSION, V)],
                false, HEADERS,
            );
            let mut hdr = [0u8; 2048];
            let hn = read_all(HEADERS, &mut hdr);
            let h = core::str::from_utf8(&hdr[..hn]).unwrap_or("");
            let Some(loc) = find_location(h) else { err(4); return true; };
            unsafe {
                if !copy_str(&mut URL, &mut URL_LEN, loc) { err(4); return true; }
            }
            // The presigned URL is fetched with NO headers: the bearer token
            // must never be forwarded to the CDN.
            k::unlink(GZIP);
            if !k::fetch_async(unsafe { core::str::from_utf8(&URL[..URL_LEN]).unwrap_or("") }, GZIP) {
                err(5);
                return true;
            }
            set(P_DOWNLOADING);
            true
        }
        Phase::Downloading => {
            let mut p = [0u64; 3];
            if !k::fetch_progress(&mut p) { return false; }
            match p[2] {
                2 => {
                    if p[0] == 0 { err(5); }
                    else { set(P_INFLATING); }
                    true
                }
                3 => { err(5); true }
                _ => false,
            }
        }
        Phase::Inflating => {
            // Android's HttpURLConnection transparently decompresses gzip on the
            // CDN hop, so the payload may already be a plain GLB.  Accept either
            // encoding: gzip needs inflating, glTF can be installed directly.
            let mut magic = [0u8; 4];
            let mut direct = false;
            if let Some(h) = k::open(GZIP) {
                let got = k::read_file(h, 0, &mut magic);
                k::close(h);
                direct = got == 4 && &magic == b"glTF";
            }
            if !direct {
                let Some(n) = k::alpine::gunzip_file_len(GZIP, RAW) else { err(6); return true; };
                if n < 1024 { err(6); return true; }
            }
            // Give the model a safe filename and install it into the library.
            let mut file = [0u8; 64];
            let mut fl = 0usize;
            for (i, &b) in unsafe { &NAME[..NAME_LEN] }.iter().enumerate() {
                if fl >= file.len() - 6 { break; }
                file[fl] = if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' { b } else { b'_' };
                fl += 1;
                let _ = i;
            }
            if fl == 0 { file[0] = b'h'; fl = 1; }
            file[fl..fl + 5].copy_from_slice(b".glb\0");
            let name = core::str::from_utf8(&file[..fl + 4]).unwrap_or("hub.glb");
            let mut dst = [0u8; 128];
            let used = {
                let mut at = 0;
                for part in ["/disk/pet/models/", name] {
                    if at + part.len() > dst.len() { err(6); return true; }
                    dst[at..at + part.len()].copy_from_slice(part.as_bytes());
                    at += part.len();
                }
                at
            };
            let dst = core::str::from_utf8(&dst[..used]).unwrap_or("");
            k::mkdir("/disk/pet/models");
            k::unlink(dst);
            let src = if direct { GZIP } else { RAW };
            if !copy_file(src, dst) { err(6); return true; }
            let _ = crate::pet3d::set_active(name);
            unsafe { NAME_LEN = name.len().min(NAME.len()); NAME[..NAME_LEN].copy_from_slice(name.as_bytes()); }
            set(P_DONE);
            true
        }
        _ => false,
    }
}

fn copy_file(src: &str, dst: &str) -> bool {
    let Some(ih) = k::open(src) else { return false; };
    let Some(oh) = k::create(dst) else { k::close(ih); return false; };
    let chunk = unsafe { &mut COPY_BUF };
    let mut offset = 0usize;
    let mut ok = true;
    loop {
        let got = k::read_file(ih, offset, chunk);
        if got == 0 { break; }
        let mut at = 0;
        while at < got {
            let n = k::write_file(oh, offset + at, &chunk[at..got]);
            if n == 0 { ok = false; break; }
            at += n;
        }
        if !ok { break; }
        offset += got;
    }
    k::close(ih);
    k::close(oh);
    ok && offset > 0
}

static mut COPY_BUF: [u8; 8192] = [0; 8192];

/// Test hook: verify a saved header file parses its Location line.
pub fn test_location() -> bool {
    let h = "STATUS 302\nContent-Type: text/plain\nlocation: https://cdn.example/x.vrm?a=1&b=2\n";
    find_location(h) == Some("https://cdn.example/x.vrm?a=1&b=2")
}

/// Test hook: licence JSON extraction handles spacing and nested fields.
pub fn test_json() -> bool {
    let a = json_string(r#"{"id":"16384377-6775928993358660730","expires_at":123}"#, "id");
    let b = json_string("{\"id\" : \"abc\"}", "id");
    let c = json_string("{\"error\":\"invalid_grant\"}", "id");
    a == Some("16384377-6775928993358660730") && b == Some("abc") && c.is_none()
}
