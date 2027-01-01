#!/usr/bin/env python3
"""Generate a CJK fallback .kfont v3 atlas for KimiOS.

Covers JIS X 0208 level-1 kanji (derived offline by decoding EUC-JP rows 16-47),
GB2312 level-1 hanzi (simplified Chinese, decoded from GB2312 rows 16-55), kana,
Latin-1 + Latin Extended-A, Greek and Cyrillic, CJK punctuation, fullwidth forms
and common typographic symbols, so Japanese Hub model names, Chinese pages and
European accents render instead of coming out blank.

Usage: python tools/make_cjk_font.py [--size 12] [--font C:/Windows/Fonts/msgothic.ttc]
"""
import argparse
import os
import struct
import sys

from PIL import ImageFont

MAX_GLYPHS = 12288
ALPHA_CAP = 4 * 1024 * 1024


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


def gb_level1():
    """GB2312 level-1 hanzi (3755 characters) via GB2312 rows 16-55."""
    out = []
    for hi in range(0xB0, 0xD8):
        for lo in range(0xA1, 0xFF):
            try:
                ch = bytes([hi, lo]).decode("gb2312")
            except Exception:
                continue
            if len(ch) == 1 and ch not in "。" and ord(ch) > 0x2000:
                out.append(ord(ch))
    return out


def big5_level1():
    """Big5 level-1 hanzi (traditional Chinese, HK/TW) via Big5 rows."""
    out = []
    for hi in range(0xA4, 0xC7):
        for lo in list(range(0x40, 0x7F)) + list(range(0xA1, 0xFF)):
            try:
                ch = bytes([hi, lo]).decode("big5")
            except Exception:
                continue
            if len(ch) == 1 and ord(ch) > 0x2000:
                out.append(ord(ch))
    return out


def codepoints():
    cps = set()
    cps.update(range(0x20, 0x7F))            # ASCII
    cps.update(range(0xA0, 0x100))           # Latin-1
    cps.update(range(0x100, 0x180))          # Latin Extended-A (Polish, Czech, ...)
    cps.update(range(0x180, 0x250))          # Latin Extended-B (common subset)
    cps.update(range(0x370, 0x3FF))          # Greek
    cps.update(range(0x400, 0x460))          # Cyrillic
    cps.update(range(0x2010, 0x2031))        # dashes, quotes
    cps.update(range(0x2032, 0x2038))        # primes, reference marks
    cps.update(range(0x2044, 0x2046))        # fraction slash, brackets
    cps.update(range(0x2190, 0x21A0))        # arrows
    cps.update(range(0x2500, 0x2580))        # box drawing
    cps.update(range(0x3000, 0x3040))        # CJK punctuation
    cps.update(range(0x3041, 0x30A0))        # hiragana
    cps.update(range(0x30A1, 0x3100))        # katakana
    cps.update(range(0xFF01, 0xFF61))        # fullwidth forms
    cps.update((0x20AC, 0x2116, 0x2122, 0x2126))  # euro, numero, tm, ohm
    cps.update(jis_level1())
    cps.update(gb_level1())
    cps.update(big5_level1())
    return sorted(cps)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--font", default="C:/Windows/Fonts/msgothic.ttc")
    ap.add_argument("--out", default=os.path.join(
        os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
        "user", "kimi-gui", "assets", "cjk.kfont"))
    ap.add_argument("--size", type=int, default=12)
    ap.add_argument("--fallback", default="C:/Windows/Fonts/msyh.ttc",
                    help="secondary font for hanzi the primary lacks (pass '' to disable)")
    ap.add_argument("--gamma", type=float, default=0.65,
                    help="alpha curve for the rasterised masks; <1 thickens thin "
                         "strokes so a 12px atlas stays legible when the renderer "
                         "upscales it to 22-40px (1.0 disables)")
    args = ap.parse_args()

    if args.gamma != 1.0:
        alpha_lut = bytes(
            min(255, int(round(255.0 * (v / 255.0) ** args.gamma)))
            for v in range(256))
    else:
        alpha_lut = None

    font = ImageFont.truetype(args.font, args.size, index=0,
                              layout_engine=ImageFont.Layout.BASIC)
    ascent, descent = font.getmetrics()
    cps = codepoints()
    if len(cps) > MAX_GLYPHS:
        sys.exit(f"too many codepoints ({len(cps)} > {MAX_GLYPHS})")

    glyphs, cmap, atlas = [], [], bytearray()

    def render(fnt, ch):
        """(adv, x0, y0, w, h, mask_bytes) for one character."""
        adv = int(round(fnt.getlength(ch)))
        try:
            mask, (x0, y0) = fnt.getmask2(ch, mode="L")
            w, h = mask.size
        except Exception:
            x0, y0, x1, y1 = fnt.getbbox(ch)
            w, h = max(0, x1 - x0), max(0, y1 - y0)
            mask = fnt.getmask(ch, mode="L")
        if w * h != len(mask):
            row = (len(mask) + h - 1) // h if h else 0
            data = bytes(mask)
            tight = bytearray()
            for r in range(h):
                tight.extend(data[r * row: r * row + w])
            return adv, x0, y0, w, h, bytes(tight)
        return adv, x0, y0, w, h, bytes(mask)

    # The primary font is Japanese (matches the existing CJK look and covers JIS X
    # 0208 + kana + Latin/Greek/Cyrillic). Simplified-only hanzi such as 拟, 览,
    # 载, 测 are absent from JIS and come back as the .notdef box, so a Chinese
    # font supplies those characters instead. U+E000 is a private-use codepoint
    # no font claims, which makes its bitmap the reliable .notdef signature.
    fallback = None
    fb_notdef = None
    # `render` returns (adv, x0, y0, w, h, mask); compare everything but `adv`.
    if args.fallback and os.path.exists(args.fallback):
        fallback = ImageFont.truetype(args.fallback, args.size, index=0,
                                      layout_engine=ImageFont.Layout.BASIC)
        fb_notdef = render(fallback, chr(0xE000))[1:6]
    notdef = render(font, chr(0xE000))[1:6]

    for cp in cps:
        ch = chr(cp)
        adv, x0, y0, w, h, mask_bytes = render(font, ch)
        missing = w * h == 0 or (x0, y0, w, h, mask_bytes) == notdef
        if missing and fallback is not None:
            adv2, x2, y2, w2, h2, mask2 = render(fallback, ch)
            if w2 * h2 != 0 and (x2, y2, w2, h2, mask2) != fb_notdef:
                adv, x0, y0, w, h, mask_bytes = adv2, x2, y2, w2, h2, mask2
                missing = False
        if missing:
            # Neither font draws it: leave it out of the cmap so the renderer
            # substitutes its visible `?` placeholder instead of a blank box.
            continue
        if alpha_lut is not None:
            mask_bytes = mask_bytes.translate(alpha_lut)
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
