"""Build a self-contained Minerva snapshot whose icon references are inlined.

tools/host/pages/wiki_minerva.htm is the untouched reference page: its icons
point at en.wikipedia.org/load.php and at static SVG assets. This script
writes tools/host/pages/wiki_minerva_icons.htm where every icon url() and every
<img src="*.svg"> becomes a `data:image/svg+xml;utf8,...` URI, so the harness
can mask/background-render icons without network access.

Icons are the real Wikipedia artwork: every referenced SVG (load.php icon
modules and static files such as the wordmark) is downloaded once into
tools/host/kimiroot/static/images/icons and the page keeps a short relative
url() to it. A synthetic glyph is written only when a fetch genuinely fails, so
the harness still exercises the mask pipeline offline.

Run this from WSL (`wsl python3 tools/host/snapshot_icons.py`): the Windows
egress IP is answered with HTTP 429 by Wikimedia, while WSL's is not.
"""
import os
import re
import shutil
import subprocess
import sys
from urllib.parse import quote, urljoin

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(HERE, "pages", "wiki_minerva.htm")
DST = os.path.join(HERE, "pages", "wiki_minerva_icons.htm")
ORIGIN = "https://en.wikipedia.org"
PAGE_BASE = ORIGIN + "/wiki/Virtual_reality"
UA = ("Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 "
      "(KHTML, like Gecko) Chrome/120.0 Mobile Safari/537.36")

GLYPHS = {
    "menu": "<path d='M1 4h18v2H1zM1 9h18v2H1zM1 14h18v2H1z'/>",
    "search": "<circle cx='8.5' cy='8.5' r='5.5' fill='none' stroke='#000' stroke-width='2'/>"
              "<path d='M13 13l5 5' stroke='#000' stroke-width='2'/>",
    "close": "<path d='M3 3l14 14M17 3L3 17' stroke='#000' stroke-width='2'/>",
    "ellipsis": "<circle cx='4' cy='10' r='2'/><circle cx='10' cy='10' r='2'/><circle cx='16' cy='10' r='2'/>",
    "arrow": "<path d='M3 10h13M11 5l5 5-5 5' fill='none' stroke='#000' stroke-width='2'/>",
    "user": "<circle cx='10' cy='6' r='3.5'/><path d='M3 18c0-4 3-6 7-6s7 2 7 6z'/>",
    "wordmark": "<path d='M1 2h118v3H1zM1 8h96v3H1zM1 14h72v3H1z'/>",
    "language": "<circle cx='10' cy='10' r='8' fill='none' stroke='#000' stroke-width='2'/>"
                "<path d='M2 10h16M10 2c-3 3-3 13 0 16M10 2c3 3 3 13 0 16' fill='none' stroke='#000' stroke-width='1.5'/>",
    "watch": "<path d='M10 2l2.4 5 5.6.8-4 4 .9 5.6-4.9-2.6-4.9 2.6.9-5.6-4-4 5.6-.8z'/>",
    "unStar": "<path d='M10 2l2.4 5 5.6.8-4 4 .9 5.6-4.9-2.6-4.9 2.6.9-5.6-4-4 5.6-.8z'/>",
    "share": "<path d='M4 12v6h12v-6M10 3v10M6 7l4-4 4 4' fill='none' stroke='#000' stroke-width='2'/>",
    "edit": "<path d='M3 17l1-4 9-9 3 3-9 9z' fill='none' stroke='#000' stroke-width='2'/>",
    "bookmark": "<path d='M5 2h10v16l-5-4-5 4z'/>",
    "eye": "<path d='M1 10s3-6 9-6 9 6 9 6-3 6-9 6-9-6-9-6z' fill='none' stroke='#000' stroke-width='2'/>"
           "<circle cx='10' cy='10' r='3'/>",
    "speechBubble": "<path d='M2 3h16v10H8l-6 4z'/>",
}
DEFAULT_GLYPH = ("<circle cx='10' cy='10' r='7' fill='none' stroke='#000' "
                 "stroke-width='2.5'/>")


GLYPH_SIZES = {"wordmark": (120, 18)}


def glyph(name):
    body = GLYPHS.get(name, DEFAULT_GLYPH)
    w, h = GLYPH_SIZES.get(name, (20, 20))
    return ("<svg xmlns='http://www.w3.org/2000/svg' width='%d' height='%d' "
            "viewBox='0 0 %d %d' fill='#000'>" % (w, h, w, h) + body + "</svg>")


def data_uri(svg):
    out = []
    for ch in svg:
        if ch == "#":
            out.append("%23")
        elif ch in "<>\" ":
            out.append("%%%02X" % ord(ch))
        elif ch == "'" or ch == "/" or ch in "=:.-&;,":
            out.append(ch)
        elif 32 <= ord(ch) < 127:
            out.append(ch)
        else:
            out.append("%%%02X" % ord(ch))
    return "data:image/svg+xml;utf8," + "".join(out)


GLYPH_DIR = os.path.join(HERE, "kimiroot", "static", "images", "icons")
GLYPH_URL = "static/images/icons"
CURL = shutil.which("curl")
FETCH = {"fetched": 0, "placeholder": 0, "cached": 0}
FAILED = []
_loaded = {}
_written = {}
_fetched = {}


def resolve_url(u):
    """Resolve a page url()/src value against the Wikipedia page base."""
    u = u.strip()
    if u.startswith("//"):
        return "https:" + u
    if u.startswith("/"):
        return ORIGIN + u
    if u.startswith("http://") or u.startswith("https://"):
        return u
    return urljoin(PAGE_BASE, u)


def icon_url(name):
    """Canonical load.php URL for one Minerva icon name."""
    return ("%s/w/load.php?modules=skins.minerva.icons&image=%s"
            "&format=original&lang=en&skin=minerva"
            % (ORIGIN, quote(name, safe="")))


def fetch_svg(url):
    """Download one SVG document. Returns bytes or None.

    curl is used because Wikimedia answers urllib's client fingerprint with
    HTTP 429 even with a browser User-Agent.
    """
    if url in _loaded:
        return _loaded[url]
    data = None
    if CURL:
        r = subprocess.run([CURL, "-sS", "-f", "--max-time", "25",
                            "-A", UA, url], capture_output=True)
        if r.returncode == 0:
            body = r.stdout
            head = body[:512].lstrip()
            if len(body) < 200000 and (b"<svg" in head or head.startswith(b"<svg")):
                data = body
    _loaded[url] = data
    return data


def write_glyph(name, url=None):
    """Write one icon into kimiroot and return a short relative URL for it.

    The real artwork is fetched when `url` (or the canonical load.php URL for
    a bare icon name) resolves; the synthetic glyph is only a fallback so the
    harness keeps working when the network is unavailable.

    Local files are used instead of data: URIs because the engine stores CSS
    declaration values in a 256-byte buffer; a percent-encoded SVG easily
    exceeds that and would be truncated into an undecodable URL.
    """
    safe = re.sub(r"[^A-Za-z0-9_-]", "_", name) or "unknown"
    if safe in _written:
        return GLYPH_URL + "/" + safe + ".svg"
    if not os.path.isdir(GLYPH_DIR):
        os.makedirs(GLYPH_DIR)
    target = os.path.join(GLYPH_DIR, safe + ".svg")
    wanted = resolve_url(url) if url else icon_url(name)
    data = fetch_svg(wanted) if wanted else None
    if data is not None:
        with open(target, "wb") as f:
            f.write(data)
        FETCH["fetched"] += 1
        _fetched[safe] = True
    else:
        FAILED.append(name + " <- " + (wanted or "?"))
        with open(target, "w", encoding="ascii", newline="\n") as f:
            f.write(glyph(name))
        FETCH["placeholder"] += 1
    _written[safe] = True
    return GLYPH_URL + "/" + safe + ".svg"


def name_from_url(u):
    # load.php?modules=...&image=menu&... or .../menu.svg
    m = re.search(r"[?&]image=([A-Za-z0-9_-]+)", u)
    if m:
        return m.group(1)
    base = u.split("?")[0].rstrip("/").split("/")[-1]
    if base.lower().endswith(".svg"):
        base = base[:-4]
    return base


def minify_css(text):
    """Strip comments and collapse whitespace outside quoted strings.

    CSS whitespace and comments are inert, but URL payloads and attribute
    selectors quote text that must stay byte for byte, so the scanner tracks
    quotes and backslash escapes instead of using a plain regex.
    """
    out = []
    i = 0
    n = len(text)
    quote = ""
    while i < n:
        ch = text[i]
        if quote:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(text[i + 1])
                i += 2
                continue
            if ch == quote:
                quote = ""
            i += 1
            continue
        if ch in "'\"":
            quote = ch
            out.append(ch)
            i += 1
            continue
        if ch == "/" and i + 1 < n and text[i + 1] == "*":
            end = text.find("*/", i + 2)
            i = n if end < 0 else end + 2
            continue
        if ch in " \t\r\n":
            out.append(" ")
            while i < n and text[i] in " \t\r\n":
                i += 1
            continue
        out.append(ch)
        i += 1
    squashed = "".join(out)
    for a, b in ((" {", "{"), ("{ ", "{"), (" }", "}"), ("} ", "}"),
                 (" :", ":"), (": ", ":"), (" ;", ";"), ("; ", ";"),
                 (" ,", ","), (", ", ",")):
        squashed = squashed.replace(a, b)
    return squashed.strip()


def strip_metadata(html):
    """Drop MediaWiki/RDFa metadata attributes the renderer never reads.

    `data-mw` alone is 256 KB of JSON on the reference page; typeof/about are
    RDFa annotations. None of them influence the cascade, the layout or the
    image pipeline, and the untouched reference page keeps them.
    """
    before = len(html)
    for name in ("data-mw", "data-mw-footnote-number", "typeof", "about"):
        html = re.sub(r"\s+" + re.escape(name) + r"=\"[^\"]*\"", "", html)
    return html, before - len(html)


def inline_css(html):
    n = 0

    def repl(m):
        nonlocal n
        inner = m.group(1).strip()
        quote = ""
        if inner[:1] in ("'", '"'):
            inner = inner[1:]
        if inner[-1:] in ("'", '"'):
            inner = inner[:-1]
        inner = inner.strip()
        if inner.startswith("data:"):
            return m.group(0)
        n += 1
        return 'url("' + write_glyph(name_from_url(inner), inner) + '")'

    out = re.sub(r"url\(\s*([^)]*?)\s*\)", repl, html)
    return out, n


def inline_imgs(html):
    n = 0
    missing = []

    def repl(m):
        nonlocal n
        quote = m.group(1)
        src = m.group(2)
        if src.startswith("data:"):
            return m.group(0)
        low = src.split("?")[0].lower()
        if not low.endswith(".svg"):
            return m.group(0)
        nm = os.path.basename(low)[:-4] or "image"
        uri = write_glyph(nm, src)
        safe = re.sub(r"[^A-Za-z0-9_-]", "_", nm) or "unknown"
        if safe not in _fetched:
            missing.append(src)
        n += 1
        return "src=" + quote + uri + quote

    out = re.sub(r'src=(["\'])([^"\']+)\1', repl, html)
    return out, n, missing


def rule_blocks(css):
    """Split a stylesheet into top-level rule blocks, keeping their text."""
    blocks = []
    i = 0
    n = len(css)
    while i < n:
        while i < n and css[i] in " \t\r\n":
            i += 1
        if i >= n:
            break
        start = i
        depth = 0
        while i < n:
            c = css[i]
            if c == "{":
                depth += 1
            elif c == "}":
                depth -= 1
                if depth == 0:
                    i += 1
                    break
            elif c == ";" and depth == 0:
                # @import / @charset without a block
                i += 1
                break
            i += 1
        blocks.append(css[start:i].strip())
    return blocks


def class_tokens(text):
    return set(re.findall(r"\.([A-Za-z_][-A-Za-z0-9_]*)", text))


def inline_icon_rules(html):
    """Append the icon rules from the shipped stylesheets with url() inlined.

    The reference page links its sheets from the network; the harness cannot
    fetch them, so any mask-image/background-image url() never resolves.  This
    copies just the icon-bearing rules from tools/host/kimiroot/*.css into one
    <style> block whose url()s are data: glyphs.
    """
    css_dir = os.path.join(HERE, "kimiroot")
    paths = []
    for root, _dirs, files in os.walk(css_dir):
        for name in files:
            if name.endswith(".css"):
                paths.append(os.path.join(root, name))
    present = set(re.findall(r'class="([^"]*)"', html))
    classes = set()
    for c in present:
        classes.update(c.split())
    seen = set()
    picked = []
    nurl = 0
    for p in sorted(paths):
        try:
            with open(p, "r", encoding="utf-8", errors="replace") as f:
                css = f.read()
        except OSError:
            continue
        for blk in rule_blocks(css):
            if not blk or blk in seen:
                continue
            low = blk.lower()
            if "mask-image" not in low and "background-image" not in low:
                continue
            if "url(" not in low:
                continue
            toks = class_tokens(blk)
            if not toks or not (toks & classes):
                continue
            inlined, k = inline_css(blk)
            nurl += k
            seen.add(blk)
            picked.append(inlined)
    if not picked:
        picked = []
    # The shipped sheet only carries a few icon modules; the reference page also
    # uses icons whose rules live in a module we do not have offline.  Give each
    # such `minerva-icon--NAME` class its own synthetic mask rule so the mask
    # path is exercised everywhere instead of falling back to a solid colour.
    covered = set()
    for blk in seen:
        covered.update(class_tokens(blk))
    used = set()
    for c in present:
        for tok in c.split():
            if tok.startswith("minerva-icon--"):
                used.add(tok[len("minerva-icon--"):])
    extra = []
    for nm in sorted(used):
        if "minerva-icon--" + nm in covered:
            continue
        uri = write_glyph(nm)
        extra.append(".minerva-icon--%s{-webkit-mask-image:url(\"%s\");"
                     "mask-image:url(\"%s\")}" % (nm, uri, uri))
    nurl += len(extra)
    picked.extend(extra)
    style = "<style id=\"inlined-icons\">\n" + minify_css("\n".join(picked)) + "\n</style>\n"
    at = html.rfind("</head>")
    if at < 0:
        at = 0
    return html[:at] + style + html[at:], len(picked), nurl


def main():
    if not os.path.isfile(SRC):
        print("missing reference page: " + SRC)
        return 2
    with open(SRC, "r", encoding="utf-8", errors="replace") as f:
        html = f.read()
    html = html.replace("\r\n", "\n")
    html, nmeta = strip_metadata(html)
    html, ncss = inline_css(html)
    html, nimg, missing = inline_imgs(html)
    html, nrules, nruleurl = inline_icon_rules(html)
    # Minify every style block (comments and indentation are inert in CSS).
    nstyles = [0]

    def style_repl(m):
        nstyles[0] += 1
        return m.group(1) + minify_css(m.group(2)) + m.group(3)

    html = re.sub(r"(<style[^>]*>)(.*?)(</style>)", style_repl, html, flags=re.S)
    with open(DST, "w", encoding="utf-8", newline="\n") as f:
        f.write(html)
    left = len(re.findall(r"url\(\s*['\"]?(?:https?:)?//", html))
    print("wrote %s" % DST)
    print("css url() inlined: %d" % ncss)
    print("icon rules inlined: %d (%d url() glyphs)" % (nrules, nruleurl))
    print("img src svg inlined: %d (%d substituted synthetically)"
          % (nimg, len(missing)))
    for m in missing[:5]:
        print("  missing asset: " + m)
    print("icon files: fetched=%d placeholder=%d"
          % (FETCH["fetched"], FETCH["placeholder"]))
    for m in FAILED[:8]:
        print("  placeholder for: " + m)
    print("style blocks minified: %d" % nstyles[0])
    print("metadata bytes stripped: %d" % nmeta)
    print("remaining remote svg url(): %d" % left)
    print("size: %d bytes" % len(html.encode("utf-8")))
    return 0


if __name__ == "__main__":
    sys.exit(main())