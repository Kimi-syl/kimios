#!/usr/bin/env python3
"""Generate a UI title atlas (.kfont v3) for KimiOS.

The main UI atlas is rasterised at 12 px and the renderer scales it up, so every
title at scale 2-5 is a blown-up bitmap with uneven stems. This atlas rasterises
the same Latin/punctuation set at 24 px so titles can be drawn at (nearly) 1:1.
A `--size 48` run writes the display atlas (`ui48.kfont`) for the lock-screen
and header clocks, with a narrower coverage: the clock needs digits, `:` and the
usual ASCII letters, not the whole Latin-1 range.

Format is identical to `tools/make_cjk_font.py` (KFONT003): the writer below is
kept in sync with it on purpose, because the Rust side borrows the records
straight out of the file.

Usage:
    python tools/make_ui_font.py [--size 24] [--font C:/Windows/Fonts/segoeui.ttf]
"""
import argparse
import os
import struct
import sys

from PIL import ImageFont

MAX_GLYPHS = 9216
ALPHA_CAP = 4 * 1024 * 1024

# Candidates in preference order; a missing file just moves to the next one.
# segoeui has no arrow block, so seguisym (present on every Windows 10/11) is the
# per-glyph fallback that keeps U+2190..U+21FF; msgothic backs up the rest.
FONT_CANDIDATES = [
    "C:/Windows/Fonts/segoeui.ttf",
    "C:/Windows/Fonts/arial.ttf",
    "C:/Windows/Fonts/msgothic.ttc",
]
FALLBACK_CANDIDATES = [
    "C:/Windows/Fonts/seguisym.ttf",
    "C:/Windows/Fonts/msgothic.ttc",
]


def codepoints(size):
    """Coverage the UI prints: Latin, punctuation, arrows, common symbols.

    The display atlas (`--size 48`) only feeds clocks and big numbers, so it
    keeps printable ASCII plus the dash/quote block: every extra glyph costs
    atlas bytes that a 48 px raster can spare least.
    """
    cps = set()
    cps.update(range(0x20, 0x7F))            # ASCII
    if size >= 48:
        cps.update(range(0x2010, 0x2031))    # dashes, quotes, ellipsis, dagger
        return sorted(cps)
    cps.update(range(0xA0, 0x100))           # Latin-1
    cps.update(range(0x2010, 0x2031))        # dashes, quotes, ellipsis, dagger
    cps.update(range(0x2190, 0x2200))        # arrows
    cps.update((0x00B0, 0x00B1, 0x00D7, 0x00F7,
                0x2022, 0x2026, 0x2032, 0x20AC, 0x2264, 0x2265))
    return sorted(cps)


def pick_font(requested):
    """First usable candidate: explicit --font, then the preference list."""
    if requested:
        if not os.path.exists(requested):
            sys.exit(f"font not found: {requested}")
        return requested
    for path in FONT_CANDIDATES:
        if os.path.exists(path):
            return path
    sys.exit("no usable font found (tried " + ", ".join(FONT_CANDIDATES) + ")")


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


def main():
    here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    ap = argparse.ArgumentParser()
    ap.add_argument("--font", default="",
                    help="TTF/TTC path; default tries segoeui, arial, msgothic")
    ap.add_argument("--size", type=int, default=24)
    ap.add_argument("--weight", type=int, help="weight for a single-axis variable face")
    ap.add_argument("--coverage", choices=("auto", "latin", "clock"), default="auto",
                    help="override the default size-dependent character set")
    ap.add_argument("--gamma", type=float, default=1.0,
                    help="alpha curve; 1.0 keeps the native coverage (the atlas "
                         "is drawn near 1:1, nothing to thicken)")
    ap.add_argument("--out", default="",
                    help="output path; default assets/ui<size>.kfont")
    args = ap.parse_args()
    if not args.out:
        args.out = os.path.join(here, "user", "kimi-gui", "assets",
                                f"ui{args.size}.kfont")

    path = pick_font(args.font)
    fonts = [ImageFont.truetype(path, args.size, index=0,
                                layout_engine=ImageFont.Layout.BASIC)]
    if not args.font:
        for fb in FALLBACK_CANDIDATES:
            if os.path.exists(fb) and os.path.abspath(fb) != os.path.abspath(path):
                fonts.append(ImageFont.truetype(fb, args.size, index=0,
                                                layout_engine=ImageFont.Layout.BASIC))
    font = fonts[0]
    if args.weight is not None:
        font.set_variation_by_axes([args.weight])
    ascent, descent = font.getmetrics()
    if not (0 < ascent < 512 and 0 <= descent < 512):
        sys.exit(f"implausible font metrics ascent={ascent} descent={descent}")
    # PIL reports glyph boxes relative to the ascender line; the renderer
    # (draw.rs) treats the draw y as the top of the em box, i.e. baseline-em.
    # Move every glyph up by (ascent - em) so both conventions agree and the
    # 24 px face keeps the same baseline as the old 11 px atlas.
    anchor_shift = ascent - args.size
    cps = codepoints(24 if args.coverage == "latin" else args.size)
    if args.coverage == "clock":
        cps = list(map(ord, "0123456789:"))
    if len(cps) > MAX_GLYPHS:
        sys.exit(f"too many codepoints ({len(cps)} > {MAX_GLYPHS})")

    if args.gamma != 1.0:
        alpha_lut = bytes(
            min(255, int(round(255.0 * (v / 255.0) ** args.gamma)))
            for v in range(256))
    else:
        alpha_lut = None

    # U+E000 is a private-use codepoint no font claims, so its bitmap is the
    # reliable .notdef signature.
    notdef = render(font, chr(0xE000))[1:6]
    notdefs = [render(f, chr(0xE000))[1:6] for f in fonts]

    glyphs, cmap, atlas = [], [], bytearray()
    for cp in cps:
        ch = chr(cp)
        adv, x0, y0, w, h, mask_bytes = render(font, ch)
        missing = w * h == 0 or (x0, y0, w, h, mask_bytes) == notdef
        if missing:
            for fb, fb_nd in zip(fonts[1:], notdefs[1:]):
                adv2, x2, y2, w2, h2, mask2 = render(fb, ch)
                if w2 * h2 != 0 and (x2, y2, w2, h2, mask2) != fb_nd:
                    adv, x0, y0, w, h, mask_bytes = adv2, x2, y2, w2, h2, mask2
                    missing = False
                    break
        # A space has no mask but a real advance; keep it so the renderer's
        # proportional spacing matches the font instead of its em/4 guess.
        if missing and cp in (0x20, 0xA0):
            missing = False
            w = h = 0
            x0 = y0 = 0
            mask_bytes = b""
            adv = int(round(font.getlength(ch)))
        if missing:
            # Leave it out of the cmap so the renderer falls back to the UI
            # atlas (or its visible `?`) instead of drawing a blank box.
            continue
        if alpha_lut is not None:
            mask_bytes = mask_bytes.translate(alpha_lut)
        if h:
            y0 -= anchor_shift
        off = len(atlas)
        atlas.extend(mask_bytes)
        # 16-byte record laid out exactly like Rust's `#[repr(C)] Glyph`: the u32
        # atlas offset must be 4-byte aligned, so two pad bytes follow `h`.
        glyphs.append(struct.pack("<HhhHH2xI", adv, x0, y0, w, h, off))
        cmap.append(struct.pack("<IH2x", cp, len(glyphs) - 1))

    if len(atlas) > ALPHA_CAP:
        sys.exit(f"atlas {len(atlas)} bytes > {ALPHA_CAP}; reduce --size")

    # Descender depth below the em-sized baseline, taken from the glyphs that
    # were actually packed (informational; drawing uses per-glyph y0).
    baseline_desc = 0
    for g in glyphs:
        gy0 = struct.unpack("<h", g[4:6])[0]
        gh = struct.unpack("<H", g[8:10])[0]
        baseline_desc = max(baseline_desc, gy0 + gh - args.size) if gh else baseline_desc

    hdr = struct.pack("<8sHhhhHHHHII", b"KFONT003", args.size, args.size,
                      max(0, baseline_desc), 0,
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
    print(f"font={os.path.basename(path)} glyphs={len(glyphs)} em={args.size} "
          f"ascent={args.size} descent={max(0, baseline_desc)} atlas={len(atlas)}B "
          f"file={total}B -> {args.out}")


if __name__ == "__main__":
    main()
