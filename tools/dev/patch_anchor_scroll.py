"""In-page anchors: "#section" links must scroll, not reload the page.

Wikipedia tables of contents, documentation sidebars and footnotes are all
fragment links. Resolving them against the base URL produced a fresh network
fetch of the same page, which looked like the browser had ignored the tap.
"""
import io
import sys

E = "user/kimi-gui/src/web/engine.rs"
with io.open(E, "r", encoding="utf-8", newline="") as f:
    eng = f.read()

# 1. resolve_url: a fragment-only href belongs to the current document.
anchor = """    if href.starts_with(b"//") {"""
if "belongs to the current document" not in eng:
    ins = """    // A fragment-only href names a place in the current document, so it
    // belongs to the current document: resolving it against the base URL would
    // turn it into a second fetch of the very same page.
    if href[0] == b'#' {
        let n = base.len().min(out.len());
        out[..n].copy_from_slice(&base[..n]);
        return n;
    }
    if href.starts_with(b"//") {"""
    if anchor not in eng:
        sys.exit("resolve_url anchor missing")
    eng = eng.replace(anchor, ins, 1)

# 2. Engine::anchor_y, placed just before `pub fn resolve`.
marker = """    /// Resolve `href` (possibly relative) against `base`."""
new_fn = '''    /// Vertical scroll offset that brings the element named by an in-page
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
        while node != NIL && steps < MAX_NODES {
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
        while cur != NIL && cur != ancestor && steps < MAX_NODES {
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
                self.vp.scroll_y = y.max(0);
                self.clamp_scroll();
                true
            }
        }
    }

    /// Resolve `href` (possibly relative) against `base`.'''
if "pub fn anchor_y" not in eng:
    if marker not in eng:
        sys.exit("resolve marker missing")
    eng = eng.replace(marker, new_fn, 1)

with io.open(E, "w", encoding="utf-8", newline="") as f:
    f.write(eng)

A = "user/kimi-gui/src/apps.rs"
with io.open(A, "r", encoding="utf-8", newline="") as f:
    app = f.read()

old = """        let target = self.resolve(href, &mut path)"""
if old not in app:
    sys.exit("browser resolve call site not found")
print("engine patched")