"""Add a scrolled render hook so fixed/sticky pinning can be checked offline."""
import io

P = "user/kimi-gui/src/main.rs"

OLD = """    ui.apps.browser.preview(bytes, base_s);
    let clock = [0, 2026, 1, 1, 0, 0, 0];
    render(&screen, &mut ui, clock);"""

NEW = """    ui.apps.browser.preview(bytes, base_s);
    if scroll > 0 {
        let eng = crate::web::engine::engine();
        eng.vp.scroll_y = scroll.min(eng.max_scroll().max(0)) as i32;
        let rect = ui.apps.browser.content();
        crate::web::paint::paint(
            &screen,
            &eng.styles,
            &eng.frags,
            &eng.images,
            rect,
            eng.vp.scroll_y,
        );
        let dst0 = unsafe { core::slice::from_raw_parts_mut(out as *mut u32, (W * H) as usize) };
        dst0.copy_from_slice(unsafe { &*core::ptr::addr_of!(PAGE_FB) });
        return W * H * 4;
    }
    let clock = [0, 2026, 1, 1, 0, 0, 0];
    render(&screen, &mut ui, clock);"""

SIG_OLD = "pub extern \"C\" fn kimi_test_render_page(html: u64, len: u64, base: u64, out: u64, cap: u64) -> u64 {"
SIG_NEW = "pub extern \"C\" fn kimi_test_render_page(\n    html: u64,\n    len: u64,\n    base: u64,\n    out: u64,\n    cap: u64,\n    scroll: u64,\n) -> u64 {"


def main():
    with io.open(P, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    crlf = "\r\n" in text
    norm = text.replace("\r\n", "\n")
    assert SIG_OLD in norm, "signature anchor missing"
    assert OLD in norm, "body anchor missing"
    norm = norm.replace(SIG_OLD, SIG_NEW, 1).replace(OLD, NEW, 1)
    out = norm.replace("\n", "\r\n") if crlf else norm
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(out)
    print("patched main.rs crlf=%s" % crlf)


if __name__ == "__main__":
    main()