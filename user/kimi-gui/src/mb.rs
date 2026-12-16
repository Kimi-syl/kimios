//! MiniBrowser integration: a second, guest-side page renderer.
//!
//! The in-process engine (`crate::web`) is ours and lives in this address
//! space. This module drives a *separate* renderer that runs as a guest ELF
//! inside the KimiOS Alpine sysroot: `kimi-mb`, a static build of the
//! MiniBrowser core (html5ever + taffy + tiny-skia). The shell feeds it the
//! HTML that `apps::Browser` already fetched and gets back a ready-to-blit
//! RGBA frame plus the rectangles of every link.
//!
//! Why two engines: ours already fetches external stylesheets, images and
//! scripts and speaks our JS subset, but its layout coverage is still growing
//! (no grid yet, partial tables). MiniBrowser has a real cascade and layout but
//! no network of its own. The shell owns the network and the chrome, so it can
//! hand a page to whichever renderer suits it and keep the other as fallback.
//!
//! ## Contract with the guest binary
//!
//! ```text
//! kimi-mb --html <in.html> --out <out.rgba> --size 480x546 \
//!         --scroll <px> [--links <out.json>]
//! ```
//!
//! * `--out` is exactly `width * height * 4` bytes of RGBA8, row-major.
//! * `--links` is a JSON array of `{"x":i,"y":i,"w":i,"h":i,"href":"s"}` in
//!   viewport coordinates.
//! * stdout carries one line: `kimi-mb ok 480x546 links=<n> page=<px>` where
//!   `page` is the full document height in CSS pixels.
//! * Exit status 0 on success, non-zero on a bad argument or a load failure.
//!
//! ## Memory
//!
//! `FB` is one frame at 480x546 (1,048,320 B) and `LINKS` holds 64 records of
//! 176 B (~11 KiB). Nothing here allocates; the guest binary does its own
//! allocation in its own address space.
//!
//! ## Failure policy
//!
//! Every entry point reports `false` when the binary is missing or the render
//! failed, and the caller falls back to the in-process engine. Nothing panics,
//! and no partially written frame is ever blitted: `FRAME_OK` is only set after
//! the whole RGBA file has been read back.

use libkimi as k;

/// Viewport the shell hands the guest renderer: the page area between the
/// address pill and the bottom bar (`apps::WEB_X0..WEB_X1`, `WEB_Y0..WEB_Y1`).
pub const VIEW_W: usize = 480;
pub const VIEW_H: usize = 546;

/// Where the shell writes the page for the guest and reads the frame back.
pub const OUT_RGBA: &str = "/disk/web/mb.rgba";
pub const OUT_LINKS: &str = "/disk/web/mb.links.json";

/// Guest binary names, installed under `<sysroot>/usr/bin/`. Both ship in one
/// APK asset (`assets/kimi-mb.tar.gz`) and `Toolbox.ensureGuest` unpacks them
/// with mode 0755 on first launch; the shell tries each name because the APK
/// is installed on several ABIs and the wrong architecture simply fails to
/// run instead of crashing anything. The binaries are *not* linked into the
/// shell: they are 4 MB each and would sit in .rodata for every install.
const BINS: [(&str, &str); 2] = [
    ("kimi-mb-x86_64", "/disk/alpine/root/usr/bin/kimi-mb-x86_64"),
    ("kimi-mb-aarch64", "/disk/alpine/root/usr/bin/kimi-mb-aarch64"),
];

/// Cap on the JSON read back for links. Real pages have hundreds of anchors;
/// 64 of them are enough for a phone-sized viewport and the buffer stays small.
const LINK_MAX: usize = 64;
const JSON_MAX: usize = 24 * 1024;

/// One tappable link rectangle, in viewport coordinates.
#[derive(Clone, Copy)]
pub struct Link {
    pub x: i16,
    pub y: i16,
    pub w: i16,
    pub h: i16,
    href: [u8; 160],
    href_len: u8,
}

impl Link {
    const EMPTY: Link = Link {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        href: [0; 160],
        href_len: 0,
    };

    pub fn target(&self) -> &str {
        // SAFETY: `href` is only ever written from ASCII bytes in `parse_links`.
        core::str::from_utf8(unsafe { &self.href[..self.href_len as usize] }).unwrap_or("")
    }

    pub fn contains(&self, x: i64, y: i64) -> bool {
        x >= self.x as i64
            && x < self.x as i64 + self.w as i64
            && y >= self.y as i64
            && y < self.y as i64 + self.h as i64
    }
}

pub static mut FB: [u8; VIEW_W * VIEW_H * 4] = [0; VIEW_W * VIEW_H * 4];
pub static mut LINKS: [Link; LINK_MAX] = [Link::EMPTY; LINK_MAX];
pub static mut LINK_COUNT: usize = 0;
/// Full document height in CSS pixels, as reported by the guest.
pub static mut PAGE_H: i64 = 0;
/// Scroll offset the current frame was rendered at.
pub static mut SCROLL: i64 = 0;
pub static mut FRAME_OK: bool = false;

fn push(out: &mut [u8], at: usize, text: &str) -> usize {
    let bytes = text.as_bytes();
    let n = (out.len() - at).min(bytes.len());
    out[at..at + n].copy_from_slice(&bytes[..n]);
    at + n
}

fn push_int(out: &mut [u8], at: usize, mut value: i64) -> usize {
    let mut digits = [0u8; 20];
    let mut n = 0;
    let negative = value < 0;
    if negative {
        value = -value;
    }
    loop {
        digits[n] = b'0' + (value % 10) as u8;
        n += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    let mut at = at;
    if negative {
        if at < out.len() {
            out[at] = b'-';
            at += 1;
        }
    }
    while n > 0 {
        n -= 1;
        if at < out.len() {
            out[at] = digits[n];
            at += 1;
        }
    }
    at
}

/// Build the argv string for one render. Returns the length written.
fn build_args(out: &mut [u8], page: &str, scroll: i64) -> usize {
    let mut at = 0;
    at = push(out, at, "--html ");
    at = push(out, at, page);
    at = push(out, at, " --out ");
    at = push(out, at, OUT_RGBA);
    at = push(out, at, " --size 480x546 --scroll ");
    at = push_int(out, at, scroll);
    at = push(out, at, " --links ");
    push(out, at, OUT_LINKS)
}

/// Run the guest renderer on `page` at `scroll`. On success the frame and the
/// link table are loaded, `PAGE_H`/`SCROLL`/`FRAME_OK` are updated, and `true`
/// is returned. Any failure leaves the previous frame intact.
pub fn render(page: &str, scroll: i64) -> bool {
    if k::stat(page).is_none() {
        return false;
    }
    let mut args = [0u8; 320];
    let n = build_args(&mut args, page, scroll);
    let args = core::str::from_utf8(&args[..n]).unwrap_or("");
    let mut stdout = [0u8; 256];
    let mut ran = false;
    for (bin, path) in BINS {
        if k::stat(path).is_none() {
            continue;
        }
        if let Some((code, got)) = k::linux_run(bin, args, &mut stdout) {
            if code == 0 && got > 0 {
                parse_stdout(&stdout[..got]);
                ran = true;
            }
            // A non-zero exit means the binary ran and refused the page; the
            // other architecture cannot be involved, so stop here.
            if code != 0 {
                return false;
            }
            break;
        }
    }
    if !ran {
        return false;
    }
    if !load_frame() {
        return false;
    }
    unsafe {
        FRAME_OK = true;
        SCROLL = scroll;
    }
    load_links();
    true
}

/// Parse `kimi-mb ok 480x546 links=12 page=3200`.
fn parse_stdout(line: &[u8]) {
    let Ok(text) = core::str::from_utf8(line) else {
        return;
    };
    if let Some(pos) = text.find("page=") {
        let mut value: i64 = 0;
        let mut any = false;
        for byte in text.as_bytes()[pos + 5..].iter().copied() {
            if byte.is_ascii_digit() {
                value = value * 10 + (byte - b'0') as i64;
                any = true;
            } else {
                break;
            }
        }
        if any {
            unsafe { PAGE_H = value };
        }
    }
}

/// Read the rendered frame back into `FB`.
fn load_frame() -> bool {
    let Some(handle) = k::open(OUT_RGBA) else {
        return false;
    };
    let scale = k::stat(OUT_RGBA).map(|(size, _)| size).unwrap_or(0) as usize;
    let mut ok = false;
    if scale == VIEW_W * VIEW_H * 4 {
        // SAFETY: FB is a fixed array large enough for one frame; the loop
        // below only touches offsets inside it.
        let fb = unsafe { &mut *core::ptr::addr_of_mut!(FB) };
        let mut offset = 0;
        while offset < fb.len() {
            let got = k::read_file(handle, offset, &mut fb[offset..]);
            if got == 0 {
                break;
            }
            offset += got;
        }
        ok = offset == fb.len();
    }
    k::close(handle);
    ok
}

/// Read the link rectangles. A missing or malformed file simply leaves zero
/// links: the page still paints, it just has no tappable areas.
fn load_links() {
    unsafe {
        LINK_COUNT = 0;
    }
    let Some(handle) = k::open(OUT_LINKS) else {
        return;
    };
    let mut json = [0u8; JSON_MAX];
    let mut got = 0;
    while got < json.len() {
        let n = k::read_file(handle, got, &mut json[got..]);
        if n == 0 {
            break;
        }
        got += n;
    }
    k::close(handle);
    let count = parse_links(&json[..got]);
    unsafe {
        LINK_COUNT = count;
    }
}

/// Parse the link array. Deliberately tiny: the guest emits a machine-written
/// JSON array of flat objects, so this scans for `"href"` and the four numbers
/// that precede it, and skips anything it does not recognise.
fn parse_links(json: &[u8]) -> usize {
    let mut count = 0;
    let mut at = 0;
    while at < json.len() && count < LINK_MAX {
        // Find the start of an object.
        match json[at..].iter().position(|b| *b == b'{') {
            Some(rel) => at += rel + 1,
            None => break,
        }
        let mut link = Link::EMPTY;
        let mut have = [false; 4];
        let end = json[at..]
            .iter()
            .position(|b| *b == b'}')
            .map(|rel| at + rel)
            .unwrap_or(json.len());
        let object = &json[at..end];
        let mut cursor = 0;
        while let Some(rel) = object[cursor..].iter().position(|b| *b == b'"') {
            let key_at = cursor + rel + 1;
            let Some(key_end) = object[key_at..].iter().position(|b| *b == b'"') else {
                break;
            };
            let key = &object[key_at..key_at + key_end];
            let after = key_at + key_end + 1;
            let Some(colon) = object[after..].iter().position(|b| *b == b':') else {
                break;
            };
            let value_at = after + colon + 1;
            if key == b"href" {
                if let Some(len) = read_string(&object[value_at..], &mut link.href) {
                    link.href_len = len as u8;
                }
            } else {
                let value = read_int(&object[value_at..]);
                match key {
                    b"x" => {
                        link.x = value as i16;
                        have[0] = true;
                    }
                    b"y" => {
                        link.y = value as i16;
                        have[1] = true;
                    }
                    b"w" => {
                        link.w = value as i16;
                        have[2] = true;
                    }
                    b"h" => {
                        link.h = value as i16;
                        have[3] = true;
                    }
                    _ => {}
                }
            }
            cursor = value_at;
        }
        if have.iter().all(|v| *v) && link.w > 0 && link.h > 0 && link.href_len > 0 {
            // SAFETY: `count < LINK_MAX` is the loop condition.
            unsafe {
                (*core::ptr::addr_of_mut!(LINKS))[count] = link;
            }
            count += 1;
        }
        at = end.saturating_add(1);
        if end >= json.len() {
            break;
        }
    }
    count
}

/// Read a JSON integer, tolerating surrounding whitespace and a minus sign.
fn read_int(bytes: &[u8]) -> i64 {
    let mut at = 0;
    while at < bytes.len() && (bytes[at] as char).is_ascii_whitespace() {
        at += 1;
    }
    let mut negative = false;
    if at < bytes.len() && bytes[at] == b'-' {
        negative = true;
        at += 1;
    }
    let mut value = 0i64;
    while at < bytes.len() && bytes[at].is_ascii_digit() {
        value = value.saturating_mul(10).saturating_add((bytes[at] - b'0') as i64);
        at += 1;
    }
    if negative {
        -value
    } else {
        value
    }
}

/// Copy a JSON string body into `out`, handling the two escapes an href can
/// realistically contain (`\"` and `\\`). Returns the byte count, or None when
/// the string is unterminated.
fn read_string(bytes: &[u8], out: &mut [u8; 160]) -> Option<usize> {
    let mut at = 0;
    while at < bytes.len() && (bytes[at] as char).is_ascii_whitespace() {
        at += 1;
    }
    if at >= bytes.len() || bytes[at] != b'"' {
        return None;
    }
    at += 1;
    let mut n = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte == b'"' {
            return Some(n);
        }
        let byte = if byte == b'\\' && at + 1 < bytes.len() {
            at += 1;
            bytes[at]
        } else {
            byte
        };
        if n < out.len() {
            out[n] = byte;
            n += 1;
        }
        at += 1;
    }
    None
}

/// Link under a viewport point, if any. Later rectangles win, which matches how
/// the painter stacks inline links.
pub fn hit(x: i64, y: i64) -> Option<&'static str> {
    unsafe {
        if !FRAME_OK {
            return None;
        }
        let mut found: Option<&'static str> = None;
        for index in 0..LINK_COUNT {
            let link: &'static Link = &(*core::ptr::addr_of!(LINKS))[index];
            if link.contains(x, y) {
                found = Some(link.target());
            }
        }
        found
    }
}

/// Maximum scroll offset of the current frame (0 when the page fits).
pub fn max_scroll() -> i64 {
    unsafe {
        if !FRAME_OK {
            return 0;
        }
        (PAGE_H - VIEW_H as i64).max(0)
    }
}

/// Forget the current frame; the caller will fall back to the in-process engine
/// until the next successful render.
pub fn reset() {
    unsafe {
        FRAME_OK = false;
        LINK_COUNT = 0;
        PAGE_H = 0;
        SCROLL = 0;
    }
}

/// Whether a usable frame is currently loaded.
pub fn ready() -> bool {
    unsafe { FRAME_OK }
}

/// The frame buffer for blitting.
pub fn frame() -> &'static [u8] {
    unsafe { &*core::ptr::addr_of!(FB) }
}

/// Cheap existence probe used by the UI to decide whether to offer the guest
/// renderer at all.
pub fn installed() -> bool {
    BINS.iter().any(|(_, path)| k::stat(path).is_some())
}

/// Read back the scroll offset the live frame was rendered at.
pub fn scroll() -> i64 {
    unsafe { SCROLL }
}

/// Copy `s` into `out` at `at`, never past the end, and return the new length.
fn put(out: &mut [u8; 512], at: usize, s: &str) -> usize {
    let room = out.len() - at;
    let n = s.len().min(room);
    out[at..at + n].copy_from_slice(&s.as_bytes()[..n]);
    at + n
}

/// Resolve `href` against the page URL `base` into `out`.
///
/// The guest frame has no idea what it was loaded from, so a relative link is
/// resolved here before navigating. Bare fragments and non-navigable schemes
/// return 0: following `#top` as a URL would reload the page and lose the
/// reader's scroll position.
pub fn resolve(base: &str, href: &str, out: &mut [u8; 512]) -> usize {
    let h = href.trim();
    if h.is_empty()
        || h.starts_with('#')
        || h.starts_with("javascript:")
        || h.starts_with("mailto:")
        || h.starts_with("data:")
    {
        return 0;
    }
    // Drop a fragment: the guest cannot jump to anchors, and keeping it would
    // make two different scroll positions share one URL.
    let h = match h.find('#') {
        Some(at) => &h[..at],
        None => h,
    };
    if h.is_empty() {
        return 0;
    }
    if h.starts_with("http://") || h.starts_with("https://") {
        return put(out, 0, h);
    }
    if h.starts_with("//") {
        // Protocol-relative: keep the slashes, just borrow the scheme.
        let n = put(out, 0, "https:");
        return put(out, n, h);
    }
    // Scheme and authority of the page, e.g. `https://news.ycombinator.com`.
    let (scheme, authority_end) = if let Some(rest) = base.strip_prefix("http://") {
        ("http://", 7 + rest.find('/').unwrap_or(rest.len()))
    } else if let Some(rest) = base.strip_prefix("https://") {
        ("https://", 8 + rest.find('/').unwrap_or(rest.len()))
    } else {
        return 0;
    };
    if h.starts_with('/') {
        let n = put(out, 0, scheme);
        let n = put(out, n, &base[scheme.len()..authority_end]);
        return put(out, n, h);
    }
    // Directory of the page: everything up to the last slash after the host.
    let page = &base[..base.find('#').unwrap_or(base.len())];
    let page = &page[..page.find('?').unwrap_or(page.len())];
    let mut dir_end = page.len();
    if let Some(at) = page.rfind('/') {
        if at >= authority_end {
            dir_end = at + 1;
        }
    }
    let mut rest = h;
    loop {
        if let Some(r) = rest.strip_prefix("./") {
            rest = r;
            continue;
        }
        if let Some(r) = rest.strip_prefix("../") {
            rest = r;
            // Climb one level, never above the host root.
            let floor = page.len().min(authority_end + 1);
            let end = dir_end.saturating_sub(1).max(floor);
            dir_end = match page[..end].rfind('/') {
                Some(at) => (at + 1).max(floor),
                None => floor,
            };
            continue;
        }
        break;
    }
    let mut n = put(out, 0, &page[..dir_end]);
    // A page URL with no path needs the separator before the relative part.
    if dir_end == page.len() && !page.ends_with('/') {
        n = put(out, n, "/");
    }
    put(out, n, rest)
}

