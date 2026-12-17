//! Network requests behind `fetch` and `XMLHttpRequest`.
//!
//! The engine owns the transfer: it starts one request at a time from its
//! per-frame pump, reads the body into [`resp_buf`], and reports completion with
//! [`complete`]. This module only keeps the bookkeeping: the URL, the method,
//! the body of a POST, and which JS object (a promise or an `XMLHttpRequest`)
//! is waiting for the result.
//!
//! There is deliberately no CORS, no integrity check, no streaming and no
//! `AbortController`; cross-origin URLs are rejected with one log line.

use crate::web::NIL;

/// Requests that may be queued at once.
pub const MAX_REQ: usize = 8;
/// Largest response body kept. A page that streams more gets a truncated body.
pub const RESP_CAP: usize = 512 * 1024;
/// Largest request body sent.
pub const REQ_BODY_CAP: usize = 2048;

pub const ST_IDLE: u8 = 0;
/// Queued by `fetch`/`send`; the engine has not started the transfer yet.
pub const ST_WANT: u8 = 1;
/// The engine handed it to the fetch syscall.
pub const ST_FETCHING: u8 = 2;
/// Body ready in [`resp_buf`]; JS has not run its callbacks yet.
pub const ST_READY: u8 = 3;
/// Transport failure (or a rejection the engine decided on).
pub const ST_FAILED: u8 = 4;
/// Consumed by the JS pump.
pub const ST_DONE: u8 = 5;

static mut STATE: [u8; MAX_REQ] = [ST_IDLE; MAX_REQ];
static mut URL: [[u8; 512]; MAX_REQ] = [[0; 512]; MAX_REQ];
static mut URLLEN: [u16; MAX_REQ] = [0; MAX_REQ];
/// Non-zero when the request carries a body (`XMLHttpRequest.send(body)`).
static mut HAS_BODY: [u8; MAX_REQ] = [0; MAX_REQ];
/// HTTP status reported to JS. 200 for a local file.
static mut STATUS: [u16; MAX_REQ] = [0; MAX_REQ];
static mut RESP_LEN: [usize; MAX_REQ] = [0; MAX_REQ];
/// Promise object to resolve with the response (`fetch`).
static mut SLOT: [u16; MAX_REQ] = [NIL; MAX_REQ];
/// `XMLHttpRequest` object to fire events on.
static mut XHR: [u16; MAX_REQ] = [NIL; MAX_REQ];

static mut RESP: [u8; RESP_CAP] = [0; RESP_CAP];
static mut REQBODY: [u8; REQ_BODY_CAP] = [0; REQ_BODY_CAP];
static mut REQBODY_LEN: usize = 0;
/// Request currently in the engine's (single) fetch slot.
static mut CURRENT: u8 = 0xFF;

/// Forget every request. Called when a new document starts.
pub fn reset() {
    // SAFETY: single-threaded engine state.
    unsafe {
        let mut i = 0usize;
        while i < MAX_REQ {
            STATE[i] = ST_IDLE;
            URLLEN[i] = 0;
            HAS_BODY[i] = 0;
            STATUS[i] = 0;
            RESP_LEN[i] = 0;
            SLOT[i] = NIL;
            XHR[i] = NIL;
            i += 1;
        }
        REQBODY_LEN = 0;
        CURRENT = 0xFF;
    }
}

/// Queue a request. `slot` is the promise to resolve (`NIL` for XHR, where
/// `xhr` names the object instead).
pub fn begin(url: &[u8], body: &[u8], slot: u16, xhr: u16) -> Option<u8> {
    // SAFETY: single-threaded engine state.
    unsafe {
        let mut i = 0usize;
        while i < MAX_REQ {
            if STATE[i] == ST_IDLE {
                let n = url.len().min(URL[i].len());
                URL[i][..n].copy_from_slice(&url[..n]);
                URLLEN[i] = n as u16;
                let bn = body.len().min(REQBODY.len());
                REQBODY[..bn].copy_from_slice(&body[..bn]);
                REQBODY_LEN = bn;
                HAS_BODY[i] = if bn == 0 { 0 } else { 1 };
                STATUS[i] = 0;
                RESP_LEN[i] = 0;
                SLOT[i] = slot;
                XHR[i] = xhr;
                STATE[i] = ST_WANT;
                return Some(i as u8);
            }
            i += 1;
        }
    }
    None
}

pub fn url(i: u8) -> &'static [u8] {
    let i = i as usize;
    if i >= MAX_REQ {
        return &[];
    }
    // SAFETY: single-threaded engine state; the slice lives in a static.
    unsafe {
        let n = (URLLEN[i] as usize).min(URL[i].len());
        &(&*core::ptr::addr_of!(URL[i][0..n]))
    }
}

pub fn has_body(i: u8) -> bool {
    let i = i as usize;
    i < MAX_REQ && unsafe { HAS_BODY[i] != 0 }
}

pub fn body(i: u8) -> &'static [u8] {
    if !has_body(i) {
        return &[];
    }
    // SAFETY: single-threaded engine state; the slice lives in a static.
    unsafe {
        let n = REQBODY_LEN.min(REQBODY.len());
        &(&*core::ptr::addr_of!(REQBODY[0..n]))
    }
}

/// Take the next request the engine should start, moving it to `ST_FETCHING`.
pub fn take() -> Option<u8> {
    // SAFETY: single-threaded engine state.
    unsafe {
        if CURRENT != 0xFF {
            return None;
        }
        let mut i = 0usize;
        while i < MAX_REQ {
            if STATE[i] == ST_WANT {
                STATE[i] = ST_FETCHING;
                CURRENT = i as u8;
                return Some(i as u8);
            }
            i += 1;
        }
    }
    None
}

/// The request occupying the fetch slot, if any.
pub fn fetching() -> Option<u8> {
    // SAFETY: single-threaded engine state.
    let cur = unsafe { CURRENT };
    if cur == 0xFF {
        None
    } else {
        Some(cur)
    }
}

/// Buffer the engine reads the body into.
pub fn resp_buf() -> &'static mut [u8; RESP_CAP] {
    // SAFETY: single-threaded engine state; the engine is the only writer while
    // the request is in flight.
    unsafe { &mut *core::ptr::addr_of_mut!(RESP) }
}

pub fn resp_len(i: u8) -> usize {
    let i = i as usize;
    if i >= MAX_REQ {
        return 0;
    }
    // SAFETY: single-threaded engine state.
    unsafe { RESP_LEN[i].min(RESP_CAP) }
}

pub fn resp_bytes(i: u8) -> &'static [u8] {
    let n = resp_len(i);
    // SAFETY: single-threaded engine state; the slice lives in a static.
    unsafe { &(&*core::ptr::addr_of!(RESP[0..n])) }
}

pub fn status(i: u8) -> u16 {
    let i = i as usize;
    if i >= MAX_REQ {
        return 0;
    }
    // SAFETY: single-threaded engine state.
    unsafe { STATUS[i] }
}

/// Body arrived: remember the status and length and mark the request ready.
pub fn complete(i: u8, status: u16, len: usize) {
    let k = i as usize;
    if k >= MAX_REQ {
        return;
    }
    // SAFETY: single-threaded engine state.
    unsafe {
        STATUS[k] = status;
        RESP_LEN[k] = len.min(RESP_CAP);
        STATE[k] = ST_READY;
        CURRENT = 0xFF;
    }
}

/// Transport failure: reject the promise / fire `onerror`.
pub fn fail(i: u8) {
    let k = i as usize;
    if k >= MAX_REQ {
        return;
    }
    // SAFETY: single-threaded engine state.
    unsafe {
        STATE[k] = ST_FAILED;
        CURRENT = 0xFF;
    }
}

pub fn state(i: u8) -> u8 {
    let k = i as usize;
    if k >= MAX_REQ {
        return ST_IDLE;
    }
    // SAFETY: single-threaded engine state.
    unsafe { STATE[k] }
}

/// Mark a completed request consumed.
pub fn done(i: u8) {
    let k = i as usize;
    if k >= MAX_REQ {
        return;
    }
    // SAFETY: single-threaded engine state.
    unsafe {
        STATE[k] = ST_DONE;
    }
}

/// First request waiting for its callbacks, if any.
pub fn next_ready() -> Option<u8> {
    // SAFETY: single-threaded engine state.
    unsafe {
        let mut i = 0usize;
        while i < MAX_REQ {
            if STATE[i] == ST_READY || STATE[i] == ST_FAILED {
                return Some(i as u8);
            }
            i += 1;
        }
    }
    None
}

pub fn slot_of(i: u8) -> u16 {
    let k = i as usize;
    if k >= MAX_REQ {
        return NIL;
    }
    // SAFETY: single-threaded engine state.
    unsafe { SLOT[k] }
}

pub fn xhr_of(i: u8) -> u16 {
    let k = i as usize;
    if k >= MAX_REQ {
        return NIL;
    }
    // SAFETY: single-threaded engine state.
    unsafe { XHR[k] }
}