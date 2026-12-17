"""Fix the scrolled hook to use the engine's own draw entry point."""
import io

P = "user/kimi-gui/src/main.rs"

OLD = """    let clip = ui.apps.browser.content();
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
    );"""

NEW = """    let clip = crate::web::Rect {
        x: 20,
        y: 196,
        w: 440,
        h: 504,
    };
    let eng = crate::web::engine::engine();
    let max = eng.max_scroll().max(0) as u64;
    eng.vp.scroll_y = scroll.min(max) as i32;
    eng.draw(&screen, clip);"""


def main():
    with io.open(P, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    crlf = "\r\n" in text
    norm = text.replace("\r\n", "\n")
    assert OLD in norm, "anchor missing"
    norm = norm.replace(OLD, NEW, 1)
    out = norm.replace("\n", "\r\n") if crlf else norm
    with io.open(P, "w", encoding="utf-8", newline="") as f:
        f.write(out)
    print("fixed")


if __name__ == "__main__":
    main()