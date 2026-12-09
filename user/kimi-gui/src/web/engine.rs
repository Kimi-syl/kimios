//! Browser engine: page state, navigation, resource loading and rendering.
//!
//! This is the glue above the four pipeline stages. It owns one page's arenas
//! (as a single large static so the allocator-free userland can hold it),
//! fetches documents and images, re-runs the pipeline when the viewport
//! changes, and answers hit-tests for links and form controls.
//!
//! Implemented by the Lead.

use super::{
    cookies, css, html, image, js, layout, paint, Dom, FragKind, FragList, ImageStore, Rect, Sheet,
    Str, Style, Styles, Tag, Viewport, IMG_HIDDEN, NIL,
};
use crate::draw::Screen;
use libkimi as k;

/// Document height cap so a pathological page cannot make scrolling absurd.
pub const MAX_DOC_HEIGHT: i32 = 200_000;

/// CSS layout width used when a page has no `<meta name="viewport">`.
/// Real mobile browsers fall back to a 980 CSS px layout viewport and scale
/// the result down to the screen, which is what makes desktop pages usable.
pub const DEFAULT_LAYOUT_W: i64 = 980;
/// CSS viewport width a `width=device-width` page is laid out at on a 480 px
/// screen. Real mobile engines land at 320-350 CSS px (their default viewport
/// is narrower than the physical screen so text is readable), so 340 here.
pub const DEFAULT_MOBILE_W: i64 = 340;
/// Zoom limits honoured by [`Engine::set_zoom`], in per mille (33% - 300%).
pub const MIN_ZOOM: i64 = 330;
pub const MAX_ZOOM: i64 = 3000;
/// Smallest / largest layout viewport accepted from a `width=` value. The
/// lower bound is 160 so a 300% zoom (480 / 3) still has a consistent layout
/// width instead of being clamped away from the paint scale.
const MIN_LAYOUT_W: i64 = 160;
const MAX_LAYOUT_W: i64 = 4096;

/// `<select>` menu rows handled per open menu (matches `Engine::sel_opts`).
pub const MAX_SEL_OPTS: usize = 12;
/// Row height of the `<select>` menu, in CSS px (matches paint's field font).
pub const SEL_ROW_H: i32 = 16;
/// Placeholder strings paired per document (matches `Engine::ph`).
pub const MAX_PH: usize = 16;

pub struct Engine {
    pub dom: Dom,
    pub sheet: Sheet,
    pub styles: Styles,
    pub frags: FragList,
    pub images: ImageStore,
    pub vp: Viewport,
    /// CSS width the document is laid out at: `content.w` when the page
    /// declares `width=device-width`, the declared width when it names one,
    /// otherwise [`DEFAULT_LAYOUT_W`] (mobile-browser behaviour).
    pub layout_w: i64,
    /// Per-mille scale applied when painting `layout_w`-wide output into the
    /// content rect (1000 = 1:1). 0 is never stored.
    pub zoom: i64,
    /// True while the page is "zoomed out to fit": the whole design width is
    /// visible at once, so the layout viewport is taller than the window and a
    /// tap zooms to 100%. Desktop pages start this way.
    pub full_screen: bool,
    /// Two-finger gesture state (see [`Engine::pinch_begin`]).
    pinch_active: bool,
    /// Finger distance when the pinch started, in window px (0 = no pinch).
    pinch_dist0: i32,
    /// Zoom when the pinch started, in per mille.
    pinch_zoom0: i64,
    /// Window point held still by the pinch (CSS px inside the content rect).
    pinch_x: i32,
    pinch_y: i32,
    /// Layout-space point under [`Engine::pinch_x`]/`pinch_y` at pinch start.
    pinch_cx: i32,
    pinch_cy: i32,
    /// True when the current zoom came from a pinch, so pinching back to 33%
    /// can return to the full-screen presentation.
    pinch_dynamic: bool,
    /// Viewport meta width handling: 0 = absent, 1 = `device-width`,
    /// 2 = explicit CSS px in `vp_w`.
    vp_kind: u8,
    /// Explicit viewport width in CSS px (`vp_kind == 2`).
    vp_w: i32,
    /// `initial-scale` in per mille, 0 when the page does not declare one.
    vp_scale: i32,
    /// Per-mille zoom pinned by [`Engine::set_zoom`], 0 while automatic.
    zoom_override: i32,
    /// Current document URL (for resolving relative links/images).
    pub url: [u8; 512],
    pub url_len: usize,
    /// Directory part of `url`, used to resolve relative references.
    pub base: [u8; 512],
    pub base_len: usize,
    pub title: [u8; 128],
    pub title_len: usize,
    pub ok: bool,
    /// Human readable state shown in the browser's address bar.
    pub status: [u8; 96],
    pub status_len: usize,
    /// Counters for the host harness (image pipeline diagnostics).
    pub dbg: [u32; 8],
    /// Resolved paths of the first few images that failed to load or decode,
    /// |-separated, for /disk/tmp/web_dbg.txt. Device-only diagnosis:
    /// the host harness reports counts, but "which picture" needs the path.
    pub dbg_fail: [u8; 192],
    pub dbg_fail_len: usize,
    /// Form control that owns the keyboard, `NIL` when nothing is focused.
    pub focus: u16,
    /// Node currently pressed by the pointer (`:active`), `NIL` when up.
    pub active: u16,
    /// Byte offset of the caret inside the focused control's value.
    pub caret: u16,
    /// Node of the `<select>` whose menu is open, `NIL` when closed.
    pub select: u16,
    /// Option nodes of the open menu, in display order (capped).
    pub sel_opts: [u16; MAX_SEL_OPTS],
    pub sel_n: u8,
    /// Highlighted row of the open menu (index into `sel_opts`).
    pub sel_sel: u8,
    /// Menu box in document coordinates and its row height.
    pub sel_rect: Rect,
    /// Placeholder text per control node, paired out of the raw HTML by
    /// `capture_placeholders` (a stopgap until `Node` stores `placeholder`).
    pub ph: [(u16, Str); MAX_PH],
    pub ph_count: u8,
}

fn js_print(prefix: &[u8], msg: &[u8]) {
    let mut buf = [0u8; 256];
    let mut n = 0usize;
    let k1 = prefix.len().min(buf.len());
    buf[..k1].copy_from_slice(&prefix[..k1]);
    n += k1;
    let k2 = msg.len().min(buf.len().saturating_sub(n));
    buf[n..n + k2].copy_from_slice(&msg[..k2]);
    n += k2;
    match core::str::from_utf8(&buf[..n]) {
        Ok(s) => k::print(s),
        Err(_) => k::print("js: (non-utf8 message)"),
    }
}

fn js_log_error(code: u8) {
    let name = js::eval::JErr::new(code).kind_name();
    js_print(b"js: error ", name.as_bytes());
}

/// Trim ASCII whitespace from both ends of a MIME-type slice.
fn trim_type(mut t: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = t.split_first() {
        if b.is_ascii_whitespace() {
            t = rest;
        } else {
            break;
        }
    }
    while let Some((&b, rest)) = t.split_last() {
        if b.is_ascii_whitespace() {
            t = rest;
        } else {
            break;
        }
    }
    t
}

/// True when a `<script>` element carries JavaScript. JSON payloads,
/// `text/template`, `text/handlebars` and `importmap` blocks are data, not
/// code: running them would only produce a syntax error in the log.
fn script_is_js(dom: &Dom, node: u16) -> bool {
    let n = dom.node(node);
    if n.kind.is_empty() {
        return true;
    }
    let raw = dom.bytes(n.kind);
    // Drop MIME parameters such as "; charset=utf-8".
    let t = match raw.iter().position(|&b| b == b';') {
        Some(p) => &raw[..p],
        None => raw,
    };
    let t = trim_type(t);
    if t.is_empty()
        || t.eq_ignore_ascii_case(b"js")
        || t.eq_ignore_ascii_case(b"module")
        || t.eq_ignore_ascii_case(b"text/javascript")
        || t.eq_ignore_ascii_case(b"application/javascript")
        || t.eq_ignore_ascii_case(b"application/x-javascript")
        || t.eq_ignore_ascii_case(b"text/ecmascript")
        || t.eq_ignore_ascii_case(b"application/ecmascript")
        || t.eq_ignore_ascii_case(b"text/jscript")
    {
        return true;
    }
    false
}

/// True when a trimmed byte run equals `want` (used for `type="module"`, which
/// this engine does not execute: there is no module loader).
fn bytes_eq_trimmed(bytes: &[u8], want: &[u8]) -> bool {
    let mut a = 0usize;
    let mut b = bytes.len();
    while a < b && (bytes[a] as char).is_ascii_whitespace() {
        a += 1;
    }
    while b > a && (bytes[b - 1] as char).is_ascii_whitespace() {
        b -= 1;
    }
    bytes[a..b].eq_ignore_ascii_case(want)
}

/// `document.write` sink: fragments parsed by the HTML parser are appended to
/// the body, so a page that builds its content in JS renders normally.
struct JsIo<'a> {
    dom: &'a mut Dom,
    parent: u16,
}

impl<'a> js::Io for JsIo<'a> {
    fn write(&mut self, bytes: &[u8]) {
        html::parse_fragment(self.dom, self.parent, bytes);
    }

    fn log(&mut self, level: u8, msg: &[u8]) {
        let prefix: &[u8] = match level {
            1 => b"js: warning: ",
            2 => b"js: error: ",
            _ => b"js: ",
        };
        js_print(prefix, msg);
    }

    /// The live document, so `document.getElementById` and friends can read
    /// and mutate the tree the painter will lay out.
    fn dom(&mut self) -> Option<&mut Dom> {
        Some(self.dom)
    }
}

impl Engine {
    pub const EMPTY: Engine = Engine {
        dom: Dom::EMPTY,
        sheet: Sheet::EMPTY,
        styles: Styles::EMPTY,
        frags: FragList::EMPTY,
        images: ImageStore::EMPTY,
        // All zero on purpose: a non-zero initializer anywhere in this struct
        // moves the whole image arena into .data, so the APK grows by its
        // compressed size. engine() fills these four in on first use.
        vp: Viewport {
            width: 0,
            height: 0,
            scroll_y: 0,
        },
        layout_w: 0,
        zoom: 0,
        full_screen: false,
        pinch_active: false,
        pinch_dist0: 0,
        pinch_zoom0: 0,
        pinch_x: 0,
        pinch_y: 0,
        pinch_cx: 0,
        pinch_cy: 0,
        pinch_dynamic: false,
        vp_kind: 0,
        vp_w: 0,
        vp_scale: 0,
        zoom_override: 0,
        url: [0u8; 512],
        url_len: 0,
        base: [0u8; 512],
        base_len: 0,
        title: [0u8; 128],
        title_len: 0,
        ok: false,
        status: [0u8; 96],
        status_len: 0,
        dbg: [0; 8],
        dbg_fail: [0; 192],
        dbg_fail_len: 0,
        focus: NIL,
        active: NIL,
        caret: 0,
        select: NIL,
        sel_opts: [NIL; MAX_SEL_OPTS],
        sel_n: 0,
        sel_sel: 0,
        sel_rect: Rect::ZERO,
        ph: [(NIL, Str::EMPTY); MAX_PH],
        ph_count: 0,
    };

    /// Run HTML, CSS and layout for the current viewport.
    pub fn load_html(&mut self, bytes: &[u8], url: &str, width: i32, height: i32) {
        self.vp.width = if width > 0 { width } else { 480 };
        self.vp.height = if height > 0 { height } else { 620 };
        self.vp.scroll_y = 0;
        self.set_url(url);
        self.images.clear();
        // The image maps and the gradient cache hold indices into the arena
        // that clear() just rewound; keeping them would hand the next document
        // stale keys that point at another page's pixels.
        imap_reset();
        bmap_reset();
        ggrad_reset();
        self.sheet.clear();
        self.ok = html::parse(&mut self.dom, bytes);
        // Inline scripts run before anything reads the DOM, so a page that
        // builds its body with `document.write` is complete before the
        // cascade and layout see it.
        self.run_scripts();
        self.focus = NIL;
        self.caret = 0;
        self.close_select();
        // Stopgap for the missing `Node.placeholder`: pair the raw markup's
        // `placeholder` attributes with the parsed controls in document order.
        self.active = NIL;
        self.publish_state();
        self.capture_placeholders(bytes);
        self.capture_option_labels();
        // Splice `@import` rules into the <style> text before the cascade reads
        // it; without this every page that keeps its sheet in an import renders
        // half-unstyled.
        self.expand_inline_imports();
        css::collect(&self.dom, &mut self.sheet);
        // External stylesheets are what make modern pages look like
        // themselves; they are downloaded while the page is already visible.
        self.queue_stylesheets();
        // Desktop pages lay out at a wider virtual viewport (980 CSS px by
        // default) and are scaled down to the screen, like mobile browsers do.
        self.apply_viewport(bytes);
        // Resolve vw/vh/vmin/vmax and the @media conditions against the layout
        // viewport, so a resize flips mobile/desktop blocks.
        let lw = self.layout_w as i32;
        let lh = self.layout_h();
        css::compute_window(&self.dom, &self.sheet, &mut self.styles, lw, lh);
        // Measurement must pick faces at the device size the painter uses.
        layout::set_measure_zoom(self.measure_zoom());
        layout::build(
            &self.dom,
            &self.styles,
            &self.images,
            lw,
            lh,
            &mut self.frags,
        );
        // Same decoration pass as a re-layout: a page whose only stylesheet is
        // inline never sees `recompute` again, so without this its background
        // images and gradients would stay unstyled forever.
        imap_apply(&mut self.frags);
        bmap_apply(&mut self.frags);
        self.scale_frags();
        // Rasterise gradients in device pixels: a ramp stretched from the CSS
        // box would repeat rows at a non-unit zoom and band visibly.
        apply_bg_grads(&mut self.frags, &self.dom, &self.styles, &mut self.images);
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        let t = css::title_of(&self.dom);
        let tb = self.dom.text.bytes(t);
        let n = tb.len().min(self.title.len());
        self.title[..n].copy_from_slice(&tb[..n]);
        self.title_len = n;
    }

    /// Execute the page's scripts in document order. External `src` scripts are
    /// resolved against the page URL; a local target is read immediately, a
    /// remote one is downloaded through the engine's single fetch slot and the
    /// order continues from `step_styles` on later frames. One script is
    /// buffered at a time (`SCRIPT_BUF_LEN`), at most `MAX_EXT_SCRIPTS` are
    /// queued, a failing script logs one line and counts as done, and
    /// `type="module"` is skipped with one line because this engine has no
    /// module loader.
    fn run_scripts(&mut self) {
        let body = self.dom.find(self.dom.root, Tag::Body);
        if body == NIL {
            return;
        }
        // A new document starts a new script order, and the first script that
        // runs clears the JS arenas left over from the previous page.
        // SAFETY: the script-order statics are single-threaded engine state.
        unsafe {
            STEP_N = 0;
            STEP_POS = 0;
            RQ_N = 0;
            SCRIPT_OWNS_FETCH = false;
            SCRIPT_LEN = 0;
            SCRIPT_FRESH = true;
            SCRIPT_RAN = false;
            let mut r = 0usize;
            while r < MAX_EXT_SCRIPTS {
                RQ_STATE[r] = RQ_IDLE;
                r += 1;
            }
        }
        const MAX_SCRIPTS: usize = 64;
        let mut ids = [NIL; MAX_SCRIPTS];
        let mut n = 0usize;
        let count = self.dom.count;
        let mut i = 0usize;
        while i < count && n < MAX_SCRIPTS {
            if self.dom.nodes[i].tag == Tag::Script {
                ids[n] = i as u16;
                n += 1;
            }
            i += 1;
        }
        let mut s = 0usize;
        let mut deferred = false;
        let mut dropped_src = false;
        let mut module_logged = false;
        // Expose the page URL to `location` before any script runs.
        let ul = self.url_len.min(self.url.len());
        js::platform::set_page_url(&self.url[..ul]);
        while s < n {
            let id = ids[s];
            s += 1;
            if !script_is_js(&self.dom, id) {
                continue;
            }
            let kind = self.dom.nodes[id as usize].kind;
            if bytes_eq_trimmed(self.dom.text.bytes(kind), b"module") {
                if !module_logged {
                    k::print("js: module scripts are not supported");
                    module_logged = true;
                }
                continue;
            }
            // An external script enters the ordered queue: fetching it must not
            // hold up the UI, and everything after it has to wait for it.
            if !self.dom.nodes[id as usize].src.is_empty() {
                let req = unsafe { RQ_N };
                if req >= MAX_EXT_SCRIPTS {
                    if !dropped_src {
                        k::print("js: error script limit reached");
                        dropped_src = true;
                    }
                    continue;
                }
                // SAFETY: single-threaded script-order table.
                unsafe {
                    RQ_N = req + 1;
                }
                self.push_step(id, req as u8);
                deferred = true;
                continue;
            }
            if deferred {
                // Inline script behind an external one: same queue, so the
                // order the author wrote is the order that runs.
                self.push_step(id, 0xFF);
                continue;
            }
            let child = self.dom.nodes[id as usize].first;
            if child == NIL || (child as usize) >= self.dom.count {
                continue;
            }
            let txt = self.dom.nodes[child as usize].text;
            // The arena is a fixed static, so the slice stays valid while the
            // interpreter (and its document writes) run.
            self.run_script_text(txt, body);
        }
        // The finalising step fires DOMContentLoaded and compiles inline
        // handlers only after every queued script has run.
        self.push_step(NIL, 0xFF);
        self.pump_scripts();
    }

    /// Append one entry to the page's script order.
    fn push_step(&mut self, node: u16, req: u8) {
        let at = unsafe { STEP_N };
        if at >= SCRIPT_STEP_MAX {
            return;
        }
        // SAFETY: single-threaded script-order table.
        unsafe {
            let steps = &mut *core::ptr::addr_of_mut!(STEPS);
            steps[at] = ScriptStep { node, req };
            STEP_N = at + 1;
        }
    }

    /// Run one inline script body (by its text-arena reference) and log its
    /// outcome. Loading happens first so the arena borrow ends before the
    /// interpreter needs `&mut self`.
    fn run_script_text(&mut self, txt: Str, body: u16) {
        {
            let bytes = self.dom.text.bytes(txt);
            if bytes.is_empty() {
                return;
            }
            js::load_source(bytes);
        }
        self.run_loaded_script(body);
    }

    /// Run one external script body (already copied into the static script
    /// buffer) and log its outcome.
    fn run_script_slice(&mut self, bytes: &[u8], body: u16) {
        if bytes.is_empty() {
            return;
        }
        js::load_source(bytes);
        self.run_loaded_script(body);
    }

    /// Execute the source most recently handed to `js::load_source`.
    /// `SCRIPT_FRESH` is consumed by the first script of a page so arenas from
    /// the previous page are cleared.
    fn run_loaded_script(&mut self, body: u16) {
        // SAFETY: single-threaded engine state.
        let fresh = unsafe {
            SCRIPT_RAN = true;
            let f = SCRIPT_FRESH;
            SCRIPT_FRESH = false;
            f
        };
        let mut io = JsIo {
            dom: &mut self.dom,
            parent: body,
        };
        let r = if fresh {
            js::run(&mut io)
        } else {
            js::run_keep(&mut io)
        };
        if r.budget {
            k::print("js: budget exceeded");
        } else if !r.ok {
            js_log_error(r.err);
        }
    }

    /// Advance the page's script order as far as it can go. Returns true when a
    /// script ran (the document may have changed and needs a relayout).
    ///
    /// Called after parsing and from `step_styles`, which the shell already
    /// polls every frame, so downloads never block the UI.
    /// Prefix of an absolute URL up to its path, so two URLs can be compared by
/// origin. Relative URLs return `None` (they inherit the document's origin).
fn origin_prefix(url: &[u8]) -> Option<&[u8]> {
    let sep = url.windows(3).position(|w| w == b"://")?;
    let rest = &url[sep + 3..];
    let end = rest.iter().position(|&b| b == b'/').unwrap_or(rest.len());
    Some(&url[..sep + 3 + end])
}

/// Advance the `fetch()`/`XMLHttpRequest` queue by one step and run the JS
/// callbacks whose response arrived. Returns true when the document may have
/// changed, so the shell keeps pumping and repaints.
fn pump_net(&mut self) -> bool {
    let mut ran = false;
    if let Some(i) = js::net::fetching() {
        let mut progress = [0u64; 3];
        if !k::fetch_progress(&mut progress) {
            return false;
        }
        match progress[2] {
            2 => {
                let got = read_local(FETCH_TMP, js::net::resp_buf());
                if got == 0 {
                    js::net::fail(i);
                    k::print("js: error fetch failed");
                } else {
                    js::net::complete(i, 200, got);
                }
                ran = true;
            }
            3 => {
                js::net::fail(i);
                k::print("js: error fetch failed");
                ran = true;
            }
            _ => return false,
        }
    } else if !sheet_busy() && !unsafe { SCRIPT_OWNS_FETCH } {
        // The fetch slot is shared with stylesheet and script downloads, so
        // take a new request only when it is free; otherwise try next frame.
        if let Some(i) = js::net::take() {
            let target = js::net::url(i);
            let mut path = [0u8; 512];
            let plen = resolve_url(&self.base[..self.base_len], target, &mut path);
            if plen == 0 {
                js::net::fail(i);
                k::print("js: error fetch failed");
                return true;
            }
            let url = core::str::from_utf8(&path[..plen]).unwrap_or("");
            // Same-origin only: a cross-origin target is rejected, per the
            // round scope (no CORS). Local documents may read the disk.
            let mut cross = false;
            if let (Some(a), Some(b)) = (
                Self::origin_prefix(&self.base[..self.base_len]),
                Self::origin_prefix(&path[..plen]),
            ) {
                cross = !a.eq_ignore_ascii_case(b);
            }
            if cross {
                k::print("js: fetch: cross-origin blocked");
                js::net::fail(i);
                return true;
            }
            if let Some(local) = local_path(url) {
                let got = read_local(local, js::net::resp_buf());
                if got == 0 {
                    js::net::fail(i);
                    k::print("js: error fetch failed");
                } else {
                    js::net::complete(i, 200, got);
                }
                ran = true;
            } else {
                let mut jar = [0u8; 512];
                let jn = cookies::header(url, &mut jar);
                let cookie = core::str::from_utf8(&jar[..jn]).unwrap_or("");
                if !k::fetch_async_ex(url, FETCH_TMP, cookie, HDR_TMP) {
                    js::net::fail(i);
                    k::print("js: error fetch failed");
                    ran = true;
                }
            }
        }
    }
    // Run the callbacks of every request that is ready.
    let body = self.dom.find(self.dom.root, Tag::Body);
    if body != NIL {
        let mut io = JsIo {
            dom: &mut self.dom,
            parent: body,
        };
        if js::pump_jobs(&mut io) {
            ran = true;
        }
    }
    ran
}

    fn pump_scripts(&mut self) -> bool {
        let body = self.dom.find(self.dom.root, Tag::Body);
        if body == NIL {
            return false;
        }
        let mut ran = false;
        loop {
            // SAFETY: single-threaded script-order table.
            let pos = unsafe { STEP_POS };
            let total = unsafe { STEP_N };
            if pos >= total {
                return ran;
            }
            let st = unsafe { (&*core::ptr::addr_of!(STEPS))[pos] };
            if st.req == 0xFF {
                unsafe {
                    STEP_POS = pos + 1;
                }
                if st.node == NIL {
                    self.finalise_scripts(body);
                    ran = true;
                    continue;
                }
                if let Some(txt) = self.inline_script_text(st.node) {
                    self.run_script_text(txt, body);
                    ran = true;
                }
                continue;
            }
            let ri = st.req as usize;
            // SAFETY: `ri` was allocated below MAX_EXT_SCRIPTS.
            let state = unsafe { RQ_STATE[ri] };
            if state == RQ_FAILED {
                unsafe {
                    STEP_POS = pos + 1;
                }
                continue;
            }
            if state == RQ_READY {
                let len = unsafe { SCRIPT_LEN.min(SCRIPT_BUF_LEN) };
                let bytes = unsafe { &(&*core::ptr::addr_of!(SCRIPT_BUF))[..len] };
                self.run_script_slice(bytes, body);
                unsafe {
                    RQ_STATE[ri] = RQ_FAILED;
                    STEP_POS = pos + 1;
                }
                ran = true;
                continue;
            }
            if state == RQ_FETCHING {
                if !unsafe { SCRIPT_OWNS_FETCH } {
                    // A stylesheet download owns the slot; try again later.
                    return ran;
                }
                let mut progress = [0u64; 3];
                if !k::fetch_progress(&mut progress) {
                    return ran;
                }
                match progress[2] {
                    2 => {
                        unsafe {
                            SCRIPT_OWNS_FETCH = false;
                        }
                        let got = {
                            let buf = script_buf();
                            read_local(SCRIPT_TMP, buf)
                        };
                        if got == 0 {
                            unsafe {
                                RQ_STATE[ri] = RQ_FAILED;
                            }
                            k::print("js: error script load failed");
                            continue;
                        }
                        unsafe {
                            SCRIPT_LEN = got.min(SCRIPT_BUF_LEN);
                            RQ_STATE[ri] = RQ_READY;
                        }
                        continue;
                    }
                    3 => {
                        unsafe {
                            RQ_STATE[ri] = RQ_FAILED;
                            SCRIPT_OWNS_FETCH = false;
                        }
                        k::print("js: error script load failed");
                        continue;
                    }
                    _ => return ran,
                }
            }
            // RQ_IDLE: this is the next script to fetch or read.
            if sheet_busy() {
                return ran;
            }
            let node = st.node as usize;
            if node >= self.dom.count {
                unsafe {
                    RQ_STATE[ri] = RQ_FAILED;
                }
                continue;
            }
            let href = self.dom.nodes[node].src;
            let mut path = [0u8; 512];
            let plen = self.resolve(href, &mut path);
            if plen == 0 {
                unsafe {
                    RQ_STATE[ri] = RQ_FAILED;
                }
                k::print("js: error script load failed");
                continue;
            }
            let target = core::str::from_utf8(&path[..plen]).unwrap_or("");
            if let Some(local) = local_path(target) {
                let got = {
                    let buf = script_buf();
                    read_local(local, buf)
                };
                if got > 0 {
                    unsafe {
                        SCRIPT_LEN = got.min(SCRIPT_BUF_LEN);
                        RQ_STATE[ri] = RQ_READY;
                    }
                    continue;
                }
                unsafe {
                    RQ_STATE[ri] = RQ_FAILED;
                }
                k::print("js: error script load failed");
                continue;
            }
            let mut jar = [0u8; 512];
            let jn = cookies::header(target, &mut jar);
            let cookie = core::str::from_utf8(&jar[..jn]).unwrap_or("");
            if k::fetch_async_ex(target, SCRIPT_TMP, cookie, HDR_TMP) {
                unsafe {
                    RQ_STATE[ri] = RQ_FETCHING;
                    SCRIPT_OWNS_FETCH = true;
                }
                return ran;
            }
            unsafe {
                RQ_STATE[ri] = RQ_FAILED;
            }
            k::print("js: error script load failed");
        }
    }

    /// Body of an inline script node, when it has one.
    fn inline_script_text(&self, node: u16) -> Option<Str> {
        if (node as usize) >= self.dom.count {
            return None;
        }
        let child = self.dom.nodes[node as usize].first;
        if child == NIL || (child as usize) >= self.dom.count {
            return None;
        }
        let txt = self.dom.nodes[child as usize].text;
        if self.dom.text.bytes(txt).is_empty() {
            None
        } else {
            Some(txt)
        }
    }

    /// Fire `DOMContentLoaded` and compile inline `onclick` handlers, which is
    /// only safe once every script on the page has run.
    fn finalise_scripts(&mut self, body: u16) {
        {
            let mut io = JsIo {
                dom: &mut self.dom,
                parent: body,
            };
            js::fire_dom_content_loaded(&mut io);
        }
        // No script ran: clear arenas left over from the previous page.
        if !unsafe { SCRIPT_RAN } {
            js::reset();
        }
        let nh = html::handlers().len();
        let mut h = 0usize;
        while h < nh {
            let hd = html::handlers()[h];
            h += 1;
            if hd.node == NIL || (hd.node as usize) >= self.dom.count {
                continue;
            }
            let src = self.dom.text.bytes(hd.src);
            if src.is_empty() {
                continue;
            }
            // Copy out of the arena: the interpreter needs `&mut Dom` while
            // compiling, and handler bodies are small.
            let mut hbuf = [0u8; 1024];
            let hn = src.len().min(hbuf.len());
            hbuf[..hn].copy_from_slice(&src[..hn]);
            let mut hio = JsIo {
                dom: &mut self.dom,
                parent: body,
            };
            if let Some(f) = js::compile_handler(&mut hio, &hbuf[..hn]) {
                js::dom::add_listener(hd.node, js::dom::KIND_CLICK, f);
            }
        }
    }

    /// Run the `click` listeners registered on `node` (bubbling through its
    /// ancestors), then refresh the layout so DOM edits become visible.
    /// Returns true when at least one listener ran.
    pub fn dispatch_click(&mut self, node: u16) -> bool {
        if node == NIL || (node as usize) >= self.dom.count {
            return false;
        }
        let body = self.dom.find(self.dom.root, Tag::Body);
        let parent = if body == NIL { self.dom.root } else { body };
        let fired = {
            let mut io = JsIo {
                dom: &mut self.dom,
                parent,
            };
            js::dispatch(&mut io, node, js::dom::KIND_CLICK)
        };
        if fired {
            self.relayout(self.vp.width, self.vp.height);
        }
        fired
    }

    /// CSS width the document is laid out at (may be wider than the window when
/// the page is a desktop design, in which case `zoom` scales it back down).
    pub fn layout_width(&self) -> i64 {
        self.layout_w
    }

    /// Per-mille scale applied when painting the layout viewport into the
    /// content rect (1000 = 1:1).
    pub fn zoom(&self) -> i64 {
        self.zoom
    }

    /// Pin the paint scale (per mille) and re-run layout at the new viewport.
    /// The browser chrome's zoom buttons call this.
    pub fn set_zoom(&mut self, per_mille: i64) {
        let z = per_mille.clamp(MIN_ZOOM, MAX_ZOOM);
        self.zoom_override = z as i32;
        self.full_screen = false;
        self.pinch_dynamic = false;
        let (w, h) = (self.vp.width, self.vp.height);
        self.relayout(w, h);
    }

    /// Per-mille zoom that shows the page's whole design width ("A+" mode).
    pub fn fit_zoom(&self) -> i64 {
        let design = plan_layout_w(self.vp_kind, self.vp_w, self.vp.width);
        plan_zoom(self.vp_kind, design, self.vp.width, 0, 0)
    }

    /// Tap on the page: toggle between zoom-to-fit and 100%.
    ///
    /// A mobile page's default presentation is already fit (its layout viewport
    /// is the 340 px design width), so the first tap zooms *out* to 100% and the
    /// next one returns to fit. Desktop pages start at fit (below 100%) and the
    /// first tap zooms in.
    pub fn toggle_zoom(&mut self) {
        let fit = self.fit_zoom();
        if self.full_screen || self.zoom == fit {
            self.set_zoom(1000);
        } else {
            // A mobile page's fit *is* its natural presentation, so do not
            // mark it as "full screen": a pinch must zoom from there instead
            // of re-expanding a menu.
            self.full_screen = self.vp_kind != 1;
            self.zoom_override = 0;
            self.pinch_dynamic = false;
            let (w, h) = (self.vp.width, self.vp.height);
            self.relayout(w, h);
        }
    }

    /// Deepest element under a window point (CSS px, relative to the content
    /// rect): the node itself for an element fragment, its parent for a text
    /// fragment, `NIL` when the point is outside every fragment.
    ///
    /// Used by the browser shell to turn a page tap into a DOM click so JS
    /// `click` listeners run for real taps, and by the harnesses.
    pub fn node_at(&self, x: i32, y: i32) -> u16 {
        // Window point in, document point out: fragment rects are document
        // space, the same convention `link_at` uses (it adds scroll_y itself).
        // Without this a tap on a scrolled page would probe the wrong element.
        let y = y + self.vp.scroll_y;
        let mut best = NIL;
        let mut best_depth = 0u8;
        let scan = self.frags.count.min(super::MAX_FRAGS);
        let mut i = 0usize;
        while i < scan {
            let f = self.frags.items[i];
            i += 1;
            let r = f.rect;
            if r.w <= 0 || r.h <= 0 || (f.node as usize) >= self.dom.count {
                continue;
            }
            if x < r.x || y < r.y || x >= r.right() || y >= r.bottom() {
                continue;
            }
            let node = if self.dom.node(f.node).is_text {
                let p = self.dom.node(f.node).parent;
                if p == NIL {
                    continue;
                }
                p
            } else {
                f.node
            };
            let depth = self.dom.node(node).depth;
            if best == NIL || depth >= best_depth {
                best = node;
                best_depth = depth;
            }
        }
        best
    }

    /// A page tap at a window point (CSS px, relative to the content rect).
    ///
    /// Content comes first: a tap on a link or any element with a JS `click`
    /// listener is dispatched as a DOM click (so `onclick=`/`addEventListener`
    /// runs). A tap on inert page area toggles between fit and 100% zoom,
    /// which is the escape hatch when a page renders too wide.
    ///
    /// `allow_zoom_toggle` is the shell's call: a stray single tap on inert
    /// area should do nothing, and only a double tap should rescale the page,
    /// so the shell passes false on the first tap and true on the second.
    /// Probes that want the gesture in one call pass true.
    ///
    /// Returns true when the frame needs a repaint.
    pub fn tap(&mut self, x: i32, y: i32, allow_zoom_toggle: bool) -> bool {
        let node = self.node_at(x, y);
        if node != NIL {
            let has = js::dom::listeners_for(node, js::dom::KIND_CLICK, &mut [0u16; 1]) > 0;
            let href = self.dom.node(node).href;
            if has || !href.is_empty() || self.link_at(self.content_rect(), x, y).is_some() {
                if has {
                    return self.dispatch_click(node);
                }
                // A plain link: the shell's navigation path handles it, but a
                // same-page anchor should still feel like a click.
                return false;
            }
        }
        if !allow_zoom_toggle {
            return false;
        }
        self.toggle_zoom();
        true
    }

    /// The content rect the shell paints the page into (in screen px).
    pub fn content_rect(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.vp.width,
            h: self.vp.height,
        }
    }

    /// Begin a two-finger pinch at window point (`x`, `y`) with the fingers
    /// `dist` px apart. Pixels are CSS px inside the browser content rect.
    ///
    /// A pinch on a full-screen page first restores 100% (so the first motion
    /// zooms in from there instead of growing an already-shrunk page).
    pub fn pinch_begin(&mut self, x: i32, y: i32, dist: i32) {
        if self.full_screen {
            self.full_screen = false;
            self.zoom_override = 1000;
            self.pinch_dynamic = true;
            let (w, h) = (self.vp.width, self.vp.height);
            self.relayout(w, h);
        }
        self.pinch_active = true;
        self.pinch_dist0 = dist.max(1);
        self.pinch_zoom0 = self.zoom.max(1);
        self.pinch_x = x;
        self.pinch_y = y;
        // Content point under the fingers, in layout px (0..layout_w).
        let z = self.pinch_zoom0.max(1);
        self.pinch_cx = (x as i64 * 1000 / z) as i32;
        self.pinch_cy = ((y as i64 + self.vp.scroll_y as i64) * 1000 / z) as i32;
        self.pinch_dynamic = true;
    }

    /// Update a pinch: fingers are now `dist` px apart around (`x`, `y`).
    pub fn pinch_update(&mut self, x: i32, y: i32, dist: i32) {
        if !self.pinch_active {
            return;
        }
        let d = dist.max(1) as i64;
        let d0 = self.pinch_dist0.max(1) as i64;
        // A few px of jitter must not change the zoom.
        if (d - d0).abs() < 8 {
            return;
        }
        let target = (self.pinch_zoom0 as i64 * d / d0).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pinch_x = x;
        self.pinch_y = y;
        self.zoom_override = target as i32;
        self.full_screen = false;
        self.pinch_dynamic = true;
        let (w, h) = (self.vp.width, self.vp.height);
        self.relayout(w, h);
        // Keep the content point under the fingers under the fingers.
        let z = self.zoom.max(1);
        self.vp.scroll_y = ((self.pinch_cy as i64 * z / 1000) - y as i64)
            .clamp(0, i32::MAX as i64) as i32;
        self.clamp_scroll();
    }

    /// End the pinch. A page zoomed all the way out returns to full screen,
    /// matching "pinch out to fit the page".
    pub fn pinch_end(&mut self) {
        if !self.pinch_active {
            return;
        }
        self.pinch_active = false;
        if self.pinch_dynamic && self.zoom <= MIN_ZOOM + 5 && self.vp_kind != 2 {
            self.full_screen = true;
            self.zoom_override = 0;
            self.pinch_dynamic = false;
            let (w, h) = (self.vp.width, self.vp.height);
            self.relayout(w, h);
        }
        self.pinch_dynamic = false;
    }

    /// Height of the layout viewport. The layout viewport keeps the window's
    /// aspect ratio, so a 980-px-wide desktop page laid out on a 440 px screen
    /// is also taller than the window and `vh`/fixed elements match the page.
    fn layout_h(&self) -> i32 {
        let h = self.vp.height.max(1) as i64;
        let z = self.zoom.max(1);
        let lh = (h * 1000 + z / 2) / z;
        lh.clamp(1, i32::MAX as i64) as i32
    }

    /// Paint scale in thousandths for `layout::set_measure_zoom`.
    ///
    /// The painter picks and scales faces in device pixels, so measurement has
    /// to see the same device em; `1000` keeps every harness that never sets
    /// a zoom on the old 1:1 path. A zero zoom (before the first relayout)
    /// also reads as `1000`.
    fn measure_zoom(&self) -> i32 {
        if self.zoom > 0 {
            self.zoom.clamp(100, 4000) as i32
        } else {
            1000
        }
    }

    /// Read the `<meta name="viewport">` declaration from the raw document and
    /// derive the layout width / zoom from it.
    fn apply_viewport(&mut self, bytes: &[u8]) {
        let (kind, w, scale) = parse_viewport_meta(bytes);
        self.vp_kind = kind;
        self.vp_w = w;
        self.vp_scale = scale;
        // A new document starts at its natural presentation: desktop designs
        // (no viewport declaration) in full screen, mobile pages at their
        // default 340 CSS px viewport. A new page also drops any zoom the
        // reader had set on the previous one.
        self.zoom_override = 0;
        self.pinch_dynamic = false;
        self.pinch_active = false;
        self.full_screen = kind == 0;
        let design = plan_layout_w(kind, w, self.vp.width);
        let fit = plan_zoom(kind, design, self.vp.width, 0, 0);
        self.zoom = if self.full_screen {
            fit
        } else {
            plan_zoom(kind, design, self.vp.width, 0, scale)
        };
        self.layout_w = layout_w_for_zoom(kind, w, self.vp.width, self.zoom);
    }

    /// Give `<option>` nodes their label in `Node.text` when the parser left it
    /// empty (options keep their label in a text child; the select menu and the
    /// pick path read `text`).
    fn capture_option_labels(&mut self) {
        let count = self.dom.count as u16;
        let mut id = 0u16;
        while id < count {
            if self.dom.node(id).tag == Tag::Option && self.dom.node(id).text.is_empty() {
                let mut buf = [0u8; 128];
                let mut n = 0usize;
                let mut c = self.dom.node(id).first;
                let mut guard = 0u32;
                while c != NIL && guard < 8 && n < buf.len() {
                    guard += 1;
                    let cd = self.dom.node(c);
                    if cd.is_text {
                        let b = self.dom.text.bytes(cd.text);
                        let k = b.len().min(buf.len() - n);
                        buf[n..n + k].copy_from_slice(&b[..k]);
                        n += k;
                    }
                    c = cd.next;
                }
                // Collapse surrounding whitespace the way the parser does.
                let mut s = 0usize;
                let mut e = n;
                while s < e && is_html_ws(buf[s]) {
                    s += 1;
                }
                while e > s && is_html_ws(buf[e - 1]) {
                    e -= 1;
                }
                if e > s {
                    let label = self.dom.text.intern(&buf[s..e]);
                    self.dom.node_mut(id).text = label;
                }
            }
            id += 1;
        }
    }

    /// Pair `<input placeholder>` / `<textarea placeholder>` attributes from the
    /// raw markup with the parsed control nodes, in document order.
    ///
    /// STOPGAP: the DOM has nowhere to store a placeholder (`Node` has no
    /// `placeholder` field and the parser interns only a fixed attribute set),
    /// so the engine keeps its own node -> `Str` table here. Pairing is done
    /// only when the scanner and the DOM agree on how many control tags there
    /// are; on a mismatch the page still works, just without placeholders.
    /// Remove this once `Node.placeholder` exists.
    fn capture_placeholders(&mut self, bytes: &[u8]) {
        // Byte range of the `placeholder` value per input/textarea tag, in
        // source order ((u32::MAX, 0) = no placeholder on that tag).
        let mut spans = [(u32::MAX, 0u32); MAX_PH];
        let mut tags = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] != b'<' {
                i += 1;
                continue;
            }
            // Comments, scripts and styles are skipped wholesale: an `<input`
            // inside them is not a control.
            if starts_with_at(bytes, i, b"<!--") {
                i = find_from(bytes, i + 4, b"-->").map(|p| p + 3).unwrap_or(bytes.len());
                continue;
            }
            let mut j = i + 1;
            let closing = j < bytes.len() && bytes[j] == b'/';
            if closing {
                j += 1;
            }
            let name_start = j;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            let name = &bytes[name_start..j];
            if !closing && (name.eq_ignore_ascii_case(b"script") || name.eq_ignore_ascii_case(b"style")) {
                let close: &[u8] = if name.eq_ignore_ascii_case(b"script") {
                    b"</script"
                } else {
                    b"</style"
                };
                i = find_ci_from(bytes, j, close).unwrap_or(bytes.len());
                continue;
            }
            let is_control = !closing
                && (name.eq_ignore_ascii_case(b"input") || name.eq_ignore_ascii_case(b"textarea"));
            if !is_control {
                i = j.max(i + 1);
                continue;
            }
            let tag_index = tags;
            tags += 1;
            let mut k = j;
            let mut ph: Option<(usize, usize)> = None;
            loop {
                while k < bytes.len()
                    && (is_html_ws(bytes[k]) || bytes[k] == b'/')
                {
                    k += 1;
                }
                if k >= bytes.len() || bytes[k] == b'>' {
                    k += 1;
                    break;
                }
                let an_start = k;
                while k < bytes.len()
                    && bytes[k] != b'='
                    && bytes[k] != b'>'
                    && !is_html_ws(bytes[k])
                    && bytes[k] != b'/'
                {
                    k += 1;
                }
                let an = &bytes[an_start..k];
                while k < bytes.len() && is_html_ws(bytes[k]) {
                    k += 1;
                }
                let mut val_start = k;
                let mut val_end = k;
                if k < bytes.len() && bytes[k] == b'=' {
                    k += 1;
                    while k < bytes.len() && is_html_ws(bytes[k]) {
                        k += 1;
                    }
                    if k < bytes.len() && (bytes[k] == b'"' || bytes[k] == b'\'') {
                        let quote = bytes[k];
                        k += 1;
                        val_start = k;
                        while k < bytes.len() && bytes[k] != quote {
                            k += 1;
                        }
                        val_end = k;
                        if k < bytes.len() {
                            k += 1;
                        }
                    } else {
                        val_start = k;
                        while k < bytes.len() && bytes[k] != b'>' && !is_html_ws(bytes[k]) {
                            k += 1;
                        }
                        val_end = k;
                    }
                }
                if an.eq_ignore_ascii_case(b"placeholder") && val_end > val_start && tag_index < MAX_PH
                {
                    ph = Some((val_start, val_end));
                }
                if k >= bytes.len() {
                    break;
                }
            }
            if tag_index < MAX_PH {
                spans[tag_index] = match ph {
                    Some((s, e)) => (s as u32, e as u32),
                    None => (u32::MAX, 0),
                };
            }
            i = k;
        }
        // The controls the parser produced, in document order.
        let mut nodes = [(NIL, u32::MAX, 0u32); MAX_PH];
        let mut count = 0usize;
        let mut id = self.dom.root;
        while id != NIL {
            let nd = self.dom.node(id);
            if nd.is_element() && (nd.tag == Tag::Input || nd.tag == Tag::Textarea) {
                if count < MAX_PH {
                    nodes[count] = (id, spans[count].0, spans[count].1);
                }
                count += 1;
            }
            id = self.dom.next_in_tree(id);
        }
        if count != tags {
            self.ph_count = 0;
            return;
        }
        let mut n = 0usize;
        let mut k = 0usize;
        while k < count && k < MAX_PH {
            let (node, s, e) = nodes[k];
            if s != u32::MAX && (s as usize) < (e as usize) && (e as usize) <= bytes.len() {
                let text = self.dom.text.intern(&bytes[s as usize..e as usize]);
                if !text.is_empty() {
                    self.ph[n] = (node, text);
                    n += 1;
                }
            }
            k += 1;
        }
        self.ph_count = n as u8;
    }

    /// Collect the document's `<link rel=stylesheet>` sheets.
    ///
    /// Fetching them synchronously here would freeze the UI for as long as the
    /// style host takes, so the URLs are queued and `step_styles` downloads
    /// them one at a time while the page is already on screen.
    fn queue_stylesheets(&mut self) {
        sheet_reset();
        let mut node = 0u16;
        while node != NIL && (sheet_len() as usize) < MAX_SHEETS {
            let nd = self.dom.node(node);
            if nd.tag == Tag::Link && !nd.href.is_empty() {
                let rel = self.dom.str(nd.kind);
                if contains_word_ci(rel, "stylesheet") {
                    sheet_push(node, nd.href);
                }
            }
            node = self.dom.next_in_tree(node);
        }
    }

    /// Splice `@import` rules found in the document's `<style>` elements.
    ///
    /// The expanded text replaces the element's text in the arena, so
    /// `css::collect` (which runs right after this) sees the imported rules at
    /// the exact position the `@import` occupied.
    fn expand_inline_imports(&mut self) {
        let mut node = 0u16;
        while node != NIL {
            if self.dom.node(node).tag == Tag::Style {
                let first = self.dom.node(node).first;
                if first != NIL {
                    let off = self.dom.node(first).text.off as usize;
                    let len = self.dom.node(first).text.len as usize;
                    if len > 0 && off + len <= self.dom.text.buf.len() {
                        let bl = self.base_len.min(self.base.len());
                        let mut base = [0u8; 512];
                        base[..bl].copy_from_slice(&self.base[..bl]);
                        let out_len = {
                            let ptr =
                                unsafe { core::ptr::addr_of!(self.dom.text.buf) } as *const u8;
                            let src = unsafe { core::slice::from_raw_parts(ptr.add(off), len) };
                            if !has_at_import(src) {
                                // Nothing to expand: keep the parsed bytes, so a
                                // big sheet cannot be clipped by the copy buffer.
                                0
                            } else {
                                let out = css_expand_buf();
                                let mut seen = [0u32; 8];
                                expand_css_imports(
                                    &mut self.dom,
                                    src,
                                    &base[..bl],
                                    out,
                                    0,
                                    &mut seen,
                                )
                            }
                        };
                        if out_len > 0 {
                            let text = {
                                let out = unsafe { &*core::ptr::addr_of!(CSS_EXPAND) };
                                self.dom.text.intern(&out[..out_len])
                            };
                            self.dom.nodes[first as usize].text = text;
                        }
                    }
                }
            }
            node = self.dom.next_in_tree(node);
        }
    }

    /// Intern `got` bytes of CSS out of `css_buf()` and add the rules.
    fn absorb_bytes(&mut self, got: usize, base: &[u8]) {
        let mut rules = 0usize;
        let buf = css_buf();
        if !has_at_import(&buf[..got]) {
            // Same reasoning as the `<style>` path: no `@import`, so the sheet
            // is used exactly as downloaded instead of being copied through the
            // expansion buffer.
            let text = self.dom.text.intern(&buf[..got]);
            if !text.is_empty() {
                rules = css::add_external(&mut self.sheet, &buf[..got], text.off) as usize;
            }
        } else {
            let out_len = {
                let buf = css_buf();
                let out = css_expand_buf();
                let mut seen = [0u32; 8];
                expand_css_imports(&mut self.dom, &buf[..got], base, out, 0, &mut seen)
            };
            if out_len > 0 {
                let text = {
                    let out = unsafe { &*core::ptr::addr_of!(CSS_EXPAND) };
                    self.dom.text.intern(&out[..out_len])
                };
                if !text.is_empty() {
                    let out = unsafe { &*core::ptr::addr_of!(CSS_EXPAND) };
                    rules = css::add_external(&mut self.sheet, &out[..out_len], text.off) as usize;
                }
            }
        }
        // A sheet that downloads but yields no rules is the difference between
        // "the site has no styles" and "we could not read them", and the answer
        // is invisible on the screen: log it. One `print` with one buffer,
        // because separate calls arrive as separate logcat lines.
        let mut line = [0u8; 64];
        let mut at = 0usize;
        Self::sheet_log_put(&mut line, &mut at, b"web css ");
        Self::sheet_log_num(&mut line, &mut at, got as u64);
        Self::sheet_log_put(&mut line, &mut at, b" bytes, rules=");
        Self::sheet_log_num(&mut line, &mut at, rules as u64);
        Self::sheet_log_put(&mut line, &mut at, b"\n");
        k::print(core::str::from_utf8(&line[..at]).unwrap_or(""));
    }

/// Append `src` to a log line, ignoring anything past the buffer.
fn sheet_log_put(line: &mut [u8; 64], at: &mut usize, src: &[u8]) {
    for &b in src {
        if *at < line.len() {
            line[*at] = b;
            *at += 1;
        }
    }
}

/// Append a decimal number to a log line.
fn sheet_log_num(line: &mut [u8; 64], at: &mut usize, mut v: u64) {
    let mut digits = [0u8; 20];
    let mut n = 0;
    loop {
        digits[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
        if v == 0 || n == digits.len() {
            break;
        }
    }
    while n > 0 {
        n -= 1;
        if *at < line.len() {
            line[*at] = digits[n];
            *at += 1;
        }
    }
}

    /// Re-run the cascade and layout after new rules arrived.
    fn recompute(&mut self) {
        // A cascade pass can introduce or remove transitioned nodes and can
        // change values of nodes already tracked; the timeline refreshes its
        // remembered values once before the next paint.
        unsafe {
            TRANS_SCAN = true;
        }
        self.styles = crate::web::Styles::EMPTY;
        self.publish_state();
        // Lay out in the *layout* viewport, not the device one, and scale
        // afterwards exactly like `relayout` does: a page whose stylesheet
        // arrives late (or fails) used to rebuild its boxes at 440 device px
        // while the painter still scaled glyphs by the fit zoom, so a 340-px
        // mobile layout painted 1.29x wide over its own boxes and inline runs
        // collided ("223 pointsbyArqu"). One coordinate space, always.
        let lw = if self.layout_w > 0 { self.layout_w as i32 } else { self.vp.width };
        let lh = self.layout_h();
        css::compute_window(&self.dom, &self.sheet, &mut self.styles, lw, lh);
        // Measurement must pick faces at the device size the painter uses.
        layout::set_measure_zoom(self.measure_zoom());
        layout::build(&self.dom, &self.styles, &self.images, lw, lh, &mut self.frags);
        imap_apply(&mut self.frags);
        bmap_apply(&mut self.frags);
        self.scale_frags();
        // Rasterise gradients in device pixels: a ramp stretched from the CSS
        // box would repeat rows at a non-unit zoom and band visibly.
        apply_bg_grads(&mut self.frags, &self.dom, &self.styles, &mut self.images);
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        self.clamp_scroll();
    }

    /// Layout again without re-running the cascade.
    ///
    /// Used when nothing about the styles changed but the boxes did: a picture
    /// acquired its intrinsic size, and `<img>` without width/height attributes
    /// can only be sized once the decoder has looked at it.
    fn relayout_boxes(&mut self) {
        // Same viewport rule as `recompute`: build in layout space, then scale
        // into the window so rects and painted glyphs share one coordinate
        // space even after a picture arrives mid-page.
        let lw = if self.layout_w > 0 { self.layout_w as i32 } else { self.vp.width };
        let lh = self.layout_h();
        layout::set_measure_zoom(self.measure_zoom());
        layout::build(&self.dom, &self.styles, &self.images, lw, lh, &mut self.frags);
        // The rebuilt fragments started out with no image keys; put back the
        // ones the map remembers instead of downloading everything again.
        imap_apply(&mut self.frags);
        bmap_apply(&mut self.frags);
        self.scale_frags();
        // Rasterise gradients in device pixels: a ramp stretched from the CSS
        // box would repeat rows at a non-unit zoom and band visibly.
        apply_bg_grads(&mut self.frags, &self.dom, &self.styles, &mut self.images);
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        self.clamp_scroll();
    }

    /// Re-lay-out if pictures arrived since the last pass and the queue is
    /// quiet.  Returns true when a repaint is needed.
    ///
    /// One reflow for the whole page, not one per picture: a Wikipedia article
    /// carries a dozen images and each pass walks the entire box tree.
    pub fn settle(&mut self) -> bool {
        // CSS transitions first: they are a paint-time value change, not a
        // reflow, and they must run even while the picture queue is quiet.
        // Transform timelines live in the painter; they ask for the same
        // repaint ticks as the style timeline.
        let mut animating = self.step_transitions()
            || crate::web::paint::tf_anim_active();
        if !relayout_dirty() || !sheets_done() || queue_pos() < queue_len() || queue_busy() {
            return animating;
        }
        set_relayout_dirty(false);
        self.relayout_boxes();
        true
    }

    /// Advance the stylesheet queue by one step.
    ///
    /// `Some(true)` means repaint, `Some(false)` means still busy, `None` means
    /// nothing is left to do.
    pub fn step_styles(&mut self) -> Option<bool> {
        // External scripts run before further stylesheet work: each one can
        // rewrite the document, and the cascade must see the final DOM. The
        // shell already polls this every frame, so a script download never
        // blocks the UI.
        // fetch()/XHR work rides the same pump: one request in flight, and the
        // callbacks run when the body arrives.
        if self.pump_net() {
            if self.vp.width > 0 && self.vp.height > 0 {
                self.relayout(self.vp.width, self.vp.height);
            }
            return Some(true);
        }
        if self.pump_scripts() {
            if self.vp.width > 0 && self.vp.height > 0 {
                self.relayout(self.vp.width, self.vp.height);
            }
            return Some(true);
        }
        // The queue position is already past the sheet that is in flight, so
        // the busy test has to come before the "anything left?" test.
        if !sheet_busy() {
            let at = sheet_pos();
            if at >= sheet_len() {
                return None;
            }
            let (_, href) = sheet_get(at);
            let mut path = [0u8; 512];
            let plen = self.resolve(href, &mut path);
            let mut started = false;
            if plen > 1 {
                let target = core::str::from_utf8(&path[..plen]).unwrap_or("");
                // `@import` inside this sheet resolves next to the sheet.
                let dlen = dir_len(target.as_bytes()).min(512);
                let mut base = [0u8; 512];
                base[..dlen].copy_from_slice(&target.as_bytes()[..dlen]);
                if let Some(local) = local_path(target) {
                    let got = {
                        let buf = css_buf();
                        read_local(local, buf)
                    };
                    if got > 0 {
                        self.absorb_bytes(got, &base[..dlen]);
                    }
                } else {
                    let mut jar = [0u8; 512];
                    let jn = cookies::header(target, &mut jar);
                    let cookie = core::str::from_utf8(&jar[..jn]).unwrap_or("");
                    if k::fetch_async_ex(target, CSS_TMP, cookie, HDR_TMP) {
                        // Remember where the fetched sheet lives: its own
                        // @import rules resolve against this directory.
                        unsafe {
                            let p = core::ptr::addr_of_mut!(SHEET_DIR);
                            let dir: &mut [u8; 512] = &mut *p;
                            dir[..dlen].copy_from_slice(&base[..dlen]);
                            SHEET_DIR_LEN = dlen;
                        }
                        sheet_set_busy(true);
                        started = true;
                    }
                }
            }
            sheet_advance();
            if started {
                return Some(false);
            }
            // Local sheet applied, or the fetch could not start: keep going.
            self.recompute();
            return Some(true);
        }
        let mut progress = [0u64; 3];
        if !k::fetch_progress(&mut progress) {
            return Some(false);
        }
        match progress[2] {
            2 => {
                sheet_set_busy(false);
                let got = {
                    let buf = css_buf();
                    read_local(CSS_TMP, buf)
                };
                if got > 0 {
                    let mut base = [0u8; 512];
                    let n = unsafe { (*core::ptr::addr_of!(SHEET_DIR_LEN)).min(512) };
                    unsafe {
                        let p = core::ptr::addr_of!(SHEET_DIR);
                        let dir: &[u8; 512] = &*p;
                        base[..n].copy_from_slice(&dir[..n]);
                    }
                    self.absorb_bytes(got, &base[..n]);
                }
                self.recompute();
                Some(true)
            }
            3 => {
                sheet_set_busy(false);
                self.recompute();
                Some(true)
            }
            _ => Some(false),
        }
    }

    pub fn set_url(&mut self, url: &str) {
        let b = url.as_bytes();
        let n = b.len().min(self.url.len());
        self.url[..n].copy_from_slice(&b[..n]);
        self.url_len = n;
        self.base_len = 0;
        if let Some(slash) = url.rfind('/') {
            if slash + 1 <= self.base.len() {
                self.base[..slash + 1].copy_from_slice(&url.as_bytes()[..slash + 1]);
                self.base_len = slash + 1;
            }
        }
    }

    pub fn url_str(&self) -> &str {
        core::str::from_utf8(&self.url[..self.url_len]).unwrap_or("")
    }

    pub fn title_str(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }

    /// Publish the interactive state (`:active`, `:focus`) to the cascade. The
    /// probes are read by `pseudo_sel_matches`, so this must run before every
    /// `css::compute_window` call.
    fn publish_state(&self) {
        // SAFETY: the cascade probes are plain single-threaded statics.
        unsafe {
            css::ACTIVE_NODE = self.active;
            css::FOCUS_NODE = self.focus;
        }
    }

    /// Pointer went down on `node`: `:active` applies to it (and its ancestor
    /// chain, so a link around the tapped text gets the rule) until
    /// [`Engine::clear_active`]. Recomputes the cascade so the painter sees the
    /// pressed style on the very next frame.
    pub fn set_active(&mut self, node: u16) {
        self.active = if (node as usize) < self.dom.count {
            node
        } else {
            NIL
        };
        self.publish_state();
        if self.vp.width > 0 && self.vp.height > 0 {
            self.relayout(self.vp.width, self.vp.height);
        }
    }

    /// Pointer up / tap cancelled: drop `:active` and recompute.
    pub fn clear_active(&mut self) {
        if self.active == NIL {
            return;
        }
        self.active = NIL;
        self.publish_state();
        if self.vp.width > 0 && self.vp.height > 0 {
            self.relayout(self.vp.width, self.vp.height);
        }
    }

    /// Move keyboard focus to `node` (`NIL` clears it) and recompute, so
    /// `:focus`/`:focus-within` restyle the page immediately.
    pub fn set_focus(&mut self, node: u16) {
        self.focus = if (node as usize) < self.dom.count {
            node
        } else {
            NIL
        };
        self.publish_state();
        if self.vp.width > 0 && self.vp.height > 0 {
            self.relayout(self.vp.width, self.vp.height);
        }
    }

    /// Re-run layout after a viewport change (rotation, window resize).
    pub fn relayout(&mut self, width: i32, height: i32) {
        if width <= 0 || height <= 0 {
            return;
        }
        self.vp.width = width;
        self.vp.height = height;
        // The layout viewport (and therefore the zoom the painter applies)
        // follows the window; `@media` and vw/vh lengths resolve against it.
        let design = plan_layout_w(self.vp_kind, self.vp_w, width);
        let fit = plan_zoom(self.vp_kind, design, width, 0, 0);
        self.zoom = if self.full_screen {
            fit
        } else {
            plan_zoom(self.vp_kind, design, width, self.zoom_override, self.vp_scale)
        };
        self.layout_w = layout_w_for_zoom(self.vp_kind, self.vp_w, width, self.zoom);
        let lw = self.layout_w as i32;
        let lh = self.layout_h();
        self.publish_state();
        css::compute_window(&self.dom, &self.sheet, &mut self.styles, lw, lh);
        layout::set_measure_zoom(self.measure_zoom());
        layout::build(&self.dom, &self.styles, &self.images, lw, lh, &mut self.frags);
        // A rebuild drops every decorative key the fragments carried, so put
        // the decoded pictures and the background maps back before scaling:
        // otherwise a zoom change (or a window resize) empties the page of
        // images and gradients and leaves the placeholder boxes behind.
        imap_apply(&mut self.frags);
        bmap_apply(&mut self.frags);
        self.scale_frags();
        // Rasterise gradients in device pixels: a ramp stretched from the CSS
        // box would repeat rows at a non-unit zoom and band visibly.
        apply_bg_grads(&mut self.frags, &self.dom, &self.styles, &mut self.images);
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        self.clamp_scroll();
    }

    /// Scale the freshly laid-out fragments from the layout viewport into the
    /// window's CSS pixels: a 980-px-wide desktop page painted at 449 per mille
    /// becomes 440 px wide.
    ///
    /// Doing this once, right after `layout::build`, is what keeps the rest of
    /// the browser simple: painting, hit testing, scrolling, the sticky/fixed
    /// offsets and the scrollbar maths in `apps.rs` all see one coordinate
    /// space, so only paint.rs has to know about the zoom (it scales glyph
    /// sizes and the form-control insets).
    fn scale_frags(&mut self) {
        let z = self.zoom;
        if z == 1000 {
            return;
        }
        let z = z.clamp(1, 4000);
        let n = self.frags.count.min(self.frags.items.len());
        let mut i = 0usize;
        while i < n {
            let r = self.frags.items[i].rect;
            let x = (r.x as i64 * z) / 1000;
            let y = (r.y as i64 * z) / 1000;
            let w = (r.w as i64 * z + 500) / 1000;
            let h = (r.h as i64 * z + 500) / 1000;
            let f = &mut self.frags.items[i];
            f.rect.x = x.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            f.rect.y = y.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            // A visible box must keep at least one pixel so borders and 1 px
            // rules survive a 0.45 scale.
            f.rect.w = if r.w > 0 { w.max(1) } else { 0 }.clamp(0, i32::MAX as i64) as i32;
            f.rect.h = if r.h > 0 { h.max(1) } else { 0 }.clamp(0, i32::MAX as i64) as i32;
            i += 1;
        }
        let h = (self.frags.height as i64 * z + 500) / 1000;
        self.frags.height = h.clamp(0, i32::MAX as i64) as i32;
    }

    pub fn max_scroll(&self) -> i32 {
        (self.frags.height - self.vp.height).max(0)
    }

    pub fn clamp_scroll(&mut self) {
        let m = self.max_scroll();
        if self.vp.scroll_y > m {
            self.vp.scroll_y = m;
        }
        if self.vp.scroll_y < 0 {
            self.vp.scroll_y = 0;
        }
    }

    pub fn scroll_by(&mut self, dy: i32) {
        self.vp.scroll_y = self.vp.scroll_y.saturating_add(dy);
        self.clamp_scroll();
    }

    /// Paint the page into `content` (app-space screen rect).
    pub fn draw(&self, screen: &Screen, content: Rect) {
        // The page canvas is the `<body>` (or `<html>`) background when the
        // page paints one; otherwise the engine's own surface colour.
        let mut bg = crate::web::css::PAGE_BG;
        let mut id = self.dom.find(self.dom.root, crate::web::Tag::Body);
        if id == crate::web::NIL {
            id = self.dom.find(self.dom.root, crate::web::Tag::Html);
        }
        if id != crate::web::NIL {
            let s = self.styles.get(id);
            if s.bg_alpha == 255 {
                bg = s.bg;
            }
        }
        screen.fill(
            content.x as i64,
            content.y as i64,
            content.w as i64,
            content.h as i64,
            bg,
        );
        paint::draw(
            screen,
            &self.dom,
            &self.styles,
            &self.frags,
            &self.images,
            content,
            self.vp.scroll_y,
            self.focus,
            self.caret,
            &self.ph[..self.ph_count as usize],
            self.zoom,
        );
        if self.select != NIL && self.sel_n > 0 {
            paint::draw_select_menu(
                screen,
                &self.dom,
                content,
                self.vp.scroll_y,
                self.sel_rect,
                self.sel_row(),
                &self.sel_opts[..self.sel_n as usize],
                self.sel_sel,
                self.zoom,
            );
        }
    }

    /// Link (`<a href>`) under an app-space screen point, if any.
    pub fn link_at(&self, content: Rect, x: i32, y: i32) -> Option<Str> {
        if x < content.x || x >= content.right() || y < content.y || y >= content.bottom() {
            return None;
        }
        let dx = x - content.x;
        let dy = y - content.y + self.vp.scroll_y;
        let id = super::link_at(&self.dom, &self.frags, &self.styles, dx, dy);
        if id == NIL || !self.styles.clickable(id) {
            return None;
        }
        let href = self.dom.node(id).href;
        if href.is_empty() {
            None
        } else {
            Some(href)
        }
    }

    /// Text of a node as a UTF-8 string.
    pub fn node_text(&self, id: u16) -> &str {
        self.dom.str(self.dom.node(id).text)
    }

    /// Vertical scroll offset that brings the element named by an in-page
    /// fragment to the top of the viewport.
    ///
    /// A block element usually owns no fragment of its own (the fragments
    /// belong to the text runs inside it), so the search walks the subtree and
    /// takes the topmost fragment found there.
    pub fn anchor_y(&self, name: &[u8]) -> Option<i64> {
        if name.is_empty() {
            return None;
        }
        let mut node = 0u16;
        let mut steps = 0usize;
        let mut target = NIL;
        while node != NIL && steps < self.dom.count + 1 {
            steps += 1;
            let nd = self.dom.node(node);
            if !nd.is_text {
                if !nd.id.is_empty() && self.dom.str(nd.id).as_bytes() == name {
                    target = node;
                    break;
                }
                if nd.tag == Tag::A
                    && !nd.name.is_empty()
                    && self.dom.str(nd.name).as_bytes() == name
                {
                    target = node;
                    break;
                }
            }
            node = self.dom.next_in_tree(node);
        }
        if target == NIL {
            return None;
        }
        let mut best: Option<i64> = None;
        let mut i = 0usize;
        while i < self.frags.count && i < self.frags.items.len() {
            let node = self.frags.items[i].node;
            if node != NIL && self.in_subtree(node, target) {
                let y = self.frags.items[i].rect.y as i64;
                best = Some(match best {
                    None => y,
                    Some(prev) => prev.min(y),
                });
            }
            i += 1;
        }
        best
    }

    /// True when `node` is `ancestor` or descends from it.
    fn in_subtree(&self, node: u16, ancestor: u16) -> bool {
        let mut cur = node;
        let mut steps = 0usize;
        while cur != NIL && cur != ancestor && steps < self.dom.count + 1 {
            steps += 1;
            cur = self.dom.node(cur).parent;
        }
        cur == ancestor
    }

    /// Scroll so the `#name` fragment is at the top of the page view.
    /// `Some(true)` means the anchor existed and was honoured.
    pub fn scroll_to_anchor(&mut self, name: &[u8]) -> bool {
        match self.anchor_y(name) {
            None => false,
            Some(y) => {
                self.vp.scroll_y = y.max(0) as i32;
                self.clamp_scroll();
                true
            }
        }
    }

    /// Resolve `href` (possibly relative) against `base`.
    pub fn resolve(&self, href: Str, out: &mut [u8; 512]) -> usize {
        let raw = self.dom.text.bytes(href);
        resolve_url(&self.base[..self.base_len], raw, out)
    }

    pub fn set_status(&mut self, text: &str) {
        let n = text.len().min(self.status.len());
        self.status[..n].copy_from_slice(&text.as_bytes()[..n]);
        self.status_len = n;
    }

    /// Re-run layout after the DOM changed (typing, toggling a checkbox).
    fn refresh_layout(&mut self) {
        let (w, h) = (self.vp.width, self.vp.height);
        self.relayout(w, h);
    }

    /// Control kind (a `CTL_*` value plus `CTL_CHECKED`) of a node, or 0.
    pub fn control_kind(&self, node: u16) -> u16 {
        if node == NIL || node as usize >= self.dom.count {
            return 0;
        }
        let nd = self.dom.node(node);
        if nd.ctl == 0 {
            return 0;
        }
        let mut k = nd.ctl as u16;
        if nd.checked {
            k |= super::CTL_CHECKED;
        }
        k
    }

    /// Compare two interned strings by their bytes.
    ///
    /// `Str` only records a position in the text arena, and the parser
    /// interns each attribute value separately, so equal-looking `Str`
    /// values are usually *not* `==`.  Use this when the browser needs
    /// HTML string equality (radio groups, repeated option values, ...).
    fn same_text(&self, a: Str, b: Str) -> bool {
        if a.off == b.off && a.len == b.len {
            return true;
        }
        if a.len != b.len {
            return false;
        }
        self.dom.text.bytes(a) == self.dom.text.bytes(b)
    }

    /// Node of the form control under a point in document coordinates.
    ///
    /// While a `<select>` menu is open its rows win, so the app's tap path can
    /// treat a row like any other control (the option nodes are not controls).
    pub fn field_at(&self, x: i32, y: i32) -> u16 {
        if self.select != NIL && self.sel_n > 0 && self.sel_row() > 0 {
            let r = self.sel_rect;
            if x >= r.x && x < r.right() && y >= r.y && y < r.bottom() {
                let row = ((y - r.y - 3) / self.sel_row()).max(0);
                if (row as usize) < self.sel_n as usize {
                    return self.sel_opts[row as usize];
                }
            }
        }
        let mut i = 0usize;
        while i < self.frags.count {
            let f = &self.frags.items[i];
            if f.kind == FragKind::Field && self.styles.clickable(f.node) {
                let r = f.rect;
                if x >= r.x && x < r.right() && y >= r.y && y < r.bottom() {
                    return f.node;
                }
            }
            i += 1;
        }
        NIL
    }

    /// What a tap on a control does. The app decides whether to raise the
    /// keyboard; submission happens here because it needs the DOM.
    pub fn activate_field(&mut self, node: u16, width: i32, height: i32) -> u8 {
        if self.select != NIL {
            // A tap on the open menu picks a row; anywhere else closes it.
            if node == self.select {
                self.close_select();
                return 3;
            }
            let mut pick = NIL;
            let mut i = 0usize;
            while i < self.sel_n as usize {
                if self.sel_opts[i] == node {
                    pick = node;
                    break;
                }
                i += 1;
            }
            if pick != NIL {
                self.pick_option(pick);
                return 3;
            }
            self.close_select();
        }
        if !self.styles.clickable(node) {
            return 0;
        }
        let kind = self.control_kind(node);
        if kind == 0 {
            return 0;
        }
        match kind & 0xff {
            super::CTL_TEXT | super::CTL_PASSWORD | super::CTL_TEXTAREA => {
                self.focus = node;
                // Tapping puts the caret at the end of the value (there is no
                // x position in this entry point to hit-test inside the text).
                self.caret = self.dom.str(self.dom.node(node).value).len() as u16;
                1
            }
            super::CTL_SELECT => {
                self.open_select(node);
                3
            }
            super::CTL_CHECKBOX | super::CTL_RADIO => {
                let radio = (kind & 0xff) == super::CTL_RADIO;
                // A checkbox toggles, a radio does not: clicking the checked
                // radio of a group leaves it checked, as in every browser.
                let now = radio || !self.dom.node(node).checked;
                if now && radio {
                    // Radios clear their siblings in the same group.  The
                    // `name` attribute is interned once per element, so two
                    // radios with the same name usually hold different
                    // `Str` views: compare the bytes, not the positions.
                    let node_ctl = self.dom.node(node).ctl;
                    let name = self.dom.node(node).name;
                    let mut other = 0u16;
                    while other < self.dom.count as u16 {
                        if other != node
                            && self.dom.node(other).ctl == node_ctl
                            && self.same_text(self.dom.node(other).name, name)
                        {
                            self.dom.node_mut(other).checked = false;
                        }
                        other += 1;
                    }
                }
                self.dom.node_mut(node).checked = now;
                self.refresh_layout();
                3
            }
            super::CTL_SUBMIT | super::CTL_BUTTON | super::CTL_RESET => {
                if (kind & 0xff) == super::CTL_RESET {
                    self.reset_form(node);
                    self.refresh_layout();
                    return 3;
                }
                if self.submit_form(node, width, height) {
                    2
                } else {
                    3
                }
            }
            _ => 0,
        }
    }

    /// Append typed text to the focused control.
    pub fn type_text(&mut self, text: &str) -> bool {
        if self.focus == NIL || text.is_empty() {
            return false;
        }
        // A `<select>` has no editable text: typing would corrupt its value.
        if self.dom.node(self.focus).ctl == super::CTL_SELECT as u8 {
            return false;
        }
        let mut buf = [0u8; 512];
        let cur = self.dom.str(self.dom.node(self.focus).value);
        let mut n = cur.len().min(buf.len() - 2);
        buf[..n].copy_from_slice(&cur.as_bytes()[..n]);
        let mut at = (self.caret as usize).min(n);
        while at > 0 && !cur.is_char_boundary(at) {
            at -= 1;
        }
        let add = text.bytes().len().min(buf.len() - n);
        if add > 0 {
            let mut i = n;
            while i > at {
                i -= 1;
                buf[i + add] = buf[i];
            }
            buf[at..at + add].copy_from_slice(&text.as_bytes()[..add]);
            n += add;
            self.caret = (at + add) as u16;
        }
        let value = self.dom.text.intern(&buf[..n]);
        self.dom.node_mut(self.focus).value = value;
        self.refresh_layout();
        true
    }

    /// Delete the character before the caret.
    pub fn backspace(&mut self) -> bool {
        if self.focus == NIL {
            return false;
        }
        let mut buf = [0u8; 512];
        let cur = self.dom.str(self.dom.node(self.focus).value);
        let mut n = cur.len().min(buf.len());
        buf[..n].copy_from_slice(&cur.as_bytes()[..n]);
        let mut at = (self.caret as usize).min(n);
        while at > 0 && !cur.is_char_boundary(at) {
            at -= 1;
        }
        if at > 0 {
            // Never leave half a UTF-8 sequence behind.
            let mut del = at - 1;
            while del > 0 && !cur.is_char_boundary(del) {
                del -= 1;
            }
            let removed = at - del;
            let mut i = at;
            while i < n {
                buf[i - removed] = buf[i];
                i += 1;
            }
            n -= removed;
            self.caret = del as u16;
        }
        let value = self.dom.text.intern(&buf[..n]);
        self.dom.node_mut(self.focus).value = value;
        self.refresh_layout();
        true
    }

    pub fn clear_focus(&mut self) {
        self.focus = NIL;
        self.caret = 0;
        self.close_select();
    }

    /// True when the focused control is a `<textarea>`: Enter makes a newline
    /// there instead of submitting the form.
    pub fn focus_is_textarea(&self) -> bool {
        self.focus != NIL && self.dom.node(self.focus).ctl == super::CTL_TEXTAREA as u8
    }

    /// Insert a newline at the caret in the focused `<textarea>`.
    pub fn newline(&mut self) -> bool {
        if !self.focus_is_textarea() {
            return false;
        }
        self.type_text("\n")
    }

    /// Move the caret one character left. `false` at the start of the value.
    pub fn caret_left(&mut self) -> bool {
        if self.focus == NIL {
            return false;
        }
        let cur = self.dom.str(self.dom.node(self.focus).value);
        let mut at = (self.caret as usize).min(cur.len());
        while at > 0 && !cur.is_char_boundary(at) {
            at -= 1;
        }
        if at == 0 {
            return false;
        }
        at -= 1;
        while at > 0 && !cur.is_char_boundary(at) {
            at -= 1;
        }
        self.caret = at as u16;
        true
    }

    /// Move the caret one character right. `false` at the end of the value.
    pub fn caret_right(&mut self) -> bool {
        if self.focus == NIL {
            return false;
        }
        let cur = self.dom.str(self.dom.node(self.focus).value);
        let mut at = (self.caret as usize).min(cur.len());
        while at > 0 && !cur.is_char_boundary(at) {
            at -= 1;
        }
        if at >= cur.len() {
            return false;
        }
        at += 1;
        while at < cur.len() && !cur.is_char_boundary(at) {
            at += 1;
        }
        self.caret = at as u16;
        true
    }

    /// Vertical caret motion inside a `<textarea>`.
    ///
    /// Not implemented yet: it needs the visual line the caret sits on, which
    /// only the painter computes (from the field's laid-out width). The app's
    /// key map calls these so the handlers exist; they report "not consumed"
    /// and the arrow keys fall through to page scrolling.
    pub fn caret_up(&mut self) -> bool {
        false
    }

    pub fn caret_down(&mut self) -> bool {
        false
    }

    /// Move keyboard focus to the next (or previous) text control: Tab order.
    pub fn focus_next(&mut self, back: bool) -> bool {
        let mut list = [NIL; 32];
        let mut n = 0usize;
        let mut id = self.dom.root;
        while id != NIL && n < list.len() {
            let ctl = self.dom.node(id).ctl;
            if ctl == super::CTL_TEXT as u8
                || ctl == super::CTL_PASSWORD as u8
                || ctl == super::CTL_TEXTAREA as u8
                || ctl == super::CTL_SELECT as u8
            {
                list[n] = id;
                n += 1;
            }
            id = self.dom.next_in_tree(id);
        }
        if n == 0 {
            return false;
        }
        let mut idx = if back { n - 1 } else { 0 };
        let mut k = 0usize;
        while k < n {
            if list[k] == self.focus {
                idx = if back { (k + n - 1) % n } else { (k + 1) % n };
                break;
            }
            k += 1;
        }
        self.close_select();
        self.focus = list[idx];
        if self.dom.node(self.focus).ctl != super::CTL_SELECT as u8 {
            self.caret = self.dom.str(self.dom.node(self.focus).value).len() as u16;
        } else {
            self.caret = 0;
        }
        true
    }

    /// Row height of the open `<select>` menu, in the same (zoomed) document
    /// pixels as the fragments it is anchored to.
    fn sel_row(&self) -> i32 {
        self.zoom_px(SEL_ROW_H)
    }

    /// Scale a layout-space length by the per-mille paint zoom.
    fn zoom_px(&self, v: i32) -> i32 {
        if self.zoom == 1000 {
            return v;
        }
        let z = self.zoom.clamp(1, 4000);
        ((v as i64 * z + 500) / 1000).clamp(1, i32::MAX as i64) as i32
    }

    fn close_select(&mut self) {
        self.select = NIL;
        self.sel_n = 0;
        self.sel_sel = 0;
        self.sel_rect = Rect::ZERO;
    }

    /// Option nodes of `select`, flattening one level of `<optgroup>`.
    fn collect_options(&self, select: u16, out: &mut [u16; MAX_SEL_OPTS]) -> usize {
        let mut n = 0usize;
        let mut child = self.dom.node(select).first;
        let mut guard = 0u32;
        while child != NIL && guard < 64 {
            guard += 1;
            let nd = self.dom.node(child);
            if nd.tag == Tag::Option {
                if n < out.len() {
                    out[n] = child;
                    n += 1;
                }
            } else if nd.tag == Tag::Optgroup {
                let mut g = nd.first;
                let mut g2 = 0u32;
                while g != NIL && g2 < 64 {
                    g2 += 1;
                    if self.dom.node(g).tag == Tag::Option && n < out.len() {
                        out[n] = g;
                        n += 1;
                    }
                    g = self.dom.node(g).next;
                }
            }
            child = nd.next;
        }
        n
    }

    /// Open the menu of a `<select>`, anchored under its box.
    fn open_select(&mut self, node: u16) {
        let mut opts = [NIL; MAX_SEL_OPTS];
        let n = self.collect_options(node, &mut opts);
        if n == 0 {
            self.close_select();
            return;
        }
        let mut rect = Rect::ZERO;
        let mut i = 0usize;
        while i < self.frags.count {
            let f = &self.frags.items[i];
            if f.kind == FragKind::Field && f.node == node {
                rect = f.rect;
                break;
            }
            i += 1;
        }
        let gap = self.zoom_px(2);
        let h = n as i32 * self.sel_row() + self.zoom_px(4);
        let mut y = rect.bottom() + gap;
        if y + h > self.frags.height.max(rect.bottom()) && rect.y - h - gap >= 0 {
            y = rect.y - h - gap;
        }
        self.sel_rect = Rect {
            x: rect.x,
            y,
            w: rect.w.max(self.zoom_px(72)),
            h,
        };
        self.sel_opts = opts;
        self.sel_n = n as u8;
        // Highlight the option matching the current value (or the one the
        // parser marked selected next to it).
        let mut want = [0u8; 96];
        let mut want_text = [0u8; 96];
        let wn = copy_bytes(self.dom.text.bytes(self.dom.node(node).value), &mut want);
        let tn = copy_bytes(self.dom.text.bytes(self.dom.node(node).text), &mut want_text);
        let mut sel = 0u8;
        let mut k = 0usize;
        while k < n {
            let od = self.dom.node(opts[k]);
            let v = self.dom.text.bytes(od.value);
            let t = self.dom.text.bytes(od.text);
            let val_match = (v == &want[..wn]) && wn > 0;
            let text_match = v.is_empty() && (t == &want_text[..tn]) && tn > 0;
            if od.checked || val_match || text_match {
                sel = k as u8;
                break;
            }
            k += 1;
        }
        self.sel_sel = sel;
        self.select = node;
        self.focus = node;
        self.caret = 0;
    }

    /// Commit a `<select>` row: the option's value (or label) becomes the
    /// select's value, and its label becomes the visible text.
    fn pick_option(&mut self, opt: u16) {
        let sel = self.select;
        if sel == NIL {
            self.close_select();
            return;
        }
        let od = self.dom.node(opt);
        let mut val = [0u8; 128];
        let mut label = [0u8; 128];
        let vn = copy_bytes(self.dom.text.bytes(od.value), &mut val);
        let ln = copy_bytes(self.dom.text.bytes(od.text), &mut label);
        let picked: &[u8] = if vn > 0 { &val[..vn] } else { &label[..ln] };
        let v = self.dom.text.intern(picked);
        let t = self.dom.text.intern(&label[..ln]);
        self.dom.node_mut(sel).value = v;
        self.dom.node_mut(sel).text = t;
        // Mirror the choice onto the option nodes.
        let mut i = 0usize;
        while i < self.sel_n as usize {
            let o = self.sel_opts[i];
            self.dom.node_mut(o).checked = o == opt;
            i += 1;
        }
        self.close_select();
        self.focus = sel;
        self.caret = 0;
        self.refresh_layout();
    }

    fn reset_form(&mut self, node: u16) {
        let form = self.form_of(node);
        let root = if form == NIL { self.dom.root } else { form };
        let mut n = root;
        while n != NIL {
            let nd = self.dom.node(n);
            if nd.ctl != 0 && n != form {
                let empty = self.dom.text.intern(b"");
                self.dom.node_mut(n).value = empty;
                self.dom.node_mut(n).checked = false;
            }
            n = self.dom.next_in_tree(n);
        }
    }

    /// Nearest `<form>` ancestor, or `NIL`.
    fn form_of(&self, node: u16) -> u16 {
        let mut n = node;
        while n != NIL {
            if self.dom.node(n).tag == Tag::Form {
                return n;
            }
            n = self.dom.node(n).parent;
        }
        NIL
    }

    /// Percent-encode form data (space becomes `+`, everything outside the
    /// RFC 3986 unreserved set becomes `%XX`).
    fn encode_pairs(&self, form: u16, node: u16, buf: &mut [u8; 1024]) -> usize {
        let mut n = 0usize;
        let root = if form == NIL { node } else { form };
        let mut walk = root;
        while walk != NIL && n + 8 < buf.len() {
            let nd = self.dom.node(walk);
            if walk != root && nd.ctl != 0 && nd.ctl != super::CTL_SUBMIT as u8
                && nd.ctl != super::CTL_RESET as u8 && nd.ctl != super::CTL_BUTTON as u8
                && nd.ctl != super::CTL_HIDDEN as u8
                && (nd.ctl != super::CTL_CHECKBOX as u8 || nd.checked)
                && (nd.ctl != super::CTL_RADIO as u8 || nd.checked)
                && !nd.name.is_empty()
            {
                let name = self.dom.str(nd.name);
                let value = self.dom.str(nd.value);
                if n > 0 {
                    buf[n] = b'&';
                    n += 1;
                }
                n += encode_form(name, &mut buf[n..]);
                buf[n] = b'=';
                n += 1;
                n += encode_form(value, &mut buf[n..]);
            }
            walk = self.dom.next_in_tree(walk);
        }
        n
    }

    /// Submit the form that owns `node` (GET appends to the URL, POST sends a
    /// body) and load the answer. Returns false when nothing was submitted.
    pub fn submit_form(&mut self, node: u16, width: i32, height: i32) -> bool {
        // Enter while a textarea is focused inserts a newline; it must not
        // submit the enclosing form (apps.rs routes the Enter key here).
        if node == self.focus && self.focus_is_textarea() {
            return self.newline();
        }
        let form = self.form_of(node);
        let mut data = [0u8; 1024];
        let dn = self.encode_pairs(form, node, &mut data);
        let action_str = if form != NIL { self.dom.str(self.dom.node(form).href) } else { "" };
        let method = if form != NIL { self.dom.node(form).method } else { 0 };
        let mut target = [0u8; 512];
        let tlen = if action_str.is_empty() {
            let n = self.url_len;
            target[..n].copy_from_slice(&self.url[..n]);
            n
        } else {
            let href = if form != NIL { self.dom.node(form).href } else { Str::EMPTY };
            self.resolve(href, &mut target)
        };
        if tlen == 0 {
            return false;
        }
        // Drop any query/fragment already present in the action.
        let mut t = 0usize;
        while t < tlen && target[t] != b'?' && target[t] != b'#' {
            t += 1;
        }
        let mut url = [0u8; 768];
        url[..t].copy_from_slice(&target[..t]);
        let mut ulen = t;
        let body = core::str::from_utf8(&data[..dn]).unwrap_or("");
        let ok = if method == 1 {
            self.set_status("Submitting...");
            let u = core::str::from_utf8(&url[..ulen]).unwrap_or("");
            self.post_form(u, body, width, height)
        } else {
            if dn > 0 && ulen + 1 + dn < url.len() {
                url[ulen] = b'?';
                ulen += 1;
                url[ulen..ulen + dn].copy_from_slice(&data[..dn]);
                ulen += dn;
            }
            let u = core::str::from_utf8(&url[..ulen]).unwrap_or("");
            self.set_status("Submitting...");
            self.load(u, width, height)
        };
        self.focus = NIL;
        self.caret = 0;
        self.close_select();
        ok
    }

    pub fn status_str(&self) -> &str {
        core::str::from_utf8(&self.status[..self.status_len]).unwrap_or("")
    }

    /// Fetch `url` and run the full pipeline on it.
    ///
    /// `url` may be an absolute `http(s)://` address, a `file://` URL or a
    /// local `/disk/...` path (handy for tests and for saved pages).
    pub fn load(&mut self, url: &str, width: i32, height: i32) -> bool {
        let mut norm = [0u8; 512];
        let n = normalize_url(url, &mut norm);
        if n == 0 {
            self.ok = false;
            self.set_status("Enter an address");
            return false;
        }
        let target = core::str::from_utf8(&norm[..n]).unwrap_or("");
        self.ok = false;
        self.set_status("Loading...");
        let local = local_path(target);
        let buf = page_buf();
        let got = if let Some(path) = local {
            read_local(path, buf)
        } else {
            let _ = k::mkdir("/disk/tmp");
            if !self.fetch(target, PAGE_TMP) {
                self.set_status("Could not fetch the page");
                return false;
            }
            read_local(PAGE_TMP, buf)
        };
        if got == 0 {
            self.set_status("Empty page");
            return false;
        }
        self.load_html(&buf[..got], target, width, height);
        if self.dom.count == 0 {
            self.set_status("Could not parse the page");
            return false;
        }
        self.load_images();
        self.ok = true;
        true
    }

    /// Fetch `target` into `dest` with the cookie jar applied.
    ///
    /// Anything the server sets is folded back into the jar, so a session that
    /// survives a reload keeps working.
    fn fetch(&mut self, target: &str, dest: &str) -> bool {
        let mut ck = [0u8; 512];
        let cn = cookies::header(target, &mut ck);
        let cookie = core::str::from_utf8(&ck[..cn]).unwrap_or("");
        let pairs: [(&str, &str); 1] = [("Cookie", cookie)];
        let headers: &[(&str, &str)] = if cn > 0 { &pairs } else { &[] };
        let ok = k::fetch_ex("GET", target, dest, "", headers, true, HDR_TMP).is_some();
        self.absorb_cookies(target);
        ok
    }

    fn absorb_cookies(&mut self, target: &str) {
        let mut hb = [0u8; 2048];
        let hn = read_local(HDR_TMP, &mut hb);
        if hn > 0 {
            cookies::store_from(target, &hb[..hn]);
        }
    }

    /// Form submission: POST `body` (already URL encoded) and load the answer.
    pub fn post_form(&mut self, target: &str, body: &str, width: i32, height: i32) -> bool {
        let mut ck = [0u8; 512];
        let cn = cookies::header(target, &mut ck);
        let cookie = core::str::from_utf8(&ck[..cn]).unwrap_or("");
        let pairs: [(&str, &str); 2] = [
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Cookie", cookie),
        ];
        let headers: &[(&str, &str)] = if cn > 0 { &pairs[..] } else { &pairs[..1] };
        let _ = k::mkdir("/disk/tmp");
        if k::fetch_ex("POST", target, PAGE_TMP, body, headers, true, HDR_TMP).is_none() {
            self.set_status("Could not submit the form");
            return false;
        }
        self.absorb_cookies(target);
        let buf = page_buf();
        let got = read_local(PAGE_TMP, buf);
        if got == 0 {
            self.set_status("Empty response");
            return false;
        }
        self.load_html(&buf[..got], target, width, height);
        self.load_images();
        self.ok = self.dom.count > 0;
        self.ok
    }

    /// Load a document that is already in memory (used by tests and
    /// `about:`-style local pages).
    pub fn load_bytes(&mut self, bytes: &[u8], url: &str, width: i32, height: i32) -> bool {
        self.load_html(bytes, url, width, height);
        self.load_images();
        self.ok = self.dom.count > 0;
        self.ok
    }

    /// Render `bytes` in memory without touching the global engine or the
    /// network. Used by the host render harness and by the start page.
    pub fn render_document(&mut self, bytes: &[u8], url: &str, width: i32, height: i32) -> bool {
        self.images.clear();
        self.load_bytes(bytes, url, width, height)
    }

    /// Reset the embedded image store (needed before rendering a second
    /// document into the same engine without leaking atlas memory).
    pub fn clear_images(&mut self) {
        self.images.clear();
        imap_reset();
        bmap_reset();
        ggrad_reset();
    }

    /// Fetch and decode the images referenced by the document.
    ///
    /// Image loading is best effort: a failure leaves a placeholder box, it
    /// never fails the page. Only the first `image::MAX_PER_PAGE` images are
    /// considered so a gallery cannot stall the UI for minutes.
    pub fn load_images(&mut self) {
        self.dbg = [0; 8];
        unsafe {
            *core::ptr::addr_of_mut!(BG_STAGE) = [0; 6];
        }
        queue_reset();
        img_slots_reset();
        let mut buf = image_buf();
        let mut node = 0u16;
        // Walk the whole document: stopping the scan when the download queue is
        // full would leave later pictures (footers, second logos) untouched.
        while node != NIL {
            self.dbg[1] += 1;
            let nd = self.dom.node(node);
            if nd.tag == Tag::Img && !nd.src.is_empty() {
                self.dbg[2] += 1;
                self.dbg[3] += 1;
                // Inline data: URIs never touch the network.
                let src_bytes = self.dom.text.bytes(nd.src);
                if src_bytes.len() > 5 && src_bytes[..5].eq_ignore_ascii_case(b"data:") {
                    if let Some(key) = image::decode(src_bytes, &mut self.images) {
                        attach_key(&mut self.frags, node, key);
                        imap_add(node, key);
                        set_relayout_dirty(true);
                        self.dbg[0] += 1;
                    }
                    node = self.dom.next_in_tree(node);
                    continue;
                }
                let mut path = [0u8; 512];
                let plen = self.resolve(nd.src, &mut path);
                if plen > 1 {
                    self.dbg[4] += 1;
                    let target = core::str::from_utf8(&path[..plen]).unwrap_or("");
                    // WebP is still unsupported: mark the fragment as
                    // deliberately blank instead of leaving a placeholder box
                    // where a site's logo belongs.
                    if has_suffix_ci(target, ".webp") {
                        self.dbg[5] += 1;
                        self.note_fail(target.as_bytes());
                        mark_hidden(&mut self.frags, node);
                        node = self.dom.next_in_tree(node);
                        continue;
                    }
                    // Local images cost nothing to read; remote ones go
                    // through the asynchronous queue so the page paints now
                    // and pictures fill in as they arrive.
                    if let Some(local) = local_path(target) {
                        self.dbg[5] += 1;
                        let got = read_local(local, buf);
                        if got > 0 {
                            self.dbg[6] += got as u32;
                            if let Some(key) = image::decode(&buf[..got], &mut self.images) {
                                attach_key(&mut self.frags, node, key);
                                imap_add(node, key);
                                set_relayout_dirty(true);
                                self.dbg[0] += 1;
                            } else {
                                self.note_fail(target.as_bytes());
                            }
                        } else {
                            self.note_fail(target.as_bytes());
                        }
                    } else if (queue_len() as usize) < IMG_Q_MAX && queue_push(node) {
                        // queued for step_images()
                    }
                }
            }
            node = self.dom.next_in_tree(node);
        }
        self.dbg[7] = self.images.count as u32; /* DIAG */
        self.dbg[6] = self.frags.count as u32; /* DIAG */
        // CSS background-image / mask-image references: icons, logos and
        // sprite masks.  These run after the <img> list so article pictures
        // keep priority in the image budget.
        let mut snode = 0u16;
        while snode != NIL && bmap_len() < BMAP_MAX {
            let st = self.styles.get(snode);
            if !st.bg_img.is_empty() || !st.mask_img.is_empty() {
                unsafe {
                    (*core::ptr::addr_of_mut!(BG_STAGE))[0] += 1;
                }
                let mut kind = 1u8;
                while kind <= 2u8 {
                    let src = if kind == 1 { st.bg_img } else { st.mask_img };
                    if src.is_empty() {
                        kind += 1;
                        continue;
                    }
                    let tint = style_tint(&st, kind);
                    // Gradient text is not a URL: `apply_bg_grads` rasterises
                    // it straight into the image store.
                    let bytes = crate::web::css::grid_text(&self.dom, src);
                    if is_gradient(bytes) {
                        kind += 1;
                        continue;
                    }
                    if bytes.len() > 5 && bytes[..5].eq_ignore_ascii_case(b"data:") {
                        if let Some(key) =
                            decode_data_uri(bytes, &mut self.images, tint, buf)
                        {
                            bmap_add(snode, key, if kind == 2 { 1 } else { 0 });
                            set_relayout_dirty(true);
                            self.dbg[0] += 1;
                            unsafe {
                                (*core::ptr::addr_of_mut!(BG_STAGE))[4] += 1;
                            }
                        }
                        kind += 1;
                        continue;
                    }
                    let mut path = [0u8; 512];
                    let plen = self.resolve(src, &mut path);
                    if plen > 1 {
                        unsafe {
                            (*core::ptr::addr_of_mut!(BG_STAGE))[1] += 1;
                        }
                        let target = core::str::from_utf8(&path[..plen]).unwrap_or("");
                        if let Some(local) = local_path(target) {
                            unsafe {
                                (*core::ptr::addr_of_mut!(BG_STAGE))[2] += 1;
                            }
                            let got = read_local(local, buf);
                            if got > 0 {
                                unsafe {
                                    (*core::ptr::addr_of_mut!(BG_STAGE))[3] += 1;
                                }
                                if let Some(key) =
                                    image::decode_tinted(&buf[..got], &mut self.images, tint)
                                {
                                    bmap_add(snode, key, if kind == 2 { 1 } else { 0 });
                                    set_relayout_dirty(true);
                                    self.dbg[0] += 1;
                                    unsafe {
                                        (*core::ptr::addr_of_mut!(BG_STAGE))[4] += 1;
                                    }
                                }
                            }
                        } else if (queue_len() as usize) < IMG_Q_MAX {
                            queue_push_kind(snode, kind);
                        }
                    }
                    kind += 1;
                }
            }
            snode = self.dom.next_in_tree(snode);
        }
        unsafe {
            (*core::ptr::addr_of_mut!(BG_STAGE))[5] = bmap_len() as u32;
        }
        // Local pictures are already decoded, so their boxes are known now;
        // remote ones settle later through settle().
        if relayout_dirty() {
            set_relayout_dirty(false);
            self.relayout_boxes();
        }
        self.step_styles();
        self.step_images();
        self.write_debug();
    }

    /// Dump image-pipeline counters to `/disk/tmp/web_dbg.txt` when the flag
    /// file `/disk/tmp/web_dbg_on` exists.
    ///
    /// The host harness prints the same numbers, but a device has no stdout we
    /// can read back reliably, and "the picture did not appear" is otherwise
    /// indistinguishable from "the decoder refused it" or "the download was
    /// still queued". Dropping a file in the disk root turns on the trace, so
    /// it costs nothing in normal use.
    pub fn write_debug(&self) {
        let mut on = [0u8; 8];
        let mut h = match k::open("/disk/tmp/web_dbg_on") {
            Some(h) => h,
            None => return,
        };
        let n = k::read_file(h, 0, &mut on);
        k::close(h);
        if n == 0 && on[0] == 0 {
            return;
        }
        let mut buf = [b' '; 1024];
        let mut at = 0usize;
        let labels: [&[u8]; 8] = [
            b"decoded=",
            b"walk=",
            b"imgtags=",
            b"src=",
            b"resolved=",
            b"local=",
            b"bytes=",
            b"decoded2=",
        ];
        let mut i = 0;
        while i < 8 {
            let mut j = 0;
            while j < labels[i].len() {
                buf[at] = labels[i][j];
                at += 1;
                j += 1;
            }
            at = dbg_u32(&mut buf, at, self.dbg[i] as u64);
            buf[at] = b' ';
            at += 1;
            i += 1;
        }
        if self.dbg_fail_len > 0 && at + 8 < buf.len() {
            let head = b"fail=";
            let mut j = 0usize;
            while j < head.len() && at < buf.len() {
                buf[at] = head[j];
                at += 1;
                j += 1;
            }
            let mut k2 = 0usize;
            while k2 < self.dbg_fail_len && at < buf.len() {
                buf[at] = self.dbg_fail[k2];
                at += 1;
                k2 += 1;
            }
            if at < buf.len() {
                buf[at] = b' ';
                at += 1;
            }
        }
        let mut tail: [(&[u8], u64); 4] = [
            (b"qlen=", queue_len() as u64),
            (b"bmap=", bmap_len() as u64),
            // Node-budget pressure: a page whose DOM fills the arena silently
            // loses its tail, which looks like a truncated document.
            (b"nodes=", self.dom.count as u64),
            (b"ncap=", crate::web::MAX_NODES as u64),
        ];
        let mut t = 0;
        while t < tail.len() {
            let mut j = 0;
            while j < tail[t].0.len() {
                buf[at] = tail[t].0[j];
                at += 1;
                j += 1;
            }
            at = dbg_u32(&mut buf, at, tail[t].1);
            buf[at] = b' ';
            at += 1;
            t += 1;
        }
        buf[at] = b'\n';
        at += 1;
        let _ = k::mkdir("/disk/tmp");
        if let Some(wh) = k::create("/disk/tmp/web_dbg.txt") {
            k::write_file(wh, 0, &buf[..at]);
            k::close(wh);
        }
    }

    /// Remember the path of an image that failed, for the debug dump.
    fn note_fail(&mut self, path: &[u8]) {
        if self.dbg_fail_len >= self.dbg_fail.len() {
            return;
        }
        let mut i = 0usize;
        while i < path.len() && self.dbg_fail_len < self.dbg_fail.len() {
            self.dbg_fail[self.dbg_fail_len] = path[i];
            self.dbg_fail_len += 1;
            i += 1;
        }
        if self.dbg_fail_len < self.dbg_fail.len() {
            self.dbg_fail[self.dbg_fail_len] = b'|';
            self.dbg_fail_len += 1;
        }
    }

    /// Advance the background image download by (at most) one picture.
    /// Returns true when the page should be repainted.
    pub fn step_images(&mut self) -> bool {
        if !sheets_done() {
            return false;
        }
        let mut advanced = false;
        // 1. Fill every free slot from the queue: four pictures travel at once.
        //    The entry stays in the queue only until its request is accepted.
        while queue_pos() < queue_len() {
            let slot = match img_slot_free() {
                Some(s) => s,
                None => break,
            };
            let node = queue_get(queue_pos());
            let kind = queue_kind(queue_pos());
            queue_advance();
            let st = self.styles.get(node);
            let src = match kind {
                1 => st.bg_img,
                2 => st.mask_img,
                _ => self.dom.node(node).src,
            };
            let mut path = [0u8; 512];
            let plen = if src.is_empty() {
                0
            } else {
                self.resolve(src, &mut path)
            };
            if plen <= 1 {
                continue;
            }
            let target = core::str::from_utf8(&path[..plen]).unwrap_or("");
            img_note_start();
            if k::fetch_async_slot(target, img_slot_name(slot), "", "", slot as u64) {
                img_slot_set(slot, node, kind);
            } else {
                self.note_fail(target.as_bytes());
            }
            advanced = true;
        }
        // 2. Poll every slot; arrivals are queued in completion order.
        let mut slot = 0usize;
        while slot < IMG_SLOTS {
            if img_slot_state(slot) == IMG_SLOT_BUSY {
                let mut progress = [0u64; 3];
                if k::fetch_progress_slot(slot as u64, &mut progress) {
                    match progress[2] {
                        2 => {
                            img_slot_mark_ready(slot);
                            advanced = true;
                        }
                        3 => {
                            let node = img_slot_node(slot);
                            let kind = img_slot_kind(slot);
                            let st = self.styles.get(node);
                            let mut path = [0u8; 512];
                            let src = match kind {
                                1 => st.bg_img,
                                2 => st.mask_img,
                                _ => self.dom.node(node).src,
                            };
                            let plen = if src.is_empty() {
                                0
                            } else {
                                self.resolve(src, &mut path)
                            };
                            if plen > 1 {
                                let target = core::str::from_utf8(&path[..plen]).unwrap_or("");
                                self.note_fail(target.as_bytes());
                            }
                            img_slot_clear(slot);
                            advanced = true;
                        }
                        _ => {}
                    }
                }
            }
            slot += 1;
        }
        // 3. Decode at most one arrival per step: the decoder is a single
        //    instance, so slots overlap the fetch but not the decode.
        if let Some(slot) = img_slot_take_ready() {
            let node = img_slot_node(slot);
            let kind = img_slot_kind(slot);
            let mut buf = image_buf();
            let got = read_local(img_slot_name(slot), buf);
            if got > 0 {
                self.dbg[6] += got as u32;
                let st = self.styles.get(node);
                let tint = style_tint(&st, kind);
                if let Some(key) = image::decode_tinted(&buf[..got], &mut self.images, tint) {
                    if let Some(img) = self.images.get(key) {
                        let mut line = [0u8; 360];
                        let mut used = 0usize;
                        img_put_bytes(&mut line, &mut used, b"web img: ok ");
                        img_put_int(&mut line, &mut used, img.w as u64);
                        img_put_bytes(&mut line, &mut used, b"x");
                        img_put_int(&mut line, &mut used, img.h as u64);
                        img_put_bytes(&mut line, &mut used, b" src ");
                        img_put_int(&mut line, &mut used, img.src_w as u64);
                        img_put_bytes(&mut line, &mut used, b"x");
                        img_put_int(&mut line, &mut used, img.src_h as u64);
                        img_put_bytes(&mut line, &mut used, b" px=");
                        img_put_int(&mut line, &mut used, img.px as u64);
                        let mut path = [0u8; 512];
                        let src = match kind {
                            1 => st.bg_img,
                            2 => st.mask_img,
                            _ => self.dom.node(node).src,
                        };
                        let plen = if src.is_empty() { 0 } else { self.resolve(src, &mut path) };
                        if plen > 1 {
                            if let Ok(p) = core::str::from_utf8(&path[..plen]) {
                                img_put_bytes(&mut line, &mut used, b" url=");
                                img_put_bytes(&mut line, &mut used, p.as_bytes());
                            }
                        }
                        if let Ok(text) = core::str::from_utf8(&line[..used]) {
                            k::print(text);
                        }
                        k::print("\n");
                    }
                    if kind == 0 {
                        attach_key(&mut self.frags, node, key);
                        imap_add(node, key);
                    } else {
                        bmap_add(node, key, if kind == 2 { 1 } else { 0 });
                    }
                    set_relayout_dirty(true);
                    self.dbg[0] += 1;
                    self.dbg[7] += 1;
                    unsafe {
                        *core::ptr::addr_of_mut!(IMG_DONE_N) += 1;
                    }
                } else {
                    let mut path = [0u8; 512];
                    let src = match kind {
                        1 => st.bg_img,
                        2 => st.mask_img,
                        _ => self.dom.node(node).src,
                    };
                    let plen = if src.is_empty() {
                        0
                    } else {
                        self.resolve(src, &mut path)
                    };
                    if plen > 1 {
                        let target = core::str::from_utf8(&path[..plen]).unwrap_or("");
                        self.note_fail(target.as_bytes());
                        // One line, built by hand: `k::print` per fragment
                        // would arrive as separate logcat entries.
                        let mut line = [0u8; 360];
                        let mut used = 0usize;
                        img_put_bytes(&mut line, &mut used, b"web img: decode failed kind=");
                        img_put_int(&mut line, &mut used, kind as u64);
                        img_put_bytes(&mut line, &mut used, b" got=");
                        img_put_int(&mut line, &mut used, got as u64);
                        img_put_bytes(&mut line, &mut used, b" n=");
                        img_put_int(&mut line, &mut used, self.images.count as u64);
                        img_put_bytes(&mut line, &mut used, b" used=");
                        img_put_int(&mut line, &mut used, self.images.used as u64);
                        img_put_bytes(&mut line, &mut used, b" url=");
                        img_put_bytes(&mut line, &mut used, target.as_bytes());
                        if let Ok(text) = core::str::from_utf8(&line[..used]) {
                            k::print(text);
                        }
                        k::print("\n");
                    }
                }
            }
            img_slot_clear(slot);
            advanced = true;
        }
        img_log_done();
        advanced || img_busy_any()
    }
}

// -- external stylesheet queue ---------------------------------------------
//
// A page's `<link rel=stylesheet>` sheets are downloaded one at a time, after
// the document is already on screen; every arrival re-runs the cascade and the
// layout, which is what makes a site's real look appear a moment after the
// text.

// Keep in step with `MAX_SHEETS`: the queue is filled from that many `<link>`
// nodes, so a smaller queue would drop what the collection step accepted.
const SHEET_Q_MAX: usize = 12;
static mut SHEET_Q: [(u16, crate::web::Str); SHEET_Q_MAX] =
    [(NIL, crate::web::Str::EMPTY); SHEET_Q_MAX];
static mut SHEET_QN: u8 = 0;
static mut SHEET_AT: u8 = 0;
static mut SHEET_BUSY_B: bool = false;

fn sheet_reset() {
    unsafe {
        *core::ptr::addr_of_mut!(SHEET_QN) = 0;
        *core::ptr::addr_of_mut!(SHEET_AT) = 0;
        *core::ptr::addr_of_mut!(SHEET_BUSY_B) = false;
    }
}

fn sheet_len() -> u8 {
    unsafe { *core::ptr::addr_of!(SHEET_QN) }
}

fn sheet_pos() -> u8 {
    unsafe { *core::ptr::addr_of!(SHEET_AT) }
}

fn sheet_busy() -> bool {
    unsafe { *core::ptr::addr_of!(SHEET_BUSY_B) }
}

fn sheet_set_busy(busy: bool) {
    unsafe {
        *core::ptr::addr_of_mut!(SHEET_BUSY_B) = busy;
    }
}

fn sheet_get(at: u8) -> (u16, crate::web::Str) {
    unsafe { (*core::ptr::addr_of!(SHEET_Q))[at as usize] }
}

fn sheet_push(node: u16, href: crate::web::Str) -> bool {
    unsafe {
        let n = *core::ptr::addr_of!(SHEET_QN) as usize;
        if n >= SHEET_Q_MAX {
            return false;
        }
        (*core::ptr::addr_of_mut!(SHEET_Q))[n] = (node, href);
        *core::ptr::addr_of_mut!(SHEET_QN) = (n + 1) as u8;
        true
    }
}

fn sheet_advance() {
    unsafe {
        let at = *core::ptr::addr_of!(SHEET_AT);
        *core::ptr::addr_of_mut!(SHEET_AT) = at.saturating_add(1);
    }
}

/// False while any stylesheet is still queued or in flight; pictures wait for
/// the sheets because the two share the one asynchronous download slot.
fn sheets_done() -> bool {
    !sheet_busy() && sheet_pos() >= sheet_len()
}

// -- image key map ---------------------------------------------------------
//
// A restyle rebuilds every fragment, which drops the image keys.  The map
// remembers which picture belongs to which `<img>` node so they can be put
// back without downloading anything again.

/// Set when a picture arrived after layout, so the boxes need one more pass.
static mut RELAYOUT_DIRTY: bool = false;

fn relayout_dirty() -> bool {
    unsafe { *core::ptr::addr_of!(RELAYOUT_DIRTY) }
}

fn set_relayout_dirty(dirty: bool) {
    unsafe {
        *core::ptr::addr_of_mut!(RELAYOUT_DIRTY) = dirty;
    }
}

const IMG_MAP_MAX: usize = crate::web::MAX_IMAGES;
static mut IMG_MAP: [(u16, u16); IMG_MAP_MAX] = [(0, 0); IMG_MAP_MAX];
static mut IMG_MAP_N: usize = 0;

fn imap_reset() {
    unsafe {
        *core::ptr::addr_of_mut!(IMG_MAP_N) = 0;
    }
}

fn imap_add(node: u16, key: u16) {
    unsafe {
        let n = *core::ptr::addr_of!(IMG_MAP_N);
        if n >= IMG_MAP_MAX {
            return;
        }
        (*core::ptr::addr_of_mut!(IMG_MAP))[n] = (node, key);
        *core::ptr::addr_of_mut!(IMG_MAP_N) = n + 1;
    }
}

fn imap_apply(frags: &mut FragList) {
    unsafe {
        let n = *core::ptr::addr_of!(IMG_MAP_N);
        let map = core::ptr::addr_of!(IMG_MAP);
        let mut i = 0usize;
        while i < frags.count {
            if frags.items[i].kind == FragKind::Image && frags.items[i].img == 0 {
                let node = frags.items[i].node;
                let mut j = 0usize;
                while j < n {
                    let (mnode, key) = (*map)[j];
                    if mnode == node {
                        frags.items[i].img = key.saturating_add(1);
                        break;
                    }
                    j += 1;
                }
            }
            i += 1;
        }
    }
}

/// Case-insensitive ASCII equality for viewport attribute names and values.
fn eq_ci(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0usize;
    while i < a.len() {
        if a[i].to_ascii_lowercase() != b[i].to_ascii_lowercase() {
            return false;
        }
        i += 1;
    }
    true
}

/// Trim ASCII whitespace from both ends of a byte slice.
fn trim_ws(b: &[u8]) -> &[u8] {
    let mut s = 0usize;
    let mut e = b.len();
    while s < e && is_html_ws(b[s]) {
        s += 1;
    }
    while e > s && is_html_ws(b[e - 1]) {
        e -= 1;
    }
    &b[s..e]
}

/// Parse `<meta name="viewport" content="...">` out of a raw document.
/// Returns `(kind, width_px, scale_per_mille)` with kind 0 = no declaration,
/// 1 = `width=device-width`, 2 = explicit pixel width.
fn parse_viewport_meta(src: &[u8]) -> (u8, i32, i32) {
    let mut i = 0usize;
    while i + 4 < src.len() {
        if src[i] == b'<' && eq_ci(&src[i + 1..i + 5], b"meta") {
            let after = src.get(i + 5).copied().unwrap_or(b'>');
            if after == b' ' || after == b'\t' || after == b'\n' || after == b'\r'
                || after == b'/' || after == b'>'
            {
                let mut name = (0usize, 0usize);
                let mut content = (0usize, 0usize);
                let end = scan_attrs(src, i + 5, &mut name, &mut content);
                if name.1 > name.0
                    && eq_ci(trim_ws(&src[name.0..name.1]), b"viewport")
                    && content.1 > content.0
                {
                    return parse_viewport_content(&src[content.0..content.1]);
                }
                i = end.max(i + 5);
                continue;
            }
        }
        i += 1;
    }
    (0, 0, 0)
}

/// Scan tag attributes starting at `i`, recording the `name` and `content`
/// value ranges; returns the index just past the closing `>`.
fn scan_attrs(src: &[u8], mut i: usize, name: &mut (usize, usize), content: &mut (usize, usize)) -> usize {
    while i < src.len() {
        while i < src.len() && is_html_ws(src[i]) {
            i += 1;
        }
        if i >= src.len() {
            break;
        }
        if src[i] == b'>' {
            return i + 1;
        }
        if src[i] == b'/' {
            i += 1;
            continue;
        }
        let start = i;
        while i < src.len()
            && !is_html_ws(src[i])
            && src[i] != b'='
            && src[i] != b'>'
            && src[i] != b'/'
        {
            i += 1;
        }
        let key_end = i;
        while i < src.len() && is_html_ws(src[i]) {
            i += 1;
        }
        let mut vstart = 0usize;
        let mut vend = 0usize;
        if i < src.len() && src[i] == b'=' {
            i += 1;
            while i < src.len() && is_html_ws(src[i]) {
                i += 1;
            }
            if i < src.len() && (src[i] == b'"' || src[i] == b'\'') {
                let q = src[i];
                i += 1;
                vstart = i;
                while i < src.len() && src[i] != q {
                    i += 1;
                }
                vend = i;
                if i < src.len() {
                    i += 1;
                }
            } else {
                vstart = i;
                while i < src.len() && !is_html_ws(src[i]) && src[i] != b'>' {
                    i += 1;
                }
                vend = i;
            }
        }
        if key_end > start {
            if eq_ci(&src[start..key_end], b"name") {
                *name = (vstart, vend);
            } else if eq_ci(&src[start..key_end], b"content") {
                *content = (vstart, vend);
            }
        }
    }
    src.len()
}

/// Parse the viewport `content` attribute: `width=` and `initial-scale=`.
fn parse_viewport_content(c: &[u8]) -> (u8, i32, i32) {
    let mut kind = 0u8;
    let mut width = 0i32;
    let mut scale = 0i32;
    let mut i = 0usize;
    while i < c.len() {
        while i < c.len() && (is_html_ws(c[i]) || c[i] == b',' || c[i] == b';') {
            i += 1;
        }
        let ks = i;
        while i < c.len() && c[i] != b'=' && c[i] != b',' && c[i] != b';' {
            i += 1;
        }
        let ke = i;
        if i < c.len() && c[i] == b'=' {
            i += 1;
            let vs = i;
            while i < c.len() && c[i] != b',' && c[i] != b';' {
                i += 1;
            }
            let key = trim_ws(&c[ks..ke]);
            let val = trim_ws(&c[vs..i]);
            if eq_ci(key, b"width") {
                if eq_ci(val, b"device-width") {
                    kind = 1;
                    width = 0;
                } else if let Some(px) = parse_px_value(val) {
                    kind = 2;
                    width = px;
                }
            } else if eq_ci(key, b"initial-scale") {
                if let Some(s) = parse_scale_value(val) {
                    scale = s;
                }
            }
        }
        if i < c.len() {
            i += 1;
        }
    }
    (kind, width, scale)
}

/// Parse an integer CSS px width ("980", "1280px"); 0 when malformed.
fn parse_px_value(v: &[u8]) -> Option<i32> {
    let mut i = 0usize;
    let mut n = 0i32;
    while i < v.len() && v[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((v[i] - b'0') as i32);
        if n > MAX_LAYOUT_W as i32 {
            n = MAX_LAYOUT_W as i32;
        }
        i += 1;
    }
    if i == 0 {
        return None;
    }
    // A trailing "px" is tolerated; anything else is ignored.
    if i < v.len() && (v[i] == b'p' || v[i] == b'P') {
        i += 1;
        if i < v.len() && (v[i] == b'x' || v[i] == b'X') {
            i += 1;
        }
    }
    if i != v.len() {
        return None;
    }
    Some(n)
}

/// Parse `initial-scale`/`maximum-scale` style decimals into per mille.
fn parse_scale_value(v: &[u8]) -> Option<i32> {
    let mut i = 0usize;
    let mut n = 0i32;
    let mut frac = 0i32;
    let mut frac_digits = 0u32;
    while i < v.len() && v[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((v[i] - b'0') as i32);
        i += 1;
    }
    if i < v.len() && v[i] == b'.' {
        i += 1;
        while i < v.len() && v[i].is_ascii_digit() && frac_digits < 3 {
            frac = frac * 10 + (v[i] - b'0') as i32;
            frac_digits += 1;
            i += 1;
        }
        while frac_digits < 3 {
            frac *= 10;
            frac_digits += 1;
        }
    }
    if i != v.len() || (n == 0 && frac == 0) {
        return None;
    }
    Some(n.saturating_mul(1000).saturating_add(frac))
}

/// CSS layout width for a document's viewport declaration.
///
/// `width=device-width` means "the site is mobile": lay it out at
/// [`DEFAULT_MOBILE_W`] (340 CSS px), which is what makes text readable on a
/// 480 px screen. The window is then 1.4x wider than the viewport, so the
/// default zoom is above 100% and the page fills the screen.
fn plan_layout_w(kind: u8, vp_w: i32, content_w: i32) -> i64 {
    let w = match kind {
        1 => DEFAULT_MOBILE_W,
        2 => vp_w as i64,
        _ => {
            // No declaration: the desktop 980 px fallback, which needs the
            // content width to know the scale; layout width stays 980.
            let _ = content_w;
            DEFAULT_LAYOUT_W
        }
    };
    w.clamp(MIN_LAYOUT_W, MAX_LAYOUT_W)
}

/// Per-mille paint scale for a layout width, honouring a pinned user zoom and
/// an explicit `initial-scale`.
///
/// Without an explicit scale the page is shrunk to fit the content width. The
/// default 980 px viewport rounds to the nearest per mille (440 -> 449), while
/// an author-declared pixel width floors so the declared width is not cropped
/// at the right edge (1280 -> 343).
fn plan_zoom(kind: u8, layout_w: i64, content_w: i32, override_zoom: i32, scale: i32) -> i64 {
    if override_zoom > 0 {
        return (override_zoom as i64).clamp(MIN_ZOOM, MAX_ZOOM);
    }
    // A mobile viewport is laid out at DEFAULT_MOBILE_W CSS px regardless of
    // `initial-scale`, because that value describes a real phone's density
    // (320-350 CSS px across a 1080 px panel), not a scale factor for our
    // 480 px framebuffer. Keeping it would lay the page out at 480 CSS px,
    // which is what makes the text look oversized next to a real engine.
    if kind == 1 {
        let cw = content_w.max(1) as i64;
        let lw = layout_w.max(1);
        return ((cw * 1000 + lw / 2) / lw).clamp(MIN_ZOOM, MAX_ZOOM);
    }
    if scale > 0 {
        return (scale as i64).clamp(MIN_ZOOM, MAX_ZOOM);
    }
    let cw = content_w.max(1) as i64;
    let lw = layout_w.max(1);
    let z = if kind == 2 {
        cw * 1000 / lw
    } else {
        (cw * 1000 + lw / 2) / lw
    };
    z.clamp(MIN_ZOOM, MAX_ZOOM)
}

/// Layout width for a paint scale, in CSS px.
///
/// The layout viewport is the window seen through the zoom, so zooming in
/// narrows it (100% on a 480 px screen = 480 CSS px wide; 200% = 240). Pages
/// that declare an explicit `width=` keep that width; their zoom is a pure
/// paint scale. `full_screen` also lands here because its zoom is chosen by
/// [`plan_zoom`] to make the design width fit.
fn layout_w_for_zoom(kind: u8, vp_w: i32, content_w: i32, zoom: i64) -> i64 {
    // Desktop fallback and explicit-width pages keep their design width: for
    // them the zoom is a paint scale, exactly like a desktop browser's page
    // zoom (the layout does not reflow). Only `width=device-width` pages are
    // laid out at the window width seen through the zoom, which is what makes
    // pinch-zoom on a mobile page reflow the text.
    if kind != 1 {
        return plan_layout_w(kind, vp_w, content_w);
    }
    let cw = content_w.max(1) as i64;
    let z = zoom.max(1);
    ((cw * 1000 + z / 2) / z).clamp(MIN_LAYOUT_W, MAX_LAYOUT_W)
}

/// Host harness probe: layout width and per-mille zoom for a raw document.
/// `out[0] = layout_w`, `out[1] = zoom`; returns 1 on success.
#[no_mangle]
pub extern "C" fn kimi_test_viewport(
    html: *const u8,
    len: usize,
    content_w: i32,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if out.is_null() || cap < 2 {
        return 0;
    }
    let content_w = if content_w > 0 { content_w } else { 440 };
    let src: &[u8] = if html.is_null() || len == 0 {
        b""
    } else {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        unsafe { core::slice::from_raw_parts(html, len) }
    };
    let (kind, w, scale) = parse_viewport_meta(src);
    let lw = plan_layout_w(kind, w, content_w);
    let z = plan_zoom(kind, lw, content_w, 0, scale);
    // SAFETY: `cap >= 2` was checked above and `out` is not null.
    unsafe {
        *out = lw as u64;
        *out.add(1) = z as u64;
    }
    1
}

/// Host harness probe: layout width, layout height and per-mille zoom for a
/// raw document, plus the result of one gesture operation.
///
/// `ops` bits: 1 = tap toggle (`toggle_zoom`), 2 = pinch from 100 px to 200 px
/// around the centre, 4 = `set_zoom(1000)`, 8 = pinch all the way out,
/// 16 = tap toggle twice (must return to the presentation it started in).
/// `out[0] = layout_w`, `out[1] = layout_h`, `out[2] = zoom`,
/// `out[3] = full_screen`, `out[4] = fit_zoom`, `out[5] = scroll_y`;
/// returns 1 on success, 0 when the probe could not run.
#[no_mangle]
pub extern "C" fn kimi_test_viewport_zoom(
    html: *const u8,
    len: usize,
    page_w: i32,
    page_h: i32,
    ops: u32,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if out.is_null() || cap < 6 {
        return 0;
    }
    let src: &[u8] = if html.is_null() || len == 0 {
        b""
    } else {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        unsafe { core::slice::from_raw_parts(html, len) }
    };
    let e = engine();
    let (w, h) = (if page_w > 0 { page_w } else { 480 }, if page_h > 0 { page_h } else { 800 });
    e.load_html(src, "file:///disk/preview.html", w, h);
    if ops & 1 != 0 {
        e.toggle_zoom();
    }
    if ops & 2 != 0 {
        e.pinch_begin(w / 2, h / 2, 100);
        e.pinch_update(w / 2, h / 2, 200);
        e.pinch_end();
    }
    if ops & 4 != 0 {
        e.set_zoom(1000);
    }
    if ops & 8 != 0 {
        e.pinch_begin(w / 2, h / 2, 200);
        e.pinch_update(w / 2, h / 2, 20);
        e.pinch_end();
    }
    if ops & 16 != 0 {
        e.toggle_zoom();
        e.toggle_zoom();
    }
    // SAFETY: `cap >= 6` was checked above and `out` is not null.
    unsafe {
        *out = e.layout_w as u64;
        *out.add(1) = e.layout_h() as u64;
        *out.add(2) = e.zoom as u64;
        *out.add(3) = u64::from(e.full_screen);
        *out.add(4) = e.fit_zoom() as u64;
        *out.add(5) = e.vp.scroll_y as u64;
    }
    1
}

/// Host harness probe: one page tap at a window point.
///
/// Loads `html` at `page_w` x `page_h`, records the zoom before the tap, runs
/// `Engine::tap(x, y)` and reports the resulting state:
/// `out[0] = zoom before`, `out[1] = zoom after`, `out[2] = node at the point
/// (NIL when inert)`, `out[3] = scroll_y`, `out[4] = full_screen`.
/// Returns 1 on success, 0 when the probe could not run.
#[no_mangle]
pub extern "C" fn kimi_test_page_tap(
    html: *const u8,
    len: usize,
    page_w: i32,
    page_h: i32,
    x: i32,
    y: i32,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if out.is_null() || cap < 5 {
        return 0;
    }
    let src: &[u8] = if html.is_null() || len == 0 {
        b""
    } else {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        unsafe { core::slice::from_raw_parts(html, len) }
    };
    let e = engine();
    let (w, h) = (
        if page_w > 0 { page_w } else { 480 },
        if page_h > 0 { page_h } else { 800 },
    );
    e.load_html(src, "file:///disk/preview.html", w, h);
    let zoom_before = e.zoom;
    let node = e.node_at(x, y);
    let _ = e.tap(x, y, true);
    // SAFETY: `cap >= 5` was checked above and `out` is not null.
    unsafe {
        *out = zoom_before as u64;
        *out.add(1) = e.zoom as u64;
        *out.add(2) = node as u64;
        *out.add(3) = e.vp.scroll_y as u64;
        *out.add(4) = u64::from(e.full_screen);
    }
    1
}

// ---------------------------------------------------------------------------
    // TEMP probe: cascade audit (instrumentation only, no behaviour change).
// Written for the live Minerva page, where the engine drops most of the
// stylesheet while the same page lays out correctly in the offline harness.
// ---------------------------------------------------------------------------

/// Push one probe word, counting it even when it falls past `cap`.
fn audit_push(out: *mut u64, cap: usize, w: &mut usize, v: u64) {
    if *w < cap {
        // SAFETY: `out` has room for `cap` words and `w < cap`.
        unsafe { *out.add(*w) = v };
    }
    *w += 1;
}

/// Count `{` blocks in stylesheet text and how many of them open an at-rule.
///
/// A plain rule's prelude never contains `@`, so `blocks - ats` is how many
/// ordinary rules the text promises; comparing that with what the parser
/// accepted tells us if it bailed out part way through the block.
fn audit_rule_blocks(css: &[u8]) -> (u32, u32) {
    let mut blocks = 0u32;
    let mut ats = 0u32;
    let mut i = 0usize;
    while i < css.len() {
        if css[i] == b'{' {
            blocks = blocks.saturating_add(1);
            let mut j = i;
            let mut found = false;
            let mut steps = 0usize;
            while j > 0 && steps < 256 {
                j -= 1;
                steps += 1;
                let c = css[j];
                if c == b'@' {
                    found = true;
                    break;
                }
                if c == b'{' || c == b'}' || c == b';' {
                    break;
                }
            }
            if found {
                ats = ats.saturating_add(1);
            }
        }
        i += 1;
    }
    (blocks, ats)
}

/// Scratch sheet for parsing one `<style>` block in isolation.
static mut AUDIT_SHEET: crate::web::Sheet = crate::web::Sheet::EMPTY;

/// Parse `css` into the scratch sheet and return the rules it accepted.
fn audit_parse(css: &[u8]) -> usize {
    // SAFETY: single-threaded host probe, the scratch sheet is process wide.
    unsafe {
        let s = &mut *core::ptr::addr_of_mut!(AUDIT_SHEET);
        s.count = 0;
        crate::web::css::add_external(s, css, 0);
        s.count
    }
}

/// TEMP probe: load a page through the normal engine path and report what the
/// cascade collected.
///
/// Words written to `out`:
/// `[0]` dom nodes, `[1]` sheet rules, `[2]` style blocks with text,
/// `[3]` style bytes, `[4]` rules those blocks yield parsed alone,
/// `[5]` 1 when the sheet sits at `MAX_RULES`;
/// then per block (up to 16): node, bytes, alone, blocks, at-blocks, bail;
/// then nodes 150/155/158/196/197/198: id, display, font, alpha, w, h, lh, bg;
/// then up to 40 fragments: kind, node, x, y, w, h.
#[no_mangle]
pub extern "C" fn kimi_test_css_audit(
    html: *const u8,
    len: usize,
    width: i32,
    height: i32,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if out.is_null() || cap < 8 {
        return 0;
    }
    let src: &[u8] = if html.is_null() || len == 0 {
        b""
    } else {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        unsafe { core::slice::from_raw_parts(html, len) }
    };
    let e = engine();
    e.load_html(src, "file:///disk/audit.html", width, height);

    const BMAX: usize = 16;
    let mut bnodes = [0u32; BMAX];
    let mut bbytes = [0u32; BMAX];
    let mut balone = [0u32; BMAX];
    let mut bblocks = [0u32; BMAX];
    let mut bats = [0u32; BMAX];
    let mut nblocks = 0usize;
    let mut bytes_total = 0u64;
    let mut alone_total = 0u64;
    let count = e.dom.count;
    let mut i = 0usize;
    while i < count {
        if e.dom.nodes[i].tag == crate::web::Tag::Style {
            let c = e.dom.nodes[i].first;
            if c != crate::web::NIL && (c as usize) < count && e.dom.nodes[c as usize].is_text {
                let t = e.dom.nodes[c as usize].text;
                let b = e.dom.bytes(t);
                if !b.is_empty() {
                    let (rb, ab) = audit_rule_blocks(b);
                    let alone = audit_parse(b);
                    bytes_total = bytes_total.saturating_add(b.len() as u64);
                    alone_total = alone_total.saturating_add(alone as u64);
                    if nblocks < BMAX {
                        bnodes[nblocks] = i as u32;
                        bbytes[nblocks] = b.len().min(u32::MAX as usize) as u32;
                        balone[nblocks] = alone.min(u32::MAX as usize) as u32;
                        bblocks[nblocks] = rb;
                        bats[nblocks] = ab;
                        nblocks += 1;
                    }
                }
            }
        }
        i += 1;
    }

    let mut w = 0usize;
    audit_push(out, cap, &mut w, e.dom.count as u64);
    audit_push(out, cap, &mut w, e.sheet.count as u64);
    audit_push(out, cap, &mut w, nblocks as u64);
    audit_push(out, cap, &mut w, bytes_total);
    audit_push(out, cap, &mut w, alone_total);
    let full = if e.sheet.count >= crate::web::MAX_RULES {
        1u64
    } else {
        0
    };
    audit_push(out, cap, &mut w, full);
    let mut k = 0usize;
    while k < nblocks {
        audit_push(out, cap, &mut w, bnodes[k] as u64);
        audit_push(out, cap, &mut w, bbytes[k] as u64);
        audit_push(out, cap, &mut w, balone[k] as u64);
        audit_push(out, cap, &mut w, bblocks[k] as u64);
        audit_push(out, cap, &mut w, bats[k] as u64);
        let want = bblocks[k].saturating_sub(bats[k]) as u64;
        let bail = if (balone[k] as u64) < want * 9 / 10 { 1u64 } else { 0 };
        audit_push(out, cap, &mut w, bail);
        k += 1;
    }

    const PROBE_NODES: [u16; 6] = [150, 155, 158, 196, 197, 198];
    let mut n = 0usize;
    while n < 6 {
        let id = PROBE_NODES[n];
        let mut disp = 0u64;
        let mut fs = 0u64;
        let mut alpha = 0u64;
        let mut bw = 0u64;
        let mut bh = 0u64;
        let mut lh = 0u64;
        let mut bg = 0u64;
        if (id as usize) < count {
            let st = e.styles.get(id);
            disp = st.display as u64;
            fs = st.font_size as u64;
            alpha = st.bg_alpha as u64;
            bw = st.width as u64;
            bh = st.height as u64;
            lh = st.line_height as u64;
            bg = st.bg as u64;
        }
        audit_push(out, cap, &mut w, id as u64);
        audit_push(out, cap, &mut w, disp);
        audit_push(out, cap, &mut w, fs);
        audit_push(out, cap, &mut w, alpha);
        audit_push(out, cap, &mut w, bw);
        audit_push(out, cap, &mut w, bh);
        audit_push(out, cap, &mut w, lh);
        audit_push(out, cap, &mut w, bg);
        n += 1;
    }

    let mut f = 0usize;
    let fmax = e.frags.count.min(40);
    while f < fmax {
        let frag = e.frags.items[f];
        let kind = match frag.kind {
            crate::web::FragKind::Bg => 1u64,
            crate::web::FragKind::Border => 2,
            crate::web::FragKind::Text => 3,
            crate::web::FragKind::Image => 4,
            crate::web::FragKind::Hr => 5,
            crate::web::FragKind::Marker => 6,
            _ => 9,
        };
        audit_push(out, cap, &mut w, kind);
        audit_push(out, cap, &mut w, frag.node as u64);
        audit_push(out, cap, &mut w, frag.rect.x as u32 as u64);
        audit_push(out, cap, &mut w, frag.rect.y as u32 as u64);
        audit_push(out, cap, &mut w, frag.rect.w as u32 as u64);
        audit_push(out, cap, &mut w, frag.rect.h as u32 as u64);
        f += 1;
    }
    w as u64
}

/// TEMP probe: bisect the render path stage by stage.
///
/// Loads `html` like `render_document` does, then reports the fragment count
/// after each stage (`load_html`, `load_images`, each `step_styles` pump) so a
/// stage that re-lays the page out is visible. The remaining words are the
/// text fragments of the article area (`node >= 190`, up to 60).
///
/// Words: `[0]` frags after load, `[1]` after images, `[2]` after pumps,
/// `[3]` pumps done, `[4]` vp.w, `[5]` vp.h, `[6]` layout_w, `[7]` zoom,
/// `[8]` frags.height, then per text fragment: node, x, y, w, h.
#[no_mangle]
pub extern "C" fn kimi_test_stage_audit(
    html: *const u8,
    len: usize,
    width: i32,
    height: i32,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if out.is_null() || cap < 9 {
        return 0;
    }
    let src: &[u8] = if html.is_null() || len == 0 {
        b""
    } else {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        unsafe { core::slice::from_raw_parts(html, len) }
    };
    let e = engine();
    e.load_html(src, "file:///disk/audit.html", width, height);
    let after_load = e.frags.count as u64;
    e.load_images();
    let after_images = e.frags.count as u64;
    let mut pumps = 0u64;
    while pumps < 8 {
        if e.step_styles() != Some(true) {
            break;
        }
        pumps += 1;
    }
    let after_pumps = e.frags.count as u64;
    let mut w = 0usize;
    audit_push(out, cap, &mut w, after_load);
    audit_push(out, cap, &mut w, after_images);
    audit_push(out, cap, &mut w, after_pumps);
    audit_push(out, cap, &mut w, pumps);
    audit_push(out, cap, &mut w, e.vp.width as u64);
    audit_push(out, cap, &mut w, e.vp.height as u64);
    audit_push(out, cap, &mut w, e.layout_w as u64);
    audit_push(out, cap, &mut w, e.zoom as u64);
    audit_push(out, cap, &mut w, e.frags.height as u64);
    let mut i = 0usize;
    let mut shown = 0usize;
    let count = e.frags.count;
    while i < count && shown < 60 {
        let frag = e.frags.items[i];
        let want = frag.kind == crate::web::FragKind::Text && frag.node >= 190;
        let probe = frag.node == 3
            || frag.node == 34
            || frag.node == 150
            || frag.node == 196
            || frag.node == 198
            || frag.node == 206;
        if want || probe {
            audit_push(out, cap, &mut w, frag.node as u64);
            audit_push(out, cap, &mut w, frag.rect.x as u32 as u64);
            audit_push(out, cap, &mut w, frag.rect.y as u32 as u64);
            audit_push(out, cap, &mut w, frag.rect.w as u32 as u64);
            audit_push(out, cap, &mut w, frag.rect.h as u32 as u64);
            shown += 1;
        }
        i += 1;
    }
    w as u64
}

/// TEMP probe: boxes whose height explodes on the image pass. Loads the page
/// twice (once without images, once with) and reports every node whose
/// background fragment grew more than four times, largest growth first, as
/// (node, height before, height after) triples.
static mut HEIGHT_BEFORE: [i32; 4096] = [0; 4096];
static mut HEIGHT_AFTER: [i32; 4096] = [0; 4096];

fn snapshot_bg_heights(into: &mut [i32; 4096]) {
    let e = engine();
    let mut i = 0usize;
    while i < e.frags.count {
        let f = &e.frags.items[i];
        if f.kind == crate::web::FragKind::Bg {
            let n = f.node as usize;
            if n < into.len() && f.rect.h > into[n] {
                into[n] = f.rect.h;
            }
        }
        i += 1;
    }
}

#[no_mangle]
pub extern "C" fn kimi_test_height_delta(
    html: *const u8,
    len: usize,
    width: i32,
    height: i32,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if out.is_null() || cap < 3 {
        return 0;
    }
    let src: &[u8] = if html.is_null() || len == 0 {
        b""
    } else {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        unsafe { core::slice::from_raw_parts(html, len) }
    };
    let e = engine();
    e.load_html(src, "file:///disk/delta.html", width, height);
    // SAFETY: the probe owns both snapshots.
    let before = unsafe { &mut *core::ptr::addr_of_mut!(HEIGHT_BEFORE) };
    let after = unsafe { &mut *core::ptr::addr_of_mut!(HEIGHT_AFTER) };
    let mut k = 0usize;
    while k < before.len() {
        before[k] = 0;
        after[k] = 0;
        k += 1;
    }
    snapshot_bg_heights(before);
    e.load_html(src, "file:///disk/delta.html", width, height);
    e.load_images();
    snapshot_bg_heights(after);
    const MAX: usize = 16;
    let mut pick: [(i32, u16); MAX] = [(0, 0); MAX];
    let mut n = 0usize;
    k = 1;
    while k < before.len() {
        let b = before[k];
        let a = after[k];
        if b > 0 && a > b.saturating_add(1000) {
            let delta = a - b;
            let mut at = n;
            while at > 0 && pick[at - 1].0 < delta {
                if at < MAX {
                    pick[at] = pick[at - 1];
                }
                at -= 1;
            }
            if at < MAX {
                pick[at] = (delta, k as u16);
            }
            if n < MAX {
                n += 1;
            }
        }
        k += 1;
    }
    let mut j = 0usize;
    while j < n && j * 3 + 3 <= cap {
        let node = pick[j].1 as usize;
        // SAFETY: the host harness passes `cap` writable words.
        unsafe {
            *out.add(j * 3) = node as u64;
            *out.add(j * 3 + 1) = before[node].max(0) as u64;
            *out.add(j * 3 + 2) = after[node].max(0) as u64;
        }
        j += 1;
    }
    n as u64
}

/// TEMP probe: copy the `class` attribute bytes of node `idx` into `out`.
#[no_mangle]
pub extern "C" fn kimi_test_node_class(idx: u32, out: *mut u8, cap: usize) -> u32 {
    if out.is_null() {
        return 0;
    }
    let e = engine();
    if (idx as usize) >= e.dom.count {
        return 0;
    }
    let b = e.dom.bytes(e.dom.node(idx as u16).class);
    let n = b.len().min(cap);
    let mut k = 0usize;
    while k < n {
        // SAFETY: the host harness passes `cap` writable bytes.
        unsafe {
            *out.add(k) = b[k];
        }
        k += 1;
    }
    n as u32
}

/// TEMP probe: name the owning box of a runaway document height. Loads the page
/// through the engine path (HTML pass, then the image pass), picks the tallest
/// background fragments and walks their parent chains. Writes 12 words per
/// level: node, display, height, height_pct, max_height, max_height_pct,
/// margin top, margin bottom, padding top, padding bottom, and the node's own
/// background fragment as (top, height) with -1 when it has none.
#[no_mangle]
pub extern "C" fn kimi_test_height_chain(
    html: *const u8,
    len: usize,
    width: i32,
    height: i32,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if out.is_null() {
        return 0;
    }
    let src: &[u8] = if html.is_null() || len == 0 {
        b""
    } else {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        unsafe { core::slice::from_raw_parts(html, len) }
    };
    let e = engine();
    e.load_html(src, "file:///disk/chain.html", width, height);
    e.load_images();
    // Pick the three tallest background fragments; their nodes are the boxes
    // that grew (a parent Bg is patched to the height of its content).
    let mut top: [(i32, u16); 3] = [(0, 0); 3];
    let mut i = 0usize;
    while i < e.frags.count {
        let f = &e.frags.items[i];
        if f.kind == crate::web::FragKind::Bg {
            let h = f.rect.h;
            let mut at = 2usize;
            while at > 0 && top[at - 1].0 < h {
                top[at] = top[at - 1];
                at -= 1;
            }
            if at < 3 && h > top[at].0 {
                top[at] = (h, f.node);
            }
        }
        i += 1;
    }
    const PER: usize = 12;
    let mut n = 0usize;
    let mut t = 0usize;
    while t < 3 {
        if top[t].0 <= 0 {
            t += 1;
            continue;
        }
        let mut node = top[t].1;
        let mut level = 0usize;
        while node != crate::web::NIL && level < 24 && (n + 1) * PER <= cap {
            let s = e.styles.get(node);
            let mut bg_y = -1i64;
            let mut bg_h = -1i64;
            let mut k = 0usize;
            while k < e.frags.count {
                let f = &e.frags.items[k];
                if f.kind == crate::web::FragKind::Bg && f.node == node {
                    bg_y = f.rect.y as i64;
                    bg_h = f.rect.h as i64;
                    break;
                }
                k += 1;
            }
            // SAFETY: the host harness passes `cap` writable words.
            unsafe {
                *out.add(n * PER) = node as u64;
                *out.add(n * PER + 1) = s.display as u64;
                *out.add(n * PER + 2) = s.height.max(0) as u64;
                *out.add(n * PER + 3) = s.height_pct.max(0) as u64;
                *out.add(n * PER + 4) = s.max_height.max(0) as u64;
                *out.add(n * PER + 5) = s.max_height_pct as u64;
                *out.add(n * PER + 6) = s.margin.t.max(0) as u64;
                *out.add(n * PER + 7) = s.margin.b.max(0) as u64;
                *out.add(n * PER + 8) = s.padding.t.max(0) as u64;
                *out.add(n * PER + 9) = s.padding.b.max(0) as u64;
                *out.add(n * PER + 10) = bg_y.max(-1) as u64;
                *out.add(n * PER + 11) = bg_h.max(-1) as u64;
            }
            n += 1;
            node = e.dom.node(node).parent;
            level += 1;
        }
        t += 1;
    }
    n as u64
}

/// TEMP probe: image fragments of the last loaded page as quads
/// (node, top, width, height), largest first. Names which picture sizes the
/// document on the image pass.
#[no_mangle]
pub extern "C" fn kimi_test_image_frags(out: *mut u64, cap: usize) -> u64 {
    if out.is_null() {
        return 0;
    }
    let e = engine();
    const MAX: usize = 12;
    let mut pick: [(i32, i32, i32, u16); MAX] = [(0, 0, 0, 0); MAX];
    let mut n = 0usize;
    let mut i = 0usize;
    while i < e.frags.count {
        let f = &e.frags.items[i];
        if f.kind == crate::web::FragKind::Image && f.rect.h >= 0 {
            let h = f.rect.h;
            let mut at = n;
            while at > 0 && pick[at - 1].0 < h {
                if at < MAX {
                    pick[at] = pick[at - 1];
                }
                at -= 1;
            }
            if at < MAX {
                pick[at] = (h, f.rect.y, f.rect.w, f.node);
            }
            if n < MAX {
                n += 1;
            }
        }
        i += 1;
    }
    let mut k = 0usize;
    while k < n && k * 4 + 4 <= cap {
        // SAFETY: the host harness passes `cap` writable words.
        unsafe {
            *out.add(k * 4) = pick[k].3 as u64;
            *out.add(k * 4 + 1) = pick[k].1.max(0) as u64;
            *out.add(k * 4 + 2) = pick[k].2.max(0) as u64;
            *out.add(k * 4 + 3) = pick[k].0.max(0) as u64;
        }
        k += 1;
    }
    n as u64
}

/// TEMP probe: the tallest fragments of the last loaded page, as triples
/// (node, top, height). A document that grows on the image pass can be
/// attributed to a specific box this way. `cap` counts words.
#[no_mangle]
pub extern "C" fn kimi_test_tall_frags(out: *mut u64, cap: usize) -> u64 {
    if out.is_null() {
        return 0;
    }
    let e = engine();
    const MAX: usize = 12;
    let mut pick: [(i32, i32, u16); MAX] = [(0, 0, 0); MAX];
    let mut n = 0usize;
    let mut i = 0usize;
    while i < e.frags.count {
        let f = &e.frags.items[i];
        let h = f.rect.h;
        if h >= 400 {
            // Keep the list sorted by height, largest first.
            let mut at = n;
            while at > 0 && pick[at - 1].0 < h {
                if at < MAX {
                    pick[at] = pick[at - 1];
                }
                at -= 1;
            }
            if at < MAX {
                pick[at] = (h, f.rect.y, f.node);
            }
            if n < MAX {
                n += 1;
            }
        }
        i += 1;
    }
    let mut k = 0usize;
    while k < n && k * 3 + 3 <= cap {
        // SAFETY: the host harness passes `cap` writable words.
        unsafe {
            *out.add(k * 3) = pick[k].2 as u64;
            *out.add(k * 3 + 1) = pick[k].1.max(0) as u64;
            *out.add(k * 3 + 2) = pick[k].0.max(0) as u64;
        }
        k += 1;
    }
    n as u64
}

/// TEMP probe: document height at three points of the loading sequence.
/// `stage` 0 = right after the HTML pass, 1 = after the image pass,
/// 2 = after the style pumps. Returns the fragment list height so the host
/// harness can name which pass changes the document height. Loads the page
/// through the engine path first when `html` is not null.
#[no_mangle]
pub extern "C" fn kimi_test_doc_height(
    html: *const u8,
    len: usize,
    width: i32,
    height: i32,
    stage: u64,
) -> u64 {
    let src: &[u8] = if html.is_null() || len == 0 {
        b""
    } else {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        unsafe { core::slice::from_raw_parts(html, len) }
    };
    let e = engine();
    e.load_html(src, "file:///disk/height.html", width, height);
    if stage >= 1 {
        e.load_images();
    }
    if stage >= 2 {
        let mut pumps = 0u64;
        while pumps < 8 {
            if e.step_styles() != Some(true) {
                break;
            }
            pumps += 1;
        }
    }
    e.frags.height.max(0) as u64
}

/// TEMP probe: every node whose computed style floats, with its box if one was
/// laid out. Six words per node: id, tag, float side, style width, box x, box w.
/// Loads the page through the engine path first when `html` is not null.
#[no_mangle]
pub extern "C" fn kimi_test_floats(
    html: *const u8,
    len: usize,
    width: i32,
    height: i32,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if out.is_null() || cap < 6 {
        return 0;
    }
    let e = engine();
    if !html.is_null() && len > 0 {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        let src = unsafe { core::slice::from_raw_parts(html, len) };
        e.load_html(src, "file:///disk/audit.html", width, height);
        e.load_images();
    }
    let mut w = 0usize;
    let mut found = 0u64;
    let count = e.dom.count;
    let mut i = 0usize;
    while i < count {
        let st = e.styles.get(i as u16);
        if st.float != 0 {
            let mut bx = -1i32;
            let mut bw = 0i32;
            let mut f = 0usize;
            while f < e.frags.count {
                let frag = e.frags.items[f];
                if frag.node == i as u16
                    && (frag.kind == crate::web::FragKind::Bg
                        || frag.kind == crate::web::FragKind::Border
                        || frag.kind == crate::web::FragKind::Image)
                {
                    bx = frag.rect.x;
                    bw = frag.rect.w;
                    break;
                }
                f += 1;
            }
            audit_push(out, cap, &mut w, i as u64);
            audit_push(out, cap, &mut w, e.dom.nodes[i].tag as u64);
            audit_push(out, cap, &mut w, st.float as u64);
            audit_push(out, cap, &mut w, st.width as u64);
            audit_push(out, cap, &mut w, bx as u32 as u64);
            audit_push(out, cap, &mut w, bw as u32 as u64);
            found += 1;
            if found >= 40 {
                break;
            }
        }
        i += 1;
    }
    found
}

/// TEMP probe: computed style of the nodes named in `ids` (ids are `u32`, not
/// `u16`, so the host can pass anything), 20 words per node in `out`:
/// `id, display, font_size, line_height, bg_alpha, color, width, height,
/// max_width, min_width, float, position, padding.l, padding.r, margin.l,
/// margin.r, bg, white, align, indent`. Returns the node count written.
///
/// When `html` is not null the page is loaded through the normal engine path
/// first, so one call both loads and reports.
#[no_mangle]
pub extern "C" fn kimi_test_node_styles(
    html: *const u8,
    len: usize,
    width: i32,
    height: i32,
    ids: *const u32,
    nids: usize,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if ids.is_null() || out.is_null() || cap < 20 {
        return 0;
    }
    let e = engine();
    if !html.is_null() && len > 0 {
        // SAFETY: the host harness passes a readable buffer of `len` bytes.
        let src = unsafe { core::slice::from_raw_parts(html, len) };
        e.load_html(src, "file:///disk/audit.html", width, height);
    }
    let mut w = 0usize;
    let mut k = 0usize;
    while k < nids && w + 20 <= cap {
        // SAFETY: `ids` has `nids` entries, `out` has `cap` words.
        let id = unsafe { *ids.add(k) };
        let mut v = [0u64; 20];
        v[0] = id as u64;
        if (id as usize) < e.dom.count {
            let st = e.styles.get(id as u16);
            v[1] = st.display as u64;
            v[2] = st.font_size as u64;
            v[3] = st.line_height as u64;
            v[4] = st.bg_alpha as u64;
            v[5] = st.color as u64;
            v[6] = st.width as u64;
            v[7] = st.height as u64;
            v[8] = st.max_width as u64;
            v[9] = st.min_width as u64;
            v[10] = st.float as u64;
            v[11] = st.position as u64;
            v[12] = st.padding.l as u64;
            v[13] = st.padding.r as u64;
            v[14] = st.margin.l as u64;
            v[15] = st.margin.r as u64;
            v[16] = st.bg as u64;
            v[17] = st.white as u64;
            v[18] = st.align as u64;
            v[19] = st.indent as u64;
        }
        let mut j = 0usize;
        while j < 20 {
            // SAFETY: `w + 20 <= cap` and `j < 20`.
            unsafe { *out.add(w + j) = v[j] };
            j += 1;
        }
        w += 20;
        k += 1;
    }
    k as u64
}

/// CSS background-image / mask-image attachments: node -> (store key, flags).
/// The painter finds them through the `img` field of the node's Bg fragment,
/// which carries `key + 1` and sets `BMAP_MASK_BIT` for tinted SVG masks.
const BMAP_MAX: usize = 32;
pub const BMAP_MASK_BIT: u16 = 0x8000;
pub const BMAP_KEY_MASK: u16 = 0x7fff;
static mut BMAP: [(u16, u16, u8); BMAP_MAX] = [(0, 0, 0); BMAP_MAX];
static mut BMAP_N: usize = 0;

/// Host-harness counters for the background-image preload pass.
/// 0 styled nodes, 1 resolve ok, 2 local path, 3 read ok, 4 decode ok.
static mut BG_STAGE: [u32; 6] = [0; 6];

/// Host harness probe: background-image preload stage counters.
#[no_mangle]
pub extern "C" fn kimi_test_bg_stats() -> u64 {
    let mut v = 0u64;
    let mut i = 0usize;
    unsafe {
        let s = core::ptr::addr_of!(BG_STAGE);
        while i < 6 {
            v |= ((*s)[i].min(255) as u64) << (i * 8);
            i += 1;
        }
        v |= (bmap_len() as u64) << 48;
    }
    v
}

/// Host harness probe: fragment bookkeeping for background images.
/// byte0 = Bg fragments, byte1 = Bg fragments carrying a key,
/// byte2 = node id of the first Bg fragment with a key.
#[no_mangle]
pub extern "C" fn kimi_test_frag_stats() -> u64 {
    let e = crate::web::engine::engine();
    let mut bg = 0u64;
    let mut bg_key = 0u64;
    let mut first = 0u64;
    let mut i = 0usize;
    while i < e.frags.count {
        let f = &e.frags.items[i];
        if f.kind == crate::web::FragKind::Bg {
            bg += 1;
            if f.img & BMAP_KEY_MASK != 0 {
                bg_key += 1;
                if first == 0 {
                    first = f.node as u64 + 1;
                }
            }
        }
        i += 1;
    }
    bg.min(255) | (bg_key.min(255) << 8) | (first.min(255) << 16)
}

/// Probe: layout and paint width of `text` at `px` CSS px, so a harness can
/// assert the two agree.
///
/// Returns `(paint_device_width << 32) | layout_css_width`. Layout measures in
/// CSS px and applies the page zoom inside `layout::char_px`; paint draws
/// device-px advances from the same per-glyph face picker through
/// `layout::char_px_dev`. A heading measured at 22/33/36 px exercises the
/// 24 px face switch.
#[no_mangle]
pub extern "C" fn kimi_test_measure(text: *const u8, len: usize, px: i32) -> u64 {
    if text.is_null() || len == 0 || px <= 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(text, len) };
    let s = match core::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => return 0,
    };
    let mut css_w = 0i64;
    for ch in s.chars() {
        css_w = css_w.saturating_add(crate::web::layout::char_px(ch, px) as i64);
    }
    let e = engine();
    let dev = ((px as i64 * e.zoom + 500) / 1000).clamp(1, 512) as i32;
    let mut paint_w = 0i64;
    for ch in s.chars() {
        paint_w = paint_w.saturating_add(crate::web::layout::char_px_dev(ch, dev) as i64);
    }
    ((paint_w.max(0) as u64).min(0xFFFF_FFFF) << 32) | (css_w.max(0) as u64).min(0xFFFF_FFFF)
}

/// Probe: counters of the last `apply_bg_grads` sweep, one byte each:
/// Bg frags seen / carrying background-image text / holding gradient syntax /
/// rasterised.
#[no_mangle]
pub extern "C" fn kimi_test_grad_dbg() -> u64 {
    unsafe {
        let tab = core::ptr::addr_of!(GGRAD_DBG);
        let mut out = 0u64;
        let mut i = 0usize;
        while i < 4 {
            out |= ((*tab)[i].min(255) as u64) << (8 * i);
            i += 1;
        }
        out
    }
}

/// Probe: the raw `background-image` text a node's computed style carries.
///
/// Returns `(len << 32) | flagged_gradient`. Used by the gradient harness to
/// tell "the cascade dropped the gradient" apart from "the rasteriser failed".
#[no_mangle]
pub extern "C" fn kimi_test_bg_text(node: u16, out: *mut u8, cap: usize) -> u64 {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let e = engine();
    let st = e.styles.get(node);
    let text = crate::web::css::grid_text(&e.dom, st.bg_img);
    let n = text.len().min(cap);
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), out, n);
    }
    (n as u64) << 32 | if is_gradient(text) { 1 } else { 0 }
}

/// Probe: the raw `transform` text a node's computed style carries (debug aid
/// for the static-transform harness; returns the byte count).
#[no_mangle]
pub extern "C" fn kimi_test_tf_text(node: u16, out: *mut u8, cap: usize) -> u64 {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let e = engine();
    let st = e.styles.get(node);
    let text = crate::web::css::grid_text(&e.dom, st.tf);
    let n = text.len().min(cap);
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), out, n);
    }
    n as u64
}

/// Probe: parse a CSS gradient text and report the resulting spec shape.
///
/// Returns `(ok << 63) | (n << 56) | (kind << 48) | (x1*10 << 32) | (y1*10 << 16) | (x2*10)`.
#[no_mangle]
pub extern "C" fn kimi_test_grad_parse(text: *const u8, len: usize) -> u64 {
    if text.is_null() || len == 0 || len > 4096 {
        return 0;
    }
    let t = unsafe { core::slice::from_raw_parts(text, len) };
    let mut spec = image::GradSpec::new();
    let ok = css_gradient_spec(t, 100.0, 40.0, &mut spec);
    let mut out = (spec.n as u64) << 56 | (spec.kind as u64) << 48;
    out |= ((spec.x1 * 10.0) as i64 as u64 & 0xffff) << 32;
    out |= ((spec.y1 * 10.0) as i64 as u64 & 0xffff) << 16;
    out |= ((spec.x2 * 10.0) as i64 as u64) & 0xffff;
    if ok {
        out |= 1u64 << 63;
    }
    out
}

/// Probe: parsed gradient detail. `out` receives one u64 per stop:
/// `(color << 32) | (position in 1/10000ths)`. Returns the stop count, or 0
/// when the text does not parse as a gradient.
#[no_mangle]
pub extern "C" fn kimi_test_grad_stops(
    text: *const u8,
    len: usize,
    out: *mut u64,
    cap: usize,
) -> u64 {
    if text.is_null() || len == 0 || len > 4096 || out.is_null() || cap == 0 {
        return 0;
    }
    let t = unsafe { core::slice::from_raw_parts(text, len) };
    let mut spec = image::GradSpec::new();
    if !css_gradient_spec(t, 100.0, 40.0, &mut spec) {
        return 0;
    }
    let n = (spec.n as usize).min(cap).min(image::GRAD_MAX_STOPS);
    let mut i = 0usize;
    while i < n {
        let s = spec.stops[i];
        let p = (s.off * 10000.0) as i64;
        unsafe {
            *out.add(i) = ((s.color as u64) << 32) | (p as u64 & 0xffff_ffff);
        }
        i += 1;
    }
    n as u64
}

/// Probe: text content of the current document's body, space separated. Lets a
/// host harness assert what a script did without a screenshot. Text inside
/// `<script>`/`<style>`/`<title>` is skipped, like the painter does.
#[no_mangle]
pub extern "C" fn kimi_test_body_text(out: *mut u8, cap: usize) -> u64 {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let e = engine();
    let body = e.dom.find(e.dom.root, Tag::Body);
    let mut stack = [NIL; 256];
    let mut sp = 0usize;
    if body != NIL {
        stack[0] = body;
        sp = 1;
    }
    let mut w = 0usize;
    while sp > 0 {
        let n = stack[sp - 1];
        if n == NIL {
            sp -= 1;
            continue;
        }
        let node = *e.dom.node(n);
        stack[sp - 1] = node.next;
        if node.is_text {
            let mut skip = false;
            if node.parent != NIL {
                let pt = e.dom.node(node.parent).tag;
                skip = matches!(pt, Tag::Script | Tag::Style | Tag::Title);
            }
            let b = e.dom.bytes(node.text);
            if !skip && !b.is_empty() && w < cap {
                if w > 0 {
                    // SAFETY: `w < cap`, checked above.
                    unsafe {
                        *out.add(w) = b' ';
                    }
                    w += 1;
                }
                let mut i = 0usize;
                while i < b.len() && w < cap {
                    // SAFETY: `w < cap`, checked by the loop condition.
                    unsafe {
                        *out.add(w) = b[i];
                    }
                    w += 1;
                    i += 1;
                }
            }
        } else if node.first != NIL && sp < stack.len() {
            stack[sp] = node.first;
            sp += 1;
        }
    }
    w as u64
}

/// TEMP probe: fragment boxes of the last loaded page, six words per fragment
/// `(node, kind, x, y, w, h)`. Read-only; lets a host harness check the size a
/// layout rule produced (e.g. a `flex: 1` column) without a screenshot.
#[no_mangle]
pub extern "C" fn kimi_test_frag_boxes(out: *mut u64, cap: usize) -> u64 {
    if out.is_null() {
        return 0;
    }
    let e = engine();
    let mut n = 0usize;
    let mut w = 0usize;
    while n < e.frags.count && w + 6 <= cap {
        let f = &e.frags.items[n];
        // SAFETY: the host harness passes `cap` writable words.
        unsafe {
            *out.add(w) = f.node as u64;
            *out.add(w + 1) = f.kind as u64;
            *out.add(w + 2) = f.rect.x.max(0) as u64;
            *out.add(w + 3) = f.rect.y.max(0) as u64;
            *out.add(w + 4) = f.rect.w.max(0) as u64;
            *out.add(w + 5) = f.rect.h.max(0) as u64;
        }
        w += 6;
        n += 1;
    }
    n as u64
}

/// TEMP probe: the text fragment `idx` paints, copied as bytes into `out`.
///
/// Returns the byte length written (clamped to `cap`), or 0 when the index is
/// out of range. Read-only: lets a host harness see whether a run's slice still
/// carries the whitespace the layout reserved for it.
#[no_mangle]
pub extern "C" fn kimi_test_frag_text(idx: u64, out: *mut u8, cap: usize) -> u64 {
    if out.is_null() {
        return 0;
    }
    let e = engine();
    let i = idx as usize;
    if i >= e.frags.count {
        return 0;
    }
    // Generated-content fragments carry a pool-backed `Str`, so read the
    // bytes the same way the painter does.
    let s = css::grid_text(&e.dom, e.frags.items[i].text);
    let n = s.len().min(cap);
    // SAFETY: `out` has `cap` writable bytes and `n <= cap`.
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), out, n);
    }
    n as u64
}

/// Memory budget probe: fixed static bytes per browser subsystem.
///
/// Writes `(label, bytes)` pairs into `out` and returns the number of words
/// written. The order is fixed and documented by `tools/host/harness_memory.c`:
/// 0 whole `Engine`, 1 DOM node array, 2 text arena, 3 computed-style array,
/// 4 stylesheet rules, 5 fragment list, 6 image store, 7 CSS parse tables,
/// 8 JS arenas, 9 page source buffer, 10 total, 11 node count,
/// 12 rule capacity, 13 fragment capacity.
#[no_mangle]
pub extern "C" fn kimi_test_mem(out: *mut u64, cap: usize) -> u64 {
    if out.is_null() || cap < 14 {
        return 0;
    }
    let engine = core::mem::size_of::<crate::web::engine::Engine>() as u64;
    let nodes = (core::mem::size_of::<crate::web::Node>() as u64) * super::MAX_NODES as u64;
    let text = super::TEXT_CAP as u64;
    let styles = (core::mem::size_of::<crate::web::Style>() as u64) * super::MAX_NODES as u64;
    let rules = core::mem::size_of::<crate::web::Sheet>() as u64;
    let frags = core::mem::size_of::<crate::web::FragList>() as u64;
    let images = core::mem::size_of::<crate::web::ImageStore>() as u64;
    let css_tables = crate::web::css::static_bytes();
    let js = crate::web::js::static_bytes();
    let page_buf = PAGE_BUF_LEN as u64;
    let total = engine + nodes + text + styles + rules + frags + images + css_tables + js + page_buf;
    let words = [
        engine,
        nodes,
        text,
        styles,
        rules,
        frags,
        images,
        css_tables,
        js,
        page_buf,
        total,
        super::MAX_NODES as u64,
        super::MAX_RULES as u64,
        super::MAX_FRAGS as u64,
    ];
    let mut i = 0usize;
    while i < words.len() {
        // SAFETY: `cap >= 14` and the host harness passes that many words.
        unsafe {
            *out.add(i) = words[i];
        }
        i += 1;
    }
    words.len() as u64
}

/// Load `html` and apply a simulated press (`down != 0`) on `node`, then read
/// `field` from that node's computed style with [`crate::web::css::kimi_test_style_word`].
/// Returns -1 when the node or field is out of range. Used by
/// `tools/host/harness_state.c` to prove `:active`/`:focus` take effect and to
/// capture the before/after value table.
#[no_mangle]
pub extern "C" fn kimi_test_tap_style(
    html: *const u8,
    len: usize,
    node: u16,
    down: u8,
    field: u32,
) -> i32 {
    if html.is_null() || len == 0 {
        return -1;
    }
    // SAFETY: the host harness passes `len` readable bytes.
    let bytes = unsafe { core::slice::from_raw_parts(html, len) };
    let e = engine();
    e.load_html(bytes, "about:blank", 440, 800);
    if (node as usize) < e.dom.count {
        if down != 0 {
            e.set_active(node);
            let tag = e.dom.node(node).tag;
            if matches!(tag, Tag::Input | Tag::Textarea | Tag::Select | Tag::Button) {
                e.focus = node;
                e.relayout(440, 800);
            }
        } else {
            e.clear_active();
        }
    }
    css::kimi_test_style_word(node as u32, field)
}

/// Same as [`kimi_test_tap_style`] but locates the element by its `id`.
#[no_mangle]
pub extern "C" fn kimi_test_tap_id_style(
    html: *const u8,
    len: usize,
    id: *const u8,
    idlen: usize,
    down: u8,
    field: u32,
) -> i32 {
    if html.is_null() || len == 0 || id.is_null() || idlen == 0 {
        return -1;
    }
    // SAFETY: the host harness passes readable ranges.
    let bytes = unsafe { core::slice::from_raw_parts(html, len) };
    let want = unsafe { core::slice::from_raw_parts(id, idlen) };
    let e = engine();
    e.load_html(bytes, "about:blank", 440, 800);
    let mut i = 0usize;
    while i < e.dom.count && i < 32768 {
        let nd = e.dom.node(i as u16);
        if nd.is_element() && e.dom.bytes(nd.id).eq_ignore_ascii_case(want) {
            return kimi_test_tap_style(html, len, i as u16, down, field);
        }
        i += 1;
    }
    -1
}

/// Node id of the first element whose `id` is `id`, in the engine state left by
/// the last load/tap call. Returns -1 when absent.
#[no_mangle]
pub extern "C" fn kimi_test_node_by_id(id: *const u8, idlen: usize) -> i32 {
    if id.is_null() || idlen == 0 {
        return -1;
    }
    // SAFETY: the host harness passes a readable range.
    let want = unsafe { core::slice::from_raw_parts(id, idlen) };
    let e = engine();
    let mut i = 0usize;
    while i < e.dom.count && i < 32768 {
        let nd = e.dom.node(i as u16);
        if nd.is_element() && e.dom.bytes(nd.id).eq_ignore_ascii_case(want) {
            return i as i32;
        }
        i += 1;
    }
    -1
}

fn bmap_reset() {
    unsafe {
        *core::ptr::addr_of_mut!(BMAP_N) = 0;
    }
}

fn bmap_len() -> usize {
    unsafe { *core::ptr::addr_of!(BMAP_N) }
}

/// Colour a mask should be tinted with: the element's background colour when
/// CSS set one, otherwise its text colour (the mask itself is an alpha stencil).
fn style_tint(st: &Style, kind: u8) -> Option<u32> {
    if kind != 2 {
        return None;
    }
    // A mask icon paints its own `background-color` through the stencil, so
    // that colour is the tint.  Prefer the explicit flag, but fall back to the
    // presence of a background colour because the cascade may apply the mask
    // before the colour in some declaration orders.
    let rgb = if st.mask_flags & 2 != 0 || st.bg_alpha > 0 {
        st.bg
    } else {
        st.color
    };
    Some(rgb | 0xff)
}

fn bmap_add(node: u16, key: u16, flags: u8) {
    unsafe {
        let n = *core::ptr::addr_of!(BMAP_N);
        let map = core::ptr::addr_of_mut!(BMAP);
        // Replacing an entry keeps repeated settle() passes cheap.
        let mut i = 0usize;
        while i < n {
            if (*map)[i].0 == node {
                (*map)[i] = (node, key, flags);
                return;
            }
            i += 1;
        }
        if n >= BMAP_MAX {
            return;
        }
        (*map)[n] = (node, key, flags);
        *core::ptr::addr_of_mut!(BMAP_N) = n + 1;
    }
}

/// Copy the background / mask keys onto the node's Bg fragments.
fn bmap_apply(frags: &mut FragList) {
    unsafe {
        let n = *core::ptr::addr_of!(BMAP_N);
        let map = core::ptr::addr_of!(BMAP);
        if n == 0 {
            return;
        }
        let mut i = 0usize;
        while i < frags.count {
            if frags.items[i].kind == FragKind::Bg && frags.items[i].img == 0 {
                let node = frags.items[i].node;
                let mut j = 0usize;
                while j < n {
                    let (mnode, key, flags) = (*map)[j];
                    if mnode == node {
                        let mut v = key.saturating_add(1) & BMAP_KEY_MASK;
                        if flags & 1 != 0 {
                            v |= BMAP_MASK_BIT;
                        }
                        frags.items[i].img = v;
                        break;
                    }
                    j += 1;
                }
            }
            i += 1;
        }
    }
}

/// Gradients used as `background-image` (CSS gradients interned as raw text by
/// the cascade). Each Bg fragment gets a ramp image sized to its own box; the
/// ramps are cached by (text hash, width, height) so settle passes reuse them.
const GGRAD_MAX: usize = 32;
static mut GGRAD: [(u32, u16, u16, u16); GGRAD_MAX] = [(0, 0, 0, 0); GGRAD_MAX];

fn ggrad_reset() {
    unsafe {
        let tab = core::ptr::addr_of_mut!(GGRAD);
        let mut i = 0usize;
        while i < GGRAD_MAX {
            (*tab)[i] = (0, 0, 0, 0);
            i += 1;
        }
        *core::ptr::addr_of_mut!(GGRAD_DBG) = [0; 4];
    }
}

/// True when a `background-image` value is a CSS gradient function rather than
/// a `url(...)` reference.
fn is_gradient(s: &[u8]) -> bool {
    let mut i = 0usize;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t' || s[i] == b'\n' || s[i] == b'\r') {
        i += 1;
    }
    let v = &s[i..];
    let pre: [&[u8]; 5] = [
        b"linear-gradient(",
        b"radial-gradient(",
        b"repeating-linear-gradient(",
        b"repeating-radial-gradient(",
        b"-webkit-linear-gradient(",
    ];
    let mut p = 0usize;
    while p < pre.len() {
        let w = pre[p];
        if v.len() >= w.len() {
            let mut k = 0usize;
            let mut ok = true;
            while k < w.len() {
                let a = v[k];
                let b = w[k];
                let al = if a >= b'A' && a <= b'Z' { a + 32 } else { a };
                if al != b {
                    ok = false;
                    break;
                }
                k += 1;
            }
            if ok {
                return true;
            }
        }
        p += 1;
    }
    false
}

fn ggrad_hash(s: &[u8]) -> u32 {
    let mut h = 2166136261u32;
    let mut i = 0usize;
    while i < s.len() {
        h ^= s[i] as u32;
        h = h.wrapping_mul(16777619);
        i += 1;
    }
    if h == 0 {
        1
    } else {
        h
    }
}

// ---------------------------------------------------------------------------
// CSS gradients: `background-image: linear-gradient(...)` / `radial-gradient`
// ---------------------------------------------------------------------------
//
// The cache below stores one rasterised ramp per (text, width, height). The
// parser lives here rather than in `image.rs` because it needs percentages,
// corner keywords and the `at <position>` syntax, none of which the decoder
// side cares about. Geometry is computed in the raster space the ramp is
// sampled in: pixel (x, y) of a `w` x `h` box.

/// Top-level comma-separated parts of one gradient argument list.
const GRAD_ARG_MAX: usize = 16;

fn g_space(c: u8) -> bool {
    c == b' ' || c == b'\t' || c == b'\n' || c == b'\r'
}

fn g_trim(s: &[u8]) -> &[u8] {
    trim_bytes(s)
}

/// Newton's method; `f32::sqrt` lives in std, not core.
pub(crate) fn g_sqrt(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut r = x;
    let mut i = 0usize;
    while i < 16 {
        r = 0.5 * (r + x / r);
        i += 1;
    }
    r
}

fn g_after_ci<'a>(s: &'a [u8], pre: &[u8]) -> Option<&'a [u8]> {
    if s.len() >= pre.len() && eq_ci(&s[..pre.len()], pre) {
        Some(&s[pre.len()..])
    } else {
        None
    }
}

/// Leading numeric value and its unit suffix ("40%", "-.5", "12px", "45deg").
fn g_number(t: &[u8]) -> Option<(f32, &[u8])> {
    let mut i = 0usize;
    let mut neg = false;
    if i < t.len() && (t[i] == b'+' || t[i] == b'-') {
        neg = t[i] == b'-';
        i += 1;
    }
    let mut val = 0.0f32;
    let mut digits = 0usize;
    while i < t.len() && t[i].is_ascii_digit() {
        val = val * 10.0 + (t[i] - b'0') as f32;
        i += 1;
        digits += 1;
    }
    if i < t.len() && t[i] == b'.' {
        i += 1;
        let mut scale = 0.1f32;
        while i < t.len() && t[i].is_ascii_digit() {
            val += (t[i] - b'0') as f32 * scale;
            scale *= 0.1;
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    Some((if neg { -val } else { val }, &t[i..]))
}

pub(crate) fn g_sin(x: f32) -> f32 {
    let two_pi = 6.2831855f32;
    let mut t = x;
    let mut guard = 0usize;
    while t > 3.1415927f32 && guard < 64 {
        t -= two_pi;
        guard += 1;
    }
    while t < -3.1415927f32 && guard < 128 {
        t += two_pi;
        guard += 1;
    }
    let t2 = t * t;
    t * (1.0
        - t2 * (1.0 / 6.0
            - t2 * (1.0 / 120.0 - t2 * (1.0 / 5040.0 - t2 * (1.0 / 362880.0)))))
}

pub(crate) fn g_cos(x: f32) -> f32 {
    let two_pi = 6.2831855f32;
    let mut t = x;
    let mut guard = 0usize;
    while t > 3.1415927f32 && guard < 64 {
        t -= two_pi;
        guard += 1;
    }
    while t < -3.1415927f32 && guard < 128 {
        t += two_pi;
        guard += 1;
    }
    let t2 = t * t;
    1.0 - t2 * (0.5 - t2 * (1.0 / 24.0 - t2 * (1.0 / 720.0 - t2 * (1.0 / 40320.0))))
}

/// Split on top-level commas (parentheses inside `rgb(...)` do not count).
fn g_split(s: &[u8], out: &mut [(usize, usize); GRAD_ARG_MAX]) -> usize {
    let mut n = 0usize;
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < s.len() {
        let c = s[i];
        if c == b'(' {
            depth += 1;
        } else if c == b')' && depth > 0 {
            depth -= 1;
        } else if c == b',' && depth == 0 {
            if n < GRAD_ARG_MAX {
                out[n] = (start, i);
                n += 1;
            }
            start = i + 1;
        }
        i += 1;
    }
    if n < GRAD_ARG_MAX {
        out[n] = (start, s.len());
        n += 1;
    }
    n
}

fn g_color(part: &[u8]) -> Option<u32> {
    let p = g_trim(part);
    if p.is_empty() {
        return None;
    }
    if p.eq_ignore_ascii_case(b"transparent") {
        return Some(0);
    }
    // Style colours pack as 0xAARRGGBB; the gradient store is 0xRRGGBBAA.
    let c = crate::web::css::parse_color_value(p)?;
    Some((c << 8) | (c >> 24))
}

/// One stop position: `40%`, `12px`, or a bare number treated as percent.
fn g_stop_pos(s: &[u8], ramp: f32) -> Option<f32> {
    let t = g_trim(s);
    let (v, unit) = g_number(t)?;
    if unit.is_empty() || eq_ci(unit, b"%") {
        Some(v / 100.0)
    } else if eq_ci(unit, b"px") {
        Some(if ramp > 0.5 { v / ramp } else { 0.0 })
    } else {
        None
    }
}

/// Parse the colour-stop list; fills up to `GRAD_MAX_STOPS` stops, resolving
/// missing positions the way CSS does (first 0, last 1, evenly between).
fn g_stops(
    inner: &[u8],
    ranges: &[(usize, usize); GRAD_ARG_MAX],
    first: usize,
    n: usize,
    ramp: f32,
    spec: &mut image::GradSpec,
) -> bool {
    let max = image::GRAD_MAX_STOPS;
    let mut colors = [0u32; image::GRAD_MAX_STOPS];
    let mut pos = [0.0f32; image::GRAD_MAX_STOPS];
    let mut fixed = [false; image::GRAD_MAX_STOPS];
    let mut count = 0usize;
    let mut i = first;
    while i < n {
        let a = g_trim(&inner[ranges[i].0..ranges[i].1]);
        if a.is_empty() {
            i += 1;
            continue;
        }
        if count < max {
            if let Some(c) = g_color(a) {
                colors[count] = c;
                pos[count] = 0.0;
                fixed[count] = false;
                count += 1;
            } else {
                // "red 40%" / "#0f0 40%": split at the last top-level space.
                let mut cut = 0usize;
                let mut depth = 0i32;
                let mut k = 0usize;
                while k < a.len() {
                    let c = a[k];
                    if c == b'(' {
                        depth += 1;
                    } else if c == b')' && depth > 0 {
                        depth -= 1;
                    } else if g_space(c) && depth == 0 {
                        let mut j = k;
                        while j < a.len() && g_space(a[j]) {
                            j += 1;
                        }
                        if j < a.len() {
                            cut = j;
                        }
                    }
                    k += 1;
                }
                let (col, at) = if cut > 0 {
                    (&a[..cut], Some(&a[cut..]))
                } else {
                    (a, None)
                };
                match (g_color(g_trim(col)), at.and_then(|p| g_stop_pos(p, ramp))) {
                    (Some(c), Some(p)) => {
                        colors[count] = c;
                        pos[count] = p;
                        fixed[count] = true;
                        count += 1;
                    }
                    (Some(c), None) => {
                        colors[count] = c;
                        pos[count] = 0.0;
                        fixed[count] = false;
                        count += 1;
                    }
                    _ => {}
                }
            }
        }
        i += 1;
    }
    if count == 0 {
        return false;
    }
    if !fixed[0] {
        pos[0] = 0.0;
        fixed[0] = true;
    }
    if !fixed[count - 1] {
        pos[count - 1] = 1.0;
        fixed[count - 1] = true;
    }
    let mut k = 0usize;
    while k < count {
        if fixed[k] {
            k += 1;
            continue;
        }
        let mut j = k;
        while j < count && !fixed[j] {
            j += 1;
        }
        let lo = pos[k - 1];
        let hi = pos[j];
        let steps = (j - k + 1) as f32;
        let mut m = k;
        while m < j {
            pos[m] = lo + (hi - lo) * ((m - k + 1) as f32 / steps);
            m += 1;
        }
        k = j;
    }
    // CSS requires non-decreasing stops; a smaller value is pulled up.
    let mut prev = 0.0f32;
    let mut m = 0usize;
    while m < count {
        if pos[m] < prev {
            pos[m] = prev;
        } else {
            prev = pos[m];
        }
        spec.add_stop(pos[m], colors[m]);
        m += 1;
    }
    true
}

/// Direction part of a linear gradient: `180deg`, `to bottom`, `to top right`.
/// Returns a unit vector in screen space (y grows downwards) or None when the
/// argument is not a direction (i.e. the first colour stop).
/// True when the argument looks like an angle (a bare number or a number with
/// an angle unit). Used to reject malformed `linear-gradient(45foo, ...)`
/// instead of treating the garbage as a colour stop.
fn g_looks_like_angle(arg: &[u8]) -> bool {
    let t = g_trim(arg);
    match g_number(t) {
        Some((_, unit)) => {
            unit.is_empty()
                || eq_ci(unit, b"deg")
                || eq_ci(unit, b"grad")
                || eq_ci(unit, b"rad")
                || eq_ci(unit, b"turn")
        }
        None => false,
    }
}

fn g_direction(arg: &[u8]) -> Option<(f32, f32)> {
    let t = g_trim(arg);
    if t.is_empty() {
        return None;
    }
    if let Some(rest) = g_after_ci(t, b"to ") {
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let mut seen = false;
        let mut start = 0usize;
        let mut i = 0usize;
        while i <= rest.len() {
            if i == rest.len() || g_space(rest[i]) {
                let w = g_trim(&rest[start..i]);
                if !w.is_empty() {
                    if eq_ci(w, b"top") {
                        y = -1.0;
                        seen = true;
                    } else if eq_ci(w, b"bottom") {
                        y = 1.0;
                        seen = true;
                    } else if eq_ci(w, b"left") {
                        x = -1.0;
                        seen = true;
                    } else if eq_ci(w, b"right") {
                        x = 1.0;
                        seen = true;
                    } else {
                        return None;
                    }
                }
                start = i + 1;
            }
            i += 1;
        }
        if !seen || (x == 0.0 && y == 0.0) {
            return None;
        }
        // Corners are not unit length; normalise for a 45-degree diagonal.
        let len = g_sqrt(x * x + y * y);
        if len > 0.0 {
            return Some((x / len, y / len));
        }
        return None;
    }
    let (v, unit) = g_number(t)?;
    let rad = if unit.eq_ignore_ascii_case(b"deg") || unit.is_empty() {
        v * 3.1415927 / 180.0
    } else if unit.eq_ignore_ascii_case(b"grad") {
        v * 3.1415927 / 200.0
    } else if unit.eq_ignore_ascii_case(b"rad") {
        v
    } else if unit.eq_ignore_ascii_case(b"turn") {
        v * 6.2831855
    } else {
        return None;
    };
    // 0deg points up, 90deg to the right; screen y grows downwards.
    Some((g_sin(rad), -g_cos(rad)))
}

/// Linear gradient geometry: the gradient line runs through the box centre
/// along the direction, long enough to cover the whole box.
fn g_linear_spec(w: f32, h: f32, ranges: &[(usize, usize); GRAD_ARG_MAX], n: usize, inner: &[u8], spec: &mut image::GradSpec) -> bool {
    let mut first = 0usize;
    let mut dx = 0.0f32;
    let mut dy = 1.0f32;
    if n > 0 {
        let a = g_trim(&inner[ranges[0].0..ranges[0].1]);
        if let Some((ux, uy)) = g_direction(a) {
            dx = ux;
            dy = uy;
            first = 1;
        } else if g_after_ci(a, b"to ").is_some() || g_looks_like_angle(a) {
            // An angle or `to <side>` prefix that does not parse makes the
            // whole image invalid rather than silently starting at a stop.
            return false;
        }
    }
    if first >= n {
        return false;
    }
    let lx = if dx < 0.0 { -dx } else { dx };
    let ly = if dy < 0.0 { -dy } else { dy };
    let len = w * lx + h * ly;
    if len <= 0.5 {
        return false;
    }
    let cx = w * 0.5;
    let cy = h * 0.5;
    spec.kind = 0;
    spec.x1 = cx - dx * len * 0.5;
    spec.y1 = cy - dy * len * 0.5;
    spec.x2 = cx + dx * len * 0.5;
    spec.y2 = cy + dy * len * 0.5;
    g_stops(inner, ranges, first, n, len, spec)
}

/// Split an argument at a standalone (case-insensitive) keyword, returning the
/// part before it and the part after it.
fn g_split_kw<'a>(s: &'a [u8], kw: &[u8]) -> Option<(&'a [u8], Option<&'a [u8]>)> {
    let mut i = 0usize;
    while i < s.len() {
        if (i == 0 || g_space(s[i - 1])) && i + kw.len() <= s.len() && eq_ci(&s[i..i + kw.len()], kw) {
            let end = i + kw.len();
            if end == s.len() || g_space(s[end]) {
                let before = g_trim(&s[..i]);
                let after = if end < s.len() {
                    Some(g_trim(&s[end..]))
                } else {
                    None
                };
                return Some((before, after));
            }
        }
        i += 1;
    }
    None
}

/// Shape keyword of a radial gradient: `Some(1)` circle, `Some(2)` ellipse,
/// `Some(3)` no shape keyword but a valid size token.
fn g_shape(arg: &[u8]) -> Option<(u8, f32)> {
    let t = g_trim(arg);
    if eq_ci(t, b"circle") {
        return Some((1, 0.0));
    }
    if eq_ci(t, b"ellipse") {
        return Some((2, 0.0));
    }
    let sizes: [&[u8]; 4] = [
        b"closest-side",
        b"farthest-side",
        b"closest-corner",
        b"farthest-corner",
    ];
    let mut i = 0usize;
    while i < sizes.len() {
        if eq_ci(t, sizes[i]) {
            return Some((0, 0.0));
        }
        i += 1;
    }
    // An explicit radius ("20px", "50%") keeps the default shape.
    if let Some((v, unit)) = g_number(t) {
        if eq_ci(unit, b"px") || eq_ci(unit, b"%") || unit.is_empty() {
            return Some((3, v));
        }
    }
    None
}

/// `at <position>`: keyword or percentage pairs, default centre.
fn g_position(arg: &[u8]) -> Option<(f32, f32)> {
    let mut x = 0.5f32;
    let mut y = 0.5f32;
    let mut seen_x = false;
    let mut seen_y = false;
    let mut any = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i <= arg.len() {
        if i == arg.len() || g_space(arg[i]) {
            let w = g_trim(&arg[start..i]);
            if !w.is_empty() {
                any = true;
                if eq_ci(w, b"left") {
                    x = 0.0;
                    seen_x = true;
                } else if eq_ci(w, b"right") {
                    x = 1.0;
                    seen_x = true;
                } else if eq_ci(w, b"top") {
                    y = 0.0;
                    seen_y = true;
                } else if eq_ci(w, b"bottom") {
                    y = 1.0;
                    seen_y = true;
                } else if eq_ci(w, b"center") {
                    // centre on the axis that has not been fixed yet
                    if !seen_x {
                        x = 0.5;
                        seen_x = true;
                    } else if !seen_y {
                        y = 0.5;
                        seen_y = true;
                    }
                } else if let Some((v, unit)) = g_number(w) {
                    let p = if eq_ci(unit, b"%") || unit.is_empty() {
                        v / 100.0
                    } else {
                        // Position lengths need the box size; unsupported here.
                        return None;
                    };
                    if !seen_x {
                        x = p;
                        seen_x = true;
                    } else if !seen_y {
                        y = p;
                        seen_y = true;
                    } else {
                        return None;
                    }
                } else {
                    return None;
                }
            }
            start = i + 1;
        }
        i += 1;
    }
    if !any {
        return None;
    }
    Some((x, y))
}

/// Radial gradient: circle uses `min(w, h) / 2`, ellipse the box half extents.
fn g_radial_spec(w: f32, h: f32, ranges: &[(usize, usize); GRAD_ARG_MAX], n: usize, inner: &[u8], spec: &mut image::GradSpec) -> bool {
    let mut shape = 1u8;
    let mut pos = (0.5f32, 0.5f32);
    let mut first = 0usize;
    let mut i = 0usize;
    while i < n {
        let a = g_trim(&inner[ranges[i].0..ranges[i].1]);
        if g_color(a).is_some() {
            break;
        }
        let mut handled = false;
        if let Some((before, after)) = g_split_kw(a, b"at") {
            if !before.is_empty() {
                match g_shape(before) {
                    Some((s, _)) => {
                        if s == 1 || s == 2 {
                            shape = s;
                        }
                    }
                    // An unknown shape word makes the whole image invalid.
                    None => return false,
                }
            }
            match after {
                Some(after) => match g_position(after) {
                    Some(p) => pos = p,
                    None => return false,
                },
                None => return false,
            }
            handled = true;
        } else if let Some((s, _)) = g_shape(a) {
            if s == 1 || s == 2 {
                shape = s;
            }
            handled = true;
        } else {
            // The first argument is not a shape word and not a colour stop:
            // the gradient is invalid.
            return false;
        }
        if !handled {
            break;
        }
        first += 1;
        i += 1;
    }
    if first >= n {
        return false;
    }
    spec.kind = 1;
    spec.cx = w * pos.0;
    spec.cy = h * pos.1;
    if shape == 2 {
        spec.rx = w * 0.5;
        spec.ry = h * 0.5;
    } else {
        let r = if w < h { w } else { h } * 0.5;
        spec.rx = r;
        spec.ry = r;
    }
    let ramp = if spec.rx > 0.5 { spec.rx } else { spec.ry };
    g_stops(inner, ranges, first, n, ramp, spec)
}

/// Parse `background-image` gradient text into a `GradSpec` in the raster
/// space `w` x `h` pixels. Unsupported syntax returns false, which the caller
/// turns into a plain background colour.
fn css_gradient_spec(text: &[u8], w: f32, h: f32, spec: &mut image::GradSpec) -> bool {
    let t = g_trim(text);
    if t.len() < 2 || w <= 0.0 || h <= 0.0 {
        return false;
    }
    let heads: [(&[u8], u8, bool); 8] = [
        (b"linear-gradient(", 0, false),
        (b"radial-gradient(", 1, false),
        (b"repeating-linear-gradient(", 0, true),
        (b"repeating-radial-gradient(", 1, true),
        (b"-webkit-linear-gradient(", 0, false),
        (b"-webkit-radial-gradient(", 1, false),
        (b"-moz-linear-gradient(", 0, false),
        (b"-moz-radial-gradient(", 1, false),
    ];
    let mut hi = 0usize;
    let mut kind = 0u8;
    let mut repeat = false;
    let mut found = false;
    while hi < heads.len() {
        let (pre, k, rep) = heads[hi];
        if let Some(rest) = g_after_ci(t, pre) {
            kind = k;
            repeat = rep;
            found = true;
            // The text ends with the closing parenthesis.
            let mut end = rest.len();
            while end > 0 && g_space(rest[end - 1]) {
                end -= 1;
            }
            if end > 0 && rest[end - 1] == b')' {
                end -= 1;
            }
            let inner = &rest[..end];
            let mut ranges = [(0usize, 0usize); GRAD_ARG_MAX];
            let n = g_split(inner, &mut ranges);
            if n == 0 {
                return false;
            }
            let ok = if kind == 0 {
                g_linear_spec(w, h, &ranges, n, inner, spec)
            } else {
                g_radial_spec(w, h, &ranges, n, inner, spec)
            };
            if !ok || spec.n == 0 {
                return false;
            }
            if repeat {
                spec.period = 1.0;
                spec.spread = 2;
            }
            return true;
        }
        hi += 1;
    }
    let _ = found;
    false
}
/// Rasterise a CSS gradient for a w x h box and return its image store key.
fn ggrad_image(store: &mut ImageStore, text: &[u8], w: i32, h: i32) -> Option<u16> {
    if w <= 0 || h <= 0 || text.is_empty() {
        return None;
    }
    let mut gw = w as usize;
    let mut gh = h as usize;
    // Keep the arena cost bounded: large ramps are rasterised smaller and the
    // painter scales them back up (linear ramps scale without visible loss).
    const AREA_MAX: usize = 96 * 1024;
    let mut guard = 0usize;
    while gw.saturating_mul(gh) > AREA_MAX && guard < 64 {
        if gw >= gh {
            gw = (gw * 3 / 4).max(1);
        } else {
            gh = (gh * 3 / 4).max(1);
        }
        guard += 1;
    }
    let mut spec = image::GradSpec::new();
    if !css_gradient_spec(text, gw as f32, gh as f32, &mut spec) {
        return None;
    }
    let hsh = ggrad_hash(text) ^ ((gw as u32) << 12) ^ (gh as u32) | 1;
    unsafe {
        let tab = core::ptr::addr_of!(GGRAD);
        let mut i = 0usize;
        while i < GGRAD_MAX {
            if (*tab)[i].3 != 0
                && (*tab)[i].0 == hsh
                && (*tab)[i].1 as usize == gw
                && (*tab)[i].2 as usize == gh
            {
                return Some((*tab)[i].3 - 1);
            }
            i += 1;
        }
    }
    let mut slot = GGRAD_MAX;
    unsafe {
        let tab = core::ptr::addr_of!(GGRAD);
        let mut i = 0usize;
        while i < GGRAD_MAX {
            if (*tab)[i].3 == 0 {
                slot = i;
                break;
            }
            i += 1;
        }
    }
    if slot == GGRAD_MAX {
        return None;
    }
    let key = unsafe { (*core::ptr::addr_of!(GGRAD))[slot].3 };
    let (id, off) = if key == 0 {
        match store.alloc(gw as i32, gh as i32) {
            Some((id, off)) => {
                unsafe {
                    let tab = core::ptr::addr_of_mut!(GGRAD);
                    (*tab)[slot] = (hsh, gw as u16, gh as u16, id + 1);
                }
                (id, off)
            }
            None => return None,
        }
    } else {
        let id = key - 1;
        let (iw, ih, o) = match store.get(id) {
            Some(im) => (im.w as usize, im.h as usize, im.off),
            None => return None,
        };
        if iw != gw || ih != gh {
            return None;
        }
        (id, o)
    };
    let off = off as usize;
    let n = gw * gh;
    if off + n > store.px.len() {
        return None;
    }
    image::grad_fill(&spec, gw, gh, &mut store.px[off..off + n]);
    Some(id)
}

/// Attach rasterised gradients to Bg fragments whose style uses one.
fn apply_bg_grads(frags: &mut FragList, dom: &Dom, styles: &Styles, images: &mut ImageStore) {
    let mut i = 0usize;
    while i < frags.count && i < frags.items.len() {
        let frag = frags.items[i];
        if frag.kind != FragKind::Bg || (frag.img & BMAP_KEY_MASK) != 0 {
            i += 1;
            continue;
        }
        unsafe {
            (*core::ptr::addr_of_mut!(GGRAD_DBG))[0] += 1;
        }
        let st = styles.get(frag.node);
        if st.bg_img.is_empty() {
            i += 1;
            continue;
        }
        unsafe {
            (*core::ptr::addr_of_mut!(GGRAD_DBG))[1] += 1;
        }
        let text = crate::web::css::grid_text(dom, st.bg_img);
        if !is_gradient(text) {
            i += 1;
            continue;
        }
        unsafe {
            (*core::ptr::addr_of_mut!(GGRAD_DBG))[2] += 1;
        }
        if let Some(key) = ggrad_image(images, text, frag.rect.w, frag.rect.h) {
            frags.items[i].img = (key.saturating_add(1)) & BMAP_KEY_MASK;
            unsafe {
                (*core::ptr::addr_of_mut!(GGRAD_DBG))[3] += 1;
            }
        }
        i += 1;
    }
}

/// Counters feeding the gradient harness: Bg frags seen / carrying
/// background-image text / holding gradient syntax / rasterised.
static mut GGRAD_DBG: [u32; 4] = [0; 4];

/// Decimal formatting without an allocator, used by the device debug dump.
fn dbg_u32(buf: &mut [u8], at: usize, mut value: u64) -> usize {
    if value == 0 {
        buf[at] = b'0';
        return at + 1;
    }
    let mut tmp = [0u8; 20];
    let mut n = 0usize;
    while value > 0 && n < tmp.len() {
        tmp[n] = b'0' + (value % 10) as u8;
        value /= 10;
        n += 1;
    }
    let mut i = 0usize;
    while i < n {
        buf[at + i] = tmp[n - 1 - i];
        i += 1;
    }
    at + n
}

/// Page bytes buffer. Modern article pages routinely exceed half a megabyte
/// once their inline CSS and metadata are counted (a Wikipedia mobile article
/// is 0.8-1.1 MiB), so the cap is 2 MiB: a bigger document is truncated rather
/// than rejected, and the cost is one megabyte of BSS that the browser only
/// touches for the part it actually receives.
pub const PAGE_BUF_LEN: usize = 2_097_152;
static mut PAGE_BUF: [u8; PAGE_BUF_LEN] = [0; PAGE_BUF_LEN];

pub fn page_buf() -> &'static mut [u8] {
    unsafe { &mut *core::ptr::addr_of_mut!(PAGE_BUF) }
}

// -- background image queue -------------------------------------------------
//
// A page can reference more pictures than we are willing to download in one
// go, and each fetch blocks the GUI thread for hundreds of milliseconds.  The
// queue holds the delayed `<img>` nodes; `Engine::step_images` starts one
// async download at a time and attaches the decoded key when it lands.

const IMG_Q_MAX: usize = 16;
static mut IMG_Q: [u16; IMG_Q_MAX] = [0; IMG_Q_MAX];
/// Kind of each queued reference: 0 = `<img>` src, 1 = background-image,
/// 2 = mask-image.
static mut IMG_QK: [u8; IMG_Q_MAX] = [0; IMG_Q_MAX];
static mut IMG_QN: u8 = 0;
static mut IMG_AT: u8 = 0;
static mut IMG_BUSY: bool = false;

fn queue_reset() {
    unsafe {
        *core::ptr::addr_of_mut!(IMG_QN) = 0;
        *core::ptr::addr_of_mut!(IMG_AT) = 0;
        *core::ptr::addr_of_mut!(IMG_BUSY) = false;
    }
}

fn queue_len() -> u8 {
    unsafe { *core::ptr::addr_of!(IMG_QN) }
}

fn queue_pos() -> u8 {
    unsafe { *core::ptr::addr_of!(IMG_AT) }
}

fn queue_get(at: u8) -> u16 {
    unsafe { (*core::ptr::addr_of!(IMG_Q))[at as usize] }
}

fn queue_kind(at: u8) -> u8 {
    unsafe { (*core::ptr::addr_of!(IMG_QK))[at as usize] }
}

fn queue_push(node: u16) -> bool {
    queue_push_kind(node, 0)
}

fn queue_push_kind(node: u16, kind: u8) -> bool {
    unsafe {
        let n = *core::ptr::addr_of!(IMG_QN) as usize;
        if n >= IMG_Q_MAX {
            return false;
        }
        (*core::ptr::addr_of_mut!(IMG_Q))[n] = node;
        (*core::ptr::addr_of_mut!(IMG_QK))[n] = kind;
        *core::ptr::addr_of_mut!(IMG_QN) = (n + 1) as u8;
    }
    true
}

fn queue_advance() {
    unsafe {
        let at = *core::ptr::addr_of!(IMG_AT);
        *core::ptr::addr_of_mut!(IMG_AT) = at.saturating_add(1);
    }
}

#[allow(dead_code)]
fn queue_busy() -> bool {
    unsafe { *core::ptr::addr_of!(IMG_BUSY) }
}

#[allow(dead_code)]
fn queue_set_busy(b: bool) {
    unsafe { *core::ptr::addr_of_mut!(IMG_BUSY) = b }
}


// -- parallel image fetches -------------------------------------------------
//
// `step_images` used to serialise a page's pictures into a chain of round
// trips: start one download, poll every frame, decode, start the next. The
// bridge now offers four independent slots, so every slot keeps one request in
// flight against its own temp file. The decoder is still a single instance, so
// arrivals are queued and decoded one per step: fetch overlaps, decode does
// not.

const IMG_SLOTS: usize = 4;
const IMG_SLOT_IDLE: u8 = 0;
const IMG_SLOT_BUSY: u8 = 1;
const IMG_SLOT_READY: u8 = 2;

static mut IMG_SLOT_STATE: [u8; IMG_SLOTS] = [IMG_SLOT_IDLE; IMG_SLOTS];
static mut IMG_SLOT_NODE: [u16; IMG_SLOTS] = [0; IMG_SLOTS];
static mut IMG_SLOT_KIND: [u8; IMG_SLOTS] = [0; IMG_SLOTS];
/// Slots whose bytes have landed, in completion order.
static mut IMG_READY: [u8; IMG_SLOTS] = [0; IMG_SLOTS];
static mut IMG_READY_N: usize = 0;
/// First request of the current page, and how many pictures have been decoded.
static mut IMG_T0_MS: u64 = 0;
static mut IMG_DONE_N: usize = 0;
static mut IMG_LOGGED: bool = false;

fn img_slots_reset() {
    unsafe {
        *core::ptr::addr_of_mut!(IMG_SLOT_STATE) = [IMG_SLOT_IDLE; IMG_SLOTS];
        *core::ptr::addr_of_mut!(IMG_READY_N) = 0;
        *core::ptr::addr_of_mut!(IMG_T0_MS) = 0;
        *core::ptr::addr_of_mut!(IMG_DONE_N) = 0;
        *core::ptr::addr_of_mut!(IMG_LOGGED) = false;
    }
}

fn img_slot_name(slot: usize) -> &'static str {
    match slot {
        0 => "/disk/tmp/web_img0.bin",
        1 => "/disk/tmp/web_img1.bin",
        2 => "/disk/tmp/web_img2.bin",
        _ => "/disk/tmp/web_img3.bin",
    }
}

fn img_slot_state(slot: usize) -> u8 {
    unsafe { (*core::ptr::addr_of!(IMG_SLOT_STATE))[slot] }
}

fn img_slot_free() -> Option<usize> {
    let mut i = 0usize;
    while i < IMG_SLOTS {
        if img_slot_state(i) == IMG_SLOT_IDLE {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn img_slot_node(slot: usize) -> u16 {
    unsafe { (*core::ptr::addr_of!(IMG_SLOT_NODE))[slot] }
}

fn img_slot_kind(slot: usize) -> u8 {
    unsafe { (*core::ptr::addr_of!(IMG_SLOT_KIND))[slot] }
}

fn img_slot_set(slot: usize, node: u16, kind: u8) {
    unsafe {
        (*core::ptr::addr_of_mut!(IMG_SLOT_NODE))[slot] = node;
        (*core::ptr::addr_of_mut!(IMG_SLOT_KIND))[slot] = kind;
        (*core::ptr::addr_of_mut!(IMG_SLOT_STATE))[slot] = IMG_SLOT_BUSY;
    }
}

fn img_slot_clear(slot: usize) {
    unsafe {
        (*core::ptr::addr_of_mut!(IMG_SLOT_STATE))[slot] = IMG_SLOT_IDLE;
    }
}

fn img_slot_mark_ready(slot: usize) {
    unsafe {
        (*core::ptr::addr_of_mut!(IMG_SLOT_STATE))[slot] = IMG_SLOT_READY;
        let n = *core::ptr::addr_of!(IMG_READY_N);
        if n < IMG_SLOTS {
            let mut i = 0usize;
            while i < n {
                if (*core::ptr::addr_of!(IMG_READY))[i] == slot as u8 {
                    return;
                }
                i += 1;
            }
            (*core::ptr::addr_of_mut!(IMG_READY))[n] = slot as u8;
            *core::ptr::addr_of_mut!(IMG_READY_N) = n + 1;
        }
    }
}

fn img_slot_take_ready() -> Option<usize> {
    unsafe {
        let n = *core::ptr::addr_of!(IMG_READY_N);
        if n == 0 {
            return None;
        }
        let slot = (*core::ptr::addr_of!(IMG_READY))[0] as usize;
        let mut i = 1usize;
        while i < n {
            (*core::ptr::addr_of_mut!(IMG_READY))[i - 1] = (*core::ptr::addr_of!(IMG_READY))[i];
            i += 1;
        }
        *core::ptr::addr_of_mut!(IMG_READY_N) = n - 1;
        Some(slot)
    }
}

fn img_busy_any() -> bool {
    let mut i = 0usize;
    while i < IMG_SLOTS {
        if img_slot_state(i) != IMG_SLOT_IDLE {
            return true;
        }
        i += 1;
    }
    false
}

fn img_note_start() {
    unsafe {
        if *core::ptr::addr_of!(IMG_T0_MS) == 0 {
            *core::ptr::addr_of_mut!(IMG_T0_MS) = k::uptime_ms();
        }
    }
}

fn img_put_bytes(out: &mut [u8], used: &mut usize, text: &[u8]) {
    let mut i = 0usize;
    while i < text.len() && *used < out.len() {
        out[*used] = text[i];
        *used += 1;
        i += 1;
    }
}

fn img_put_int(out: &mut [u8], used: &mut usize, value: u64) {
    let mut digits = [0u8; 20];
    let mut n = 0usize;
    let mut v = value;
    if v == 0 {
        img_put_bytes(out, used, b"0");
        return;
    }
    while v > 0 && n < digits.len() {
        digits[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
    }
    while n > 0 {
        n -= 1;
        if *used < out.len() {
            out[*used] = digits[n];
            *used += 1;
        }
    }
}

/// One line per navigation: `images N in M ms`, measured from the first image
/// request to the last decode. This is the number that shows whether the page
/// fills in parallel or one round trip at a time.
fn img_log_done() {
    unsafe {
        if *core::ptr::addr_of!(IMG_LOGGED) {
            return;
        }
        let done = *core::ptr::addr_of!(IMG_DONE_N);
        if done == 0 {
            return;
        }
        if *core::ptr::addr_of!(IMG_READY_N) != 0 {
            return;
        }
        let t0 = *core::ptr::addr_of!(IMG_T0_MS);
        if t0 == 0 {
            return;
        }
        if img_busy_any() || queue_pos() < queue_len() {
            return;
        }
        let ms = k::uptime_ms().saturating_sub(t0);
        let mut line = [0u8; 48];
        let mut used = 0usize;
        img_put_bytes(&mut line, &mut used, b"images ");
        img_put_int(&mut line, &mut used, done as u64);
        img_put_bytes(&mut line, &mut used, b" in ");
        img_put_int(&mut line, &mut used, ms);
        img_put_bytes(&mut line, &mut used, b" ms");
        if let Ok(text) = core::str::from_utf8(&line[..used]) {
            k::print(text);
        }
        *core::ptr::addr_of_mut!(IMG_LOGGED) = true;
    }
}

/// Point every image fragment for `node` at store key `key` (+1, because 0
/// means "no image" to the painter).
fn attach_key(frags: &mut FragList, node: u16, key: u16) {
    let mut i = 0usize;
    while i < frags.count {
        let f = frags.items[i];
        if f.kind == FragKind::Image && f.node == node && f.img == 0 {
            frags.items[i].img = key.saturating_add(1);
        }
        i += 1;
    }
}

/// Image bytes buffer (one image at a time).
pub const IMG_BUF_LEN: usize = 2_097_152;
static mut IMG_BUF: [u8; IMG_BUF_LEN] = [0; IMG_BUF_LEN];

pub fn image_buf() -> &'static mut [u8] {
    unsafe { &mut *core::ptr::addr_of_mut!(IMG_BUF) }
}

/// Where asynchronous page fetches land before they are rendered.
pub const PAGE_TMP: &str = "/disk/tmp/web_page.bin";

/// Bytes of an external stylesheet we are willing to read.
pub const CSS_BUF_LEN: usize = 262_144;
static mut CSS_BUF: [u8; CSS_BUF_LEN] = [0; CSS_BUF_LEN];

fn css_buf() -> &'static mut [u8] {
    unsafe { &mut *core::ptr::addr_of_mut!(CSS_BUF) }
}

/// Bytes of an external script we are willing to buffer. One script is held at
/// a time: a classic script must run before the next one is fetched, so there
/// is never a second payload alive. 256 KiB covers the bundles on the sites we
/// target and matches the stylesheet budget (the page source itself gets 2 MiB).
pub const SCRIPT_BUF_LEN: usize = 262_144;
/// Where an asynchronous script download lands before it is executed.
pub const SCRIPT_TMP: &str = "/disk/tmp/web_script.js";
/// Where a `fetch()`/`XMLHttpRequest` body lands before it is copied into the
/// JS network buffer. One request is in flight at a time, so one path is
/// enough.
pub const FETCH_TMP: &str = "/disk/tmp/web_fetch.bin";
/// At most this many external scripts per page. The rest are dropped with one
/// log line; sixteen `<script src>` tags is already an unusually heavy page.
pub const MAX_EXT_SCRIPTS: usize = 16;

static mut SCRIPT_BUF: [u8; SCRIPT_BUF_LEN] = [0; SCRIPT_BUF_LEN];

fn script_buf() -> &'static mut [u8] {
    unsafe { &mut *core::ptr::addr_of_mut!(SCRIPT_BUF) }
}

/// One entry of a page's script order. Scripts execute in document order: an
/// inline script that follows an external one waits for it, so a page whose
/// bundle defines a global still sees that global.
#[derive(Clone, Copy)]
struct ScriptStep {
    /// The `<script>` element, or NIL for the finalising step.
    node: u16,
    /// Index into the external-request table, or 0xFF for an inline script.
    req: u8,
}

const SCRIPT_STEP_MAX: usize = 96;

static mut STEPS: [ScriptStep; SCRIPT_STEP_MAX] = [ScriptStep {
    node: NIL,
    req: 0xFF,
}; SCRIPT_STEP_MAX];
static mut STEP_N: usize = 0;
static mut STEP_POS: usize = 0;

// External-request states. A request goes idle -> fetching -> ready/failed.
const RQ_IDLE: u8 = 0;
const RQ_FETCHING: u8 = 1;
const RQ_READY: u8 = 2;
const RQ_FAILED: u8 = 3;

static mut RQ_STATE: [u8; MAX_EXT_SCRIPTS] = [RQ_IDLE; MAX_EXT_SCRIPTS];
static mut RQ_N: usize = 0;
/// True while the engine's single fetch slot is downloading a script.
static mut SCRIPT_OWNS_FETCH: bool = false;
static mut SCRIPT_LEN: usize = 0;
/// Set for the first script executed on a page: its run clears the JS arenas.
static mut SCRIPT_FRESH: bool = true;
static mut SCRIPT_RAN: bool = false;

// -- @import splicing -------------------------------------------------------

/// Expanded text of one stylesheet after its `@import` rules were replaced by
/// the imported sheets.  A page's own sheet plus its imports has to fit here;
/// when it does not, the tail is dropped (a truncated stylesheet still beats
/// rendering the page with no styles at all).
pub const CSS_EXPAND_LEN: usize = 262_144;
static mut CSS_EXPAND: [u8; CSS_EXPAND_LEN] = [0; CSS_EXPAND_LEN];

fn css_expand_buf() -> &'static mut [u8] {
    unsafe { &mut *core::ptr::addr_of_mut!(CSS_EXPAND) }
}

/// One imported sheet is read here before it is interned in the text arena
/// (interning keeps the bytes valid while a nested import recurses).
const IMPORT_SRC_LEN: usize = 32_768;
static mut IMPORT_SRC: [u8; IMPORT_SRC_LEN] = [0; IMPORT_SRC_LEN];

fn import_src_buf() -> &'static mut [u8] {
    unsafe { &mut *core::ptr::addr_of_mut!(IMPORT_SRC) }
}

/// Directory of the sheet currently being downloaded, so its own `@import`
/// rules resolve next to the sheet instead of next to the page.
static mut SHEET_DIR: [u8; 512] = [0; 512];
static mut SHEET_DIR_LEN: usize = 0;

/// How deep `@import` chains are followed.  Four levels matches the practical
/// limit real sheets stay inside and bounds the recursion; a sheet imported
/// past the limit is dropped (its rules never reach the cascade).
const IMPORT_DEPTH_MAX: u8 = 4;

/// Bounded visited set for `@import` expansion: a sheet imported twice (a
/// diamond, not a cycle) is expanded once, at its first position, which keeps
/// source-order last-wins semantics.  8 entries is more than any real sheet
/// tree needs and keeps the recursion allocation-free.
const IMPORT_SEEN_MAX: usize = 8;

/// Index just past the last `/` in `url` (0 when there is none).
fn dir_len(url: &[u8]) -> usize {
    let mut i = url.len();
    while i > 0 {
        if url[i - 1] == b'/' {
            return i;
        }
        i -= 1;
    }
    0
}

/// Tiny FNV-1a over a path, used to spot `@import` cycles.
fn import_hash(path: &[u8]) -> u32 {
    let mut h = 2166136261u32;
    for &b in path {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    h
}

/// If `src[i]` starts an `@import` rule, return the byte range of its URL
/// (quoted, `url(...)` or bare), the index just past the rule's terminating
/// `;`, and the byte range of the trailing media condition (an empty range
/// when the rule has no condition).
fn import_target(src: &[u8], i: usize) -> Option<(usize, usize, usize, usize, usize)> {
    if i >= src.len() || src[i] != b'@' {
        return None;
    }
    let rest = &src[i + 1..];
    if rest.len() < 6 || !rest[..6].eq_ignore_ascii_case(b"import") {
        return None;
    }
    let mut j = i + 7;
    // Whitespace between the keyword and the URL.
    while j < src.len() && (src[j] as char).is_ascii_whitespace() {
        j += 1;
    }
    let mut url_form = false;
    let mut quoted = false;
    let (start, end) = if j + 4 <= src.len() && src[j..j + 4].eq_ignore_ascii_case(b"url(") {
        url_form = true;
        let mut k = j + 4;
        while k < src.len() && (src[k] as char).is_ascii_whitespace() {
            k += 1;
        }
        if k < src.len() && (src[k] == b'"' || src[k] == b'\'') {
            let q = src[k];
            let s = k + 1;
            k = s;
            while k < src.len() && src[k] != q {
                k += 1;
            }
            quoted = true;
            (s, k)
        } else {
            let s = k;
            while k < src.len() && src[k] != b')' {
                k += 1;
            }
            let mut e = k;
            while e > s && (src[e - 1] as char).is_ascii_whitespace() {
                e -= 1;
            }
            (s, e)
        }
    } else if j < src.len() && (src[j] == b'"' || src[j] == b'\'') {
        let q = src[j];
        let s = j + 1;
        let mut k = s;
        while k < src.len() && src[k] != q {
            k += 1;
        }
        quoted = true;
        (s, k)
    } else {
        return None;
    };
    // Find the end of the statement.  `end` points at the closing quote (or the
    // trimmed end of an unquoted URL), so skip the quote and, for `url(...)`,
    // the closing paren: neither belongs to the media condition.
    let mut stmt = if quoted { end + 1 } else { end };
    if url_form {
        while stmt < src.len() && (src[stmt] as char).is_ascii_whitespace() {
            stmt += 1;
        }
        if stmt < src.len() && src[stmt] == b')' {
            stmt += 1;
        }
    }
    let mut k = stmt;
    while k < src.len() && src[k] != b';' && src[k] != b'{' {
        k += 1;
    }
    if k >= src.len() || src[k] == b'{' {
        return None;
    }
    // The media condition (if any) runs from the end of the URL to the `;`;
    // trim the surrounding whitespace so `@media <cond>` can be built verbatim.
    let mut cs = stmt;
    let mut ce = k;
    while cs < ce && (src[cs] as char).is_ascii_whitespace() {
        cs += 1;
    }
    while ce > cs && (src[ce - 1] as char).is_ascii_whitespace() {
        ce -= 1;
    }
    Some((start, end, k + 1, cs, ce))
}

/// Copy `src` into `out`, replacing every top-level `@import` with the rules
/// of the imported sheet (recursively), and return the bytes written.
/// Does this sheet contain a top-level `@import` at all?
///
/// Expansion copies the sheet through a fixed buffer, so running it on a sheet
/// that has nothing to expand can only truncate: a 150 KiB `<style>` block would
/// lose everything past the buffer, which on Minerva's skin means the article
/// styles silently disappear and the page renders as a list of links. Sheets
/// without imports are used byte-for-byte as parsed.
fn has_at_import(src: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 7 <= src.len() {
        if src[i] == b'@' {
            let word = &src[i + 1..i + 7];
            if word.eq_ignore_ascii_case(b"import") {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Append `bytes` to `out` at `*o`, clipping at the buffer end.  Used for the
/// synthetic `@media ... { ... }` wrapper around a media-qualified import.
fn import_push(out: &mut [u8], o: &mut usize, bytes: &[u8]) {
    let room = out.len().saturating_sub(*o);
    let n = bytes.len().min(room);
    let at = *o;
    out[at..at + n].copy_from_slice(&bytes[..n]);
    *o += n;
}

fn expand_css_imports(
    dom: &mut crate::web::Dom,
    src: &[u8],
    base: &[u8],
    out: &mut [u8],
    depth: u8,
    seen: &mut [u32; IMPORT_SEEN_MAX],
) -> usize {
    let mut o = 0usize;
    let mut i = 0usize;
    let mut braces = 0i32;
    let mut quote = 0u8;
    while i < src.len() && o < out.len() {
        let c = src[i];
        if quote != 0 {
            out[o] = c;
            o += 1;
            i += 1;
            if c == quote {
                quote = 0;
            }
            continue;
        }
        // Comments are copied verbatim and never searched for @import.
        if c == b'/' && i + 1 < src.len() && src[i + 1] == b'*' {
            let mut k = i + 2;
            while k + 1 < src.len() && !(src[k] == b'*' && src[k + 1] == b'/') {
                k += 1;
            }
            let end = if k + 1 < src.len() { k + 2 } else { src.len() };
            while i < end && o < out.len() {
                out[o] = src[i];
                o += 1;
                i += 1;
            }
            continue;
        }
        if c == b'"' || c == b'\'' {
            quote = c;
            out[o] = c;
            o += 1;
            i += 1;
            continue;
        }
        if c == b'{' {
            braces += 1;
        } else if c == b'}' {
            braces -= 1;
        }
        if c == b'@' && braces <= 0 {
            if let Some((ts, te, end, cs, ce)) = import_target(src, i) {
                // Only same-origin/local imports can be fetched synchronously;
                // a remote import is dropped rather than stalling the page.
                if depth < IMPORT_DEPTH_MAX && te > ts {
                    let mut url = [0u8; 512];
                    let n = resolve_url(base, &src[ts..te], &mut url);
                    if n > 0 {
                        if let Ok(url_str) = core::str::from_utf8(&url[..n]) {
                            if let Some(local) = local_path(url_str) {
                                let h = import_hash(local.as_bytes());
                                // Global visited set: a diamond import
                                // expands once (first occurrence wins, which
                                // keeps source-order last-wins semantics) and
                                // a cycle stops after one visit.  0 is an
                                // empty slot.
                                let mut dup = false;
                                let mut slot = IMPORT_SEEN_MAX;
                                for s in 0..IMPORT_SEEN_MAX {
                                    if seen[s] == 0 {
                                        if slot == IMPORT_SEEN_MAX {
                                            slot = s;
                                        }
                                        continue;
                                    }
                                    if seen[s] == h {
                                        dup = true;
                                    }
                                }
                                if !dup {
                                    let got = {
                                        let b = import_src_buf();
                                        read_local(local, b)
                                    };
                                    if got > 0 {
                                        let sub_text = {
                                            let b = unsafe {
                                                &*core::ptr::addr_of!(IMPORT_SRC)
                                            };
                                            dom.text.intern(&b[..got])
                                        };
                                        if !sub_text.is_empty() {
                                            let d = dir_len(&url[..n]);
                                            let sub_base = &url[..d];
                                            let bytes = dom.text.bytes(sub_text);
                                            let ptr = bytes.as_ptr();
                                            let len = bytes.len();
                                            // The arena never moves, so the
                                            // interned sheet stays valid while
                                            // the recursion appends to it.
                                            let sub_src = unsafe {
                                                core::slice::from_raw_parts(ptr, len)
                                            };
                                            if slot < IMPORT_SEEN_MAX {
                                                seen[slot] = h;
                                            }
                                            // A media-qualified @import only
                                            // applies inside its condition:
                                            // wrap the imported bytes in
                                            // @media and reuse the sheet's own
                                            // evaluator (media types and
                                            // comma-separated lists are already
                                            // handled there).
                                            let wrapped = ce > cs;
                                            if wrapped {
                                                import_push(out, &mut o, b"@media ");
                                                import_push(out, &mut o, &src[cs..ce]);
                                                import_push(out, &mut o, b" {\n");
                                            }
                                            let wrote = expand_css_imports(
                                                dom,
                                                sub_src,
                                                sub_base,
                                                &mut out[o..],
                                                depth + 1,
                                                seen,
                                            );
                                            o += wrote;
                                            if wrapped {
                                                import_push(out, &mut o, b"\n}\n");
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                i = end;
                continue;
            }
        }
        out[o] = c;
        o += 1;
        i += 1;
    }
    o
}

/// Percent-encode one form field for `application/x-www-form-urlencoded`.
///
/// Spaces become `+` (the HTML form convention) and everything outside the
/// RFC 3986 unreserved set becomes `%XX`, which is what servers expect.
fn encode_form(src: &str, out: &mut [u8]) -> usize {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut n = 0usize;
    for b in src.bytes() {
        if n + 3 > out.len() {
            break;
        }
        let plain = b.is_ascii_alphanumeric()
            || b == b'-'
            || b == b'_'
            || b == b'.'
            || b == b'~';
        if plain {
            out[n] = b;
            n += 1;
        } else if b == b' ' {
            out[n] = b'+';
            n += 1;
        } else {
            out[n] = b'%';
            out[n + 1] = HEX[(b >> 4) as usize];
            out[n + 2] = HEX[(b & 0x0f) as usize];
            n += 3;
        }
    }
    n
}

/// Does `haystack` contain `needle` as a whole lower-case-ish token?
fn contains_word_ci(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return false;
    }
    let mut i = 0usize;
    while i + n.len() <= h.len() {
        if h[i..i + n.len()].eq_ignore_ascii_case(n) {
            let before_ok = i == 0 || !(h[i - 1].is_ascii_alphanumeric() || h[i - 1] == b'-');
            let after = i + n.len();
            let after_ok =
                after == h.len() || !(h[after].is_ascii_alphanumeric() || h[after] == b'-');
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Where downloaded stylesheets land (one file, reused).
const CSS_TMP: &str = "/disk/tmp/web_style.css";
/// Response headers of the last request, used to harvest `Set-Cookie`.
pub const HDR_TMP: &str = "/disk/tmp/web_hdrs.txt";

/// `<link rel=stylesheet>` hrefs plus the node they belong to.
///
/// Six was enough for 2010-era pages; modern sites split their CSS into a
/// per-component bundle (developer.mozilla.org serves six files before it
/// reaches its own page sheet, and the seventh used to be dropped silently,
/// which leaves the page looking unstyled). Memory cost is 12 words.
const MAX_SHEETS: usize = 12;

/// `true` when `url` names a file whose extension is `suffix`, ignoring case
/// and any query string.
fn has_suffix_ci(url: &str, suffix: &str) -> bool {
    let path = match url.find('?') {
        Some(q) => &url[..q],
        None => url,
    };
    if path.len() < suffix.len() {
        return false;
    }
    let tail = &path[path.len() - suffix.len()..];
    tail.eq_ignore_ascii_case(suffix)
}

/// Mark every image fragment for `node` as deliberately blank.
fn mark_hidden(frags: &mut FragList, node: u16) {
    let mut i = 0usize;
    while i < frags.count {
        let f = frags.items[i];
        if f.kind == FragKind::Image && f.node == node {
            frags.items[i].img = IMG_HIDDEN;
        }
        i += 1;
    }
}

/// Where a background image download lands.  One name is enough: the queue
/// fetches one picture at a time and decodes it before starting the next.
#[allow(dead_code)]
fn img_tmp_name() -> &'static str {
    "/disk/tmp/web_img.bin"
}

/// Read a local file into `buf`; returns the byte count (0 on any failure).
pub fn read_local(path: &str, buf: &mut [u8]) -> usize {
    // `k::stat` yields (kind, size): kind 1 = file, 2 = directory.
    let Some((kind, size)) = k::stat(path) else {
        return 0;
    };
    if kind != 1 {
        return 0;
    }
    let want = (size as usize).min(buf.len());
    if want == 0 {
        return 0;
    }
    let Some(handle) = k::open(path) else {
        return 0;
    };
    let got = k::read_file(handle, 0, &mut buf[..want]);
    k::close(handle);
    got
}

/// Decode the alphabet of RFC 4648 base64 into `out`; returns the byte count.
fn base64_decode(src: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut acc = 0u32;
    let mut bits = 0u32;
    let mut n = 0usize;
    let mut i = 0usize;
    while i < src.len() {
        let c = src[i];
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' | b'\x0c' => {
                i += 1;
                continue;
            }
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if n >= out.len() {
                return None;
            }
            out[n] = (acc >> bits) as u8;
            n += 1;
        }
        i += 1;
    }
    if n == 0 {
        None
    } else {
        Some(n)
    }
}

/// Decode a `data:` URI into the image store. Base64 payloads are expanded
/// into `scratch` first (the image decoders only see raw file bytes);
/// percent-encoded SVG is handed to `image::decode_tinted` untouched.
fn decode_data_uri(
    src: &[u8],
    store: &mut crate::web::ImageStore,
    tint: Option<u32>,
    scratch: &mut [u8],
) -> Option<u16> {
    let mut comma = 0usize;
    while comma < src.len() && src[comma] != b',' {
        comma += 1;
    }
    if comma >= src.len() {
        return None;
    }
    let meta = &src[5..comma];
    let mut is_base64 = false;
    let mut i = 0usize;
    while i + 7 <= meta.len() {
        if meta[i..i + 7].eq_ignore_ascii_case(b";base64") {
            is_base64 = true;
            break;
        }
        i += 1;
    }
    if !is_base64 {
        return image::decode_tinted(src, store, tint);
    }
    let n = base64_decode(&src[comma + 1..], scratch)?;
    image::decode_tinted(&scratch[..n], store, tint)
}

/// Path of a local document if `url` names one, else None.
pub fn local_path(url: &str) -> Option<&str> {
    // A query or fragment belongs to the page, not to the file name: form
    // submission appends `?q=...` to local URLs as well.
    let cut = url.find(['?', '#']).unwrap_or(url.len());
    let url = &url[..cut];
    if let Some(rest) = url.strip_prefix("file://") {
        if rest.starts_with('/') {
            return Some(rest);
        }
        return None;
    }
    if url.starts_with("/disk/") {
        return Some(url);
    }
    None
}

/// True when `url` names a document on disk (no network round trip needed).
pub fn is_local(url: &str) -> bool {
    local_path(url).is_some()
}

/// Normalise user input into a fetchable URL: add `https://` when no scheme
/// is present and reject inputs that cannot be a page address.
pub fn normalize_url(input: &str, out: &mut [u8; 512]) -> usize {
    let t = input.trim();
    if t.is_empty() {
        return 0;
    }
    let lower_ok = !t.starts_with('/') || t.starts_with("/disk/");
    if starts_with_ci(t.as_bytes(), b"http://")
        || starts_with_ci(t.as_bytes(), b"https://")
        || starts_with_ci(t.as_bytes(), b"file://")
        || t.starts_with("/disk/")
    {
        let n = t.len().min(out.len());
        out[..n].copy_from_slice(&t.as_bytes()[..n]);
        return n;
    }
    if !lower_ok {
        return 0;
    }
    // Address bar behaviour: input that cannot be a host name is a search
    // query.  DuckDuckGo's `html.` endpoint returns a plain server-rendered
    // page, which is exactly what this engine can lay out.
    if !looks_like_host(t) {
        return search_url(t, out);
    }
    let prefix = b"https://";
    let mut n = prefix.len();
    if n >= out.len() {
        return 0;
    }
    out[..n].copy_from_slice(prefix);
    let m = t.len().min(out.len() - n);
    out[n..n + m].copy_from_slice(&t.as_bytes()[..m]);
    n += m;
    n
}

/// `true` when `text` plausibly names a host: a dot in the authority part, no
/// whitespace, or one of the loopback spellings.
fn looks_like_host(text: &str) -> bool {
    if text.contains(' ') || text.contains('\t') {
        return false;
    }
    let end = text
        .find(|c: char| c == '/' || c == '?' || c == '#')
        .unwrap_or(text.len());
    let host = &text[..end];
    if host.is_empty() {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") || host.starts_with("127.") {
        return true;
    }
    // A bare word without a dot ("intel", "news") is a search, not a host.
    host.contains('.') && !host.starts_with('.') && !host.ends_with('.')
}

/// Percent-encode `query` into a search-engine URL.
fn search_url(query: &str, out: &mut [u8; 512]) -> usize {
    // DuckDuckGo's `lite.` endpoint is plain table HTML with no JavaScript and
    // no region <select>, which is exactly what this engine can lay out.
    const PREFIX: &[u8] = b"https://lite.duckduckgo.com/lite/?q=";
    if out.len() <= PREFIX.len() {
        return 0;
    }
    out[..PREFIX.len()].copy_from_slice(PREFIX);
    let mut n = PREFIX.len();
    for byte in query.as_bytes() {
        let b = *byte;
        let plain = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if plain {
            if n + 1 > out.len() {
                return 0;
            }
            out[n] = b;
            n += 1;
        } else {
            if n + 3 > out.len() {
                return 0;
            }
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out[n] = b'%';
            out[n + 1] = HEX[(b >> 4) as usize];
            out[n + 2] = HEX[(b & 15) as usize];
            n += 3;
        }
    }
    n
}

/// Join `href` onto `base` (a directory URL ending with '/'). Handles absolute
/// URLs, protocol-relative `//host/x`, root-relative `/path`, and `../`.
pub fn resolve_url(base: &[u8], href: &[u8], out: &mut [u8; 512]) -> usize {
    let href = trim_bytes(href);
    if href.is_empty() {
        return 0;
    }
    if starts_with_ci(href, b"http://") || starts_with_ci(href, b"https://") {
        let n = href.len().min(out.len());
        out[..n].copy_from_slice(&href[..n]);
        return n;
    }
    // A fragment-only href names a place in the current document, so it
    // belongs to the current document: resolving it against the base URL would
    // turn it into a second fetch of the very same page.
    if href[0] == b'#' {
        let n = base.len().min(out.len());
        out[..n].copy_from_slice(&base[..n]);
        return n;
    }
    if href.starts_with(b"//") {
        let prefix = b"https:";
        let mut n = prefix.len();
        out[..n].copy_from_slice(prefix);
        let m = href.len().min(out.len() - n);
        out[n..n + m].copy_from_slice(&href[..m]);
        return n + m;
    }
    if href.starts_with(b"/") {
        // A local file base means the href is a path on the KimiOS disk, so
        // "/w/style.css" has to become "/disk/w/style.css" the same way a
        // browser would join it against the document root.
        if starts_with_ci(base, b"file://") {
            // Fixtures and saved pages sometimes spell the disk path out; do
            // not double-prefix those.
            if starts_with_ci(href, b"/disk/") {
                let n = href.len().min(out.len());
                out[..n].copy_from_slice(&href[..n]);
                return n;
            }
            let prefix: &[u8] = b"/disk";
            if out.len() < prefix.len() + 1 {
                return 0;
            }
            out[..prefix.len()].copy_from_slice(prefix);
            let n = prefix.len();
            let m = href.len().min(out.len() - n);
            out[n..n + m].copy_from_slice(&href[..m]);
            return n + m;
        }
        // Keep "scheme://host" from base.
        let mut i = 0usize;
        let mut n = 0usize;
        let mut slashes = 0;
        while i < base.len() && n < out.len() {
            out[n] = base[i];
            n += 1;
            if base[i] == b'/' {
                slashes += 1;
                if slashes == 3 {
                    break;
                }
            }
            i += 1;
        }
        // The authority copy above keeps the "/" that ends the host, and an
        // href starting with "/" brings its own: "https://host" + "/x" must not
        // become "https://host//x".
        if n > 0 && out[n - 1] == b'/' && href[0] == b'/' {
            n -= 1;
        }
        let m = href.len().min(out.len() - n);
        out[n..n + m].copy_from_slice(&href[..m]);
        return n + m;
    }
    // Any other absolute URL (file:, data:, about:, ...) is used as-is.
    let mut sc = 0usize;
    while sc < href.len() && sc < 16 {
        let c = href[sc];
        if c == b':' {
            if sc > 0 && href.len() > sc + 2 && href[sc + 1] == b'/' && href[sc + 2] == b'/' {
                let n = href.len().min(out.len());
                out[..n].copy_from_slice(&href[..n]);
                return n;
            }
            break;
        }
        if !(c.is_ascii_alphanumeric() || c == b'+' || c == b'-' || c == b'.') {
            break;
        }
        sc += 1;
    }
    // Relative: join, then collapse "." and "..".
    // Fast path: without dot segments plain concatenation keeps the scheme
    // intact ("file:///disk/" + "a.png" must stay "file:///disk/a.png").
    let mut dots = false;
    let mut i = 0usize;
    while i + 1 < href.len() {
        if (i == 0 || href[i - 1] == b'/') && href[i] == b'.' {
            if href[i + 1] == b'.' || href[i + 1] == b'/' {
                dots = true;
                break;
            }
        }
        i += 1;
    }
    if !dots && base.last() == Some(&b'/') && base.len() + href.len() <= out.len() {
        out[..base.len()].copy_from_slice(base);
        out[base.len()..base.len() + href.len()].copy_from_slice(href);
        return base.len() + href.len();
    }
    // A base that names a document (".../page.html") contributes its directory:
    // a relative href joins onto the directory, never onto the file name.
    let mut base_end = base.len();
    {
        let mut ps = 0usize;
        let mut i = 0usize;
        while i + 2 < base.len() {
            if base[i] == b':' && base[i + 1] == b'/' && base[i + 2] == b'/' {
                let mut e = i + 3;
                while e < base.len() && base[e] != b'/' {
                    e += 1;
                }
                ps = e;
                break;
            }
            i += 1;
        }
        if base_end > ps && base[base_end - 1] != b'/' {
            let mut cut = None;
            let mut k = base_end;
            while k > ps {
                k -= 1;
                if base[k] == b'/' {
                    cut = Some(k + 1);
                    break;
                }
            }
            base_end = cut.unwrap_or(ps);
        }
    }
    let mut tmp = [0u8; 512];
    let mut t = 0usize;
    while t < base_end && t < tmp.len() {
        tmp[t] = base[t];
        t += 1;
    }
    // "https://host" has no path at all; give the href its separator.
    if t > 0 && tmp[t - 1] != b'/' && t < tmp.len() {
        tmp[t] = b'/';
        t += 1;
    }
    let mut h = 0usize;
    while h < href.len() && t < tmp.len() {
        tmp[t] = href[h];
        t += 1;
        h += 1;
    }
    // Keep "scheme://authority" byte-for-byte. The segment walk below treats
    // every slash as a boundary and rebuilds the path with single separators,
    // so running it over the scheme would turn "https://host/./a.css" into
    // "https:/host/a.css" -- a 404 for every real site on the web.
    let mut head = 0usize;
    let mut hp = 0usize;
    while hp + 2 < t {
        if tmp[hp] == b':' && tmp[hp + 1] == b'/' && tmp[hp + 2] == b'/' {
            let mut e = hp + 3;
            // An empty authority ("file:///disk/x") has nothing to consume.
            while e < t && tmp[e] == b'/' {
                e += 1;
            }
            if e == hp + 3 {
                while e < t && tmp[e] != b'/' {
                    e += 1;
                }
            }
            if e < t && tmp[e] == b'/' {
                e += 1;
            }
            head = e;
            break;
        }
        if tmp[hp] == b'/' {
            break;
        }
        hp += 1;
    }
    let trailing = t > head && tmp[t - 1] == b'/';
    let mut starts: [u16; 64] = [0; 64];
    let mut sp = 0usize;
    let mut seg_start = head;
    let mut i = head;
    while i <= t {
        if i == t || tmp[i] == b'/' {
            let seg = &tmp[seg_start..i];
            if seg == b".." {
                if sp > 0 {
                    sp -= 1;
                }
            } else if !seg.is_empty() && seg != b"." {
                if sp < starts.len() {
                    starts[sp] = seg_start as u16;
                    sp += 1;
                }
            }
            seg_start = i + 1;
        }
        i += 1;
    }
    let mut n = head.min(out.len());
    out[..n].copy_from_slice(&tmp[..n]);
    let mut k = 0usize;
    while k < sp {
        let s = starts[k] as usize;
        let mut e = s;
        while e < t && tmp[e] != b'/' {
            e += 1;
        }
        if n + (e - s) + 1 > out.len() {
            break;
        }
        if k > 0 {
            out[n] = b'/';
            n += 1;
        }
        out[n..n + (e - s)].copy_from_slice(&tmp[s..e]);
        n += e - s;
        k += 1;
    }
    // A trailing slash only survives if the joined path had one: a file must
    // not grow into a directory (".../debian.css/" is not a stylesheet).
    if n > head && trailing && n < out.len() {
        out[n] = b'/';
        n += 1;
    }
    if n == 0 {
        let m = base.len().min(out.len());
        out[..m].copy_from_slice(&base[..m]);
        return m;
    }
    n
}

pub fn starts_with_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle)
}

fn trim_bytes(b: &[u8]) -> &[u8] {
    let mut s = 0;
    let mut e = b.len();
    while s < e && (b[s] == b' ' || b[s] == b'\t' || b[s] == b'\n' || b[s] == b'\r') {
        s += 1;
    }
    while e > s && (b[e - 1] == b' ' || b[e - 1] == b'\t' || b[e - 1] == b'\n' || b[e - 1] == b'\r') {
        e -= 1;
    }
    &b[s..e]
}

fn is_html_ws(b: u8) -> bool {
    b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' || b == 0x0c
}

fn starts_with_at(hay: &[u8], at: usize, needle: &[u8]) -> bool {
    at <= hay.len() && hay.len() - at >= needle.len() && hay[at..at + needle.len()] == *needle
}

fn find_from(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() {
        return None;
    }
    let mut i = from;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()] == *needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_ci_from(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() {
        return None;
    }
    let mut i = from;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Copy as much of `src` as fits into `out`; returns the bytes written.
fn copy_bytes(src: &[u8], out: &mut [u8]) -> usize {
    let n = src.len().min(out.len());
    out[..n].copy_from_slice(&src[..n]);
    n
}

pub static mut ENGINE: Engine = Engine::EMPTY;

/// The one page the browser owns.
pub fn engine() -> &'static mut Engine {
    unsafe {
        let e = &mut *core::ptr::addr_of_mut!(ENGINE);
        // Engine::EMPTY is deliberately all-zero so the image arena lives in
        // .bss; the initial viewport is filled in here, once.
        if e.vp.width == 0 {
            e.vp.width = 480;
            e.vp.height = 620;
            e.layout_w = 480;
            e.zoom = 1000;
        }
        e
    }
}

// --- Host test hook --------------------------------------------------------
//
// `tools/host/harness_forms_ui.c` links the host staticlib and calls the
// function below to drive the form-control state machine without going through
// the shell input path. It is inert in the product (nothing calls it) and is
// the only way to assert caret insertion, textarea Enter, the select menu and
// Tab order from a host process.

fn ui_find(e: &Engine, tag: Tag, ctl: u8, nth: usize) -> u16 {
    let mut id = e.dom.root;
    let mut seen = 0usize;
    while id != NIL {
        let nd = e.dom.node(id);
        if nd.tag == tag && (ctl == 0 || nd.ctl == ctl) {
            if seen == nth {
                return id;
            }
            seen += 1;
        }
        id = e.dom.next_in_tree(id);
    }
    NIL
}

fn ui_value_is(e: &Engine, node: u16, want: &[u8]) -> bool {
    node != NIL && e.dom.text.bytes(e.dom.node(node).value) == want
}

fn ui_frag_checked(e: &Engine, node: u16) -> bool {
    let mut i = 0usize;
    while i < e.frags.count {
        let f = &e.frags.items[i];
        if f.kind == FragKind::Field && f.node == node {
            return f.img & super::CTL_CHECKED != 0;
        }
        i += 1;
    }
    false
}

fn ui_put(rep: &mut [u8; 768], at: &mut usize, bytes: &[u8]) {
    let n = bytes.len().min(rep.len() - *at);
    rep[*at..*at + n].copy_from_slice(&bytes[..n]);
    *at += n;
}

fn ui_put_int(rep: &mut [u8; 768], at: &mut usize, v: i32) {
    let mut digits = [0u8; 12];
    let mut n = 0usize;
    let mut x = v;
    let neg = x < 0;
    if neg {
        x = -x;
    }
    loop {
        digits[n] = b'0' + (x % 10) as u8;
        n += 1;
        x /= 10;
        if x == 0 || n == digits.len() {
            break;
        }
    }
    if neg {
        ui_put(rep, at, b"-");
    }
    while n > 0 {
        n -= 1;
        ui_put(rep, at, &digits[n..n + 1]);
    }
}

/// Bits: 1 loaded, 2 text field typing, 4 caret insertion, 8 placeholder,
/// 16 backspace-before-caret, 32 textarea newline + Enter not navigated,
/// 64 select menu opens and hit-tests, 128 select pick, 256 checkbox toggle,
/// 512 radio group clear, 1024 Tab order.
#[no_mangle]
pub extern "C" fn kimi_test_forms_ui(html: *const u8, len: usize, out: *mut u8, cap: usize) -> u64 {
    if html.is_null() || out.is_null() || len == 0 {
        return 0;
    }
    let page = unsafe { core::slice::from_raw_parts(html, len) };
    let e = engine();
    if !e.load_bytes(page, "file:///disk/forms_basic.html", 480, 800) {
        return 0;
    }
    let mut bits = 1u64;
    let mut rep = [0u8; 768];
    let mut rn = 0usize;

    // (1) Text input: typing, caret insertion in the middle, backspace.
    let tf = ui_find(e, Tag::Input, super::CTL_TEXT as u8, 0);
    if tf != NIL && e.activate_field(tf, 480, 800) == 1 {
        e.type_text("hello");
        let mut typed = ui_value_is(e, tf, b"hello");
        e.caret_left();
        e.caret_left();
        e.type_text("X");
        if typed {
            bits |= 2;
        }
        if ui_value_is(e, tf, b"helXlo") && e.caret == 4 {
            bits |= 4;
        }
        e.backspace();
        if ui_value_is(e, tf, b"hello") {
            bits |= 16;
        }
        typed = ui_value_is(e, tf, b"hello");
        let _ = typed;
        ui_put(&mut rep, &mut rn, b"text=");
        ui_put(&mut rep, &mut rn, e.dom.text.bytes(e.dom.node(tf).value));
        ui_put(&mut rep, &mut rn, b"\n");
        // (2) Placeholder captured from the raw markup.
        ui_put(&mut rep, &mut rn, b"ph=");
        let mut k = 0usize;
        let mut found = false;
        while k < e.ph_count as usize {
            if e.ph[k].0 == tf {
                let p = e.dom.str(e.ph[k].1);
                ui_put(&mut rep, &mut rn, p.as_bytes());
                if p.as_bytes() == b"Search the web" {
                    found = true;
                }
                break;
            }
            k += 1;
        }
        if found {
            bits |= 8;
        }
        ui_put(&mut rep, &mut rn, b"\n");
    }

    // (3) Textarea: Enter inserts a newline and must not navigate.
    let ta = ui_find(e, Tag::Textarea, super::CTL_TEXTAREA as u8, 0);
    if ta != NIL {
        e.reset_form(ta);
        if e.activate_field(ta, 480, 800) == 1 {
            e.type_text("a");
            let nl = e.newline();
            e.type_text("b");
            let mut ok = nl && ui_value_is(e, ta, b"a\nb");
            let url_before = e.url_len;
            let handled = e.submit_form(ta, 480, 800);
            if !(handled && e.url_len == url_before && ui_value_is(e, ta, b"a\nb\n")) {
                ok = false;
            }
            if ok {
                bits |= 32;
            }
            ui_put(&mut rep, &mut rn, b"ta=");
            let raw = e.dom.text.bytes(e.dom.node(ta).value);
            let mut j = 0usize;
            while j < raw.len() {
                let c = raw[j];
                ui_put(&mut rep, &mut rn, if c == b'\n' { b"|" } else { &raw[j..j + 1] });
                j += 1;
            }
            ui_put(&mut rep, &mut rn, b"\n");
        }
    }

    // (4) Select: open, hit-test a row, commit it.
    let se = ui_find(e, Tag::Select, super::CTL_SELECT as u8, 0);
    if se != NIL {
        e.clear_focus();
        let mut ok = e.activate_field(se, 480, 800) == 3 && e.select == se && e.sel_n >= 4;
        let menu_x = e.sel_rect.x;
        let menu_y = e.sel_rect.y;
        let menu_w = e.sel_rect.w;
        let menu_h = e.sel_rect.h;
        let row_y = e.sel_rect.y + 3 + 2 * e.sel_row() + 4;
        let hit = e.field_at(e.sel_rect.x + 4, row_y);
        if hit != e.sel_opts[2] {
            ok = false;
        }
        // The menu paints `Node.text`, which the loader backfills for options.
        if e.dom.text.bytes(e.dom.node(e.sel_opts[2]).text) != b"Kenya" {
            ok = false;
        }
        if ok {
            bits |= 64;
        }
        let picked = e.activate_field(hit, 480, 800) == 3
            && ui_value_is(e, se, b"ke")
            && e.dom.text.bytes(e.dom.node(se).text) == b"Kenya"
            && e.select == NIL;
        if picked {
            bits |= 128;
        }
        ui_put(&mut rep, &mut rn, b"sel=");
        ui_put(&mut rep, &mut rn, e.dom.text.bytes(e.dom.node(se).value));
        ui_put(&mut rep, &mut rn, b"/");
        ui_put(&mut rep, &mut rn, e.dom.text.bytes(e.dom.node(se).text));
        // Geometry of the menu, for the screenshot harness' sanity check.
        ui_put(&mut rep, &mut rn, b" menu=");
        ui_put_int(&mut rep, &mut rn, menu_x);
        ui_put(&mut rep, &mut rn, b",");
        ui_put_int(&mut rep, &mut rn, menu_y);
        ui_put(&mut rep, &mut rn, b",");
        ui_put_int(&mut rep, &mut rn, menu_w);
        ui_put(&mut rep, &mut rn, b",");
        ui_put_int(&mut rep, &mut rn, menu_h);
        ui_put(&mut rep, &mut rn, b"\n");
    }

    // (5) Checkbox and radio group.
    let cb = ui_find(e, Tag::Input, super::CTL_CHECKBOX as u8, 0);
    if cb != NIL {
        let was = e.dom.node(cb).checked;
        if e.activate_field(cb, 480, 800) == 3 && e.dom.node(cb).checked != was {
            bits |= 256;
        }
    }
    let r0 = ui_find(e, Tag::Input, super::CTL_RADIO as u8, 0);
    let r2 = ui_find(e, Tag::Input, super::CTL_RADIO as u8, 2);
    if r0 != NIL && r2 != NIL {
        if e.activate_field(r2, 480, 800) == 3
            && e.dom.node(r2).checked
            && !e.dom.node(r0).checked
        {
            bits |= 512;
        }
    }

    // Radio group, second radio: the first must drop its check mark in both
    // the DOM and the fragment table that the painter reads.
    let r1 = ui_find(e, Tag::Input, super::CTL_RADIO as u8, 1);
    if r0 != NIL && r1 != NIL {
        let _ = e.activate_field(r1, 480, 800);
        let dom_ok = e.dom.node(r1).checked && !e.dom.node(r0).checked;
        let frag_ok = ui_frag_checked(e, r1) && !ui_frag_checked(e, r0);
        ui_put(&mut rep, &mut rn, b"\nr1=");
        ui_put(&mut rep, &mut rn, if dom_ok { b"dom" } else { b"BAD" });
        ui_put(&mut rep, &mut rn, b"/");
        ui_put(&mut rep, &mut rn, if frag_ok { b"frag" } else { b"nofrag" });
        if dom_ok && frag_ok {
            bits |= 2048;
        }
    }

    // (6) Tab order: focus advances to a different control and wraps.
    e.clear_focus();
    let a = e.focus_next(false);
    let f1 = e.focus;
    let b = e.focus_next(false);
    if a && b && f1 != NIL && e.focus != f1 {
        bits |= 1024;
    }

    let n = rn.min(cap - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(rep.as_ptr(), out, n);
        *out.add(n) = 0;
    }
    bits
}

/// Render the form fixture after driving it, for host screenshots.
///
/// stage 0: as loaded; stage 1: search field focused with "kimios" typed;
/// stage 2: same plus the country `<select>` menu open. Paints page content
/// only (no browser chrome) into a 480x800 ARGB framebuffer.
#[no_mangle]
pub extern "C" fn kimi_test_forms_render(
    html: *const u8,
    len: usize,
    out: *mut u32,
    cap: usize,
    stage: u32,
) -> u64 {
    const W: i32 = 480;
    const H: i32 = 800;
    if html.is_null() || out.is_null() || cap < (W as usize) * (H as usize) * 4 {
        return 0;
    }
    let page = unsafe { core::slice::from_raw_parts(html, len) };
    let e = engine();
    if !e.load_bytes(page, "file:///disk/forms_basic.html", W, H) {
        return 0;
    }
    if stage >= 1 {
        let tf = ui_find(e, Tag::Input, super::CTL_TEXT as u8, 0);
        if tf != NIL {
            e.activate_field(tf, W, H);
            e.type_text("kimios");
        }
    }
    if stage == 2 {
        let se = ui_find(e, Tag::Select, super::CTL_SELECT as u8, 0);
        if se != NIL {
            e.activate_field(se, W, H);
        }
    }
    if stage == 3 {
        // Overlong single-line value: exercises the horizontal window scroll.
        let tf = ui_find(e, Tag::Input, super::CTL_TEXT as u8, 0);
        if tf != NIL {
            e.activate_field(tf, W, H);
            e.type_text("https://example.com/a/very/long/search/query/that/will/not/fit");
        }
    }
    if stage == 4 {
        // Overlong textarea: exercises the vertical scroll keeping the caret visible.
        let ta = ui_find(e, Tag::Textarea, super::CTL_TEXTAREA as u8, 0);
        if ta != NIL {
            e.activate_field(ta, W, H);
            e.type_text("one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n");
        }
    }
    if stage == 5 {
        // Radio group: tapping the second radio must clear the first.
        let r1 = ui_find(e, Tag::Input, super::CTL_RADIO as u8, 1);
        if r1 != NIL {
            e.activate_field(r1, W, H);
        }
    }
    if stage >= 1 {
        // A re-layout (what an OSK show/hide does) must not lose the caret.
        e.refresh_layout();
    }
    let screen = crate::draw::Screen::new(out as u64, W as u64, H as u64, (W as u64) * 4);
    e.draw(
        &screen,
        Rect {
            x: 0,
            y: 0,
            w: W,
            h: H,
        },
    );
    (W as u64) * (H as u64) * 4
}

/// Probe the radio group state (DOM vs fragment table) after tapping the
/// second radio, for host diagnosis. Writes a short ASCII report.
#[no_mangle]
pub extern "C" fn kimi_test_forms_probe(
    html: *const u8,
    len: usize,
    out: *mut u8,
    cap: usize,
) -> u64 {
    if html.is_null() || out.is_null() || len == 0 || cap == 0 {
        return 0;
    }
    let page = unsafe { core::slice::from_raw_parts(html, len) };
    let e = engine();
    if !e.load_bytes(page, "file:///disk/forms_basic.html", 480, 800) {
        return 0;
    }
    let mut rep = [0u8; 768];
    let mut rn = 0usize;
    let r1 = ui_find(e, Tag::Input, super::CTL_RADIO as u8, 1);
    ui_put(&mut rep, &mut rn, b"before");
    for i in 0..3usize {
        let r = ui_find(e, Tag::Input, super::CTL_RADIO as u8, i);
        ui_put(&mut rep, &mut rn, b" ");
        ui_put(&mut rep, &mut rn, if r != NIL && e.dom.node(r).checked { b"1" } else { b"0" });
    }
    ui_put(&mut rep, &mut rn, b"\nctl/name");
    for i in 0..3usize {
        let r = ui_find(e, Tag::Input, super::CTL_RADIO as u8, i);
        let nd = e.dom.node(r);
        ui_put(&mut rep, &mut rn, b" c");
        ui_put_int(&mut rep, &mut rn, nd.ctl as i32);
        ui_put(&mut rep, &mut rn, b" o");
        ui_put_int(&mut rep, &mut rn, nd.name.off as i32);
        ui_put(&mut rep, &mut rn, b" l");
        ui_put_int(&mut rep, &mut rn, nd.name.len as i32);
    }
    if r1 != NIL {
        e.activate_field(r1, 480, 800);
    }
    ui_put(&mut rep, &mut rn, b"\nafter dom");
    for i in 0..3usize {
        let r = ui_find(e, Tag::Input, super::CTL_RADIO as u8, i);
        ui_put(&mut rep, &mut rn, b" ");
        ui_put(&mut rep, &mut rn, if r != NIL && e.dom.node(r).checked { b"1" } else { b"0" });
    }
    ui_put(&mut rep, &mut rn, b" frag");
    for i in 0..3usize {
        let r = ui_find(e, Tag::Input, super::CTL_RADIO as u8, i);
        ui_put(&mut rep, &mut rn, b" ");
        ui_put(&mut rep, &mut rn, if r != NIL && ui_frag_checked(e, r) { b"1" } else { b"0" });
    }
    ui_put(&mut rep, &mut rn, b"\nx");
    for i in 0..3usize {
        let r = ui_find(e, Tag::Input, super::CTL_RADIO as u8, i);
        let mut x = -1i32;
        let mut j = 0usize;
        while j < e.frags.count {
            let f = &e.frags.items[j];
            if f.kind == FragKind::Field && f.node == r {
                x = f.rect.x;
            }
            j += 1;
        }
        ui_put(&mut rep, &mut rn, b" ");
        let mut n = 0usize;
        let mut tmp = [0u8; 8];
        let mut v = if x < 0 { 0i32 } else { x };
        loop {
            tmp[n] = b'0' + (v % 10) as u8;
            v /= 10;
            n += 1;
            if v == 0 || n == 8 {
                break;
            }
        }
        while n > 0 {
            n -= 1;
            rep[rn] = tmp[n];
            rn += 1;
        }
    }
    // Re-tapping the checked radio must keep it checked (radios do not
    // toggle, unlike checkboxes).
    if r1 != NIL {
        e.activate_field(r1, 480, 800);
    }
    ui_put(&mut rep, &mut rn, b"\nretap");
    for i in 0..3usize {
        let r = ui_find(e, Tag::Input, super::CTL_RADIO as u8, i);
        ui_put(&mut rep, &mut rn, b" ");
        ui_put(&mut rep, &mut rn, if r != NIL && e.dom.node(r).checked { b"1" } else { b"0" });
    }
    let n = rn.min(cap - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(rep.as_ptr(), out, n);
        *out.add(n) = 0;
    }
    n as u64
}

// --- Host test hook: paint zoom -------------------------------------------
//
// Drives the per-mille paint scale from a host harness: reads the scaled
// fragment geometry at the default 449 (a 980 px page in a 440 px window),
// re-lays out at 1000, and checks that a tap at a screen point lands on the
// same element both times. See `tools/host/harness_zoom.c`.

/// First text fragment belonging to `node` (what `link_at` sees).
fn zoom_text_frag(e: &Engine, node: u16) -> Rect {
    let mut i = 0usize;
    while i < e.frags.count && i < e.frags.items.len() {
        if e.frags.items[i].kind == FragKind::Text {
            let mut n = e.frags.items[i].node;
            let mut depth = 0u32;
            while n != NIL && depth < 8 {
                if n == node {
                    return e.frags.items[i].rect;
                }
                n = e.dom.node(n).parent;
                depth += 1;
            }
        }
        i += 1;
    }
    Rect::ZERO
}

/// First fragment belonging to `node` (the one a hit test would see).
fn zoom_frag(e: &Engine, node: u16) -> Rect {
    // The fragment may belong to a descendant (text runs are their own node),
    // so match against the subtree rooted at `node`.
    let mut i = 0usize;
    while i < e.frags.count && i < e.frags.items.len() {
        let mut n = e.frags.items[i].node;
        let mut depth = 0u32;
        while n != NIL && depth < 8 {
            if n == node {
                return e.frags.items[i].rect;
            }
            n = e.dom.node(n).parent;
            depth += 1;
        }
        i += 1;
    }
    Rect::ZERO
}

#[no_mangle]
pub extern "C" fn kimi_test_zoom(html: *const u8, len: usize, out: *mut u8, cap: usize) -> u64 {
    const W: i32 = 440;
    const H: i32 = 800;
    if html.is_null() || out.is_null() || cap < 64 {
        return 0;
    }
    let page = unsafe { core::slice::from_raw_parts(html, len) };
    let e = engine();
    if !e.load_bytes(page, "file:///disk/zoom_probe.html", W, H) {
        return 0;
    }
    let content = Rect {
        x: 0,
        y: 0,
        w: W,
        h: H,
    };
    let a = e.dom.find(e.dom.root, Tag::A);
    let fld = ui_find(e, Tag::Input, super::CTL_TEXT as u8, 0);
    let mut bits = 1u64;

    // Default state: no viewport meta, so layout is 980 CSS px wide and the
    // engine paints it at 449 per mille.
    let t449 = zoom_text_frag(e, a);
    let r449 = if a != NIL { zoom_frag(e, a) } else { Rect::ZERO };
    let f449 = if fld != NIL { zoom_frag(e, fld) } else { Rect::ZERO };
    let h449 = e.frags.height;
    let ms449 = e.max_scroll();
    let l449 = if t449.w > 0 {
        e.link_at(content, 200, t449.y + t449.h / 2)
    } else {
        None
    };
    let fld_hit = fld != NIL && f449.w > 0 && e.field_at(200, f449.y + f449.h / 2) == fld;

    e.set_zoom(1000);
    let t1000 = zoom_text_frag(e, a);
    let r1000 = if a != NIL { zoom_frag(e, a) } else { Rect::ZERO };
    let h1000 = e.frags.height;
    let ms1000 = e.max_scroll();
    let l1000 = if t1000.w > 0 {
        // At 1:1 the link sits at document x ~438, still just inside the
        // 440 px content rect: tap its leading edge.
        let x = (t1000.x + 1).min(content.right() - 1);
        e.link_at(content, x, t1000.y + t1000.h / 2)
    } else {
        None
    };
    // Back to the natural scale so a later draw sees the real page.
    e.set_zoom(449);

    // The link resolved from a 449-per-mille tap at screen x = 200 must be the
    // same href the anchor itself carries (and the one a 1:1 tap resolves).
    let own = e.dom.node(a).href;
    let same = match (l449, l1000) {
        (Some(x), Some(y)) => {
            let xb = e.dom.text.bytes(x);
            xb == e.dom.text.bytes(y) && xb == e.dom.text.bytes(own)
        }
        _ => false,
    };
    if r449.w > 0 && r1000.w > 0 && (r449.w as i64) * 2 < (r1000.w as i64) * 3 {
        bits |= 2;
    }
    if h1000 > h449 && (h449 as i64) * 2 < (h1000 as i64) * 3 {
        bits |= 4;
    }
    if same {
        bits |= 8;
    }
    if l449.is_some() {
        bits |= 16;
    }
    if fld_hit {
        bits |= 32;
    }
    if ms449 > 0 && ms449 < ms1000 {
        bits |= 64;
    }

    let mut rep = [0u8; 768];
    let mut rn = 0usize;
    ui_put(&mut rep, &mut rn, b" tap 200->doc 445");
    ui_put(&mut rep, &mut rn, b" w ");
    ui_put_int(&mut rep, &mut rn, r1000.w);
    ui_put(&mut rep, &mut rn, b"/");
    ui_put_int(&mut rep, &mut rn, r449.w);
    ui_put(&mut rep, &mut rn, b" h ");
    ui_put_int(&mut rep, &mut rn, h1000);
    ui_put(&mut rep, &mut rn, b"/");
    ui_put_int(&mut rep, &mut rn, h449);
    ui_put(&mut rep, &mut rn, b" ms ");
    ui_put_int(&mut rep, &mut rn, ms1000);
    ui_put(&mut rep, &mut rn, b"/");
    ui_put_int(&mut rep, &mut rn, ms449);
    ui_put(&mut rep, &mut rn, b" link ");
    ui_put(
        &mut rep,
        &mut rn,
        if l1000.is_some() { b"1" } else { b"0" },
    );
    ui_put(
        &mut rep,
        &mut rn,
        if l449.is_some() { b"1" } else { b"0" },
    );
    ui_put(&mut rep, &mut rn, b" same ");
    ui_put(&mut rep, &mut rn, if same { b"1" } else { b"0" });
    ui_put(&mut rep, &mut rn, b" fld ");
    ui_put(&mut rep, &mut rn, if fld_hit { b"1" } else { b"0" });
    ui_put(&mut rep, &mut rn, b" bit=");
    let mut n = 0usize;
    let mut tmp = [0u8; 8];
    let mut v = bits;
    loop {
        tmp[n] = b'0' + (v % 10) as u8;
        v /= 10;
        n += 1;
        if v == 0 || n == 8 {
            break;
        }
    }
    while n > 0 {
        n -= 1;
        rep[rn] = tmp[n];
        rn += 1;
    }
    let n = rn.min(cap - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(rep.as_ptr(), out, n);
        *out.add(n) = 0;
    }
    n as u64
}

// --- Host test hook: paint zoom -> pixels ---------------------------------
//
// Draws the probe page at an explicit zoom into a 480x800 ARGB buffer so the
// host harness can eyeball (and diff) 1:1 against 0.45 text. Returns the
// number of bytes written, 0 on failure.

#[no_mangle]
pub extern "C" fn kimi_test_zoom_shot(
    html: *const u8,
    len: usize,
    out: *mut u32,
    cap: usize,
    zoom: u32,
) -> u64 {
    const W: i32 = 480;
    const H: i32 = 800;
    if html.is_null() || out.is_null() || cap < (W as usize) * (H as usize) * 4 {
        return 0;
    }
    let page = unsafe { core::slice::from_raw_parts(html, len) };
    let e = engine();
    if !e.load_bytes(page, "file:///disk/zoom_probe.html", W, H) {
        return 0;
    }
    e.set_zoom(zoom as i64);
    let screen = crate::draw::Screen::new(out as u64, W as u64, H as u64, (W * 4) as u64);
    let content = Rect {
        x: 0,
        y: 0,
        w: W,
        h: H,
    };
    e.draw(&screen, content);
    (W as u64) * (H as u64) * 4
}

/* --------------------------------------------------------------------------- */
/* CSS transition timeline                                                     */
/* --------------------------------------------------------------------------- */
//
// A transition is a paint-time animation of one property from the value that
// was painted last to the value the cascade just computed. The timer therefore
// lives between the cascade and the painter: the cascade keeps its normal
// "winning declaration" semantics, and the values the timeline writes back into
// `Styles` are what `paint` reads (layout never looks at colour or opacity, so
// a transition never triggers a reflow).
//
// Structure follows LibWeb's split (style system records the transition, an
// animation timeline owns the clock): we do not port any of its code and we do
// not build a general animation engine -- only the four paint properties the
// `transition_mask` bits name.
//
// Cost control: `TRANS_LAST` is capped, and a node only enters it when the
// just-cascaded style declares `transition_mask != 0`, so a page without
// transitions pays one scan per style pass and nothing per frame. Past the cap
// the excess nodes snap instead of animating (same as `TRANS_ANIM_CAP`), which
// is predictable; real pages animate far fewer nodes at once.

/// Nodes whose last painted animated values are remembered. Keyed by node id
/// (`Styles.items` is indexed by node), not by style index.
const TRANS_LAST_CAP: usize = 512;
/// Simultaneous property animations. Four properties per node at most, so 64
/// covers a quarter of the node table and reuses finished slots.
const TRANS_ANIM_CAP: usize = 64;

#[derive(Clone, Copy)]
struct TransLast {
    node: u16,
    used: bool,
    mask: u8,
    /// Last painted opacity (0..=255).
    opacity: u8,
    color: u32,
    bg: u32,
    border: u32,
}

impl TransLast {
    const EMPTY: TransLast = TransLast {
        node: NIL,
        used: false,
        mask: 0,
        opacity: 255,
        color: 0,
        bg: 0,
        border: 0,
    };
}

#[derive(Clone, Copy)]
struct TransAnim {
    node: u16,
    /// `Style.transition_mask` bit animated by this entry.
    bit: u8,
    used: bool,
    /// Uptime when interpolation reaches its first keyframe (start + delay).
    start_ms: u64,
    dur_ms: u32,
    ease: u8,
    /// `cubic-bezier()` control points for `ease == 5`, thousandths.
    bez: [i16; 4],
    from: u32,
    to: u32,
}

impl TransAnim {
    const EMPTY: TransAnim = TransAnim {
        node: NIL,
        bit: 0,
        used: false,
        start_ms: 0,
        dur_ms: 0,
        ease: 0,
        bez: [0, 0, 0, 0],
        from: 0,
        to: 0,
    };
}

static mut TRANS_LAST: [TransLast; TRANS_LAST_CAP] = [TransLast::EMPTY; TRANS_LAST_CAP];
static mut TRANS_ANIMS: [TransAnim; TRANS_ANIM_CAP] = [TransAnim::EMPTY; TRANS_ANIM_CAP];
static mut TRANS_LAST_N: usize = 0;
static mut TRANS_ANIM_N: usize = 0;
/// Set by a cascade pass; the timeline refreshes `TRANS_LAST` once after it.
static mut TRANS_SCAN: bool = true;

/// Named timing functions sampled at 17 x-positions, output in 0..=1000
/// (1000 = 1.0). Piecewise-linear interpolation between the samples is cheap
/// and matches `cubic-bezier(...)` shapes closely enough for a phone UI.
const EASE_LUT: [[u16; 17]; 5] = [
    // linear
    [
        0, 62, 125, 188, 250, 312, 375, 438, 500, 562, 625, 688, 750, 812, 875, 938, 1000,
    ],
    // ease = cubic-bezier(.25, .1, .25, 1)
    [
        0, 46, 137, 267, 409, 538, 645, 733, 802, 858, 901, 935, 960, 979, 991, 998, 1000,
    ],
    // ease-in = cubic-bezier(.42, 0, 1, 1)
    [
        0, 7, 26, 55, 93, 139, 192, 251, 315, 385, 459, 538, 622, 710, 801, 898, 1000,
    ],
    // ease-out = cubic-bezier(0, 0, .58, 1)
    [
        0, 102, 199, 290, 378, 462, 541, 615, 685, 749, 808, 861, 907, 945, 974, 993, 1000,
    ],
    // ease-in-out = cubic-bezier(.42, 0, .58, 1)
    [
        0, 8, 31, 72, 129, 204, 293, 393, 500, 607, 707, 796, 871, 928, 969, 992, 1000,
    ],
];

/// Evaluate a timing function at `t` (0..=1000) and return 0..=1000.
fn trans_ease_at(ease: u8, bez: [i16; 4], t: i32) -> i32 {
    let t = t.clamp(0, 1000);
    if ease == 5 {
        return trans_bezier_at(bez, t);
    }
    let row = &EASE_LUT[(ease as usize).min(4)];
    let pos = t as i64 * 16; // 0..=16000
    let i = (pos / 1000) as usize;
    if i >= 16 {
        return row[16] as i32;
    }
    let frac = pos % 1000;
    let a = row[i] as i64;
    let b = row[i + 1] as i64;
    (a + (b - a) * frac / 1000) as i32
}

/// Solve a CSS `cubic-bezier(x1, y1, x2, y2)` timing function at progress
/// `t` (0..=1000) and return the eased progress. Control points arrive in
/// thousandths. Newton steps on X give the curve parameter for the requested
/// progress; Y is then evaluated exactly. The 8-bit style values this drives
/// are coarser than the solver's error, so six steps are plenty.
fn trans_bezier_at(bez: [i16; 4], t: i32) -> i32 {
    let x1 = (bez[0] as f32) / 1000.0;
    let y1 = (bez[1] as f32) / 1000.0;
    let x2 = (bez[2] as f32) / 1000.0;
    let y2 = (bez[3] as f32) / 1000.0;
    let u = t.clamp(0, 1000) as f32 / 1000.0;
    // Bernstein basis for the four control points (0,0), (x1,y1), (x2,y2),
    // (1,1).
    fn bx(t: f32, a: f32, b: f32) -> f32 {
        3.0 * (1.0 - t) * (1.0 - t) * t * a + 3.0 * (1.0 - t) * t * t * b + t * t * t
    }
    fn by(t: f32, a: f32, b: f32) -> f32 {
        3.0 * (1.0 - t) * (1.0 - t) * t * a + 3.0 * (1.0 - t) * t * t * b + t * t * t
    }
    // X'(t) = 3(1-t)^2 x1 + 6(1-t)t (x2-x1) + 3t^2 (1-x2).
    let mut g = u;
    let mut i = 0;
    while i < 6 {
        let x = bx(g, x1, x2) - u;
        let d = 3.0 * (1.0 - g) * (1.0 - g) * x1
            + 6.0 * (1.0 - g) * g * (x2 - x1)
            + 3.0 * g * g * (1.0 - x2);
        if d.abs() > 1e-4 {
            g -= x / d;
        }
        if g < -0.001 || g > 1.001 {
            // Newton ran outside the curve (a near-flat derivative); bisection
            // recovers instead of diverging.
            let (mut lo, mut hi) = (0.0f32, 1.0f32);
            let mut j = 0;
            while j < 20 {
                let mid = (lo + hi) * 0.5;
                if bx(mid, x1, x2) < u {
                    lo = mid;
                } else {
                    hi = mid;
                }
                j += 1;
            }
            g = (lo + hi) * 0.5;
            break;
        }
        i += 1;
    }
    (by(g, y1, y2).clamp(0.0, 1.0) * 1000.0) as i32
}

/// Shared easing evaluation for the painter's own transform timeline, which
/// interpolates matrices in `paint.rs` (the only layer that knows the box
/// geometry a transform depends on).
pub(crate) fn ease_value(ease: u8, bez: [i16; 4], t: i32) -> i32 {
    trans_ease_at(ease, bez, t)
}

/// Interpolate one 8-bit channel or byte value.
fn trans_lerp_byte(from: u32, to: u32, t: i32) -> u32 {
    let t = t.clamp(0, 1000) as i64;
    let a = from as i64;
    let d = to as i64 - a;
    (a + d * t / 1000) as u32
}

/// Interpolate a 0x00RRGGBB colour.
fn trans_lerp_rgb(from: u32, to: u32, t: i32) -> u32 {
    let r = trans_lerp_byte((from >> 16) & 0xff, (to >> 16) & 0xff, t);
    let g = trans_lerp_byte((from >> 8) & 0xff, (to >> 8) & 0xff, t);
    let b = trans_lerp_byte(from & 0xff, to & 0xff, t);
    (r << 16) | (g << 8) | b
}

fn trans_clear() {
    unsafe {
        TRANS_LAST_N = 0;
        TRANS_ANIM_N = 0;
        let mut i = 0usize;
        while i < TRANS_LAST_CAP {
            *core::ptr::addr_of_mut!(TRANS_LAST[i]) = TransLast::EMPTY;
            i += 1;
        }
        let mut j = 0usize;
        while j < TRANS_ANIM_CAP {
            *core::ptr::addr_of_mut!(TRANS_ANIMS[j]) = TransAnim::EMPTY;
            j += 1;
        }
        TRANS_SCAN = false;
    }
}

fn trans_find_last(node: u16) -> Option<usize> {
    let n = unsafe { TRANS_LAST_N };
    let mut i = 0usize;
    while i < n {
        let e = unsafe { *core::ptr::addr_of!(TRANS_LAST[i]) };
        if e.used && e.node == node {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Register a node for transition detection, seeding it with the values the
/// cascade just produced (a freshly loaded page must not animate from zero).
fn trans_register(node: u16, s: &Style) -> Option<usize> {
    let slot = unsafe { TRANS_LAST_N };
    if slot >= TRANS_LAST_CAP {
        return None;
    }
    let e = TransLast {
        node,
        used: true,
        mask: s.transition_mask,
        opacity: s.opacity,
        color: s.color,
        bg: s.bg,
        border: s.border_color,
    };
    unsafe {
        *core::ptr::addr_of_mut!(TRANS_LAST[slot]) = e;
        TRANS_LAST_N = slot + 1;
    }
    Some(slot)
}

/// Value a property is showing right now: a running animation's interpolated
/// value when one exists, otherwise the last painted value.
fn trans_visible(slot: usize, bit: u8, now: u64) -> u32 {
    let node = unsafe { (*core::ptr::addr_of!(TRANS_LAST[slot])).node };
    let n = unsafe { TRANS_ANIM_N };
    let mut i = 0usize;
    while i < n {
        let a = unsafe { *core::ptr::addr_of!(TRANS_ANIMS[i]) };
        if a.used && a.node == node && a.bit == bit {
            let elapsed = now.saturating_sub(a.start_ms) as u32;
            let t = if a.dur_ms == 0 {
                1000
            } else {
                ((elapsed as u64 * 1000) / a.dur_ms as u64).min(1000) as i32
            };
            let eased = trans_ease_at(a.ease, a.bez, t);
            if bit == 1 {
                return trans_lerp_byte(a.from, a.to, eased);
            }
            return trans_lerp_rgb(a.from, a.to, eased);
        }
        i += 1;
    }
    let e = unsafe { *core::ptr::addr_of!(TRANS_LAST[slot]) };
    match bit {
        1 => e.opacity as u32,
        2 => e.color,
        4 => e.bg,
        _ => e.border,
    }
}

/// Start (or restart) one property animation. Reuses a finished slot, so the
/// table cannot grow past `TRANS_ANIM_CAP` and never allocates.
fn trans_start(
    node: u16,
    bit: u8,
    from: u32,
    to: u32,
    dur_ms: u32,
    delay_ms: u32,
    ease: u8,
    bez: [i16; 4],
) {
    let now = k::uptime_ms();
    let mut idx = usize::MAX;
    let n = unsafe { TRANS_ANIM_N };
    let mut i = 0usize;
    while i < n {
        let a = unsafe { *core::ptr::addr_of!(TRANS_ANIMS[i]) };
        if !a.used {
            if idx == usize::MAX {
                idx = i;
            }
        } else if a.node == node && a.bit == bit {
            idx = i;
            break;
        }
        i += 1;
    }
    if idx == usize::MAX {
        if n >= TRANS_ANIM_CAP {
            return;
        }
        idx = n;
        unsafe {
            TRANS_ANIM_N = n + 1;
        }
    }
    let a = TransAnim {
        node,
        bit,
        used: true,
        start_ms: now + delay_ms as u64,
        dur_ms,
        ease,
        bez,
        from,
        to,
    };
    unsafe {
        *core::ptr::addr_of_mut!(TRANS_ANIMS[idx]) = a;
    }
}

impl Engine {
    /// Refresh remembered values after a cascade pass and start transitions
    /// for every property whose computed value moved. Returns true when a
    /// transition started (a repaint is needed).
    fn transitions_sync(&mut self) -> bool {
        let now = k::uptime_ms();
        let mut dirty = false;
        // Discover nodes that declared a transition. One pass over the node
        // table, only after a style pass, only for `transition_mask != 0`.
        let mut node = 0usize;
        while node < self.dom.count {
            let s = self.styles.get(node as u16);
            if s.transition_mask != 0 && trans_find_last(node as u16).is_none() {
                trans_register(node as u16, &s);
            }
            node += 1;
        }
        // Detect moved values on remembered nodes.
        let n = unsafe { TRANS_LAST_N };
        let mut i = 0usize;
        while i < n {
            let last = unsafe { *core::ptr::addr_of!(TRANS_LAST[i]) };
            if !last.used {
                i += 1;
                continue;
            }
            let s = self.styles.get(last.node);
            let mask = s.transition_mask;
            let bits: [u8; 4] = [1, 2, 4, 8];
            let values: [u32; 4] = [s.opacity as u32, s.color, s.bg, s.border_color];
            let olds: [u32; 4] = [last.opacity as u32, last.color, last.bg, last.border];
            let mut k = 0usize;
            while k < 4 {
                let bit = bits[k];
                let cur = values[k];
                if mask & bit != 0 && cur != olds[k] {
                    // Start from whatever is painted now, which may be a
                    // running animation, so a class flip mid-flight does not
                    // jump.
                    let from = trans_visible(i, bit, now);
                    // The shell's "animations" setting collapses every
                    // transition to an instant value change, exactly as if
                    // the page declared no duration.
                    let animating = crate::theme::animations();
                    if s.transition_ms == 0 || !animating {
                        // No duration: the value snaps, CSS's behaviour.
                        let mut st = s;
                        match bit {
                            1 => st.opacity = cur as u8,
                            2 => st.color = cur,
                            4 => st.bg = cur,
                            _ => st.border_color = cur,
                        }
                        self.styles.set(last.node, st);
                    } else {
                        trans_start(
                            last.node,
                            bit,
                            from,
                            cur,
                            s.transition_ms as u32,
                            s.transition_delay as u32,
                            s.transition_ease,
                            crate::web::css::bez_at(s.transition_bez),
                        );
                        // Paint the starting value right away (also holds it
                        // during the delay, exactly as CSS does).
                        let mut st = s;
                        match bit {
                            1 => st.opacity = from as u8,
                            2 => st.color = from,
                            4 => st.bg = from,
                            _ => st.border_color = from,
                        }
                        self.styles.set(last.node, st);
                        dirty = true;
                    }
                }
                // Refresh the remembered values either way: the target is the
                // new last value from now on.
                let mut e = unsafe { *core::ptr::addr_of!(TRANS_LAST[i]) };
                e.mask = mask;
                match bit {
                    1 => e.opacity = cur as u8,
                    2 => e.color = cur,
                    4 => e.bg = cur,
                    _ => e.border = cur,
                }
                unsafe {
                    *core::ptr::addr_of_mut!(TRANS_LAST[i]) = e;
                }
                k += 1;
            }
            i += 1;
        }
        dirty
    }

    /// Advance the CSS transition timeline one frame. Returns true when a
    /// repaint is needed; with nothing animating it returns false and touches
    /// no state, which is what keeps a no-transition page from ticking.
    pub fn step_transitions(&mut self) -> bool {
        let now = k::uptime_ms();
        let mut dirty = false;
        if !crate::theme::animations() {
            // Animations were switched off mid-flight: land every running
            // timeline on its target now (the next frame paints the end
            // state) instead of freezing at the last interpolated value.
            let mut j = 0usize;
            let m = unsafe { TRANS_ANIM_N };
            while j < m {
                let a = unsafe { *core::ptr::addr_of!(TRANS_ANIMS[j]) };
                if a.used {
                    let mut st = self.styles.get(a.node);
                    match a.bit {
                        1 => st.opacity = a.to as u8,
                        2 => st.color = a.to,
                        4 => st.bg = a.to,
                        _ => st.border_color = a.to,
                    }
                    self.styles.set(a.node, st);
                    unsafe {
                        (*core::ptr::addr_of_mut!(TRANS_ANIMS[j])).used = false;
                    }
                    dirty = true;
                }
                j += 1;
            }
        }
        if unsafe { TRANS_SCAN } {
            unsafe {
                TRANS_SCAN = false;
            }
            dirty |= self.transitions_sync();
        }
        let n = unsafe { TRANS_ANIM_N };
        let mut i = 0usize;
        while i < n {
            let a = unsafe { *core::ptr::addr_of!(TRANS_ANIMS[i]) };
            if !a.used {
                i += 1;
                continue;
            }
            let elapsed = now.saturating_sub(a.start_ms) as u32;
            let done = elapsed >= a.dur_ms;
            let t = if a.dur_ms == 0 {
                1000
            } else {
                ((elapsed as u64 * 1000) / a.dur_ms as u64).min(1000) as i32
            };
            let eased = trans_ease_at(a.ease, a.bez, t);
            let v = if a.bit == 1 {
                trans_lerp_byte(a.from, a.to, eased)
            } else {
                trans_lerp_rgb(a.from, a.to, eased)
            };
            let mut st = self.styles.get(a.node);
            match a.bit {
                1 => st.opacity = v as u8,
                2 => st.color = v,
                4 => st.bg = v,
                _ => st.border_color = v,
            }
            self.styles.set(a.node, st);
            dirty = true;
            if done {
                unsafe {
                    (*core::ptr::addr_of_mut!(TRANS_ANIMS[i])).used = false;
                }
            }
            i += 1;
        }
        dirty
    }

    /// Number of property animations running right now (host tests).
    pub fn transition_active(&self) -> usize {
        let n = unsafe { TRANS_ANIM_N };
        let mut count = 0usize;
        let mut i = 0usize;
        while i < n {
            if unsafe { (*core::ptr::addr_of!(TRANS_ANIMS[i])).used } {
                count += 1;
            }
            i += 1;
        }
        count
    }
}

/// Host test hook: reset the transition timeline (fresh scenario, same page).
#[no_mangle]
pub extern "C" fn kimi_test_transition_reset() -> u64 {
    trans_clear();
    crate::web::paint::tf_reset();
    unsafe {
        TRANS_SCAN = true;
    }
    1
}

/// Shell hook: turn CSS transitions on or off. When off, every value change is
/// instant; this mirrors the shell's "animations" setting and is the single
/// switch the settings page and the host harness both use.
pub fn set_animations_enabled(on: bool) {
    crate::theme::set_animations(on);
}

/// Host test hook for [`set_animations_enabled`].
#[no_mangle]
pub extern "C" fn kimi_test_set_animations(on: u64) -> u64 {
    set_animations_enabled(on != 0);
    1
}

/// Host test hook: how many property animations are running. Transform
/// timelines live in the painter, so they are counted here too.
#[no_mangle]
pub extern "C" fn kimi_test_transition_active() -> u64 {
    engine().transition_active() as u64 + crate::web::paint::tf_anim_count()
}

/// Host test hook: the values paint would use for `node` right now, packed as
/// `opacity | color << 8 | bg << 32` (colour = 0x00RRGGBB), or 0 when the node
/// is outside the document.
#[no_mangle]
pub extern "C" fn kimi_test_transition_state(node: u64) -> u64 {
    let e = engine();
    if (node as usize) >= e.dom.count {
        return 0;
    }
    let s = e.styles.get(node as u16);
    ((s.opacity as u64) | ((s.color as u64) << 8) | ((s.bg as u64) << 32))
        & 0x00ff_ffff_ffff_ffff
}

/// Test hook: advance the timeline one frame and paint the current document
/// into the 480x800 logical framebuffer. Used by the transition evidence
/// driver; also the progressive-render entry point (`kimi_test_render_page`
/// reparses, this one does not).
#[no_mangle]
pub extern "C" fn kimi_test_transition_frame(out: u64, cap: u64) -> u64 {
    static mut TRANS_FB: [u32; (480 * 800) as usize] = [0; (480 * 800) as usize];
    const W: u64 = 480;
    const H: u64 = 800;
    if out == 0 || cap < W * H * 4 {
        return 0;
    }
    let e = engine();
    let animating = e.step_transitions();
    let screen = Screen::new(core::ptr::addr_of_mut!(TRANS_FB) as u64, W, H, W * 4);
    let clip = Rect {
        x: 20,
        y: 196,
        w: 440,
        h: 504,
    };
    e.draw(&screen, clip);
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u32, (W * H) as usize) };
    dst.copy_from_slice(unsafe { &*core::ptr::addr_of!(TRANS_FB) });
    ((kimi_test_transition_active() & 0xff) << 8) | (animating as u64)
}

/// Host test hook: advance the transition timeline one frame and paint the
/// current document into `out` (480x800 RGBA) with `clip` as the page
/// viewport, so a harness can sample real pixels at any point of a running
/// transition instead of guessing coordinates from the old fixed chrome
/// geometry. Returns `running animations << 8 | repaint needed`.
#[no_mangle]
pub extern "C" fn kimi_test_paint_shot(
    out: u64,
    cap: u64,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
) -> u64 {
    static mut SHOT_FB: [u32; (480 * 800) as usize] = [0; (480 * 800) as usize];
    const W: u64 = 480;
    const H: u64 = 800;
    if out == 0 || cap < W * H * 4 || cw <= 0 || ch <= 0 {
        return 0;
    }
    let e = engine();
    let animating = e.step_transitions();
    let screen = Screen::new(core::ptr::addr_of_mut!(SHOT_FB) as u64, W, H, W * 4);
    let clip = Rect {
        x: cx,
        y: cy,
        w: cw,
        h: ch,
    };
    e.draw(&screen, clip);
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u32, (W * H) as usize) };
    dst.copy_from_slice(unsafe { &*core::ptr::addr_of!(SHOT_FB) });
    ((kimi_test_transition_active() & 0xff) << 8) | (animating as u64)
}

/// Permanent test hook: replace the `class` attribute of DOM node `node` with
/// the UTF-8 bytes at `class`/`len`, then re-run the cascade. Returns 1 when
/// the node exists. A JS `className = ...` assignment and this hook both end in
/// the cascade, so a transition fired either way is the same code path.
#[no_mangle]
pub extern "C" fn kimi_test_set_class(node: u64, class: u64, len: u64) -> u64 {
    let e = engine();
    if (node as usize) >= e.dom.count || class == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(class as *const u8, len as usize) };
    if bytes.is_empty() {
        return 0;
    }
    let handle = e.dom.text.intern(bytes);
    if handle.is_empty() {
        return 0;
    }
    e.dom.nodes[node as usize].class = handle;
    e.recompute();
    1
}

