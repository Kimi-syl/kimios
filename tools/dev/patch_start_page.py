"""Browser: a start page with quick links, and remember the last page.

Two small product touches so the Browser is usable without a keyboard first:
- an empty page shows six large tap targets (HN, Wikipedia, MDN, CNN Lite,
  DuckDuckGo, example.com) instead of only the words "Nothing loaded";
- the last successfully loaded URL is saved to /disk/web_last.txt and offered
  in the address bar on the next launch (filled in, not auto-loaded, so opening
  the app never starts a network request on its own).
"""
import io
import sys

PATH = "user/kimi-gui/src/apps.rs"

with io.open(PATH, "r", encoding="utf-8", newline="") as f:
    src = f.read()


def sub(old, new, count=1):
    global src
    if old not in src:
        sys.exit("anchor missing:\n" + old[:200])
    src = src.replace(old, new, count)


# 1. Constants next to WEB_BOOT.
sub(
    'const WEB_BOOT: &str = "/disk/web_boot.txt";',
    'const WEB_BOOT: &str = "/disk/web_boot.txt";\n'
    '/// Last successfully loaded URL, offered in the address bar next launch.\n'
    'const WEB_LAST: &str = "/disk/web_last.txt";\n'
    '/// Start page targets: (label, url), drawn two per row.\n'
    'const WEB_START: [(&str, &str); 6] = [\n'
    '    ("Hacker News", "https://news.ycombinator.com/"),\n'
    '    ("Wikipedia", "https://en.m.wikipedia.org/"),\n'
    '    ("MDN", "https://developer.mozilla.org/en-US/docs/Web/HTML"),\n'
    '    ("CNN Lite", "https://lite.cnn.com/"),\n'
    '    ("Search", "https://lite.duckduckgo.com/lite/"),\n'
    '    ("Example", "https://example.com/"),\n'
    '];\n'
    '/// Start-page chip geometry, shared by the painter and the tap handler.\n'
    'const START_TOP: i64 = 300;\n'
    'const START_PITCH: i64 = 68;\n'
    'const START_H: i64 = 56;',
)

# 2. Remember the last page whenever the engine adopts one.
sub(
    "        self.web_ok = ok;\n"
    '        self.set_status(if ok { "Loaded" } else { "Could not load the page" });',
    "        self.web_ok = ok;\n"
    "        if ok && self.url_len > 0 {\n"
    "            let _ = k::unlink(WEB_LAST);\n"
    "            if let Some(handle) = k::create(WEB_LAST) {\n"
    "                let _ = k::write_file(handle, 0, &self.url[..self.url_len]);\n"
    "                k::close(handle);\n"
    "            }\n"
    "        }\n"
    '        self.set_status(if ok { "Loaded" } else { "Could not load the page" });',
)

# 3. Prefill the address bar from the last page when nothing was handed to us.
sub(
    '        self.set_status("Type an address, then GO");',
    "        // Nothing to open: offer the last page instead of an empty bar.\n"
    "        if let Some((kind, size)) = k::stat(WEB_LAST) {\n"
    "            let size = if kind == 1 { size as usize } else { 0 };\n"
    "            if size > 0 && size < 128 {\n"
    "                let mut buf = [0u8; 128];\n"
    "                if let Some(handle) = k::open(WEB_LAST) {\n"
    "                    let got = k::read_file(handle, 0, &mut buf[..size]);\n"
    "                    k::close(handle);\n"
    "                    if let Ok(text) = core::str::from_utf8(&buf[..got]) {\n"
    "                        let text = text.trim();\n"
    "                        if !text.is_empty() {\n"
    "                            self.set_url(text);\n"
    '                            self.set_status("Tap GO, or pick a site");\n'
    "                            return;\n"
    "                        }\n"
    "                    }\n"
    "                }\n"
    "            }\n"
    "        }\n"
    '        self.set_status("Type an address, then GO");',
)

# 4. Tap handling for the start-page chips, before the page is consulted.
sub(
    "    let rect = browser.content();\n"
    "    let mut target = [0u8; 512];\n"
    "    let mut field = crate::web::NIL;",
    "    if !browser.web_ok && !browser.pending {\n"
    "        if let Some(index) = start_chip_at(point) {\n"
    "            let (_, url) = WEB_START[index];\n"
    "            let mut copy = [0u8; 256];\n"
    "            let n = url.len().min(copy.len());\n"
    "            copy[..n].copy_from_slice(&url.as_bytes()[..n]);\n"
    "            let again = core::str::from_utf8(&copy[..n]).unwrap_or(\"\");\n"
    "            if !again.is_empty() {\n"
    "                browser.load_url(again, true);\n"
    "            }\n"
    "            return;\n"
    "        }\n"
    "    }\n"
    "    let rect = browser.content();\n"
    "    let mut target = [0u8; 512];\n"
    "    let mut field = crate::web::NIL;",
)

# 5. The shared hit test, next to the painting helper.
sub(
    "pub fn browser_touch_down(apps: &mut Apps, point: (i64, i64)) -> bool {",
    "/// Index of the start-page chip under `point`, if any.\n"
    "fn start_chip_at(point: (i64, i64)) -> Option<usize> {\n"
    "    if point.1 < START_TOP || point.0 < 20 || point.0 >= 460 {\n"
    "        return None;\n"
    "    }\n"
    "    let row = (point.1 - START_TOP) / START_PITCH;\n"
    "    if row < 0 || row >= 3 {\n"
    "        return None;\n"
    "    }\n"
    "    let within = (point.1 - START_TOP) % START_PITCH;\n"
    "    if within >= START_H {\n"
    "        return None;\n"
    "    }\n"
    "    let col = if point.0 < 230 { 0 } else { 1 };\n"
    "    let index = (row * 2 + col) as usize;\n"
    "    if index < WEB_START.len() {\n"
    "        Some(index)\n"
    "    } else {\n"
    "        None\n"
    "    }\n"
    "}\n\n"
    "pub fn browser_touch_down(apps: &mut Apps, point: (i64, i64)) -> bool {",
)

# 6. Paint the start page instead of the bare "Nothing loaded" line.
sub(
    '        } else {\n'
    '            screen.text_centered(width / 2, 380, "Nothing loaded", 2, MUTED());\n'
    '            screen.text_centered(width / 2, 412, "Type an address and press GO", 1, 0x0050_505a);\n'
    '        }\n',
    '        } else {\n'
    '            screen.text(24, 236, "Start", 2, TEXT());\n'
    '            screen.text(24, 268, "pick a site, or type an address above", 1, 0x0050_505a);\n'
    '            let mut i = 0;\n'
    '            while i < WEB_START.len() {\n'
    '                let row = (i / 2) as i64;\n'
    '                let col = (i % 2) as i64;\n'
    '                let x = 20 + col * 220;\n'
    '                let y = START_TOP + row * START_PITCH;\n'
    '                screen.round_rect(x, y, 200, START_H, 14, SURFACE_HI());\n'
    '                screen.text_centered(x + 100, y + 16, WEB_START[i].0, 2, TEXT());\n'
    '                i += 1;\n'
    '            }\n'
    '            screen.text(24, 520, "Content loads over the network.", 1, 0x0050_505a);\n'
    '        }\n',
)

with io.open(PATH, "w", encoding="utf-8", newline="") as f:
    f.write(src)
print("start page + last-url applied")