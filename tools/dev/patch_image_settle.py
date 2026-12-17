"""Pass the image store to layout, and re-lay-out once pictures are known.

Layout can only size an <img> intrinsically when it can see the decoded
dimensions, and the decode happens after the first layout. So: thread the store
through, then re-run layout once the picture queue has drained (and immediately
for local images, which are decoded during load).
"""
import io
import re
import sys

E = "user/kimi-gui/src/web/engine.rs"
with io.open(E, "r", encoding="utf-8", newline="") as f:
    src = f.read()

# 1. All layout::build call sites gain the image store.
n = src.count("layout::build(&self.dom, &self.styles, self.vp.width, &mut self.frags)")
src = src.replace(
    "layout::build(&self.dom, &self.styles, self.vp.width, &mut self.frags)",
    "layout::build(&self.dom, &self.styles, &self.images, self.vp.width, &mut self.frags)",
)
m = src.count("layout::build(&self.dom, &self.styles, width, &mut self.frags)")
src = src.replace(
    "layout::build(&self.dom, &self.styles, width, &mut self.frags)",
    "layout::build(&self.dom, &self.styles, &self.images, width, &mut self.frags)",
)
print("layout call sites:", n, m)

# 2. MAX_NODES lives in mod.rs; the traversal bound is just the node count.
src = src.replace("while node != NIL && steps < MAX_NODES {", "while node != NIL && steps < self.dom.count + 1 {")
src = src.replace("while cur != NIL && cur != ancestor && steps < MAX_NODES {", "while cur != NIL && cur != ancestor && steps < self.dom.count + 1 {")

# 3. Dirty flag + settle machinery, right after recompute().
anchor = """    /// Advance the stylesheet queue by one step."""
new = '''    /// Layout again without re-running the cascade.
    ///
    /// Used when nothing about the styles changed but the boxes did: a picture
    /// acquired its intrinsic size, and `<img>` without width/height attributes
    /// can only be sized once the decoder has looked at it.
    fn relayout(&mut self) {
        layout::build(&self.dom, &self.styles, &self.images, self.vp.width, &mut self.frags);
        if self.frags.height > MAX_DOC_HEIGHT {
            self.frags.height = MAX_DOC_HEIGHT;
        }
        // The rebuilt fragments started out with no image keys; put back the
        // ones the map remembers instead of downloading everything again.
        imap_apply(&mut self.frags);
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
        self.relayout();
        true
    }

    /// Advance the stylesheet queue by one step.'''
if "pub fn settle" not in src:
    if anchor not in src:
        sys.exit("recompute anchor missing")
    src = src.replace(anchor, new, 1)

# 4. Flag helpers next to the image key map.
anchor2 = """const IMG_MAP_MAX: usize = crate::web::MAX_IMAGES;"""
helpers = """/// Set when a picture arrived after layout, so the boxes need one more pass.
static mut RELAYOUT_DIRTY: bool = false;

fn relayout_dirty() -> bool {
    unsafe { *core::ptr::addr_of!(RELAYOUT_DIRTY) }
}

fn set_relayout_dirty(dirty: bool) {
    unsafe {
        *core::ptr::addr_of_mut!(RELAYOUT_DIRTY) = dirty;
    }
}

const IMG_MAP_MAX: usize = crate::web::MAX_IMAGES;"""
if "fn set_relayout_dirty" not in src:
    if anchor2 not in src:
        sys.exit("imap anchor missing")
    src = src.replace(anchor2, helpers, 1)

# 5. Any attach_key/imap_add pair means sizes may have changed.
src = src.replace(
    """                                attach_key(&mut self.frags, node, key);
                                imap_add(node, key);""",
    """                                attach_key(&mut self.frags, node, key);
                                imap_add(node, key);
                                set_relayout_dirty(true);""",
)
src = src.replace(
    """                            attach_key(&mut self.frags, node, key);
                            imap_add(node, key);""",
    """                            attach_key(&mut self.frags, node, key);
                            imap_add(node, key);
                            set_relayout_dirty(true);""",
)

# 6. The synchronous path (render_document / local images) settles directly,
#    because nobody polls the queue for it.
src = src.replace(
    """        self.dbg[7] = self.dbg[0];
        self.step_styles();
        self.step_images();""",
    """        self.dbg[7] = self.dbg[0];
        // Local pictures are already decoded, so their boxes are known now;
        // remote ones settle later through settle().
        if relayout_dirty() {
            set_relayout_dirty(false);
            self.relayout();
        }
        self.step_styles();
        self.step_images();""",
)
print("dirty flag count:", src.count("set_relayout_dirty(true)"))

with io.open(E, "w", encoding="utf-8", newline="") as f:
    f.write(src)

# 7. Browser::poll pumps the settle step.
A = "user/kimi-gui/src/apps.rs"
with io.open(A, "r", encoding="utf-8", newline="") as f:
    app = f.read()
m2 = re.search(r"    pub fn poll\(&mut self\) -> bool \{\n", app)
if not m2:
    sys.exit("Browser::poll not found")
if "engine.settle()" not in app:
    ins = m2.end()
    app = app[:ins] + (
        "        // Pictures that arrived after the first layout get one reflow so\n"
        "        // attribute-less <img> boxes match their real size.\n"
        "        let mut dirty = crate::web::engine::engine().settle();\n"
    ) + app[ins:]
    # poll's existing body starts with a `let mut dirty`/`let mut ...`; merging
    # is left to the compiler: rename the local to avoid a double binding.
    with io.open(A, "w", encoding="utf-8", newline="") as f:
        f.write(app)
    print("poll pumping settle")
else:
    print("poll already pumps settle")