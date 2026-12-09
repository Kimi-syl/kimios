//! Avatar thumbnails for the Avatars tab.
//!
//! The Hub catalog JSON carries one picture per model that a 56 px row can
//! actually afford: `portrait_image.sq150.url` — a 150x150 PNG on
//! `vroid-hub.pximg.net`, ~120 characters and 10-20 KB on the wire.
//! [`crate::hub::icon_url`] hands it over; this module fetches it, decodes it
//! with the browser's image decoder, box-downsamples it to 56x56 and keeps the
//! result in a 32-slot ring keyed by entry index.
//!
//! Nothing here may block the draw: [`poll`] starts at most one download and
//! completes at most one decode per call, so a row without pixels yet simply
//! draws its monogram placeholder until they arrive (or forever, if the fetch
//! fails — a failed entry is remembered so it is not retried every frame).
//!
//! One download is in flight at a time, into `/disk/pet/thumb.tmp`, on the
//! shared `fetch_async_slot(.., 3)` slot and only when that slot is idle, so a
//! page image the browser is loading is never clobbered.
//!
//! `STORE` below is a module-private `ImageStore` used only for the moment a
//! decode takes. It lives in BSS (16 MB, zero-page until touched, no heap) and
//! is deliberately *not* the browser's `Engine::images`: that store is cleared
//! on every page load, so sharing it would blank the thumbnails mid-list.

#![allow(static_mut_refs)]

use libkimi as k;

use crate::web::image;
use crate::web::ImageStore;

/// Logical size of one thumbnail, matching the 56x56 slot in `apps::av_row`.
pub const TW: usize = 56;
pub const TH: usize = 56;
const PX_PER: usize = TW * TH;

/// Entries remembered at once (`MAX_HUB` is 60; the list shows 6 rows a page).
const SLOTS: usize = 32;
const TMP: &str = "/disk/pet/thumb.tmp";
/// A 150x150 `sq150` PNG is ~10-20 KB; 64 KB is the refuse-anything-bigger cap.
const DL_MAX: usize = 64 * 1024;
/// Frames to wait for one download before giving up (~4 s at 60 Hz).
const DL_PATIENCE: u32 = 240;
/// Fetch slot used by this module. 0..=2 stay free for the browser's images.
const SLOT: u64 = 3;

static mut PIX: [[u32; PX_PER]; SLOTS] = [[0; PX_PER]; SLOTS];
/// Entry index + 1 for the thumbnail in each slot; 0 means unused.
static mut KEY: [u32; SLOTS] = [0; SLOTS];
static mut READY: [bool; SLOTS] = [false; SLOTS];
/// Next entry to try fetching (monotonic; reset when the catalog changes).
static mut NEXT_ENTRY: usize = 0;
/// Slot of the download in flight, or `SLOTS` when idle.
static mut ACTIVE_SLOT: usize = SLOTS;
static mut ACTIVE_ENTRY: usize = 0;
static mut WAITED: u32 = 0;
static mut COUNT_SEEN: usize = usize::MAX;
static mut DL: [u8; DL_MAX] = [0; DL_MAX];
static mut STORE: ImageStore = ImageStore::EMPTY;

fn reset() {
    unsafe {
        for s in 0..SLOTS {
            KEY[s] = 0;
            READY[s] = false;
        }
        NEXT_ENTRY = 0;
        ACTIVE_SLOT = SLOTS;
        WAITED = 0;
    }
}

fn slot_ready(i: usize) -> bool {
    unsafe {
        let s = i % SLOTS;
        READY[s] && KEY[s] == (i as u32) + 1
    }
}

fn fail(i: usize) {
    unsafe {
        let s = i % SLOTS;
        KEY[s] = (i as u32) + 1;
        READY[s] = false;
    }
}

/// Pixels of entry `i`'s thumbnail, if it has been decoded.
pub fn get(i: usize) -> Option<&'static [u32]> {
    unsafe {
        if slot_ready(i) {
            Some(&PIX[i % SLOTS][..])
        } else {
            None
        }
    }
}

/// Deterministic accent for the monogram placeholder, from the model id.
pub fn tint(i: usize) -> u32 {
    const TINTS: [u32; 8] = [
        0x0060_c08a,
        0x006a_8fd6,
        0x00a5_7ad8,
        0x00d0_7b72,
        0x00c9_a24a,
        0x004e_9b9a,
        0x0092_86c9,
        0x00b8_8f5a,
    ];
    let id = crate::hub::entry_id(i).unwrap_or("");
    let mut h = 0u32;
    for &b in id.as_bytes() {
        h = h.wrapping_mul(31).wrapping_add(b as u32);
    }
    TINTS[(h as usize) % TINTS.len()]
}

/// Advance the thumbnail queue by at most one step. Cheap enough to call once
/// per frame from the Avatars tab.
pub fn poll() {
    unsafe {
        let n = crate::hub::count();
        if n != COUNT_SEEN {
            COUNT_SEEN = n;
            reset();
        }
        if n == 0 {
            return;
        }
        // 1. Finish (or give up on) the download in flight.
        if ACTIVE_SLOT < SLOTS {
            let mut out = [0u64; 3];
            let valid = k::fetch_progress_slot(SLOT, &mut out);
            WAITED += 1;
            if valid && out[2] == 2 {
                let i = ACTIVE_ENTRY;
                ACTIVE_SLOT = SLOTS;
                finish(i);
            } else if (valid && out[2] == 3) || WAITED > DL_PATIENCE {
                let i = ACTIVE_ENTRY;
                ACTIVE_SLOT = SLOTS;
                fail(i);
            } else {
                // Still downloading. A failed progress query is treated as
                // "keep waiting" like the browser does, so `DL_PATIENCE`
                // bounds it either way instead of failing on frame two.
                return;
            }
        }
        // 2. Start the next one, skipping entries already handled.
        while NEXT_ENTRY < n {
            let i = NEXT_ENTRY;
            NEXT_ENTRY += 1;
            if slot_ready(i) || (KEY[i % SLOTS] == (i as u32) + 1) {
                continue;
            }
            let url = crate::hub::icon_url(i);
            if url.len() < 8 {
                fail(i);
                continue;
            }
            let mut probe = [0u64; 3];
            if !k::fetch_progress_slot(SLOT, &mut probe) || probe[2] != 0 {
                // The browser owns the slot right now; try again next frame.
                NEXT_ENTRY = i;
                return;
            }
            if k::fetch_async_slot(url, TMP, "", "", SLOT) {
                ACTIVE_SLOT = i % SLOTS;
                ACTIVE_ENTRY = i;
                WAITED = 0;
                return;
            }
            fail(i);
        }
    }
}

/// Read the downloaded file, decode it straight to 56x56 and store it.
fn finish(i: usize) {
    unsafe {
        let h = match k::open(TMP) {
            Some(h) => h,
            None => {
                fail(i);
                return;
            }
        };
        let mut n = 0usize;
        let base = core::ptr::addr_of_mut!(DL) as *mut u8;
        while n < DL_MAX {
            let buf = core::slice::from_raw_parts_mut(base.add(n), DL_MAX - n);
            let got = k::read_file(h, n, buf);
            if got == 0 {
                break;
            }
            n += got;
        }
        k::close(h);
        let mut ok = false;
        if n > 64 {
            let store = &mut *core::ptr::addr_of_mut!(STORE);
            let pix_base = core::ptr::addr_of_mut!(PIX) as *mut u32;
            let off = (i % SLOTS) * PX_PER;
            let pix = core::slice::from_raw_parts_mut(pix_base.add(off), PX_PER);
            let src = core::slice::from_raw_parts(base, n);
            ok = image::decode_downsampled(src, store, pix, TW, TH);
        }
        k::unlink(TMP);
        if ok {
            let s = i % SLOTS;
            KEY[s] = (i as u32) + 1;
            READY[s] = true;
        } else {
            fail(i);
        }
    }
}