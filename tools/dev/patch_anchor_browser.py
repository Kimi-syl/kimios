"""Browser: in-page "#fragment" taps scroll instead of reloading."""
import io
import sys

A = "user/kimi-gui/src/apps.rs"
with io.open(A, "r", encoding="utf-8", newline="") as f:
    src = f.read()

old = """    {
        let engine = crate::web::engine::engine();
        if let Some(href) = engine.link_at(rect, point.0 as i32, point.1 as i32) {
            len = engine.resolve(href, &mut target);
        }
    }
    if len == 0 {
        return;
    }"""
new = """    {
        let engine = crate::web::engine::engine();
        if let Some(href) = engine.link_at(rect, point.0 as i32, point.1 as i32) {
            let raw = engine.dom.str(href);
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
            }
            len = engine.resolve(href, &mut target);
        }
    }
    if len == 0 {
        return;
    }"""
if old not in src:
    sys.exit("link tap block not found")
if "scroll_to_anchor" in src:
    sys.exit("already patched")
src = src.replace(old, new, 1)

with io.open(A, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("browser anchor scroll wired")