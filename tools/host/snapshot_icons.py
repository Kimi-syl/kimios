"""Build a self-contained Minerva snapshot whose icon references are inlined.

tools/host/pages/wiki_minerva.htm is the untouched reference page: its icons
point at en.wikipedia.org/load.php and at static SVG assets. This script
writes tools/host/pages/wiki_minerva_icons.htm where every icon url() and every
<img src="*.svg"> becomes a `data:image/svg+xml;utf8,...` URI, so the harness
can mask/background-render icons without network access.

Icons are generated glyphs chosen from the `image=` query parameter (or the
file name), not the real Wikipedia artwork: the point is exercising the mask
pipeline, not pixel-exact brand assets.
"""
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(HERE, "pages", "wiki_minerva.htm")
DST = os.path.join(HERE, "pages", "wiki_minerva_icons.htm")

GLYPHS = {
    "menu": "<path d='M1 4h18v2H1zM1 9h18v2H1zM1 14h18v2H1z'/>",
    "search": "<circle cx='8.5' cy='8.5' r='5.5' fill='none' stroke='#000' stroke-width='2'/>"
              "<path d='M13 13l5 5' stroke='#000' stroke-width='2'/>",
    "close": "<path d='M3 3l14 14M17 3L3 17' stroke='#000' stroke-width='2'/>",
    "ellipsis": "<circle cx='4' cy='10' r='2'/><circle cx='10' cy='10' r='2'/><circle cx='16' cy='10' r='2'/>",
    "arrow": "<path d='M3 10h13M11 5l5 5-5 5' fill='none' stroke='#000' stroke-width='2'/>",
    "user": "<circle cx='10' cy='6' r='3.5'/><path d='M3 18c0-4 3-6 7-6s7 2 7 6z'/>",
    "wordmark": "<path d='M1 2h118v3H1zM1 8h96v3H1zM1 14h72v3H1z'/>",
}
DEFAULT_GLYPH = "<rect x='3' y='3' width='14' height='14' rx='2'/>"


def glyph(name):
    body = GLYPHS.get(name, DEFAULT_GLYPH)
    return ("<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20' "
            "viewBox='0 0 20 20' fill='#000'>" + body + "</svg>")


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


def name_from_url(u):
    # load.php?modules=...&image=menu&... or .../menu.svg
    m = re.search(r"[?&]image=([A-Za-z0-9_-]+)", u)
    if m:
        return m.group(1)
    base = u.split("?")[0].rstrip("/").split("/")[-1]
    if base.lower().endswith(".svg"):
        base = base[:-4]
    return base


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
        svg = glyph(name_from_url(inner))
        n += 1
        return 'url("' + data_uri(svg) + '")'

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
        local = os.path.join(HERE, "kimiroot", src.lstrip("/").replace("/", os.sep))
        if os.path.isfile(local):
            with open(local, "rb") as f:
                svg = f.read().decode("ascii", "replace")
            nm = os.path.basename(low)[:-4]
        else:
            nm = "wordmark" if "wordmark" in low else name_from_url(src)
            svg = glyph(nm)
            missing.append(src)
        n += 1
        return "src=" + quote + data_uri(svg) + quote

    out = re.sub(r'src=(["\'])([^"\']+)\1', repl, html)
    return out, n, missing


def main():
    if not os.path.isfile(SRC):
        print("missing reference page: " + SRC)
        return 2
    with open(SRC, "r", encoding="utf-8", errors="replace") as f:
        html = f.read()
    html, ncss = inline_css(html)
    html, nimg, missing = inline_imgs(html)
    with open(DST, "w", encoding="utf-8", newline="\n") as f:
        f.write(html)
    left = len(re.findall(r"url\(\s*['\"]?(?:https?:)?[^)]*?\.svg", html))
    print("wrote %s" % DST)
    print("css url() inlined: %d" % ncss)
    print("img src svg inlined: %d (%d substituted synthetically)"
          % (nimg, len(missing)))
    for m in missing[:5]:
        print("  missing asset: " + m)
    print("remaining remote svg url(): %d" % left)
    return 0


if __name__ == "__main__":
    sys.exit(main())