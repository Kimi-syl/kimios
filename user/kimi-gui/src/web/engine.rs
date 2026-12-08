//! Browser engine: page state, navigation, resource loading and rendering.
//!
//! This is the glue above the four pipeline stages. It owns one page's arenas
//! (as a single large static so the allocator-free userland can hold it),
//! fetches documents and images, re-runs the pipeline when the viewport
//! changes, and answers hit-tests for links and form controls.
//!
//! Implemented by the Lead.

use super::{
    cookies, css, html, image, layout, paint, Dom, FragKind, FragList, ImageStore, Rect, Sheet, Str,
    Style, Styles, Tag, Viewport, IMG_HIDDEN, NIL,
};
use crate::draw::Screen;
use libkimi as k;

/// Document height cap so a pathological page cannot make scrolling absurd.
pub const MAX_DOC_HEIGHT: i32 = 200_000;

pub struct Engine {
    pub dom: Dom,
    pub sheet: Sheet,
    pub styles: Styles,
    pub frags: FragList,
    pub images: ImageStore,
    pub vp: Viewport,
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
}

impl Engine {
    pub const EMPTY: Engine = Engine {
        dom: Dom::EMPTY,
        sheet: Sheet::EMPTY,
        styles: Styles::EMPTY,
        frags: FragList::EMPTY,
        images: ImageStore::EMPTY,
        vp: Viewport {
            width: 480,
            height: 620,
            scroll_y: 0,
        },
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
    };

    /// Run HTML, CSS and layout for the current viewport.
    pub fn load_html(&mut self, bytes: &[u8], url: &str, width: i32, height: i32) {
        self.vp.width = if width > 0 { width } else { 480 };
        self.vp.height = if height > 0 { height } else { 620 };
        self.vp.scroll_y = 0;
        self.set_url(url);
        self.images.clear();
        self.sheet.clear();
        self.ok = html::parse(&mut self.dom, bytes);
        css::collect(&self.dom, &mut self.sheet);
        // External stylesheets are what make modern pages look like
        // themselves; they are downloaded while the page is already visible.
        self.queue_stylesheets();
        // Resolve vw/vh/vmin/vmax and the @media conditions against the real
        // viewport, so a resize flips mobile/desktop blocks.
        css::compute_window(
            &self.dom,
            &self.sheet,
            &mut self.styles,
            self.vp.width,
            self.vp.height,
        );
        layout::build(
            &self.dom,
            &self.styles,
            &self.images,
            self.vp.width,
            self.vp.height,
            &mut self.frags,
        );
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        let t = css::title_of(&self.dom);
        let tb = self.dom.text.bytes(t);
        let n = tb.len().min(self.title.len());
        self.title[..n].copy_from_slice(&tb[..n]);
        self.title_len = n;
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

    /// Intern `got` bytes of CSS out of `css_buf()` and add the rules.
    fn absorb_bytes(&mut self, got: usize) {
        let buf = css_buf();
        let text = self.dom.text.intern(&buf[..got]);
        if !text.is_empty() {
            css::add_external(&mut self.sheet, &buf[..got], text.off);
        }
    }

    /// Re-run the cascade and layout after new rules arrived.
    fn recompute(&mut self) {
        self.styles = crate::web::Styles::EMPTY;
        css::compute_window(
            &self.dom,
            &self.sheet,
            &mut self.styles,
            self.vp.width,
            self.vp.height,
        );
        layout::build(
            &self.dom,
            &self.styles,
            &self.images,
            self.vp.width,
            self.vp.height,
            &mut self.frags,
        );
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        imap_apply(&mut self.frags);
        bmap_apply(&mut self.frags);
        apply_bg_grads(&mut self.frags, &self.dom, &self.styles, &mut self.images);
        self.clamp_scroll();
    }

    /// Layout again without re-running the cascade.
    ///
    /// Used when nothing about the styles changed but the boxes did: a picture
    /// acquired its intrinsic size, and `<img>` without width/height attributes
    /// can only be sized once the decoder has looked at it.
    fn relayout_boxes(&mut self) {
        layout::build(
            &self.dom,
            &self.styles,
            &self.images,
            self.vp.width,
            self.vp.height,
            &mut self.frags,
        );
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        // The rebuilt fragments started out with no image keys; put back the
        // ones the map remembers instead of downloading everything again.
        imap_apply(&mut self.frags);
        bmap_apply(&mut self.frags);
        apply_bg_grads(&mut self.frags, &self.dom, &self.styles, &mut self.images);
        self.clamp_scroll();
    }

    /// Re-lay-out if pictures arrived since the last pass and the queue is
    /// quiet.  Returns true when a repaint is needed.
    ///
    /// One reflow for the whole page, not one per picture: a Wikipedia article
    /// carries a dozen images and each pass walks the entire box tree.
    pub fn settle(&mut self) -> bool {
        if !relayout_dirty() || !sheets_done() || queue_pos() < queue_len() || queue_busy() {
            return false;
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
                if let Some(local) = local_path(target) {
                    let got = {
                        let buf = css_buf();
                        read_local(local, buf)
                    };
                    if got > 0 {
                        self.absorb_bytes(got);
                    }
                } else {
                    let mut jar = [0u8; 512];
                    let jn = cookies::header(target, &mut jar);
                    let cookie = core::str::from_utf8(&jar[..jn]).unwrap_or("");
                    if k::fetch_async_ex(target, CSS_TMP, cookie, HDR_TMP) {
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
                    self.absorb_bytes(got);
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

    /// Re-run layout after a viewport change (rotation, window resize).
    pub fn relayout(&mut self, width: i32, height: i32) {
        if width <= 0 || height <= 0 {
            return;
        }
        self.vp.width = width;
        self.vp.height = height;
        // Rotation changes the window, so the cascade has to run again: @media
        // conditions and vw/vh lengths are resolved against it, not against the
        // size the page was first laid out with.
        css::compute_window(
            &self.dom,
            &self.sheet,
            &mut self.styles,
            width,
            height,
        );
        layout::build(
            &self.dom,
            &self.styles,
            &self.images,
            width,
            height,
            &mut self.frags,
        );
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        self.clamp_scroll();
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
        );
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

    /// Node of the form control under a point in document coordinates.
    pub fn field_at(&self, x: i32, y: i32) -> u16 {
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
                1
            }
            super::CTL_CHECKBOX | super::CTL_RADIO => {
                let now = !self.dom.node(node).checked;
                if now && (kind & 0xff) == super::CTL_RADIO {
                    // Radios clear their siblings in the same group.
                    let name = self.dom.node(node).name;
                    let mut other = 0u16;
                    while other < self.dom.count as u16 {
                        let nd = self.dom.node(other);
                        if nd.ctl == self.dom.node(node).ctl && nd.name == name && other != node {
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
        let mut buf = [0u8; 512];
        let cur = self.dom.str(self.dom.node(self.focus).value);
        let mut n = cur.len().min(buf.len());
        buf[..n].copy_from_slice(&cur.as_bytes()[..n]);
        for b in text.bytes() {
            if n + 1 < buf.len() {
                buf[n] = b;
                n += 1;
            }
        }
        let value = self.dom.text.intern(&buf[..n]);
        self.dom.node_mut(self.focus).value = value;
        self.refresh_layout();
        true
    }

    /// Delete one byte from the focused control.
    pub fn backspace(&mut self) -> bool {
        if self.focus == NIL {
            return false;
        }
        let mut buf = [0u8; 512];
        let cur = self.dom.str(self.dom.node(self.focus).value);
        let mut n = cur.len().min(buf.len());
        buf[..n].copy_from_slice(&cur.as_bytes()[..n]);
        if n > 0 {
            n -= 1;
            // Do not leave half a UTF-8 sequence behind.
            while n > 0 && core::str::from_utf8(&buf[..n]).is_err() {
                n -= 1;
            }
        }
        let value = self.dom.text.intern(&buf[..n]);
        self.dom.node_mut(self.focus).value = value;
        self.refresh_layout();
        true
    }

    pub fn clear_focus(&mut self) {
        self.focus = NIL;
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
        queue_reset();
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
                        if let Some(key) = image::decode_tinted(bytes, &mut self.images, tint) {
                            bmap_add(snode, key, if kind == 2 { 1 } else { 0 });
                            set_relayout_dirty(true);
                            self.dbg[0] += 1;
                        }
                        kind += 1;
                        continue;
                    }
                    let mut path = [0u8; 512];
                    let plen = self.resolve(src, &mut path);
                    if plen > 1 {
                        let target = core::str::from_utf8(&path[..plen]).unwrap_or("");
                        if let Some(local) = local_path(target) {
                            let got = read_local(local, buf);
                            if got > 0 {
                                if let Some(key) =
                                    image::decode_tinted(&buf[..got], &mut self.images, tint)
                                {
                                    bmap_add(snode, key, if kind == 2 { 1 } else { 0 });
                                    set_relayout_dirty(true);
                                    self.dbg[0] += 1;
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
        if !sheets_done() || queue_pos() >= queue_len() {
            return false;
        }
        let node = queue_get(queue_pos());
        let kind = queue_kind(queue_pos());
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
            queue_advance();
            return true;
        }
        let target = core::str::from_utf8(&path[..plen]).unwrap_or("");
        if queue_busy() {
            let mut progress = [0u64; 3];
            if !k::fetch_progress(&mut progress) {
                return false;
            }
            match progress[2] {
                2 => {
                    queue_set_busy(false);
                    let name = img_tmp_name();
                    let mut buf = image_buf();
                    let got = read_local(name, buf);
                    if got > 0 {
                        self.dbg[6] += got as u32;
                        let tint = style_tint(&st, kind);
                        if let Some(key) = image::decode_tinted(&buf[..got], &mut self.images, tint)
                        {
                            if kind == 0 {
                                attach_key(&mut self.frags, node, key);
                                imap_add(node, key);
                            } else {
                                bmap_add(node, key, if kind == 2 { 1 } else { 0 });
                            }
                            set_relayout_dirty(true);
                            self.dbg[0] += 1;
                            self.dbg[7] += 1;
                        }
                    }
                    queue_advance();
                    return true;
                }
                3 => {
                    queue_set_busy(false);
                    queue_advance();
                    return true;
                }
                _ => return false,
            }
        }
        let name = img_tmp_name();
        queue_set_busy(true);
        // No cookie header and no capture file: pictures are anonymous and
        // their headers are not interesting.
        if !k::fetch_async_ex(target, name, "", "") {
            queue_set_busy(false);
            queue_advance();
        }
        true
    }
}

// -- external stylesheet queue ---------------------------------------------
//
// A page's `<link rel=stylesheet>` sheets are downloaded one at a time, after
// the document is already on screen; every arrival re-runs the cascade and the
// layout, which is what makes a site's real look appear a moment after the
// text.

const SHEET_Q_MAX: usize = 6;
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

/// CSS background-image / mask-image attachments: node -> (store key, flags).
/// The painter finds them through the `img` field of the node's Bg fragment,
/// which carries `key + 1` and sets `BMAP_MASK_BIT` for tinted SVG masks.
const BMAP_MAX: usize = 32;
pub const BMAP_MASK_BIT: u16 = 0x8000;
pub const BMAP_KEY_MASK: u16 = 0x7fff;
static mut BMAP: [(u16, u16, u8); BMAP_MAX] = [(0, 0, 0); BMAP_MAX];
static mut BMAP_N: usize = 0;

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
const GGRAD_MAX: usize = 6;
static mut GGRAD: [(u32, u16, u16, u16); GGRAD_MAX] = [(0, 0, 0, 0); GGRAD_MAX];

fn ggrad_reset() {
    unsafe {
        let tab = core::ptr::addr_of_mut!(GGRAD);
        let mut i = 0usize;
        while i < GGRAD_MAX {
            (*tab)[i] = (0, 0, 0, 0);
            i += 1;
        }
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
    if !image::css_gradient(text, gw, gh, &mut spec) {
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
        let st = styles.get(frag.node);
        if st.bg_img.is_empty() {
            i += 1;
            continue;
        }
        let text = crate::web::css::grid_text(dom, st.bg_img);
        if !is_gradient(text) {
            i += 1;
            continue;
        }
        if let Some(key) = ggrad_image(images, text, frag.rect.w, frag.rect.h) {
            frags.items[i].img = (key.saturating_add(1)) & BMAP_KEY_MASK;
        }
        i += 1;
    }
}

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

fn queue_busy() -> bool {
    unsafe { *core::ptr::addr_of!(IMG_BUSY) }
}

fn queue_set_busy(b: bool) {
    unsafe { *core::ptr::addr_of_mut!(IMG_BUSY) = b }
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
pub const IMG_BUF_LEN: usize = 524_288;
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
const MAX_SHEETS: usize = 6;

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
    if !dots && base.len() + href.len() <= out.len() {
        out[..base.len()].copy_from_slice(base);
        out[base.len()..base.len() + href.len()].copy_from_slice(href);
        return base.len() + href.len();
    }
    let mut tmp = [0u8; 512];
    let mut t = 0usize;
    while t < base.len() && t < tmp.len() {
        tmp[t] = base[t];
        t += 1;
    }
    let mut h = 0usize;
    while h < href.len() && t < tmp.len() {
        tmp[t] = href[h];
        t += 1;
        h += 1;
    }
    let mut starts: [u16; 64] = [0; 64];
    let mut sp = 0usize;
    let mut start = 0usize;
    let mut i = 0usize;
    while i <= t {
        if i == t || tmp[i] == b'/' {
            let seg = &tmp[start..i];
            if seg == b".." {
                if sp > 2 {
                    sp -= 1;
                }
            } else if !seg.is_empty() && seg != b"." {
                if sp < starts.len() {
                    starts[sp] = start as u16;
                    sp += 1;
                }
            }
            start = i + 1;
        }
        i += 1;
    }
    let mut n = 0usize;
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
        out[n..n + (e - s)].copy_from_slice(&tmp[s..e]);
        n += e - s;
        out[n] = b'/';
        n += 1;
        k += 1;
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

pub static mut ENGINE: Engine = Engine::EMPTY;

/// The one page the browser owns.
pub fn engine() -> &'static mut Engine {
    unsafe { &mut *core::ptr::addr_of_mut!(ENGINE) }
}
