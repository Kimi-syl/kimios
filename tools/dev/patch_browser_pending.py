"""Show progress instead of the start page while a first navigation is in flight.

Tapping a chip and then seeing the same chips again looks like the tap did
nothing, which is exactly the kind of "is this thing alive?" moment a browser
cannot afford.
"""
import io
import sys

P = "user/kimi-gui/src/apps.rs"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

old = """    } else {
        // An empty page is either "you have not typed anything yet" or the
        // report of the last failed navigation; say which.
        let st = slice_str(&browser.status[..browser.status_len]);"""
new = """    } else if browser.pending {
        // First navigation away from the start page: say that something is
        // happening instead of redrawing chips that look tappable while a
        // request is already in flight.
        let st = slice_str(&browser.status[..browser.status_len]);
        let n = st.len().min(44);
        let dots = ["", ".", "..", "..."][((k::uptime_ms() / 350) % 4) as usize];
        let mut label = [0u8; 16];
        let mut ln = 0usize;
        for &b in b"Loading" {
            label[ln] = b;
            ln += 1;
        }
        for &b in dots.as_bytes() {
            label[ln] = b;
            ln += 1;
        }
        screen.text_centered(width / 2, 360, slice_str(&label[..ln]), 2, TEXT());
        screen.text_centered(width / 2, 396, &st[..n], 1, 0x0050_505a);
    } else {
        // An empty page is either "you have not typed anything yet" or the
        // report of the last failed navigation; say which.
        let st = slice_str(&browser.status[..browser.status_len]);"""
if old not in src:
    sys.exit("empty-page anchor not found")
src = src.replace(old, new, 1)

with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("pending branch added")