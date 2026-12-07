"""Host hook: ask the engine where an in-page anchor sits."""
import io
import sys

P = "user/kimi-gui/src/main.rs"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

anchor = """/// Numbers describing the last page rendered by `kimi_test_render_page`:"""
hook = '''/// Scroll offset of the element named by an in-page fragment, after rendering
/// `html`. Returns `(scroll_y + 1)` so 0 can mean "no such anchor", with the
/// fragment-check bitfield in the high half of the low 32 bits: bit 32 = the
/// anchor existed, bit 33 = the offset was accepted by the scroll clamp.
#[no_mangle]
pub extern "C" fn kimi_test_anchor_scroll(html: u64, len: u64, name: u64, namelen: u64) -> u64 {
    if html == 0 || namelen == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let name = unsafe { core::slice::from_raw_parts(name as *const u8, namelen as usize) };
    {
        let eng = crate::web::engine::engine();
        eng.render_document(bytes, "file:///disk/preview.html", 440, 504);
    }
    let eng = crate::web::engine::engine();
    match eng.anchor_y(name) {
        None => 0,
        Some(y) => {
            let mut bits = (y.max(0) as u64) + 1;
            bits |= 1u64 << 32;
            if eng.scroll_to_anchor(name) {
                bits |= 1u64 << 33;
            }
            bits | ((eng.vp.scroll_y.max(0) as u64) << 40)
        }
    }
}

/// Numbers describing the last page rendered by `kimi_test_render_page`:'''
if "kimi_test_anchor_scroll" in src:
    print("already present")
    sys.exit(0)
if anchor not in src:
    sys.exit("render-page doc anchor not found")
src = src.replace(anchor, hook, 1)
with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("anchor hook added")