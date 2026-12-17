"""Fix-ups for the image settle patch."""
import io
import sys

E = "user/kimi-gui/src/web/engine.rs"
with io.open(E, "r", encoding="utf-8", newline="") as f:
    eng = f.read()

# The engine already had a `relayout(w, h)` that re-runs the cascade; the new
# boxes-only pass needs its own name.
eng = eng.replace(
    """    fn relayout(&mut self) {
        layout::build(&self.dom, &self.styles, &self.images, self.vp.width, &mut self.frags);""",
    """    fn relayout_boxes(&mut self) {
        layout::build(&self.dom, &self.styles, &self.images, self.vp.width, &mut self.frags);""",
)
eng = eng.replace(
    """        set_relayout_dirty(false);
        self.relayout();
        true""",
    """        set_relayout_dirty(false);
        self.relayout_boxes();
        true""",
)
eng = eng.replace(
    """        if relayout_dirty() {
            set_relayout_dirty(false);
            self.relayout();
        }""",
    """        if relayout_dirty() {
            set_relayout_dirty(false);
            self.relayout_boxes();
        }""",
)
# scroll_y is i32.
eng = eng.replace("self.vp.scroll_y = y.max(0);", "self.vp.scroll_y = y.max(0) as i32;")

with io.open(E, "w", encoding="utf-8", newline="") as f:
    f.write(eng)

A = "user/kimi-gui/src/apps.rs"
with io.open(A, "r", encoding="utf-8", newline="") as f:
    app = f.read()

# The raw href borrow must end before the engine is asked to scroll.
old = """            let raw = engine.dom.str(href);
            if raw.len() > 1 && raw.as_bytes()[0] == b'#' {
                // A same-page link: jump to the named element. Reloading the
                // page here would throw away the reader's scroll position and
                // cost a needless request.
                let name = &raw.as_bytes()[1..];
                if engine.scroll_to_anchor(name) {
                    browser.scroll_px = engine.vp.scroll_y as i64;
                    browser.sync_engine();
                    return;
                }
                return;
            }"""
new = """            // Copy the fragment out: the string borrows the document, and the
            // scroll below needs the engine mutably.
            let mut frag = [0u8; 64];
            let mut frag_len = 0usize;
            {
                let raw = engine.dom.str(href).as_bytes();
                if raw.len() > 1 && raw[0] == b'#' {
                    frag_len = (raw.len() - 1).min(frag.len());
                    frag[..frag_len].copy_from_slice(&raw[1..1 + frag_len]);
                }
            }
            if frag_len > 0 {
                // A same-page link: jump to the named element. Reloading the
                // page here would throw away the reader's scroll position and
                // cost a needless request.
                if engine.scroll_to_anchor(&frag[..frag_len]) {
                    browser.scroll_px = engine.vp.scroll_y as i64;
                    browser.sync_engine();
                }
                return;
            }"""
if old not in app:
    sys.exit("anchor block not found")
app = app.replace(old, new, 1)

# Remove the duplicate settle line the first patch inserted into poll().
bad = """        let mut dirty = crate::web::engine::engine().settle();
"""
if bad in app:
    app = app.replace(bad, "", 1)

with io.open(A, "w", encoding="utf-8", newline="") as f:
    f.write(app)
print("fixups applied")