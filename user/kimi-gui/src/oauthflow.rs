//! VRoid Hub sign-in: the browser round-trip and the token exchange.
//!
//! `begin()` mints a PKCE verifier and an opaque `state`, builds the authorize
//! URL and hands it to `k::open_url`, which opens the in-app WebView. When the
//! user approves, the authorize page redirects to `kimios://oauth?code=…&state=…`;
//! `WebActivity` parks that URL in `/disk/oauth_callback.txt` and closes itself.
//!
//! `poll()` runs from the frame loop. It notices the callback file, verifies
//! `state` really is the one we sent, POSTs the code to the token endpoint and
//! keeps the response JSON in `/disk/pet/oauth_token.json`. That file is the
//! persistence: it holds `access_token` and `refresh_token`, so a restart just
//! re-parses it in `init()`.

use core::sync::atomic::{AtomicU32, Ordering};

use libkimi as k;

use crate::oauth::{self, TokenStore};
use crate::sha256;

/// The verifier + state we are waiting for a callback against.
const PENDING: &str = "/disk/pet/oauth_pending.txt";
/// Written by WebActivity when the authorize page redirects to `kimios://`.
const CALLBACK: &str = "/disk/oauth_callback.txt";
/// The token endpoint's response, kept verbatim.
const TOKEN: &str = "/disk/pet/oauth_token.json";
/// The authorize URL we last opened, so it can be inspected or replayed.
const URL_FILE: &str = "/disk/pet/oauth_url.txt";

/// A PKCE verifier is 43-128 chars from `[A-Za-z0-9-._~]`; 64 is comfortable.
const VERIFIER_MAX: usize = 64;
const STATE_MAX: usize = 24;
const CALLBACK_MAX: usize = 1024;
const RESPONSE_MAX: usize = 1024;
const ERROR_MAX: usize = 96;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// No client credentials compiled in; the UI must not offer sign-in.
    Unconfigured,
    SignedOut,
    /// The WebView is open and we are waiting for the redirect.
    Waiting,
    SignedIn,
    Failed,
}

const S_UNCONFIGURED: u32 = 0;
const S_SIGNED_OUT: u32 = 1;
const S_WAITING: u32 = 2;
const S_SIGNED_IN: u32 = 3;
const S_FAILED: u32 = 4;

static STATUS: AtomicU32 = AtomicU32::new(S_SIGNED_OUT);
static FAIL: AtomicU32 = AtomicU32::new(0);

static mut TOKENS: TokenStore = TokenStore::new();
static mut VERIFIER: [u8; VERIFIER_MAX] = [0; VERIFIER_MAX];
static mut VERIFIER_LEN: usize = 0;
static mut STATE: [u8; STATE_MAX] = [0; STATE_MAX];
static mut STATE_LEN: usize = 0;
static mut URL: [u8; oauth::AUTHORIZE_MAX] = [0; oauth::AUTHORIZE_MAX];
static mut BODY: [u8; oauth::TOKEN_BODY_MAX] = [0; oauth::TOKEN_BODY_MAX];
static mut ERROR: [u8; ERROR_MAX] = [0; ERROR_MAX];
static mut ERROR_LEN: usize = 0;

fn set(status: u32) {
    STATUS.store(status, Ordering::Relaxed);
}

fn fail(code: u32) {
    FAIL.store(code, Ordering::Relaxed);
    set(S_FAILED);
}

fn read_all(path: &str, buf: &mut [u8]) -> usize {
    let Some(handle) = k::open(path) else { return 0 };
    let count = k::read_file(handle, 0, buf);
    k::close(handle);
    if count > buf.len() {
        0
    } else {
        count
    }
}

fn write_all(path: &str, data: &[u8]) -> bool {
    k::unlink(path);
    let Some(handle) = k::create(path) else { return false };
    let count = k::write_file(handle, 0, data);
    k::close(handle);
    count == data.len()
}

fn remember_error(json: &str) {
    // The token endpoint answers `{"error":"invalid_grant"}` on failure.
    let text = oauth::json_string(json, "error_description")
        .or_else(|| oauth::json_string(json, "error"))
        .unwrap_or("");
    let bytes = text.as_bytes();
    let take = bytes.len().min(ERROR_MAX);
    unsafe {
        ERROR[..take].copy_from_slice(&bytes[..take]);
        ERROR_LEN = take;
    }
}

/// Load a token left over from a previous run, and drop a stale redirect.
pub fn init() {
    if !oauth::configured() {
        set(S_UNCONFIGURED);
        return;
    }
    // A callback left behind by an earlier launch would be replayed against a
    // verifier we no longer hold, so it is always worthless.
    k::unlink(CALLBACK);
    let mut buf = [0u8; RESPONSE_MAX];
    let count = read_all(TOKEN, &mut buf);
    if count == 0 {
        set(S_SIGNED_OUT);
        return;
    }
    let json = core::str::from_utf8(&buf[..count]).unwrap_or("");
    let parsed = unsafe { TOKENS.parse(json) };
    set(if parsed { S_SIGNED_IN } else { S_SIGNED_OUT });
}

pub fn status() -> Status {
    match STATUS.load(Ordering::Relaxed) {
        S_UNCONFIGURED => Status::Unconfigured,
        S_WAITING => Status::Waiting,
        S_SIGNED_IN => Status::SignedIn,
        S_FAILED => Status::Failed,
        _ => Status::SignedOut,
    }
}

pub fn signed_in() -> bool {
    status() == Status::SignedIn
}

/// Why the last attempt failed. 0 = no failure.
pub fn fail_code() -> u32 {
    FAIL.load(Ordering::Relaxed)
}

/// The server's own error text, when it sent one.
pub fn error_text() -> &'static str {
    unsafe { core::str::from_utf8(&ERROR[..ERROR_LEN]).unwrap_or("") }
}

/// The bearer token for authenticated Hub calls, or "" when signed out.
pub fn access_token() -> &'static str {
    unsafe { TOKENS.access() }
}

/// Mint a verifier and state, and remember them for `poll()`.
///
/// Returns false when sign-in cannot start at all.
fn prepare() -> bool {
    if !oauth::configured() {
        set(S_UNCONFIGURED);
        return false;
    }

    // No RNG in the kernel, but a verifier only has to be unpredictable at the
    // moment it is minted. The monotonic clock plus the cycle counter, mixed by
    // xorshift64*, is unguessable enough for a single-use secret.
    let seed = k::uptime_ms() ^ (k::cntpct()).rotate_left(17);

    let mut scratch = [0u8; VERIFIER_MAX];
    let verifier_len = unsafe { sha256::make_verifier(seed, &mut VERIFIER) }.min(VERIFIER_MAX);
    let state_len = sha256::make_verifier(seed ^ 0xA5A5_5A5A_1234_9876, &mut scratch).min(STATE_MAX);

    unsafe {
        VERIFIER_LEN = verifier_len;
        STATE_LEN = state_len;
        STATE[..state_len].copy_from_slice(&scratch[..state_len]);
    }

    // Remember the verifier so `poll()` can prove the callback is ours.
    let mut pending = [0u8; VERIFIER_MAX + 1 + STATE_MAX];
    let mut at = 0;
    unsafe {
        pending[..VERIFIER_LEN].copy_from_slice(&VERIFIER[..VERIFIER_LEN]);
        at += VERIFIER_LEN;
    }
    pending[at] = b'\n';
    at += 1;
    unsafe {
        pending[at..at + STATE_LEN].copy_from_slice(&STATE[..STATE_LEN]);
        at += STATE_LEN;
    }
    if !write_all(PENDING, &pending[..at]) {
        fail(2);
        return false;
    }

    // Clear any earlier redirect so `poll()` cannot read a stale code.
    k::unlink(CALLBACK);
    FAIL.store(0, Ordering::Relaxed);
    true
}

/// Open the authorize page. Returns false when sign-in cannot start.
pub fn begin() -> bool {
    if !prepare() {
        return false;
    }

    let challenge = sha256::pkce_challenge(unsafe { &VERIFIER[..VERIFIER_LEN] });
    let challenge = core::str::from_utf8(&challenge).unwrap_or("");
    let state = unsafe { core::str::from_utf8(&STATE[..STATE_LEN]).unwrap_or("") };

    let url_len = oauth::build_authorize_url(state, challenge, unsafe { &mut URL });
    if url_len == 0 {
        fail(1);
        return false;
    }
    let url = core::str::from_utf8(unsafe { &URL[..url_len] }).unwrap_or("");

    // Keep the exact URL: it makes a failed sign-in diagnosable from the shell.
    let _ = write_all(URL_FILE, url.as_bytes());
    set(S_WAITING);
    if !k::open_url(url) {
        fail(3);
        return false;
    }
    true
}

/// Test hook: exercise the callback capture without a VRoid Hub login.
///
/// Mints a real verifier/state pair, then opens a throwaway page that redirects
/// to `kimios://oauth?code=bogus_code&state=…`. The WebView has to intercept
/// that scheme and park it in `/disk/oauth_callback.txt`; `poll()` then sends
/// the bogus code to the real token endpoint and must come back with the
/// server's `invalid_grant`. That covers capture, state checking, the POST and
/// the error path in one pass — only a genuine code is left to the user.
pub fn test_capture() -> bool {
    if !prepare() {
        return false;
    }
    let state = unsafe { core::str::from_utf8(&STATE[..STATE_LEN]).unwrap_or("") };
    let mut page = [0u8; 320];
    let mut at = 0;
    for part in [
        "data:text/html,<script>location='kimios://oauth?code=bogus_code&state=",
        state,
        "'</script>",
    ] {
        let bytes = part.as_bytes();
        if at + bytes.len() > page.len() {
            fail(11);
            return false;
        }
        page[at..at + bytes.len()].copy_from_slice(bytes);
        at += bytes.len();
    }
    set(S_WAITING);
    let url = core::str::from_utf8(&page[..at]).unwrap_or("");
    if !k::open_url(url) {
        fail(3);
        return false;
    }
    true
}

/// Notice a redirect and exchange its code. Cheap when nothing is pending.
///
/// `Some(true)` = now signed in, `Some(false)` = the attempt failed, `None` =
/// still waiting (or not waiting at all).
pub fn poll() -> Option<bool> {
    if status() != Status::Waiting {
        return None;
    }
    if k::stat(CALLBACK).is_none() {
        return None;
    }

    let mut buf = [0u8; CALLBACK_MAX];
    let count = read_all(CALLBACK, &mut buf);
    k::unlink(CALLBACK);
    if count == 0 {
        fail(4);
        return Some(false);
    }
    let url = core::str::from_utf8(&buf[..count]).unwrap_or("");

    // The redirect must carry the state we minted, or it belongs to another
    // request (or to someone else's page) and must be ignored.
    let want = unsafe { core::str::from_utf8(&STATE[..STATE_LEN]).unwrap_or("") };
    if oauth::query_param(url, "state").unwrap_or("") != want {
        fail(5);
        return Some(false);
    }

    let Some(code) = oauth::query_param(url, "code") else {
        // `?error=access_denied` when the user declines on the consent page.
        let denied = oauth::query_param(url, "error").is_some();
        fail(if denied { 6 } else { 7 });
        return Some(false);
    };

    let verifier = unsafe { core::str::from_utf8(&VERIFIER[..VERIFIER_LEN]).unwrap_or("") };
    let body_len = oauth::build_token_body(code, verifier, unsafe { &mut BODY });
    if body_len == 0 {
        fail(8);
        return Some(false);
    }
    let body = core::str::from_utf8(unsafe { &BODY[..body_len] }).unwrap_or("");

    k::unlink(TOKEN);
    let _ = k::fetch_post(
        oauth::TOKEN_URL,
        TOKEN,
        body,
        "application/x-www-form-urlencoded",
        "X-Api-Version",
        "11",
    );

    // Even a rejected exchange leaves a body behind, so parse the file rather
    // than trusting the return code.
    let mut response = [0u8; RESPONSE_MAX];
    let got = read_all(TOKEN, &mut response);
    let json = core::str::from_utf8(&response[..got]).unwrap_or("");
    let parsed = unsafe { TOKENS.parse(json) };
    if parsed {
        k::unlink(PENDING);
        set(S_SIGNED_IN);
        Some(true)
    } else {
        remember_error(json);
        fail(if got == 0 { 9 } else { 10 });
        Some(false)
    }
}

/// Forget the token on this device.
pub fn sign_out() {
    k::unlink(TOKEN);
    k::unlink(PENDING);
    unsafe {
        TOKENS.clear();
        ERROR_LEN = 0;
    }
    FAIL.store(0, Ordering::Relaxed);
    set(if oauth::configured() { S_SIGNED_OUT } else { S_UNCONFIGURED });
}
