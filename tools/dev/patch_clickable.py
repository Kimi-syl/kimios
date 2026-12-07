"""Honour pointer-events:none in link and control hit testing."""
import io

P = "user/kimi-gui/src/web/engine.rs"

OLD1 = """        let id = super::link_at(&self.dom, &self.frags, &self.styles, dx, dy);
        if id == NIL {
            return None;
        }"""
NEW1 = """        let id = super::link_at(&self.dom, &self.frags, &self.styles, dx, dy);
        if id == NIL || !self.styles.clickable(id) {
            return None;
        }"""

OLD2 = """            if f.kind == FragKind::Field {
                let r = f.rect;
                if x >= r.x && x < r.right() && y >= r.y && y < r.bottom() {
                    return f.node;
                }
            }"""
NEW2 = """            if f.kind == FragKind::Field && self.styles.clickable(f.node) {
                let r = f.rect;
                if x >= r.x && x < r.right() && y >= r.y && y < r.bottom() {
                    return f.node;
                }
            }"""

OLD3 = """    pub fn activate_field(&mut self, node: u16, width: i32, height: i32) -> u8 {
        let kind = self.control_kind(node);
        if kind == 0 {
            return 0;
        }"""
NEW3 = """    pub fn activate_field(&mut self, node: u16, width: i32, height: i32) -> u8 {
        if !self.styles.clickable(node) {
            return 0;
        }
        let kind = self.control_kind(node);
        if kind == 0 {
            return 0;
        }"""


def main():
    with io.open(P, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    crlf = "\r\n" in text
    norm = text.replace("\r\n", "\n")
    for old, new in ((OLD1, NEW1), (OLD2, NEW2), (OLD3, NEW3)):
        assert old in norm, "anchor missing: %r" % old[:40]
        norm = norm.replace(old, new, 1)
    out = norm.replace("\n", "\r\n") if crlf else norm
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(out)
    print("patched engine.rs")


if __name__ == "__main__":
    main()