"""Browser polish: wider nav buttons, clamped title, and search-from-the-address-bar.

A search field that only accepts URLs is not a browser. Typing "rust waker" now
goes to DuckDuckGo Lite instead of failing on `https://rust waker`, while
anything that looks like a host, a path or a scheme is still opened verbatim.
"""
import io
import sys

P = "user/kimi-gui/src/apps.rs"
with io.open(P, "r", encoding="utf-8", newline="") as f:
    src = f.read()

# ---- 1. nav button geometry: one source of truth for paint and tap ----------
old_nav = """    nav_button(screen, 20, 152, 60, 36, "Back", browser.can_back);
    nav_button(screen, 84, 152, 60, 36, "Next", browser.can_fwd);
    nav_button(screen, 148, 152, 76, 36, "Reload", true);
    let title = slice_str(&browser.title[..browser.title_len]);
    let tn = title.len().min(20);
    screen.text(232, 164, &title[..tn], 1, TEXT());
"""
new_nav = """    nav_button(screen, NAV_BACK_X, NAV_Y, NAV_BACK_W, NAV_H, "Back", browser.can_back);
    nav_button(screen, NAV_NEXT_X, NAV_Y, NAV_NEXT_W, NAV_H, "Next", browser.can_fwd);
    nav_button(
        screen,
        NAV_RELOAD_X,
        NAV_Y,
        NAV_RELOAD_W,
        NAV_H,
        "Reload",
        true,
    );
    // The title gets whatever the three buttons leave; cut it by width, not by
    // a fixed character count, so a long page title never runs off the screen.
    let title = slice_str(&browser.title[..browser.title_len]);
    let avail = width - NAV_TITLE_X - 8;
    let mut shown = title.len();
    while shown > 0 && Screen::text_width(&title[..shown], 1) > avail {
        shown -= 1;
        while shown > 0 && !title.is_char_boundary(shown) {
            shown -= 1;
        }
    }
    if shown > 0 {
        screen.text(NAV_TITLE_X, 164, &title[..shown], 1, TEXT());
    }
"""
if old_nav not in src:
    sys.exit("nav paint anchor not found")
src = src.replace(old_nav, new_nav, 1)

old_tap = """    if point.1 >= 152 && point.1 <= 188 {
        if point.0 >= 20 && point.0 <= 80 {
            browser.back();
            return;
        }
        if point.0 >= 84 && point.0 <= 144 {
            browser.forward();
            return;
        }
        if point.0 >= 148 && point.0 <= 224 {
            browser.reload();
            return;
        }
    }
"""
new_tap = """    if point.1 >= NAV_Y && point.1 <= NAV_Y + NAV_H + 4 {
        if point.0 >= NAV_BACK_X && point.0 <= NAV_BACK_X + NAV_BACK_W {
            browser.back();
            return;
        }
        if point.0 >= NAV_NEXT_X && point.0 <= NAV_NEXT_X + NAV_NEXT_W {
            browser.forward();
            return;
        }
        if point.0 >= NAV_RELOAD_X && point.0 <= NAV_RELOAD_X + NAV_RELOAD_W {
            browser.reload();
            return;
        }
    }
"""
if old_tap not in src:
    sys.exit("nav tap anchor not found")
src = src.replace(old_tap, new_tap, 1)

# ---- 2. geometry constants next to the other browser constants ------------
old_const = """const BROWSER_ROW: usize = 14;"""
new_const = """const BROWSER_ROW: usize = 14;
/// Navigation row: `Back`/`Next`/`Reload` sized for their scale-2 labels
/// (a 60 px pill could not hold "Reload" without the text spilling out).
const NAV_Y: i64 = 152;
const NAV_H: i64 = 36;
const NAV_BACK_X: i64 = 20;
const NAV_BACK_W: i64 = 64;
const NAV_NEXT_X: i64 = 90;
const NAV_NEXT_W: i64 = 64;
const NAV_RELOAD_X: i64 = 160;
const NAV_RELOAD_W: i64 = 88;
const NAV_TITLE_X: i64 = 256;"""
if old_const not in src:
    sys.exit("BROWSER_ROW anchor not found")
src = src.replace(old_const, new_const, 1)

# ---- 3. address bar: URLs are opened, anything else is a search -----------
old_go = """    if let Ok(text) = core::str::from_utf8(&input[..n]) {
        browser.load_url(text, true);
    } else {
        browser.set_status("Bad address");
    }
}
"""
new_go = """    if let Ok(text) = core::str::from_utf8(&input[..n]) {
        let text = trim_ascii_space(text);
        if text.is_empty() {
            browser.set_status("Enter an address");
            return;
        }
        if looks_like_address(text) {
            browser.load_url(text, true);
        } else {
            // Not an address: this is a search. Every mainstream browser does
            // the same, and a phone keyboard has no way to type "https://".
            let mut query = [0u8; 320];
            match search_url(text, &mut query) {
                Some(u) => browser.load_url(u, true),
                None => browser.set_status("Search query too long"),
            }
        }
    } else {
        browser.set_status("Bad address");
    }
}

/// Trim leading and trailing ASCII spaces: a paste usually carries some.
fn trim_ascii_space(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && (bytes[start] == b' ' || bytes[start] == b'\\t') {
        start += 1;
    }
    while end > start && (bytes[end - 1] == b' ' || bytes[end - 1] == b'\\t') {
        end -= 1;
    }
    &text[start..end]
}

/// Is this something the network layer should fetch verbatim?
///
/// Anything with a scheme, a `/disk/` path, or a dotted host qualifies. A bare
/// word, a phrase with a space, or a word with a port-less colon is a query.
fn looks_like_address(text: &str) -> bool {
    if text.starts_with('/') || text.starts_with("file:") {
        return true;
    }
    if text.find("://").is_some() {
        return true;
    }
    if text.find(' ').is_some() {
        return false;
    }
    // `example.com`, `192.168.1.1`, `localhost:8080` style inputs.
    let host_end = text.find('/').unwrap_or(text.len());
    let host = &text[..host_end];
    if host.is_empty() {
        return false;
    }
    if host.find('.').is_some() {
        return true;
    }
    if let Some(colon) = host.find(':') {
        // A scheme-less port (`localhost:8080`) is a host; `foo:bar` is not.
        return host[colon + 1..].chars().all(|c| c.is_ascii_digit())
            && colon > 0
            && host[colon + 1..].len() > 0;
    }
    false
}

/// Percent-encode a query and wrap it in the DuckDuckGo Lite endpoint.
fn search_url(text: &str, out: &mut [u8; 320]) -> Option<&'static str> {
    const PREFIX: &[u8] = b"https://lite.duckduckgo.com/lite/?q=";
    let mut n = 0usize;
    for &b in PREFIX {
        if n >= out.len() {
            return None;
        }
        out[n] = b;
        n += 1;
    }
    for &b in text.as_bytes() {
        let piece: [u8; 3];
        let slice: &[u8] = if b == b' ' {
            &[b'+'][..]
        } else if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'~' {
            &[b][..]
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            piece = [b'%', HEX[(b >> 4) as usize], HEX[(b & 0x0f) as usize]];
            &piece[..]
        };
        if n + slice.len() > out.len() {
            return None;
        }
        out[n..n + slice.len()].copy_from_slice(slice);
        n += slice.len();
    }
    core::str::from_utf8(&out[..n]).ok()
}
"""
if old_go not in src:
    sys.exit("browser_go anchor not found")
src = src.replace(old_go, new_go, 1)

with io.open(P, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("browser polish applied")
