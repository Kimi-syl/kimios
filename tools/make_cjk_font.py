#!/usr/bin/env python3
"""Generate a CJK fallback .kfont v3 atlas for KimiOS.

Covers JIS X 0208 level-1 kanji (derived offline by decoding EUC-JP rows 16-47),
hiragana, katakana, CJK punctuation, fullwidth forms and Latin-1, so Japanese
VRoid Hub model names render instead of coming out blank.

Usage: python tools/make_cjk_font.py [--size 12] [--font C:/Windows/Fonts/msgothic.ttc]
"""
import argparse
import os
import struct
import sys

from PIL import ImageFont

MAX_GLYPHS = 4096
ALPHA_CAP = 640 * 1024


def jis_level1():
    """JIS X 0208 level-1 kanji via EUC-JP rows 16-47."""
    out = []
    for hi in range(0xB0, 0xD0):
        for lo in range(0xA1, 0xFF):
            try:
                ch = bytes([hi, lo]).decode("euc_jp")
            except Exception:
                continue
            if len(ch) == 1:
                out.append(ord(ch))
    return out


def codepoints():
    cps = set()
    cps.update(range(0x20, 0x7F))            # ASCII
    cps.update(range(0xA0, 0x100))           # Latin-1
    cps.update(range(0x2010, 0x2031))        # dashes, quotes
    cps.update(range(0x2190, 0x21A0))        # arrows
    cps.update(range(0x2500, 0x2580))        # box drawing
    cps.update(range(0x3000, 0x3040))        # CJK punctuation
    cps.update(range(0x3041, 0x30A0))        # hiragana
    cps.update(range(0x30A1, 0x3100))        # katakana
    cps.update(range(0xFF01, 0xFF61))        # fullwidth forms
    cps.update(jis_level1())
    return sorted(cps)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--font", default="C:/Windows/Fonts/msgothic.ttc")
    ap.add_argument("--out", default=os.path.join(
        os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
        "user", "kimi-gui", "assets", "cjk.kfont"))
    ap.add_argument("--size", type=int, default=12)
    args = ap.parse_args()

    font = ImageFont.truetype(args.font, args.size, index=0,
                              layout_engine=ImageFont.Layout.BASIC)
    ascent, descent = font.getmetrics()
    cps = codepoints()
    if len(cps) > MAX_GLYPHS:
        sys.exit(f"too many codepoints ({len(cps)} > {MAX_GLYPHS})")

    glyphs, cmap, atlas = [], [], bytearray()
    for cp in cps:
        ch = chr(cp)
        adv = int(round(font.getlength(ch)))
        try:
            mask, (x0, y0) = font.getmask2(ch, mode="L")
            w, h = mask.size
        except Exception:
            x0, y0, x1, y1 = font.getbbox(ch)
            w, h = max(0, x1 - x0), max(0, y1 - y0)
            mask = font.getmask(ch, mode="L")
        if w * h != len(mask):
            row = (len(mask) + h - 1) // h if h else 0
            data = bytes(mask)
            tight = bytearray()
            for r in range(h):
                tight.extend(data[r * row: r * row + w])
            mask_bytes = bytes(tight)
        else:
            mask_bytes = bytes(mask)
        off = len(atlas)
        atlas.extend(mask_bytes)
        # 16-byte record laid out exactly like Rust's `#[repr(C)] Glyph`: the u32
        # atlas offset must be 4-byte aligned, so two pad bytes follow `h`.
        glyphs.append(struct.pack("<HhhHH2xI", adv, x0, y0, w, h, off))
        cmap.append(struct.pack("<IH2x", cp, len(glyphs) - 1))

    if len(atlas) > ALPHA_CAP:
        sys.exit(f"atlas {len(atlas)} bytes > {ALPHA_CAP}; reduce --size")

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
