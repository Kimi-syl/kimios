#!/usr/bin/env python3
"""CSS coverage audit for the KimiOS browser.

Extracts the property names, functions and at-rules that appear inside the
inlined <style> blocks of a page, then compares the property names against the
names `prop_for_name()` in user/kimi-gui/src/web/css.rs accepts.

Usage:
    python tools/dev/css_props.py [page ...]

Defaults to tools/host/pages/wiki_minerva.htm and tools/host/pages/hn.html.
"""

import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
CSS_RS = os.path.join(ROOT, "user", "kimi-gui", "src", "web", "css.rs")
DEFAULT_PAGES = [
    os.path.join(ROOT, "tools", "host", "pages", "wiki_minerva.htm"),
    os.path.join(ROOT, "tools", "host", "pages", "hn.html"),
]

STYLE_RE = re.compile(rb"<style[^>]*>(.*?)</style>", re.S | re.I)
COMMENT_RE = re.compile(rb"/\*.*?\*/", re.S)
# A property declaration always follows the start of a block or a previous
# declaration, so anchor on `{` or `;` to skip selectors and `:not(...)` args.
DECL_VALUE_RE = re.compile(
    rb"(?<=[{;])[ \t\r\n]*(--[A-Za-z0-9_-]+|[A-Za-z-]+)[ \t\r\n]*:([^;{}]*)")
FUNC_RE = re.compile(rb"([A-Za-z-]+)\s*\(")
AT_RE = re.compile(rb"@([A-Za-z-]+)")
INLINE_STYLE_RE = re.compile(rb'style="([^"]*)"', re.I)


def accepted():
    """Property names that prop_for_name() recognises.

    Two sources: the `eq_ignore_ascii_case(b"...")` chain, and the bare
    `b"..."` entries of the `ignored_prop` table (accepted, deliberately
    dropped by the engine).
    """
    src = open(CSS_RS, "rb").read()
    names = set(m.decode("ascii").lower()
                for m in re.findall(rb'eq_ignore_ascii_case\(b"([A-Za-z-]+)"\)', src))
    start = src.find(b"fn ignored_prop")
    if start >= 0:
        end = src.find(b"\n}\n", start)
        body = src[start:end if end > 0 else len(src)]
        names.update(m.decode("ascii").lower()
                     for m in re.findall(rb'b"([A-Za-z-]+)"', body))
    return names


def bump(table, name):
    table[name] = table.get(name, 0) + 1


def scan(path):
    data = open(path, "rb").read()
    props, funcs, ats = {}, {}, {}
    blocks = STYLE_RE.findall(data)
    for block in blocks:
        block = COMMENT_RE.sub(b" ", block)
        for m in DECL_VALUE_RE.finditer(block):
            name = m.group(1).decode("ascii", "replace").strip().lower()
            value = m.group(2)
            if not name:
                continue
            bump(props, name)
            for f in FUNC_RE.finditer(value):
                bump(funcs, f.group(1).decode("ascii", "replace").lower())
        for m in AT_RE.finditer(block):
            bump(ats, "@" + m.group(1).decode("ascii", "replace").lower())
    # Inline style attributes count too; they are parsed by the cascade.
    for m in INLINE_STYLE_RE.finditer(data):
        body = m.group(1)
        for part in re.split(rb";", body):
            km = re.match(rb"[ \t\r\n]*(--[A-Za-z0-9_-]+|[A-Za-z-]+)[ \t\r\n]*:([^;{}]*)", part)
            if not km:
                continue
            bump(props, km.group(1).decode("ascii", "replace").strip().lower())
            for f in FUNC_RE.finditer(km.group(2)):
                bump(funcs, f.group(1).decode("ascii", "replace").lower())
    return props, funcs, ats, len(blocks)


def main():
    pages = sys.argv[1:] or DEFAULT_PAGES
    known = accepted()
    print("prop_for_name accepts %d names" % len(known))
    for page in pages:
        if not os.path.exists(page):
            print("missing page:", page)
            continue
        props, funcs, ats, nblocks = scan(page)
        print("\n=== %s: %d style blocks, %d distinct namesakes" %
              (os.path.basename(page), nblocks, len(props)))
        missing = sorted(((c, n) for n, c in props.items() if n not in known),
                         reverse=True)
        total = sum(props.values())
        miss_total = sum(c for c, _ in missing)
        print("declarations=%d, unknown=%d (%.1f%%), distinct unknown=%d" %
              (total, miss_total, 100.0 * miss_total / max(1, total), len(missing)))
        print("top 25 unknown properties:")
        for count, name in missing[:60]:
            print("  %5d  %s" % (count, name))
        print("functions:")
        for name, count in sorted(funcs.items(), key=lambda kv: -kv[1])[:15]:
            print("  %5d  %s()" % (count, name))
        print("at-rules:")
        for name, count in sorted(ats.items(), key=lambda kv: -kv[1]):
            print("  %5d  %s" % (count, name))


if __name__ == "__main__":
    main()
