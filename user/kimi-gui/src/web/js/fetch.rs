//! `fetch()` transport, response metadata and body decoding.
//!
//! The engine reserves download slot [`FETCH_SLOT`] for the JS side, so slot 0
//! stays the page/CSS/script lane and slots 1..2 belong to image decoding. One
//! transfer is in flight at a time: the GET/POST syscalls stream the response
//! into one file and the response headers into another, and [`pump`] turns the
//! finished transfer into a settled request whose promise the evaluator
//! resolves. A page that calls `fetch` while one is running is queued behind it
//! ([`MAX_FETCH`] requests, each body capped at [`BODY_CAP`]).
//!
//! What this module deliberately does not do: no CORS (a request goes to the
//! resolved URL, same origin or not), no streaming, no `AbortController`, no
//! redirect policy of its own (the kernel follows up to five), no compression
//! and no request-body encoding beyond UTF-8 source text.

use libkimi as k;

use crate::web::engine;

/// Requests that may be tracked at once (one running, the rest queued).
pub const MAX_FETCH: usize = 4;
/// Download slot owned by the JS side (0 is the engine's page/CSS/script lane).
pub const FETCH_SLOT: u64 = 3;
/// Largest URL kept, in bytes.
pub const URL_MAX: usize = 512;
/// Largest response body kept per request. Four requests x 64 KiB = 256 KiB of
/// static storage; the JS string arena caps any string a page can hold at
/// 96 KiB anyway, so a larger body could never be handed to script intact.
pub const BODY_CAP: usize = 64 * 1024;
/// Largest request body sent.
pub const REQ_BODY_CAP: usize = 2048;
/// Largest `Content-Type` kept for a request.
pub const CTYPE_CAP: usize = 128;
/// Largest header block kept per response (the kernel writes `STATUS` first).
pub const HDR_CAP: usize = 4096;
/// Request headers kept per request (the transport forwards a whitelist only).
pub const MAX_REQ_HDRS: usize = 8;
/// Longest request-header name kept (JS-side cap, mirrors the host whitelist).
const RH_NAME_CAP: usize = 32;
/// Longest request-header value kept.
const RH_VALUE_CAP: usize = 256;
/// Guest file carrying the request headers; the host reads it once, before it
/// connects, and forwards only `Accept`, `Accept-Language`, `Authorization`,
/// `X-Requested-With` and `Cache-Control`, and only on the first hop.
const RH_FILE: &str = "/disk/tmp/js_req_headers.txt";
/// Frames a transfer may stay in the running state before it is failed; the
/// engine pumps once per frame, so this is roughly ten seconds.
pub const WAIT_FRAMES: u32 = 600;

const NIL16: u16 = 0xFFFF;

/// Request not used.
pub const ST_EMPTY: u8 = 0;
/// Resolved and waiting for the transfer slot.
pub const ST_WANT: u8 = 1;
/// The transfer is in flight.
pub const ST_BUSY: u8 = 2;
/// A usable response arrived with a 2xx/3xx status (or a local file).
pub const ST_OK: u8 = 3;
/// The response arrived but its status is an error (>= 400): resolve with a
/// `Response` whose `ok` is false, per the Fetch standard.
pub const ST_HTTP_ERR: u8 = 4;
/// Transport failure with no usable status: reject the promise.
pub const ST_NET_ERR: u8 = 5;

const DEST: &str = "/disk/tmp/js_fetch.bin";
const HDRS: &str = "/disk/tmp/js_fetch_hdr.txt";
/// Shared decode buffer: one `.text()`/`.json()` runs at a time.
const DECODE_CAP: usize = BODY_CAP * 2;

static mut STATE: [u8; MAX_FETCH] = [ST_EMPTY; MAX_FETCH];
static mut URL: [[u8; URL_MAX]; MAX_FETCH] = [[0; URL_MAX]; MAX_FETCH];
static mut URL_LEN: [u16; MAX_FETCH] = [0; MAX_FETCH];
/// Non-zero when the request is a POST.
static mut POST: [u8; MAX_FETCH] = [0; MAX_FETCH];
static mut REQ_BODY: [[u8; REQ_BODY_CAP]; MAX_FETCH] = [[0; REQ_BODY_CAP]; MAX_FETCH];
static mut REQ_BODY_LEN: [u16; MAX_FETCH] = [0; MAX_FETCH];
static mut REQ_CTYPE: [[u8; CTYPE_CAP]; MAX_FETCH] = [[0; CTYPE_CAP]; MAX_FETCH];
static mut REQ_CTYPE_LEN: [u16; MAX_FETCH] = [0; MAX_FETCH];
/// Promise slot waiting for this request.
static mut PROMISE: [u16; MAX_FETCH] = [0; MAX_FETCH];
/// HTTP status; 200 for a local file.
static mut STATUS: [u16; MAX_FETCH] = [0; MAX_FETCH];
/// Non-zero when `status` is 2xx/3xx.
static mut OK: [u8; MAX_FETCH] = [0; MAX_FETCH];
static mut BODY: [[u8; BODY_CAP]; MAX_FETCH] = [[0; BODY_CAP]; MAX_FETCH];
static mut BODY_LEN: [usize; MAX_FETCH] = [0; MAX_FETCH];
static mut HDR: [[u8; HDR_CAP]; MAX_FETCH] = [[0; HDR_CAP]; MAX_FETCH];
static mut HDR_LEN: [usize; MAX_FETCH] = [0; MAX_FETCH];
/// Non-zero when the response body is Latin-1 instead of UTF-8.
static mut LATIN1: [u8; MAX_FETCH] = [0; MAX_FETCH];
static mut DECODE: [u8; DECODE_CAP] = [0; DECODE_CAP];
/// Request headers per request, captured at `begin` time. Only the host-side
/// whitelist is forwarded, so storing anything else here would be dead weight;
/// the evaluator filters before it calls `begin_h`/`begin_xhr`, and this table
/// re-checks the same rule.
static mut RH_N: [u8; MAX_FETCH] = [0; MAX_FETCH];
static mut RH_NAME: [[[u8; RH_NAME_CAP]; MAX_REQ_HDRS]; MAX_FETCH] =
    [[[0; RH_NAME_CAP]; MAX_REQ_HDRS]; MAX_FETCH];
static mut RH_NAME_LEN: [[u8; MAX_REQ_HDRS]; MAX_FETCH] = [[0; MAX_REQ_HDRS]; MAX_FETCH];
static mut RH_VALUE: [[[u8; RH_VALUE_CAP]; MAX_REQ_HDRS]; MAX_FETCH] =
    [[[0; RH_VALUE_CAP]; MAX_REQ_HDRS]; MAX_FETCH];
static mut RH_VALUE_LEN: [[u16; MAX_REQ_HDRS]; MAX_FETCH] = [[0; MAX_REQ_HDRS]; MAX_FETCH];
/// XHR object waiting on this request, or `NIL16` for a promise-based `fetch`.
static mut XHR: [u16; MAX_FETCH] = [NIL16; MAX_FETCH];
/// Pending `setRequestHeader` calls of one XHR. JS property tables on the XHR
/// object are the obvious place for this, but a page may create the XHR in one
/// document and reuse ids, so the pending headers live here next to the
/// transport that consumes them; the owner id guards against cross-XHR reuse.
static mut XH_OWNER: u16 = NIL16;
static mut XH_N: u8 = 0;
static mut XH_NAME: [[u8; RH_NAME_CAP]; MAX_REQ_HDRS] = [[0; RH_NAME_CAP]; MAX_REQ_HDRS];
static mut XH_NAME_LEN: [u8; MAX_REQ_HDRS] = [0; MAX_REQ_HDRS];
static mut XH_VALUE: [[u8; RH_VALUE_CAP]; MAX_REQ_HDRS] = [[0; RH_VALUE_CAP]; MAX_REQ_HDRS];
static mut XH_VALUE_LEN: [u16; MAX_REQ_HDRS] = [0; MAX_REQ_HDRS];
/// Index of the request whose transfer is running, or -1.
static mut BUSY: i8 = -1;
/// Frames spent waiting on the running transfer.
static mut WAIT: u32 = 0;
/// Non-zero while the engine is allowed to start a transfer (host harness may
/// link a bridge without slot support; the transfer then fails cleanly).
static mut ENABLED: u8 = 1;

/// Drop the pending request headers of `xhr` (called by `open`).
pub fn xhr_headers_clear(xhr: u16) {
    // SAFETY: single-threaded JS state.
    unsafe {
        XH_OWNER = xhr;
        XH_N = 0;
    }
}

/// Record one `setRequestHeader` call. Names and values are truncated to the
/// transport caps; duplicates keep the first value, like the platform.
pub fn xhr_header_add(xhr: u16, name: &[u8], value: &[u8]) -> bool {
    // SAFETY: single-threaded JS state, every index bounds-checked.
    unsafe {
        if XH_OWNER != xhr {
            XH_OWNER = xhr;
            XH_N = 0;
        }
        let n = XH_N as usize;
        if n >= MAX_REQ_HDRS || name.is_empty() {
            return false;
        }
        let names = &mut *core::ptr::addr_of_mut!(XH_NAME);
        let name_lens = &mut *core::ptr::addr_of_mut!(XH_NAME_LEN);
        let values = &mut *core::ptr::addr_of_mut!(XH_VALUE);
        let value_lens = &mut *core::ptr::addr_of_mut!(XH_VALUE_LEN);
        let mut k = 0usize;
        while k < n {
            let kl = name_lens[k] as usize;
            if kl == name.len() && names[k][..kl].eq_ignore_ascii_case(name) {
                return true;
            }
            k += 1;
        }
        let nl = name.len().min(RH_NAME_CAP);
        let vl = value.len().min(RH_VALUE_CAP);
        names[n][..nl].copy_from_slice(&name[..nl]);
        name_lens[n] = nl as u8;
        values[n][..vl].copy_from_slice(&value[..vl]);
        value_lens[n] = vl as u16;
        XH_N = (n + 1) as u8;
        true
    }
}

/// One pending request header of `xhr`, or empty slices past the end.
pub fn xhr_header_at(xhr: u16, k: usize) -> (&'static [u8], &'static [u8]) {
    // SAFETY: single-threaded JS state, index checked.
    unsafe {
        if XH_OWNER != xhr || k >= (XH_N as usize).min(MAX_REQ_HDRS) {
            return (b"", b"");
        }
        let names = &*core::ptr::addr_of!(XH_NAME);
        let name_lens = &*core::ptr::addr_of!(XH_NAME_LEN);
        let values = &*core::ptr::addr_of!(XH_VALUE);
        let value_lens = &*core::ptr::addr_of!(XH_VALUE_LEN);
        let nl = name_lens[k] as usize;
        let vl = value_lens[k] as usize;
        (&names[k][..nl], &values[k][..vl])
    }
}

/// Number of pending request headers recorded for `xhr`.
pub fn xhr_header_count(xhr: u16) -> usize {
    // SAFETY: single-threaded JS state.
    unsafe {
        if XH_OWNER != xhr {
            0
        } else {
            (XH_N as usize).min(MAX_REQ_HDRS)
        }
    }
}

#[inline]
fn ptr<T>(p: *const T) -> *mut T {
    p as *mut T
}

/// Forget every request (a new document starts from a clean slate).
pub fn reset() {
    // SAFETY: single-threaded JS state, called between documents.
    unsafe {
        STATE = [ST_EMPTY; MAX_FETCH];
        RH_N = [0; MAX_FETCH];
        XHR = [NIL16; MAX_FETCH];
        XH_OWNER = NIL16;
        XH_N = 0;
        BUSY = -1;
        WAIT = 0;
        ENABLED = 1;
    }
}

/// Stop starting transfers; used by host harnesses whose bridge mocks the
/// download slots and needs the queue to stay quiet.
pub fn set_enabled(on: bool) {
    // SAFETY: single-threaded JS state.
    unsafe {
        ENABLED = if on { 1 } else { 0 };
    }
}

fn starts_with_ci(hay: &[u8], prefix: &[u8]) -> bool {
    hay.len() >= prefix.len() && hay[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// `scheme://host` prefix of an absolute URL, if it has one.
fn origin_prefix(url: &[u8]) -> Option<&[u8]> {
    let sep = url.windows(3).position(|w| w == b"://")?;
    let rest = &url[sep + 3..];
    let end = rest.iter().position(|&b| b == b'/').unwrap_or(rest.len());
    Some(&url[..sep + 3 + end])
}

fn is_http(url: &[u8]) -> bool {
    starts_with_ci(url, b"http://") || starts_with_ci(url, b"https://")
}

/// Copy the document URL out of the engine (the base for relative fetches).
fn document_base(out: &mut [u8; URL_MAX]) -> usize {
    // SAFETY: the engine's globals are single-threaded page state.
    unsafe {
        let e = &*core::ptr::addr_of!(engine::ENGINE);
        let n = e.base_len.min(URL_MAX);
        out[..n].copy_from_slice(&e.base[..n]);
        n
    }
}

/// Queue `fetch(url, init)`.
///
/// Returns the request index (0..MAX_FETCH), or `MAX_FETCH` when the table is
/// full. A local file is read immediately and lands in state [`ST_OK`] /
/// [`ST_NET_ERR`]; a network request lands in [`ST_WANT`] and is started by
/// [`pump`]. A URL that cannot be resolved is left in [`ST_NET_ERR`], which the
/// evaluator turns into a rejected promise.
pub fn begin(url: &[u8], post: bool, body: &[u8], ctype: &[u8], promise: u16) -> usize {
    begin_h(url, post, body, ctype, &[], promise)
}

/// `begin` with request headers. Only the transport whitelist survives; see
/// `header_allowed`. `Content-Type` is deliberately not taken from here because
/// the POST path already sends it as `ctype`.
pub fn begin_h(
    url: &[u8],
    post: bool,
    body: &[u8],
    ctype: &[u8],
    headers: &[(&[u8], &[u8])],
    promise: u16,
) -> usize {
    begin_inner(url, post, body, ctype, headers, promise, NIL16)
}

/// XHR variant: the request settles into the XHR object instead of a promise.
#[allow(clippy::too_many_arguments)]
pub fn begin_xhr(
    url: &[u8],
    post: bool,
    body: &[u8],
    ctype: &[u8],
    headers: &[(&[u8], &[u8])],
    xhr: u16,
) -> usize {
    begin_inner(url, post, body, ctype, headers, 0, xhr)
}

/// Names the host may forward on our behalf, case-insensitively. `Cookie`,
/// `Host`, `Content-Length` and `Connection` are transport-owned and are never
/// accepted from a page.
fn header_allowed(name: &[u8]) -> bool {
    const OK: [&[u8]; 5] = [
        b"accept",
        b"accept-language",
        b"authorization",
        b"x-requested-with",
        b"cache-control",
    ];
    let mut i = 0;
    while i < OK.len() {
        if name.eq_ignore_ascii_case(OK[i]) {
            return true;
        }
        i += 1;
    }
    false
}

/// Index of the XHR object waiting on request `i`, or `NIL16`.
pub fn xhr_of(i: usize) -> u16 {
    if i >= MAX_FETCH {
        return NIL16;
    }
    // SAFETY: single-threaded JS state, index checked.
    unsafe { (*core::ptr::addr_of!(XHR))[i] }
}

fn begin_inner(
    url: &[u8],
    post: bool,
    body: &[u8],
    ctype: &[u8],
    headers: &[(&[u8], &[u8])],
    promise: u16,
    xhr: u16,
) -> usize {
    // SAFETY: single-threaded JS state.
    unsafe {
        let state = ptr(core::ptr::addr_of!(STATE));
        let mut idx = MAX_FETCH;
        for i in 0..MAX_FETCH {
            if (*state)[i] == ST_EMPTY {
                idx = i;
                break;
            }
        }
        if idx == MAX_FETCH {
            return MAX_FETCH;
        }
        let states = &mut *state;
        let urls = &mut *ptr(core::ptr::addr_of_mut!(URL));
        let url_len = &mut *ptr(core::ptr::addr_of_mut!(URL_LEN));
        let req_body = &mut *ptr(core::ptr::addr_of_mut!(REQ_BODY));
        let req_body_len = &mut *ptr(core::ptr::addr_of_mut!(REQ_BODY_LEN));
        let req_ctype = &mut *ptr(core::ptr::addr_of_mut!(REQ_CTYPE));
        let req_ctype_len = &mut *ptr(core::ptr::addr_of_mut!(REQ_CTYPE_LEN));
        let promises = &mut *ptr(core::ptr::addr_of_mut!(PROMISE));
        let statuses = &mut *ptr(core::ptr::addr_of_mut!(STATUS));
        let oks = &mut *ptr(core::ptr::addr_of_mut!(OK));
        let bodies = &mut *ptr(core::ptr::addr_of_mut!(BODY));
        let body_lens = &mut *ptr(core::ptr::addr_of_mut!(BODY_LEN));
        let hdrs = &mut *ptr(core::ptr::addr_of_mut!(HDR));
        let hdr_lens = &mut *ptr(core::ptr::addr_of_mut!(HDR_LEN));
        let latin = &mut *ptr(core::ptr::addr_of_mut!(LATIN1));

        promises[idx] = promise;
        statuses[idx] = 0;
        oks[idx] = 0;
        bodies[idx] = [0; BODY_CAP];
        body_lens[idx] = 0;
        hdrs[idx] = [0; HDR_CAP];
        hdr_lens[idx] = 0;
        latin[idx] = 0;
        let bn = body.len().min(REQ_BODY_CAP);
        req_body[idx][..bn].copy_from_slice(&body[..bn]);
        req_body_len[idx] = bn as u16;
        let cn = ctype.len().min(CTYPE_CAP);
        req_ctype[idx][..cn].copy_from_slice(&ctype[..cn]);
        req_ctype_len[idx] = cn as u16;
        POST[idx] = if post { 1 } else { 0 };
        (*ptr(core::ptr::addr_of_mut!(XHR)))[idx] = xhr;
        // Request headers: first occurrence of an allowed name wins, names and
        // values are truncated to the low-level caps, and everything else is
        // dropped silently (the page must not see an error for a header the
        // platform refuses to send).
        let rh_n = ptr(core::ptr::addr_of_mut!(RH_N));
        let rh_name = ptr(core::ptr::addr_of_mut!(RH_NAME));
        let rh_name_len = ptr(core::ptr::addr_of_mut!(RH_NAME_LEN));
        let rh_value = ptr(core::ptr::addr_of_mut!(RH_VALUE));
        let rh_value_len = ptr(core::ptr::addr_of_mut!(RH_VALUE_LEN));
        (*rh_n)[idx] = 0;
        let names = &mut *rh_name;
        let name_lens = &mut *rh_name_len;
        let values = &mut *rh_value;
        let value_lens = &mut *rh_value_len;
        let mut used = 0usize;
        let mut h = 0usize;
        while h < headers.len() && used < MAX_REQ_HDRS {
            let (name, value) = headers[h];
            h += 1;
            if !header_allowed(name) || name.is_empty() {
                continue;
            }
            let nl = name.len().min(RH_NAME_CAP);
            let vl = value.len().min(RH_VALUE_CAP);
            names[idx][used][..nl].copy_from_slice(&name[..nl]);
            name_lens[idx][used] = nl as u8;
            values[idx][used][..vl].copy_from_slice(&value[..vl]);
            value_lens[idx][used] = vl as u16;
            used += 1;
        }
        (*rh_n)[idx] = used as u8;

        let mut base = [0u8; URL_MAX];
        let blen = document_base(&mut base);
        let mut target = [0u8; URL_MAX];
        let n = engine::resolve_url(&base[..blen], url, &mut target);
        if n == 0 {
            states[idx] = ST_NET_ERR;
            return idx;
        }
        url_len[idx] = n.min(URL_MAX) as u16;
        urls[idx][..url_len[idx] as usize]
            .copy_from_slice(&target[..url_len[idx] as usize]);

        let target_http = is_http(&target[..n]);
        // Same-origin only, like the stylesheet/script lanes: a file: document
        // cannot reach the network and an http(s) document can only fetch its
        // own origin. This is the pre-CORS policy of the round, not a CORS
        // implementation.
        if target_http {
            let mut cross = true;
            if let (Some(a), Some(b)) = (origin_prefix(&base[..blen]), origin_prefix(&target[..n])) {
                if starts_with_ci(a, b"http") {
                    cross = !a.eq_ignore_ascii_case(b);
                }
            }
            if cross {
                states[idx] = ST_NET_ERR;
                return idx;
            }
        }
        let kind = if target_http {
            1
        } else if engine::local_path(core::str::from_utf8(&target[..n]).unwrap_or("")).is_some() {
            2
        } else {
            0
        };
        match kind {
            1 => {
                states[idx] = ST_WANT;
            }
            2 => {
                let path = core::str::from_utf8(&target[..n]).unwrap_or("");
                let local = engine::local_path(path).unwrap_or("");
                let got = engine::read_local(local, &mut bodies[idx]);
                if got == 0 {
                    states[idx] = ST_NET_ERR;
                } else {
                    body_lens[idx] = got;
                    statuses[idx] = 200;
                    oks[idx] = 1;
                    states[idx] = ST_OK;
                }
            }
            _ => {
                states[idx] = ST_NET_ERR;
            }
        }
        idx
    }
}

/// Advance the transport by one step. Returns true when a request changed
/// state, so the caller knows a repaint/callback pass is worth doing.
pub fn pump() -> bool {
    // SAFETY: single-threaded JS state.
    unsafe {
        let state = ptr(core::ptr::addr_of!(STATE));
        let busy = *core::ptr::addr_of!(BUSY);
        let enabled = *core::ptr::addr_of!(ENABLED);
        if busy >= 0 {
            let i = busy as usize;
            if i >= MAX_FETCH {
                BUSY = -1;
                return false;
            }
            let mut p = [0u64; 3];
            if !k::fetch_progress_slot(FETCH_SLOT, &mut p) {
                return false;
            }
            match p[2] {
                2 => {
                    finish_ok(i);
                    BUSY = -1;
                    WAIT = 0;
                    return true;
                }
                3 => {
                    finish_err(i);
                    BUSY = -1;
                    WAIT = 0;
                    return true;
                }
                _ => {
                    WAIT = WAIT.saturating_add(1);
                    if WAIT > WAIT_FRAMES {
                        (*state)[i] = ST_NET_ERR;
                        OK[i] = 0;
                        BUSY = -1;
                        WAIT = 0;
                        return true;
                    }
                    return false;
                }
            }
        }
        if enabled == 0 {
            return false;
        }
        for i in 0..MAX_FETCH {
            if (*state)[i] == ST_WANT {
                if start_transfer(i) {
                    (*state)[i] = ST_BUSY;
                    BUSY = i as i8;
                    WAIT = 0;
                } else {
                    (*state)[i] = ST_NET_ERR;
                }
                return true;
            }
        }
        false
    }
}

/// Start the transfer for request `i`; false when the syscall refused it.
fn start_transfer(i: usize) -> bool {
    // SAFETY: single-threaded JS state.
    unsafe {
        let urls = &*core::ptr::addr_of!(URL);
        let url_len = (*core::ptr::addr_of!(URL_LEN))[i] as usize;
        if url_len == 0 || url_len > URL_MAX {
            return false;
        }
        let mut ub = [0u8; URL_MAX];
        ub[..url_len].copy_from_slice(&urls[i][..url_len]);
        let url = core::str::from_utf8(&ub[..url_len]).unwrap_or("");
        if url.is_empty() {
            return false;
        }
        k::unlink(DEST);
        k::unlink(HDRS);
        k::unlink(RH_FILE);
        let rh_n = (*core::ptr::addr_of!(RH_N))[i] as usize;
        let rh_path = if rh_n > 0 && write_req_headers(i) {
            RH_FILE
        } else {
            ""
        };
        let mut jar = [0u8; 512];
        let jn = crate::web::cookies::header(url, &mut jar);
        let cookie = core::str::from_utf8(&jar[..jn]).unwrap_or("");
        if (*core::ptr::addr_of!(POST))[i] != 0 {
            let req_body = &*core::ptr::addr_of!(REQ_BODY);
            let rbl = (*core::ptr::addr_of!(REQ_BODY_LEN))[i] as usize;
            let mut bb = [0u8; REQ_BODY_CAP];
            let n = rbl.min(REQ_BODY_CAP);
            bb[..n].copy_from_slice(&req_body[i][..n]);
            let body = core::str::from_utf8(&bb[..n]).unwrap_or("");
            let req_ct = &*core::ptr::addr_of!(REQ_CTYPE);
            let rcl = (*core::ptr::addr_of!(REQ_CTYPE_LEN))[i] as usize;
            let mut cb = [0u8; CTYPE_CAP];
            let cn = rcl.min(CTYPE_CAP);
            cb[..cn].copy_from_slice(&req_ct[i][..cn]);
            let ctype = core::str::from_utf8(&cb[..cn]).unwrap_or("");
            k::fetch_async_post_slot_h(url, DEST, body, ctype, cookie, HDRS, rh_path, FETCH_SLOT)
        } else {
            k::fetch_async_slot_h(url, DEST, cookie, HDRS, rh_path, FETCH_SLOT)
        }
    }
}

/// Write this request's whitelisted headers as `Name: value` lines. The host
/// reads the file once, before connecting; a write failure simply means the
/// request goes out without the extra headers.
fn write_req_headers(i: usize) -> bool {
    // SAFETY: single-threaded JS state, index checked by the caller.
    unsafe {
        let n = (*core::ptr::addr_of!(RH_N))[i] as usize;
        if n == 0 {
            return false;
        }
        let Some(h) = k::create(RH_FILE) else {
            return false;
        };
        let names = &*core::ptr::addr_of!(RH_NAME);
        let name_lens = &*core::ptr::addr_of!(RH_NAME_LEN);
        let values = &*core::ptr::addr_of!(RH_VALUE);
        let value_lens = &*core::ptr::addr_of!(RH_VALUE_LEN);
        let mut off = 0usize;
        let mut k = 0usize;
        while k < n {
            let nl = name_lens[i][k] as usize;
            let vl = value_lens[i][k] as usize;
            let mut line = [0u8; RH_NAME_CAP + RH_VALUE_CAP + 3];
            let mut len = 0usize;
            line[..nl].copy_from_slice(&names[i][k][..nl]);
            len += nl;
            line[len] = b':';
            line[len + 1] = b' ';
            len += 2;
            line[len..len + vl].copy_from_slice(&values[i][k][..vl]);
            len += vl;
            line[len] = b'\n';
            len += 1;
            let wrote = k::write_file(h, off, &line[..len]);
            if wrote == 0 {
                return false;
            }
            off += len;
            k += 1;
        }
        true
    }
}

/// The transfer finished with state 2: read the body and the header block.
fn finish_ok(i: usize) {
    // SAFETY: single-threaded JS state.
    unsafe {
        let bodies = &mut *ptr(core::ptr::addr_of_mut!(BODY));
        let body_lens = &mut *ptr(core::ptr::addr_of_mut!(BODY_LEN));
        let hdrs = &mut *ptr(core::ptr::addr_of_mut!(HDR));
        let hdr_lens = &mut *ptr(core::ptr::addr_of_mut!(HDR_LEN));
        let statuses = &mut *ptr(core::ptr::addr_of_mut!(STATUS));
        let oks = &mut *ptr(core::ptr::addr_of_mut!(OK));
        let latin = &mut *ptr(core::ptr::addr_of_mut!(LATIN1));
        let states = &mut *ptr(core::ptr::addr_of_mut!(STATE));

        let got = engine::read_local(DEST, &mut bodies[i]);
        body_lens[i] = got;
        let hn = engine::read_local(HDRS, &mut hdrs[i]);
        hdr_lens[i] = hn;
        let status = parse_status(&hdrs[i][..hn]);
        statuses[i] = if status == 0 { 200 } else { status };
        oks[i] = if (200..400).contains(&(statuses[i] as i32)) {
            1
        } else {
            0
        };
        latin[i] = if header_is_latin1(&hdrs[i][..hn]) { 1 } else { 0 };
        states[i] = if oks[i] != 0 { ST_OK } else { ST_HTTP_ERR };
    }
}

/// The transfer finished with state 3: a status in the header block means the
/// server answered with an error code; no status means the transport failed.
fn finish_err(i: usize) {
    // SAFETY: single-threaded JS state.
    unsafe {
        let hdrs = &mut *ptr(core::ptr::addr_of_mut!(HDR));
        let hdr_lens = &mut *ptr(core::ptr::addr_of_mut!(HDR_LEN));
        let statuses = &mut *ptr(core::ptr::addr_of_mut!(STATUS));
        let oks = &mut *ptr(core::ptr::addr_of_mut!(OK));
        let states = &mut *ptr(core::ptr::addr_of_mut!(STATE));
        let hn = engine::read_local(HDRS, &mut hdrs[i]);
        hdr_lens[i] = hn;
        let status = parse_status(&hdrs[i][..hn]);
        statuses[i] = status;
        oks[i] = 0;
        states[i] = if status >= 400 { ST_HTTP_ERR } else { ST_NET_ERR };
    }
}

/// `STATUS <code>` from the first line of a captured header block.
fn parse_status(hdr: &[u8]) -> u16 {
    let mut i = 0;
    while i < hdr.len() && hdr[i] != b'\n' {
        i += 1;
    }
    let line = &hdr[..i];
    let rest = if starts_with_ci(line, b"STATUS") {
        let mut j = 6;
        while j < line.len() && (line[j] == b' ' || line[j] == b'\t') {
            j += 1;
        }
        &line[j..]
    } else {
        return 0;
    };
    let mut v: u32 = 0;
    let mut seen = false;
    for &b in rest {
        if b.is_ascii_digit() {
            v = v.saturating_mul(10).saturating_add((b - b'0') as u32);
            seen = true;
        } else {
            break;
        }
    }
    if seen && v > 0 && v < 1000 {
        v as u16
    } else {
        0
    }
}

/// True when the header block asks for a Latin-1 body.
fn header_is_latin1(hdr: &[u8]) -> bool {
    let mut i = 0;
    while i < hdr.len() {
        let mut j = i;
        while j < hdr.len() && hdr[j] != b'\n' {
            j += 1;
        }
        let line = &hdr[i..j];
        if starts_with_ci(line, b"Content-Type") {
            let mut k = 0;
            while k < line.len() {
                if line[k] == b';' {
                    break;
                }
                k += 1;
            }
            if k < line.len() {
                let params = &line[k + 1..];
                if let Some(at) = find_ci(params, b"charset=") {
                    let v = &params[at + 8..];
                    let mut e = 0;
                    while e < v.len() && v[e] != b';' && v[e] != b' ' && v[e] != b'\r' {
                        e += 1;
                    }
                    let cs = &v[..e];
                    if cs.eq_ignore_ascii_case(b"iso-8859-1")
                        || cs.eq_ignore_ascii_case(b"latin1")
                        || cs.eq_ignore_ascii_case(b"windows-1252")
                        || cs.eq_ignore_ascii_case(b"cp1252")
                    {
                        return true;
                    }
                }
            }
        }
        i = j.saturating_add(1);
    }
    false
}

fn find_ci(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let last = hay.len() - needle.len();
    for at in 0..=last {
        if hay[at..at + needle.len()].eq_ignore_ascii_case(needle) {
            return Some(at);
        }
    }
    None
}

/// First request that has settled (finished and not consumed yet).
pub fn next_ready() -> Option<usize> {
    // SAFETY: single-threaded JS state.
    unsafe {
        let states = &*core::ptr::addr_of!(STATE);
        for (i, &st) in states.iter().enumerate() {
            if st == ST_OK || st == ST_HTTP_ERR || st == ST_NET_ERR {
                return Some(i);
            }
        }
        None
    }
}

/// Release a settled request after its promise callbacks have been queued.
pub fn consume(i: usize) {
    if i >= MAX_FETCH {
        return;
    }
    // SAFETY: single-threaded JS state.
    unsafe {
        let states = &mut *ptr(core::ptr::addr_of_mut!(STATE));
        states[i] = ST_EMPTY;
        let body_lens = &mut *ptr(core::ptr::addr_of_mut!(BODY_LEN));
        body_lens[i] = 0;
    }
}

/// Promise slot waiting on request `i`.
pub fn promise(i: usize) -> u16 {
    if i >= MAX_FETCH {
        return 0;
    }
    // SAFETY: single-threaded JS state.
    unsafe { (*core::ptr::addr_of!(PROMISE))[i] }
}

/// True when request `i` failed at the transport level (reject, do not
/// resolve with an error response).
pub fn failed(i: usize) -> bool {
    if i >= MAX_FETCH {
        return true;
    }
    // SAFETY: single-threaded JS state.
    unsafe { (*core::ptr::addr_of!(STATE))[i] == ST_NET_ERR }
}

/// HTTP status of a settled request (200 for a local file).
pub fn status(i: usize) -> u16 {
    if i >= MAX_FETCH {
        return 0;
    }
    // SAFETY: single-threaded JS state.
    unsafe { (*core::ptr::addr_of!(STATUS))[i] }
}

/// `response.ok`: status in 200..400.
pub fn ok(i: usize) -> bool {
    if i >= MAX_FETCH {
        return false;
    }
    // SAFETY: single-threaded JS state.
    unsafe { (*core::ptr::addr_of!(OK))[i] != 0 }
}

/// Reason phrase for the small set of statuses the engine can see.
pub fn status_text(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Resolved request URL, for `response.url`.
pub fn url_of(i: usize) -> &'static [u8] {
    if i >= MAX_FETCH {
        return b"";
    }
    // SAFETY: single-threaded JS state.
    unsafe {
        let urls = &*core::ptr::addr_of!(URL);
        let n = (*core::ptr::addr_of!(URL_LEN))[i] as usize;
        let n = n.min(URL_MAX);
        &urls[i][..n]
    }
}

/// URL the response was finally served from: the last `X-Kimi-Hop <n> <url>`
/// line the host wrote into the header capture, or the request URL when the
/// transport did not follow a redirect (a local file, or a host bridge that
/// does not emulate hops). Used for `Response.url` and `xhr.responseURL`.
pub fn response_url(i: usize) -> &'static [u8] {
    if i >= MAX_FETCH {
        return b"";
    }
    // SAFETY: single-threaded JS state; the returned slice points into the
    // per-request header buffer, which lives until `consume`.
    unsafe {
        let hdrs = &*core::ptr::addr_of!(HDR);
        let lens = &*core::ptr::addr_of!(HDR_LEN);
        let n = lens[i].min(HDR_CAP);
        let block: &'static [u8] = &hdrs[i][..n];
        let mut last: Option<&'static [u8]> = None;
        let mut pos = 0usize;
        while pos < block.len() {
            let mut end = pos;
            while end < block.len() && block[end] != b'\n' {
                end += 1;
            }
            let mut line = &block[pos..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            const PREFIX: &[u8] = b"X-Kimi-Hop ";
            if line.len() > PREFIX.len() + 2 && line[..PREFIX.len()].eq_ignore_ascii_case(PREFIX) {
                let mut p = PREFIX.len();
                while p < line.len() && line[p].is_ascii_digit() {
                    p += 1;
                }
                if p < line.len() && line[p] == b' ' {
                    p += 1;
                    if p < line.len() {
                        last = Some(&block[pos + p..pos + end]);
                    }
                }
            }
            pos = end + 1;
        }
        match last {
            Some(u) => u,
            None => url_of(i),
        }
    }
}

/// Raw header capture block of a settled request (`STATUS` line first).
pub fn header_block(i: usize) -> &'static [u8] {
    if i >= MAX_FETCH {
        return b"";
    }
    // SAFETY: single-threaded JS state; the buffer lives until `consume`.
    unsafe {
        let hdrs = &*core::ptr::addr_of!(HDR);
        let lens = &*core::ptr::addr_of!(HDR_LEN);
        let n = lens[i].min(HDR_CAP);
        &hdrs[i][..n]
    }
}

/// Raw response body bytes of a settled request.
pub fn body(i: usize) -> &'static [u8] {
    if i >= MAX_FETCH {
        return b"";
    }
    // SAFETY: the body buffer outlives the request until `consume`.
    unsafe {
        let bodies = &*core::ptr::addr_of!(BODY);
        let lens = &*core::ptr::addr_of!(BODY_LEN);
        let n = lens[i].min(BODY_CAP);
        &bodies[i][..n]
    }
}

/// Case-insensitive `headers.get(name)` over the captured header block.
pub fn header(i: usize, name: &[u8], out: &mut [u8]) -> usize {
    if i >= MAX_FETCH || name.is_empty() {
        return 0;
    }
    // SAFETY: single-threaded JS state.
    unsafe {
        let hdrs = &*core::ptr::addr_of!(HDR);
        let lens = &*core::ptr::addr_of!(HDR_LEN);
        let n = lens[i].min(HDR_CAP);
        let hdr = &hdrs[i][..n];
        let mut pos = 0;
        let mut first = true;
        while pos < hdr.len() {
            let mut end = pos;
            while end < hdr.len() && hdr[end] != b'\n' {
                end += 1;
            }
            let line = &hdr[pos..end];
            if first {
                first = false;
            } else if let Some(colon) = line.iter().position(|&b| b == b':') {
                let field = &line[..colon];
                if field.len() == name.len() && field.eq_ignore_ascii_case(name) {
                    let mut v = &line[colon + 1..];
                    while !v.is_empty() && (v[0] == b' ' || v[0] == b'\t') {
                        v = &v[1..];
                    }
                    while !v.is_empty() && (v[v.len() - 1] == b'\r' || v[v.len() - 1] == b' ') {
                        v = &v[..v.len() - 1];
                    }
                    let cn = v.len().min(out.len());
                    out[..cn].copy_from_slice(&v[..cn]);
                    return cn;
                }
            }
            pos = end.saturating_add(1);
        }
        0
    }
}

/// Decode the body of request `i` as text into [`DECODE`], UTF-8 with
/// replacement or Latin-1 as the `Content-Type` asked.
pub fn decoded(i: usize) -> &'static [u8] {
    if i >= MAX_FETCH {
        return b"";
    }
    // SAFETY: single-threaded JS state; the shared decode buffer is only used
    // for the duration of one `.text()`/`.json()` call.
    unsafe {
        let src = body(i);
        let out = &mut *ptr(core::ptr::addr_of_mut!(DECODE));
        let latin = (*core::ptr::addr_of!(LATIN1))[i] != 0;
        let mut w = 0usize;
        let cap = DECODE_CAP;
        if latin {
            for &b in src {
                if w >= cap {
                    break;
                }
                if b < 0x80 {
                    out[w] = b;
                    w += 1;
                } else if w + 1 < cap {
                    out[w] = 0xC0 | (b >> 6);
                    out[w + 1] = 0x80 | (b & 0x3F);
                    w += 2;
                } else {
                    break;
                }
            }
        } else {
            let mut r = 0usize;
            while r < src.len() {
                let b = src[r];
                let need = if b < 0x80 {
                    0
                } else if b >= 0xC2 && b <= 0xDF {
                    1
                } else if b >= 0xE0 && b <= 0xEF {
                    2
                } else if b >= 0xF0 && b <= 0xF4 {
                    3
                } else {
                    usize::MAX
                };
                let mut valid = need != usize::MAX;
                if valid {
                    for k in 1..=need {
                        if r + k >= src.len() || src[r + k] & 0xC0 != 0x80 {
                            valid = false;
                            break;
                        }
                    }
                }
                if valid && need == 2 {
                    let b1 = src[r + 1];
                    if b == 0xE0 && b1 < 0xA0 {
                        valid = false;
                    }
                    if b == 0xED && b1 >= 0xA0 {
                        valid = false;
                    }
                }
                if valid && need == 3 {
                    let b1 = src[r + 1];
                    if b == 0xF0 && b1 < 0x90 {
                        valid = false;
                    }
                    if b == 0xF4 && b1 >= 0x90 {
                        valid = false;
                    }
                }
                if valid {
                    let n = need + 1;
                    if w + n > cap {
                        break;
                    }
                    out[w..w + n].copy_from_slice(&src[r..r + n]);
                    w += n;
                    r += n;
                } else {
                    if w + 3 > cap {
                        break;
                    }
                    out[w] = 0xEF;
                    out[w + 1] = 0xBF;
                    out[w + 2] = 0xBD;
                    w += 3;
                    r += 1;
                }
            }
        }
        &out[..w]
    }
}