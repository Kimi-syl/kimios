//! Navigation intents: reload and the in-memory history stack.
//!
//! The engine does not fetch anything from here. A script (`location.reload()`,
//! `history.back()`, `history.forward()`) records one pending intent, and the
//! browser shell drains it once per frame with [`take_request`] and feeds the
//! URL back through its normal load path:
//!
//! ```ignore
//! let mut url = [0u8; web::nav::NAV_URL_MAX];
//! match web::nav::take_request(&mut url) {
//!     Some(NavKind::Reload) => { let _ = engine.load(&url_str, w, h); }
//!     Some(NavKind::Back) | Some(NavKind::Forward) => { /* same load path */ }
//!     None => {}
//! }
//! ```
//!
//! History is bounded (32 entries) and lives for the process, not on disk: a
//! reload keeps it, an app restart does not, which matches what a browser
//! restores from a cold start only through session restore (not modelled).

pub const NAV_URL_MAX: usize = 512;
/// Bounded history so a page that navigates in a loop cannot grow memory.
pub const MAX_NAV: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NavKind {
    Reload,
    Back,
    Forward,
}

static mut ENTRIES: [[u8; NAV_URL_MAX]; MAX_NAV] = [[0; NAV_URL_MAX]; MAX_NAV];
static mut LENS: [u16; MAX_NAV] = [0; MAX_NAV];
static mut COUNT: usize = 0;
/// Index of the entry the current document corresponds to.
static mut CURSOR: usize = 0;
/// 0 = none, 1 = reload, 2 = back, 3 = forward.
static mut PENDING: u8 = 0;
static mut TARGET: [u8; NAV_URL_MAX] = [0; NAV_URL_MAX];
static mut TARGET_LEN: usize = 0;

fn copy_target(url: &[u8]) -> usize {
    let n = url.len().min(NAV_URL_MAX);
    // SAFETY: bounds checked by `n`; single-threaded UI.
    unsafe {
        TARGET[..n].copy_from_slice(&url[..n]);
        TARGET_LEN = n;
    }
    n
}

fn entry(i: usize) -> &'static [u8] {
    // SAFETY: `i < COUNT` is checked by every caller.
    unsafe { &ENTRIES[i][..LENS[i] as usize] }
}

fn set_entry(i: usize, url: &[u8]) {
    let n = url.len().min(NAV_URL_MAX);
    // SAFETY: `i < MAX_NAV` and `n <= NAV_URL_MAX` are enforced here.
    unsafe {
        ENTRIES[i][..n].copy_from_slice(&url[..n]);
        LENS[i] = n as u16;
    }
}

/// Forget history (a fresh tab). Not called on reload.
pub fn reset() {
    // SAFETY: single-threaded UI; only whole entries are touched.
    unsafe {
        COUNT = 0;
        CURSOR = 0;
        PENDING = 0;
        TARGET_LEN = 0;
        LENS = [0; MAX_NAV];
    }
}

pub fn len() -> usize {
    // SAFETY: plain read of a scalar owned by this module.
    unsafe { COUNT }
}

pub fn current_len() -> usize {
    // SAFETY: plain read of a scalar owned by this module.
    unsafe {
        if COUNT == 0 {
            TARGET_LEN
        } else {
            LENS[CURSOR] as usize
        }
    }
}

/// Copy the URL of the document the current history entry points at.
pub fn current(out: &mut [u8; NAV_URL_MAX]) -> usize {
    // SAFETY: `CURSOR < COUNT` whenever `COUNT > 0`.
    unsafe {
        if COUNT == 0 {
            out[..TARGET_LEN].copy_from_slice(&TARGET[..TARGET_LEN]);
            return TARGET_LEN;
        }
        let n = LENS[CURSOR] as usize;
        out[..n].copy_from_slice(&ENTRIES[CURSOR][..n]);
        n
    }
}

/// Record a successfully loaded document URL.
///
/// Consecutive duplicates are ignored so a reload does not create a second
/// identical entry. Loading a new URL after going back drops the forward
/// entries, exactly like a browser.
pub fn push(url: &[u8]) {
    if url.is_empty() {
        return;
    }
    let n = url.len().min(NAV_URL_MAX);
    let url = &url[..n];
    // SAFETY: the scalars and the arrays are only mutated here.
    unsafe {
        if COUNT > 0 && entry(CURSOR) == url {
            return;
        }
        // A reload of the same document while the pending intent is a reload
        // must not truncate forward entries: the load is the same URL as the
        // current entry, handled above. A genuinely new URL keeps the browser
        // rule and drops the forward entries.
        let mut count = COUNT;
        let mut cursor = CURSOR;
        if count > 0 && cursor + 1 < count {
            count = cursor + 1;
        }
        if count >= MAX_NAV {
            // Drop the oldest entry; the cursor follows the shift.
            let mut i = 1usize;
            while i < MAX_NAV {
                ENTRIES[i - 1].copy_from_slice(&ENTRIES[i]);
                LENS[i - 1] = LENS[i];
                i += 1;
            }
            count -= 1;
            cursor = cursor.saturating_sub(1);
        }
        set_entry(count, url);
        LENS[count] = n as u16;
        count += 1;
        cursor = count - 1;
        COUNT = count;
        CURSOR = cursor;
    }
}

/// `location.reload()`: load the current entry again.
pub fn request_reload() {
    // SAFETY: single-threaded UI.
    unsafe {
        if COUNT > 0 {
            let n = LENS[CURSOR] as usize;
            TARGET[..n].copy_from_slice(&ENTRIES[CURSOR][..n]);
            TARGET_LEN = n;
        }
        PENDING = 1;
    }
}

/// `history.back()` (-1) / `history.forward()` (1). Returns false when there is
/// no such entry, so callers can leave the page untouched.
pub fn request_history(dir: i8) -> bool {
    // SAFETY: single-threaded UI; `CURSOR < COUNT` when `COUNT > 0`.
    unsafe {
        if COUNT == 0 {
            return false;
        }
        let next = if dir < 0 {
            if CURSOR == 0 {
                return false;
            }
            CURSOR - 1
        } else {
            if CURSOR + 1 >= COUNT {
                return false;
            }
            CURSOR + 1
        };
        CURSOR = next;
        let n = LENS[next] as usize;
        TARGET[..n].copy_from_slice(&ENTRIES[next][..n]);
        TARGET_LEN = n;
        PENDING = if dir < 0 { 2 } else { 3 };
        true
    }
}

/// The pending intent, if any, plus the URL to load (written into `out`).
/// Clears the intent. The shell calls this once per frame, e.g.:
///
/// ```ignore
/// let mut url = [0u8; web::nav::NAV_URL_MAX];
/// if let Some(kind) = web::nav::take_request(&mut url) {
///     let n = url.iter().position(|&b| b == 0).unwrap_or(url.len());
///     let s = core::str::from_utf8(&url[..n]).unwrap_or("");
///     engine.load(s, w, h);
/// }
/// ```
pub fn take_request(out: &mut [u8; NAV_URL_MAX]) -> Option<NavKind> {
    // SAFETY: single-threaded UI.
    unsafe {
        if PENDING == 0 {
            return None;
        }
        out[..TARGET_LEN].copy_from_slice(&TARGET[..TARGET_LEN]);
        let kind = match PENDING {
            1 => NavKind::Reload,
            2 => NavKind::Back,
            _ => NavKind::Forward,
        };
        PENDING = 0;
        Some(kind)
    }
}

/// True when a request is queued (the shell can skip polling the rest).
pub fn has_request() -> bool {
    // SAFETY: plain read of a scalar owned by this module.
    unsafe { PENDING != 0 }
}