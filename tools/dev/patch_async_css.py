"""One-shot patch: move external stylesheet fetching onto the async queue.

Run from the repo root: python tools/dev/patch_async_css.py
"""
import io
import sys

ENGINE = "user/kimi-gui/src/web/engine.rs"
APPS = "user/kimi-gui/src/apps.rs"

NEW_FUNCS = '''    /// Collect the document's `<link rel=stylesheet>` sheets.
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
        css::compute_ctx(
            &self.dom,
            &self.sheet,
            &mut self.styles,
            self.vp.width,
            self.vp.height,
        );
        layout::build(&self.dom, &self.styles, self.vp.width, &mut self.frags);
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        imap_apply(&mut self.frags);
        self.clamp_scroll();
    }

    /// Advance the stylesheet queue by one step.
    ///
    /// `Some(true)` means repaint, `Some(false)` means still busy, `None` means
    /// nothing is left to do.
    pub fn step_styles(&mut self) -> Option<bool> {
        let at = sheet_pos();
        if at >= sheet_len() {
            return None;
        }
        if !sheet_busy() {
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
'''

STATICS = '''// -- external stylesheet queue ---------------------------------------------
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
'''


def read(path):
    with io.open(path, "r", encoding="utf-8", newline="") as f:
        return f.read()


def write(path, text):
    with io.open(path, "w", encoding="utf-8", newline="") as f:
        f.write(text)


def main():
    eng = read(ENGINE)
    before = eng

    # 1. Replace the synchronous load_stylesheets with the queued version.
    start = eng.index("    /// Fetch and apply the document's `<link rel=stylesheet>` sheets.")
    end = eng.index("    pub fn set_url(&mut self, url: &str) {")
    eng = eng[:start] + NEW_FUNCS + "\n" + eng[end:]

    # 2. Queue instead of fetch inside load_html.
    old = """        // External stylesheets are what make modern pages look like
        // themselves; fetch the first few before the cascade runs.
        self.load_stylesheets();"""
    new = """        // External stylesheets are what make modern pages look like
        // themselves; they are downloaded while the page is already visible.
        self.queue_stylesheets();"""
    assert old in eng
    eng = eng.replace(old, new, 1)

    # 3. Statics, inserted before the page bytes buffer.
    anchor = """/// Page bytes buffer. 256 KiB is enough for the HTML of ordinary pages; a
/// bigger document is truncated rather than rejected."""
    assert anchor in eng
    eng = eng.replace(anchor, STATICS + "\n" + anchor, 1)

    # 4. Pictures wait for the sheets: one async slot, sheets first.
    old = """    pub fn step_images(&mut self) -> bool {
        if queue_pos() >= queue_len() {
            return false;
        }"""
    new = """    pub fn step_images(&mut self) -> bool {
        if !sheets_done() || queue_pos() >= queue_len() {
            return false;
        }"""
    assert old in eng
    eng = eng.replace(old, new, 1)

    # 5. Kick the sheet queue as soon as the pictures are known.
    old = """        self.dbg[7] = self.dbg[0];
        self.step_images();"""
    new = """        self.dbg[7] = self.dbg[0];
        self.step_styles();
        self.step_images();"""
    assert old in eng
    eng = eng.replace(old, new, 1)

    # 6. Remember node -> image key whenever a picture lands.
    old = """                            if let Some(key) = image::decode(&buf[..got], &mut self.images) {
                                attach_key(&mut self.frags, node, key);
                                self.dbg[0] += 1;
                            }"""
    new = """                            if let Some(key) = image::decode(&buf[..got], &mut self.images) {
                                attach_key(&mut self.frags, node, key);
                                imap_add(node, key);
                                self.dbg[0] += 1;
                            }"""
    assert old in eng
    eng = eng.replace(old, new, 1)

    old = """                        if let Some(key) = image::decode(&buf[..got], &mut self.images) {
                            attach_key(&mut self.frags, node, key);
                            self.dbg[0] += 1;
                            self.dbg[7] += 1;
                        }"""
    new = """                        if let Some(key) = image::decode(&buf[..got], &mut self.images) {
                            attach_key(&mut self.frags, node, key);
                            imap_add(node, key);
                            self.dbg[0] += 1;
                            self.dbg[7] += 1;
                        }"""
    assert old in eng
    eng = eng.replace(old, new, 1)

    # 7. Clearing the store clears the map too.
    old = """    pub fn clear_images(&mut self) {"""
    if old in eng:
        idx = eng.index(old)
        close = eng.index("    }\n", idx)
        body = eng[idx:close]
        if "imap_reset()" not in body:
            eng = eng[:close] + "        imap_reset();\n" + eng[close:]

    assert eng != before
    write(ENGINE, eng)

    # 8. Apps: drive the sheet queue from the per-frame poll.
    apps = read(APPS)
    old = """        let mut dirty = crate::web::engine::engine().step_images();"""
    new = """        let eng = crate::web::engine::engine();
        let mut dirty = eng.step_styles().unwrap_or(false);
        dirty |= eng.step_images();"""
    assert old in apps
    apps = apps.replace(old, new, 1)
    write(APPS, apps)
    print("patched")


if __name__ == "__main__":
    sys.exit(main())