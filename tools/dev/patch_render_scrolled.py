"""Add a separate scrolled render hook (leave the existing hook alone)."""
import io

P = "user/kimi-gui/src/main.rs"

ANCHOR = """    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u32, (W * H) as usize) };
    dst.copy_from_slice(unsafe { &*core::ptr::addr_of!(PAGE_FB) });
    W * H * 4
}
"""

NEW_HOOK = """
/// Renders `html` with the page scrolled by `scroll` pixels and copies the
/// 480x800 framebuffer into `out` (1,536,000 bytes). Used to check that
/// `position: fixed` / `sticky` boxes do not move with the page.
#[no_mangle]
pub extern "C" fn kimi_test_render_scrolled(
    html: u64,
    len: u64,
    base: u64,
    out: u64,
    cap: u64,
    scroll: u64,
) -> u64 {
    static mut SCROLL_FB: [u32; (480 * 800) as usize] = [0; (480 * 800) as usize];
    const W: u64 = 480;
    const H: u64 = 800;
    if cap < W * H * 4 || html == 0 {
        return 0;
    }
    let mut blen = 0usize;
    unsafe {
        while *(base as *const u8).add(blen) != 0 {
            blen += 1;
        }
    }
    let base_s = unsafe { core::str::from_utf8(core::slice::from_raw_parts(base as *const u8, blen)) }
        .unwrap_or("file:///disk/preview.html");
    let bytes = unsafe { core::slice::from_raw_parts(html as *const u8, len as usize) };
    let screen = Screen::new(core::ptr::addr_of_mut!(SCROLL_FB) as u64, W, H, W * 4);
    let mut ui = Ui::new(screen.width(), screen.height());
    ui.scene = Scene::App(AppKind::Browser);
    apps::test_seed(&mut ui.apps, AppKind::Browser);
    ui.apps.browser.preview(bytes, base_s);
    let clip = ui.apps.browser.content();
    let eng = crate::web::engine::engine();
    let max = eng.max_scroll().max(0) as u64;
    eng.vp.scroll_y = scroll.min(max) as i32;
    crate::web::paint::draw(
        &screen,
        &eng.styles,
        &eng.frags,
        &eng.images,
        clip,
        eng.vp.scroll_y,
    );
    let dst = unsafe { core::slice::from_raw_parts_mut(out as *mut u32, (W * H) as usize) };
    dst.copy_from_slice(unsafe { &*core::ptr::addr_of!(SCROLL_FB) });
    W * H * 4
}
"""


def main():
    with io.open(P, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    crlf = "\r\n" in text
    norm = text.replace("\r\n", "\n")
    assert ANCHOR in norm, "hook tail anchor missing"
    assert "kimi_test_render_scrolled" not in norm, "already patched"
    norm = norm.replace(ANCHOR, ANCHOR + NEW_HOOK, 1)
    out = norm.replace("\n", "\r\n") if crlf else norm
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(out)
    print("patched main.rs")


if __name__ == "__main__":
    main()