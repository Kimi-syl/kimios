#!/usr/bin/env python3
"""Generate a Latin .kfont v3 atlas from a system TrueType face.

The browser renders page text in the UI's serif bitmap font today, which is why
a site that asks for Verdana or a monospace code block still comes out as a
Times clone. This emits one atlas per family so the painter can switch:

    python tools/make_latin_font.py --font C:/Windows/Fonts/arial.ttf \
        --out user/kimi-gui/assets/sans.kfont
    python tools/make_latin_font.py --font C:/Windows/Fonts/consola.ttf \
        --out user/kimi-gui/assets/mono.kfont

The file format is the KFONT003 layout written by ``make_cjk_font.py``: a
32-byte header, 16-byte glyph records, 8-byte cmap entries, then the atlas.
"""
import argparse
import os
import struct
import sys

from PIL import ImageFont

ALPHA_CAP = 1024 * 1024


# Characters that have an advance but no ink. They must still get a glyph
# record: the painter treats "no glyph" as "fall back to the CJK atlas" and then
# to a visible `?`, so a dropped space renders every word as "a?word?like?this".
BLANK = {0x20, 0xA0, 0x2002, 0x2003, 0x2009, 0x200A}


def codepoints():
    cps = set()
    cps.update(range(0x20, 0x7F))        # ASCII
    cps.update(range(0xA0, 0x100))       # Latin-1
    cps.update(range(0x100, 0x180))      # Latin Extended-A
    cps.update(range(0x2010, 0x2031))    # dashes and quotes
    cps.update(range(0x2032, 0x2038))    # primes
    cps.update((0x20AC, 0x2122, 0x00A9, 0x00AE, 0x2190, 0x2192, 0x2191, 0x2193))
    cps.update(range(0x3000, 0x3004))    # CJK space and punctuation
    cps.update((0x00B7, 0x2022, 0x2026, 0x00D7, 0x00F7, 0x2264, 0x2265, 0x2260))
    return sorted(cps)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--font", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--size", type=int, default=12)
    ap.add_argument("--index", type=int, default=0)
    args = ap.parse_args()

    font = ImageFont.truetype(args.font, args.size, index=args.index,
                              layout_engine=ImageFont.Layout.BASIC)
    ascent, descent = font.getmetrics()

    def render(ch):
        adv = int(round(font.getlength(ch)))
        l, t, r, b = font.getbbox(ch)
        w, h = max(0, r - l), max(0, b - t)
        if w == 0 or h == 0:
            return adv, 0, 0, 0, 0, b""
        mask = font.getmask(ch, mode="L")
        return adv, l, t, w, h, bytes(mask)

    notdef = render(chr(0xE000))[1:6]

    atlas = bytearray()
    glyphs = []
    cmap = []
    for cp in codepoints():
        adv, x0, y0, w, h, mask_bytes = render(chr(cp))
        if cp in BLANK:
            w, h, x0, y0, mask_bytes = 0, 0, 0, 0, b""
        elif w * h == 0 or (x0, y0, w, h, mask_bytes) == notdef:
            continue
        off = len(atlas)
        atlas.extend(mask_bytes)
        glyphs.append(struct.pack("<HhhHH2xI", adv, x0, y0, w, h, off))
        cmap.append(struct.pack("<IH2x", cp, len(glyphs) - 1))

    if len(atlas) > ALPHA_CAP:
        sys.exit(f"atlas {len(atlas)} bytes > {ALPHA_CAP}")

    hdr = struct.pack("<8sHhhhHHHHII", b"KFONT003", args.size, ascent, descent, 0,
                      len(glyphs), len(cmap), 0, 0, len(atlas), 0)
    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    with open(args.out, "wb") as f:
        f.write(hdr)
        for g in glyphs:
            f.write(g)
        for c in cmap:
            f.write(c)
        f.write(atlas)
    total = 32 + len(glyphs) * 16 + len(cmap) * 8 + len(atlas)
    print(f"glyphs={len(glyphs)} em={args.size} ascent={ascent} descent={descent} "
          f"atlas={len(atlas)}B file={total}B -> {args.out}")


if __name__ == "__main__":
    main()