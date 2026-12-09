"""Pin fixed/sticky subtrees (not just the box itself) to the viewport in paint."""
import io

P = "user/kimi-gui/src/web/paint.rs"

OLD = """        let st = styles.get(frag.node);
        // `fixed` and `sticky` boxes are laid out in viewport coordinates, so
        // they must ignore the scroll offset; everything else scrolls.
        let oy = if st.position == 3 || st.position == 4 {
            content.y as i64
        } else {
            oy
        };"""

NEW = """        let st = styles.get(frag.node);
        // `fixed` and `sticky` boxes are laid out in viewport coordinates, so
        // they must ignore the scroll offset — and so must everything inside
        // them, because the whole subtree moves with the pinned box.
        let oy = if in_pinned_subtree(dom, styles, frag.node) {
            content.y as i64
        } else {
            oy
        };"""

HELPER_ANCHOR = """pub fn draw("""

HELPER = """/// True when `node` or one of its ancestors is `position: fixed` / `sticky`.
///
/// Layout places those boxes in viewport coordinates, so the painter must not
/// add the scroll offset to them or to anything nested inside them.
fn in_pinned_subtree(dom: &Dom, styles: &Styles, node: u16) -> bool {
    let mut cur = node;
    let mut guard = 0u32;
    while cur != crate::web::NIL && guard < 256 {
        let s = styles.get(cur);
        if s.position == 3 || s.position == 4 {
            return true;
        }
        if cur == dom.root {
            break;
        }
        cur = dom.node(cur).parent;
        guard += 1;
    }
    false
}

pub fn draw("""


def main():
    with io.open(P, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    crlf = "\r\n" in text
    norm = text.replace("\r\n", "\n")
    assert OLD in norm, "paint scroll anchor missing"
    assert norm.count(HELPER_ANCHOR) == 1, "draw anchor count %d" % norm.count(HELPER_ANCHOR)
    norm = norm.replace(OLD, NEW, 1).replace(HELPER_ANCHOR, HELPER, 1)
    out = norm.replace("\n", "\r\n") if crlf else norm
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(out)
    print("patched paint.rs")


if __name__ == "__main__":
    main()