"""Second anchor hook: prove a fragment-only href resolves to the same document."""
import io
import sys

P = "user/kimi-gui/src/main.rs"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

anchor = """/// Numbers describing the last page rendered by `kimi_test_render_page`:"""
hook = '''/// Does a fragment-only href resolve back to the document it lives in?
/// Returns 1 when `#target` resolves to `base` unchanged (the fragment belongs
/// to the current document, so it must not become a second fetch), 2 when it
/// resolves to something else, and 0 when the resolution failed.
#[no_mangle]
pub extern "C" fn kimi_test_anchor_href() -> u64 {
    let base = "https://en.wikipedia.org/wiki/Virtual_reality";
    let href = "#History";
    let mut out = [0u8; 512];
    let n = crate::web::engine::resolve_url(base.as_bytes(), href.as_bytes(), &mut out);
    if n == 0 {
        return 0;
    }
    if &out[..n] == base.as_bytes() {
        1
    } else {
        2
    }
}

/// Numbers describing the last page rendered by `kimi_test_render_page`:'''
if "kimi_test_anchor_href" in src:
    print("already present")
    sys.exit(0)
if anchor not in src:
    sys.exit("anchor doc comment not found")
src = src.replace(anchor, hook, 1)
with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("href hook added")