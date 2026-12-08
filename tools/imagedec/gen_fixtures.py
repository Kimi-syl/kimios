#!/usr/bin/env python3
"""Generate image-decoder fixtures and src/expected.rs.

Run from tools/imagedec:  python gen_fixtures.py

Writes:
  fixtures/<name>          test images (PNG/GIF/JPEG/BMP)
  fixtures/<name>.rgba     exact expected RGBA bytes (used for tolerance checks)
  src/expected.rs          hard-coded width/height/checksum table

The expected pixels come from the lossless encoder side (our own arrays) or
from Pillow's decode, and are cross-checked with Pillow wherever the format
allows a second opinion.
"""

import io
import os
import struct
import sys
import zlib

from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
FIX = os.path.join(HERE, "fixtures")
SRC = os.path.join(HERE, "src")
REPO = r"C:\Users\Siu\Documents\kimios"
WALL = r"C:\Windows\Web\Wallpaper"

FNV_OFFSET = 1469598103934665603
FNV_PRIME = 1099511628211
MASK64 = (1 << 64) - 1


def fnv(rgba):
    h = FNV_OFFSET
    for i in range(0, len(rgba), 4):
        px = (rgba[i] << 24) | (rgba[i + 1] << 16) | (rgba[i + 2] << 8) | rgba[i + 3]
        h = ((h ^ px) * FNV_PRIME) & MASK64
    return h


def px_sum(rgba):
    s = 0
    for i in range(0, len(rgba), 4):
        s += (rgba[i] << 24) | (rgba[i + 1] << 16) | (rgba[i + 2] << 8) | rgba[i + 3]
    return s


def checker_pattern(w, h):
    out = bytearray()
    for y in range(h):
        for x in range(w):
            r = (x * 8) & 0xFF
            g = (y * 11) & 0xFF
            b = ((x // 3 + y // 5) * 23) & 0xFF
            a = (x * 13 + y * 7) & 0xFF
            out += bytes((r, g, b, a))
    return bytes(out)


# ---------------------------------------------------------------------------
# PNG writer
# ---------------------------------------------------------------------------

def png_chunk(typ, data):
    return (struct.pack(">I", len(data)) + typ + data +
            struct.pack(">I", zlib.crc32(typ + data) & 0xFFFFFFFF))


def zlib_stream(raw, level=9, strategy=None):
    if strategy is None:
        return zlib.compress(raw, level)
    co = zlib.compressobj(level, zlib.DEFLATED, 15, 8, strategy)
    return co.compress(raw) + co.flush()


def png_bytes(w, h, depth, ctype, raw, plte=None, trns=None, interlace=False,
              level=9, strategy=None):
    out = bytearray(b"\x89PNG\r\n\x1a\n")
    out += png_chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, ctype, 0, 0,
                                         1 if interlace else 0))
    if plte is not None:
        out += png_chunk(b"PLTE", plte)
    if trns is not None:
        out += png_chunk(b"tRNS", trns)
    out += png_chunk(b"IDAT", zlib_stream(raw, level, strategy))
    out += png_chunk(b"IEND", b"")
    return bytes(out)


def pack_samples_row(samples, depth):
    """Pack integer samples (all < 2**depth) into a PNG scanline body."""
    if depth == 8:
        return bytes(samples)
    if depth == 16:
        out = bytearray()
        for s in samples:
            out += struct.pack(">H", s)
        return bytes(out)
    out = bytearray()
    acc = 0
    n = 0
    for s in samples:
        acc = (acc << depth) | (s & ((1 << depth) - 1))
        n += depth
        if n == 8:
            out.append(acc & 0xFF)
            acc = 0
            n = 0
    if n:
        out.append((acc << (8 - n)) & 0xFF)
    return bytes(out)


def raw_rows(w, h, channels, depth, pixel_samples):
    out = bytearray()
    for y in range(h):
        samples = []
        for x in range(w):
            samples.extend(pixel_samples(x, y))
        out.append(0)
        out += pack_samples_row(samples, depth)
    return bytes(out)


def paeth(a, b, c):
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def filter_cycle_rows(rows, bpp):
    """Apply PNG filter types 0,1,2,3,4 round-robin to unfiltered row bytes."""
    out = bytearray()
    prev = bytes(len(rows[0]))
    for i, raw in enumerate(rows):
        ft = i % 5
        out.append(ft)
        for j in range(len(raw)):
            left = raw[j - bpp] if j >= bpp else 0
            up = prev[j]
            ul = prev[j - bpp] if j >= bpp else 0
            if ft == 0:
                v = raw[j]
            elif ft == 1:
                v = (raw[j] - left) & 0xFF
            elif ft == 2:
                v = (raw[j] - up) & 0xFF
            elif ft == 3:
                v = (raw[j] - ((left + up) >> 1)) & 0xFF
            else:
                v = (raw[j] - paeth(left, up, ul)) & 0xFF
            out.append(v)
        prev = raw
    return bytes(out)


ADAM7 = ((0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4),
         (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2))


def adam7_raw(w, h, pixel_bytes):
    out = bytearray()
    for (x0, y0, dx, dy) in ADAM7:
        pw = (w - x0 + dx - 1) // dx if w > x0 else 0
        ph = (h - y0 + dy - 1) // dy if h > y0 else 0
        for py in range(ph):
            out.append(0)
            y = y0 + py * dy
            for pxx in range(pw):
                x = x0 + pxx * dx
                out += pixel_bytes(x, y)
    return bytes(out)


def write(name, data):
    with open(os.path.join(FIX, name), "wb") as f:
        f.write(data)


def write_rgba(name, rgba):
    with open(os.path.join(FIX, name + ".rgba"), "wb") as f:
        f.write(rgba)


# ---------------------------------------------------------------------------
# GIF writer (own LZW encoder so we can control interlace and exact bytes)
# ---------------------------------------------------------------------------

class BitWriter:
    def __init__(self):
        self.buf = 0
        self.n = 0
        self.out = bytearray()

    def write(self, code, bits):
        self.buf |= (code & ((1 << bits) - 1)) << self.n
        self.n += bits
        while self.n >= 8:
            self.out.append(self.buf & 0xFF)
            self.buf >>= 8
            self.n -= 8

    def finish(self):
        if self.n > 0:
            self.out.append(self.buf & 0xFF)
            self.buf = 0
            self.n = 0
        return bytes(self.out)


def lzw_encode(indices, min_code_size):
    clear = 1 << min_code_size
    end = clear + 1
    bw = BitWriter()
    code_size = min_code_size + 1
    table = {bytes([i]): i for i in range(clear)}
    next_code = clear + 2
    bw.write(clear, code_size)
    w = b""
    for k in indices:
        wk = w + bytes([k])
        if wk in table:
            w = wk
            continue
        bw.write(table[w], code_size)
        if next_code < 4096:
            table[wk] = next_code
            next_code += 1
            if next_code > (1 << code_size) and code_size < 12:
                code_size += 1
        else:
            bw.write(clear, code_size)
            table = {bytes([i]): i for i in range(clear)}
            next_code = clear + 2
            code_size = min_code_size + 1
        w = bytes([k])
    if w:
        bw.write(table[w], code_size)
    bw.write(end, code_size)
    return bw.finish()


def gif_blocks(data):
    out = bytearray()
    for i in range(0, len(data), 255):
        chunk = data[i:i + 255]
        out.append(len(chunk))
        out += chunk
    out.append(0)
    return bytes(out)


def gif_bytes(w, h, palette, indices, interlace=False, transparent=None):
    assert len(palette) in (2, 4, 8, 16, 32, 64, 128, 256)
    n = len(palette)
    size_field = n.bit_length() - 2
    gct = bytes(c for rgb in palette for c in rgb)
    out = bytearray(b"GIF89a")
    out += struct.pack("<HHBBB", w, h, 0x80 | 0x70 | size_field, 0, 0)
    out += gct
    if transparent is not None:
        out += b"\x21\xf9\x04" + struct.pack("<BHB", 0x01, 0, transparent) + b"\x00"
    out += b"\x2c" + struct.pack("<HHHH", 0, 0, w, h)
    out += bytes([0x40 if interlace else 0x00])
    min_code = max(2, (n - 1).bit_length())
    out.append(min_code)
    rows = list(range(h))
    if interlace:
        rows = []
        for start, step in ((0, 8), (4, 8), (2, 4), (1, 2)):
            rows.extend(range(start, h, step))
    stream = bytearray()
    for y in rows:
        stream += bytes(indices[y])
    out += gif_blocks(lzw_encode(stream, min_code))
    out += b"\x3b"
    return bytes(out)


# ---------------------------------------------------------------------------
# BMP writer
# ---------------------------------------------------------------------------

def bmp24(w, h, pixels):
    stride = (w * 3 + 3) & ~3
    body = bytearray()
    for y in range(h - 1, -1, -1):
        row = bytearray()
        for x in range(w):
            r, g, b = pixels[y][x]
            row += bytes((b, g, r))
        row += b"\x00" * (stride - len(row))
        body += row
    off = 54
    fh = b"BM" + struct.pack("<IHHI", off + len(body), 0, 0, off)
    ih = struct.pack("<IiiHHIIiiII", 40, w, h, 1, 24, 0, len(body), 2835, 2835, 0, 0)
    return fh + ih + bytes(body)


def bmp32(w, h, pixels, top_down=True, force_zero_alpha=False):
    stride = (w * 4 + 3) & ~3
    body = bytearray()
    order = range(h) if top_down else range(h - 1, -1, -1)
    for y in order:
        row = bytearray()
        for x in range(w):
            r, g, b, a = pixels[y][x]
            if force_zero_alpha:
                a = 0
            row += bytes((b, g, r, a))
        body += row
    off = 54
    fh = b"BM" + struct.pack("<IHHI", off + len(body), 0, 0, off)
    hh = -h if top_down else h
    ih = struct.pack("<IiiHHIIiiII", 40, w, hh, 1, 32, 0, len(body), 2835, 2835, 0, 0)
    return fh + ih + bytes(body)


# ---------------------------------------------------------------------------
# Fixture builders
# ---------------------------------------------------------------------------

def build_pillow(name, fmt, size, mode, make, save_kw=None, expected=None):
    im = make(size, mode)
    buf = io.BytesIO()
    im.save(buf, format=fmt, **(save_kw or {}))
    data = buf.getvalue()
    write(name, data)
    if expected == "PILLOW":
        im2 = Image.open(io.BytesIO(data))
        if im2.mode != "RGBA":
            im2 = im2.convert("RGBA")
        expected = im2.tobytes()
    write_rgba(name, expected)
    return name, size[0], size[1], expected


PROG_TOL = {
    "progressive.jpg": 16,
    "prog420_odd.jpg": 72,
    "prog422_odd.jpg": 48,
    "prog2048.jpg": 16,
    "prog1024x576.jpg": 48,
    "progressive_live.jpg": 16,
}

# `image.rs` keeps every coefficient while the frame's blocks fit this arena
# (any 4:4:4 frame up to 1024x1024, and larger subsampled frames); larger
# frames keep only the DC of each block, which paints an 8x8 block mean.
PROG_FULL_BLOCKS = 49152


def prog_scale_div(w, h):
    """`image.rs::scale_div` with the `MAX_IMG_PX / 8` reduced-decode cap."""
    cap = (4 * 1024 * 1024) // 8
    d = 1
    while (w // d) * (h // d) > cap and d < 8:
        d *= 2
    return d, w // d, h // d


def jpeg_sampling(path):
    """Component sampling factors from the SOF marker of a JPEG file."""
    data = open(path, "rb").read()
    p = 2
    while p + 4 <= len(data):
        if data[p] != 0xFF:
            p += 1
            continue
        m = data[p + 1]
        if m in (0xD8, 0xD9) or 0xD0 <= m <= 0xD7:
            p += 2
            continue
        ln = (data[p + 2] << 8) | data[p + 3]
        if m in (0xC0, 0xC1, 0xC2):
            seg = data[p + 4:p + 2 + ln]
            w = (seg[3] << 8) | seg[4]
            h = (seg[1] << 8) | seg[2]
            comps = [(seg[7 + i * 3] >> 4, seg[7 + i * 3] & 15) for i in range(seg[5])]
            hmax = max(c[0] for c in comps)
            vmax = max(c[1] for c in comps)
            total = 0
            for (ch, cv) in comps:
                cw = (w * ch + hmax - 1) // hmax
                chh = (h * cv + vmax - 1) // vmax
                total += ((cw + 7) // 8) * ((chh + 7) // 8)
            return total
        p += 2 + ln
    raise SystemExit("no SOF marker in %s" % path)


def prog_point_ref(im, d):
    """Pixel (x * d, y * d) of the full decode: the frame kept every block."""
    rgba = im.convert("RGB")
    w, h = rgba.size
    raw = rgba.tobytes()
    sw, sh = w // d, h // d
    out = bytearray()
    for y in range(sh):
        row = y * d * w * 3
        for x in range(sw):
            o = row + x * d * 3
            out += bytes((raw[o], raw[o + 1], raw[o + 2], 255))
    return bytes(out)


def prog_block_mean(im, d):
    """Reduced reference for a DC-only frame.

    Only the DC coefficient of each block is kept, so an 8x8 block paints flat
    and a reduced pixel is that block's mean.  Output pixel (x, y) of a decode
    reduced by `d` comes from the block at ((x * d) // 8 * 8, (y * d) // 8 * 8).
    """
    rgb = im.convert("RGB")
    sw, sh = rgb.width // d, rgb.height // d
    raw = rgb.tobytes()
    stride = rgb.width * 3
    out = bytearray()
    for y in range(sh):
        y0 = ((y * d) // 8) * 8
        yend = min(y0 + 8, rgb.height)
        for x in range(sw):
            x0 = ((x * d) // 8) * 8
            xend = min(x0 + 8, rgb.width)
            tr = tg = tb = n = 0
            for yy in range(y0, yend):
                base = yy * stride
                for xx in range(x0, xend):
                    o = base + xx * 3
                    tr += raw[o]
                    tg += raw[o + 1]
                    tb += raw[o + 2]
                    n += 1
            out += bytes((tr // n, tg // n, tb // n, 255))
    return bytes(out)


def prog_cases(tolerant):
    """Progressive (SOF2) fixtures and their references.

    4:2:0 and 4:2:2 with odd dimensions exercise partial blocks and the
    subsampled grids; the three large frames exercise the reduced decode (a
    1024x576 frame must land at 512x288).  A frame whose blocks fit the
    coefficient arena keeps every coefficient and reduces to a point sample;
    one that does not keeps only DC and reduces to a block mean.
    """

    def mk_blocks(size, mode):
        # 8-pixel squares on a diagonal gradient: every block owns its own DC.
        w, h = size
        im = Image.new("RGB", size)
        im.putdata([(((x // 8) * 37 + 40) & 0xFF,
                     ((y // 8) * 53 + 30) & 0xFF,
                     ((x * 233) // max(w - 1, 1) + (y * 197) // max(h - 1, 1)) // 2)
                    for y in range(h) for x in range(w)])
        return im

    for (name, size, q, sub) in (("prog420_odd.jpg", (61, 47), 85, 2),
                                 ("prog422_odd.jpg", (61, 47), 88, 1)):
        buf = io.BytesIO()
        mk_blocks(size, "RGB").save(buf, format="JPEG", quality=q,
                                    subsampling=sub, progressive=True)
        write(name, buf.getvalue())

    live = os.path.join(FIX, "progressive_live.jpg")
    if os.path.exists(live):
        photo = Image.open(live).convert("RGB").resize((1024, 576), Image.LANCZOS)
        buf = io.BytesIO()
        photo.save(buf, format="JPEG", quality=85, subsampling=2, progressive=True)
        write("prog1024x576.jpg", buf.getvalue())
    else:
        print("  progressive_live.jpg missing, skipped the 1024x576 case")

    # Too many blocks for the coefficient arena (101376), so this one keeps only
    # the DC of each block and reduces to a 512x264 block mean.  Flat 8x8
    # squares make each block mean its own colour and keep the file small; 4:4:4
    # keeps one chroma block per square, so replication does not smear them.
    small = Image.new("RGB", (2048 // 8, 1056 // 8))
    small.putdata([(((x * 37) + 40) & 0xFF, ((y * 53) + 30) & 0xFF,
                    ((x * 233) // 255 + (y * 197) // 131) // 2)
                   for y in range(1056 // 8) for x in range(2048 // 8)])
    buf = io.BytesIO()
    small.resize((2048, 1056), Image.NEAREST).save(
        buf, format="JPEG", quality=80, subsampling=0, progressive=True)
    write("prog2048.jpg", buf.getvalue())


    for name, tol in PROG_TOL.items():
        path = os.path.join(FIX, name)
        if not os.path.exists(path):
            continue
        im = Image.open(path)
        d, sw, sh = prog_scale_div(im.width, im.height)
        full = jpeg_sampling(path) <= PROG_FULL_BLOCKS
        if full:
            exp = prog_point_ref(im, d)
        else:
            exp = prog_block_mean(im, d)
        assert len(exp) == sw * sh * 4, (name, len(exp), sw * sh * 4)
        write_rgba(name, exp)
        tolerant.append((name, im.width, im.height, exp, tol))
        print("  progressive %-22s %4dx%-4d div %d -> %dx%d %s tol %d"
              % (name, im.width, im.height, d, sw, sh,
                 "point" if full else "block mean", tol))


def main():
    os.makedirs(FIX, exist_ok=True)
    os.makedirs(SRC, exist_ok=True)
    exact = []
    tolerant = []

    # -- Pillow-written lossless formats -----------------------------------
    def mk_rgb(size, mode):
        im = Image.new("RGB", size)
        im.putdata([((x * 8) & 0xFF, (y * 11) & 0xFF, ((x // 3 + y // 5) * 23) & 0xFF)
                    for y in range(size[1]) for x in range(size[0])])
        return im

    def mk_rgba(size, mode):
        im = Image.new("RGBA", size)
        im.putdata([((x * 8) & 0xFF, (y * 11) & 0xFF, ((x + y) * 5) & 0xFF,
                     (x * 13 + y * 7) & 0xFF)
                    for y in range(size[1]) for x in range(size[0])])
        return im

    exact.append(build_pillow("rgb64.png", "PNG", (64, 64), "RGB", mk_rgb,
                              expected="PILLOW"))
    exact.append(build_pillow("rgba64.png", "PNG", (64, 64), "RGBA", mk_rgba,
                              expected="PILLOW"))
    exact.append(build_pillow("stored.png", "PNG", (64, 64), "RGB", mk_rgb,
                              save_kw={"compress_level": 0}, expected="PILLOW"))

    # -- hand-written PNG variants ----------------------------------------

    # palette, depth 8, full-length tRNS array
    pal8 = [(0, 0, 0), (255, 0, 0), (0, 255, 0), (0, 0, 255),
            (255, 255, 0), (0, 255, 255), (255, 0, 255), (255, 255, 255)]
    trns8 = bytes([255, 0, 128, 255, 64, 255, 255, 0])
    w, h = 64, 48
    idx = [[(x // 8 + y // 6) % 8 for x in range(w)] for y in range(h)]
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw += bytes(idx[y])
    data = png_bytes(w, h, 8, 3, bytes(raw),
                     plte=bytes(c for rgb in pal8 for c in rgb), trns=trns8)
    write("pal_trns.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            i = idx[y][x]
            r, g, b = pal8[i]
            exp += bytes((r, g, b, trns8[i]))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data)).convert("RGBA")
    assert im2.tobytes() == exp, "pal_trns Pillow cross-check failed"
    write_rgba("pal_trns.png", exp)
    exact.append(("pal_trns.png", w, h, exp))

    # palette, depth 4, 16 entries, tRNS with two transparent entries
    pal16 = [((i * 16) & 0xFF, (255 - i * 16) & 0xFF, (i * 37) & 0xFF) for i in range(16)]
    trns16 = bytes([255] * 16)
    trns16 = bytearray(trns16)
    trns16[3] = 0
    trns16[5] = 128
    trns16 = bytes(trns16)
    w, h = 64, 48
    idx4 = [[(x // 4 + y // 4) % 16 for x in range(w)] for y in range(h)]
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw += pack_samples_row(idx4[y], 4)
    data = png_bytes(w, h, 4, 3, bytes(raw),
                     plte=bytes(c for rgb in pal16 for c in rgb), trns=trns16)
    write("pal4.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            i = idx4[y][x]
            r, g, b = pal16[i]
            exp += bytes((r, g, b, trns16[i]))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data)).convert("RGBA")
    assert im2.tobytes() == exp, "pal4 Pillow cross-check failed"
    write_rgba("pal4.png", exp)
    exact.append(("pal4.png", w, h, exp))

    # 1-bit palette
    w, h = 40, 30
    idx1 = [[(x ^ y) & 1 for x in range(w)] for y in range(h)]
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw += pack_samples_row(idx1[y], 1)
    data = png_bytes(w, h, 1, 3, bytes(raw), plte=bytes((0, 0, 0, 255, 255, 255)))
    write("pal1.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            exp += bytes((255, 255, 255, 255)) if idx1[y][x] else bytes((0, 0, 0, 255))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data)).convert("RGBA")
    assert im2.tobytes() == exp, "pal1 Pillow cross-check failed"
    write_rgba("pal1.png", exp)
    exact.append(("pal1.png", w, h, exp))

    # 1-bit greyscale, no palette, plus a colour-key tRNS (transparent = 1)
    w, h = 33, 17
    bits = [[(x + y) & 1 for x in range(w)] for y in range(h)]
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw += pack_samples_row(bits[y], 1)
    data = png_bytes(w, h, 1, 0, bytes(raw), trns=struct.pack(">H", 1))
    write("grey1.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            v = 255 if bits[y][x] else 0
            a = 0 if bits[y][x] == 1 else 255
            exp += bytes((v, v, v, a))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data)).convert("RGBA")
    assert im2.tobytes() == exp, "grey1 Pillow cross-check failed"
    write_rgba("grey1.png", exp)
    exact.append(("grey1.png", w, h, exp))

    # 4-bit greyscale
    w, h = 33, 17
    vals4 = [[(x * 3 + y * 5) & 15 for x in range(w)] for y in range(h)]
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw += pack_samples_row(vals4[y], 4)
    data = png_bytes(w, h, 4, 0, bytes(raw))
    write("grey4.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            v = vals4[y][x] * 17
            exp += bytes((v, v, v, 255))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data)).convert("RGBA")
    assert im2.tobytes() == exp, "grey4 Pillow cross-check failed"
    write_rgba("grey4.png", exp)
    exact.append(("grey4.png", w, h, exp))

    # 16-bit greyscale: our decoder keeps the high byte
    w, h = 16, 16

    def g16(x, y):
        return ((x * 4096 + y * 257) & 0xFFFF)

    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw += pack_samples_row([g16(x, y) for x in range(w)], 16)
    data = png_bytes(w, h, 16, 0, bytes(raw))
    write("grey16.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            v = g16(x, y) >> 8
            exp += bytes((v, v, v, 255))
    exp = bytes(exp)
    write_rgba("grey16.png", exp)
    exact.append(("grey16.png", w, h, exp))

    # 16-bit RGB: high byte
    w, h = 16, 16

    def rgb16(x, y):
        return ((x * 4369) & 0xFFFF, (y * 4369) & 0xFFFF, ((x + y) * 2185) & 0xFFFF)

    raw = bytearray()
    for y in range(h):
        raw.append(0)
        samples = []
        for x in range(w):
            samples.extend(rgb16(x, y))
        raw += pack_samples_row(samples, 16)
    data = png_bytes(w, h, 16, 2, bytes(raw))
    write("rgb16.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            r, g, b = rgb16(x, y)
            exp += bytes((r >> 8, g >> 8, b >> 8, 255))
    exp = bytes(exp)
    write_rgba("rgb16.png", exp)
    exact.append(("rgb16.png", w, h, exp))

    # Adam7 interlaced RGBA
    w, h = 37, 29

    def px_i(x, y):
        return bytes(((x * 7) & 0xFF, (y * 9) & 0xFF, ((x * y) * 3) & 0xFF,
                      (x * 5 + y * 3) & 0xFF))

    data = png_bytes(w, h, 8, 6, adam7_raw(w, h, px_i), interlace=True)
    write("interlaced.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            exp += px_i(x, y)
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data)).convert("RGBA")
    assert im2.tobytes() == exp, "interlaced Pillow cross-check failed"
    write_rgba("interlaced.png", exp)
    exact.append(("interlaced.png", w, h, exp))

    # all five filters, odd dimensions
    w, h = 61, 37
    rows = []
    for y in range(h):
        row = bytearray()
        for x in range(w):
            row += bytes(((x * 4) & 0xFF, (y * 6) & 0xFF, ((x + y) * 3) & 0xFF))
        rows.append(bytes(row))
    data = png_bytes(w, h, 8, 2, filter_cycle_rows(rows, 3))
    write("filters.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            exp += bytes(((x * 4) & 0xFF, (y * 6) & 0xFF, ((x + y) * 3) & 0xFF, 255))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data)).convert("RGBA")
    assert im2.tobytes() == exp, "filters Pillow cross-check failed"
    write_rgba("filters.png", exp)
    exact.append(("filters.png", w, h, exp))

    # fixed-Huffman deflate block
    w, h = 64, 64
    rows = []
    for y in range(h):
        row = bytearray()
        for x in range(w):
            row += bytes(((x * 2) & 0xFF, (y * 2) & 0xFF, 128))
        rows.append(bytes(row))
    raw = bytearray()
    for row in rows:
        raw.append(0)
        raw += row
    data = png_bytes(w, h, 8, 2, bytes(raw), strategy=zlib.Z_FIXED)
    write("fixed.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            exp += bytes(((x * 2) & 0xFF, (y * 2) & 0xFF, 128, 255))
    exp = bytes(exp)
    write_rgba("fixed.png", exp)
    exact.append(("fixed.png", w, h, exp))

    # 512x512 1-bit bitmap: exactly one quarter of the pixel budget
    w, h = 512, 512
    bits = [[(x // 2 + y // 2) & 1 for x in range(w)] for y in range(h)]
    raw = bytearray()
    for y in range(h):
        raw.append(0)
        raw += pack_samples_row(bits[y], 1)
    data = png_bytes(w, h, 1, 0, bytes(raw))
    write("big512.png", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            v = 255 if bits[y][x] else 0
            exp += bytes((v, v, v, 255))
    exp = bytes(exp)
    write_rgba("big512.png", exp)
    exact.append(("big512.png", w, h, exp))

    # -- BMP ---------------------------------------------------------------
    w, h = 64, 48
    pix = []
    for y in range(h):
        row = []
        for x in range(w):
            row.append(((x * 4) & 0xFF, (y * 5) & 0xFF, ((x ^ y) * 3) & 0xFF))
        pix.append(row)
    write("bmp24.bmp", bmp24(w, h, pix))
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            r, g, b = pix[y][x]
            exp += bytes((r, g, b, 255))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(bmp24(w, h, pix))).convert("RGBA")
    assert im2.tobytes() == exp, "bmp24 Pillow cross-check failed"
    write_rgba("bmp24.bmp", exp)
    exact.append(("bmp24.bmp", w, h, exp))

    pix32 = []
    for y in range(h):
        row = []
        for x in range(w):
            a = 255 if (x + y) % 3 else 100
            row.append(((x * 3) & 0xFF, (y * 7) & 0xFF, ((x + y) * 2) & 0xFF, a))
        pix32.append(row)
    write("bmp32.bmp", bmp32(w, h, pix32, top_down=True))
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            r, g, b, a = pix32[y][x]
            exp += bytes((r, g, b, a))
    exp = bytes(exp)
    write_rgba("bmp32.bmp", exp)
    exact.append(("bmp32.bmp", w, h, exp))

    write("bmp32_zero.bmp", bmp32(w, h, pix32, top_down=True, force_zero_alpha=True))
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            r, g, b, _a = pix32[y][x]
            exp += bytes((r, g, b, 255))
    exp = bytes(exp)
    write_rgba("bmp32_zero.bmp", exp)
    exact.append(("bmp32_zero.bmp", w, h, exp))

    # -- GIF ---------------------------------------------------------------
    w, h = 48, 48
    pal = [(0, 0, 0), (255, 255, 255), (255, 0, 0), (0, 128, 0),
           (0, 0, 255), (128, 128, 128), (255, 255, 0), (0, 255, 255)]
    im = Image.new("P", (w, h))
    idxg = [(x // 6 + y // 6) % 8 for y in range(h) for x in range(w)]
    im.putdata(idxg)
    flat = [c for rgb in pal for c in rgb]
    im.putpalette(flat + [0] * (768 - len(flat)))
    buf = io.BytesIO()
    im.save(buf, format="GIF", transparency=2)
    data = buf.getvalue()
    write("trans.gif", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            i = idxg[y * w + x]
            r, g, b = pal[i]
            a = 0 if i == 2 else 255
            exp += bytes((r, g, b, a))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data))
    im2.seek(0)
    got = im2.convert("RGBA").tobytes()
    assert got == exp, "trans.gif Pillow cross-check failed"
    write_rgba("trans.gif", exp)
    exact.append(("trans.gif", w, h, exp))

    im = Image.new("P", (w, h))
    im.putdata([(x + y) % 8 for y in range(h) for x in range(w)])
    im.putpalette(flat + [0] * (768 - len(flat)))
    buf = io.BytesIO()
    im.save(buf, format="GIF")
    data = buf.getvalue()
    write("gif_pal.gif", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            i = (x + y) % 8
            r, g, b = pal[i]
            exp += bytes((r, g, b, 255))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data))
    im2.seek(0)
    assert im2.convert("RGBA").tobytes() == exp, "gif_pal Pillow cross-check failed"
    write_rgba("gif_pal.gif", exp)
    exact.append(("gif_pal.gif", w, h, exp))

    # hand-written interlaced GIF with transparency (Pillow cannot write this)
    w, h = 40, 33
    pal4 = [(0, 0, 0), (200, 30, 60), (20, 200, 90), (40, 60, 220)]
    idxg = [[(y // 3 + x // 4) % 4 for x in range(w)] for y in range(h)]
    data = gif_bytes(w, h, pal4, idxg, interlace=True, transparent=1)
    write("interscan.gif", data)
    exp = bytearray()
    for y in range(h):
        for x in range(w):
            i = idxg[y][x]
            r, g, b = pal4[i]
            a = 0 if i == 1 else 255
            exp += bytes((r, g, b, a))
    exp = bytes(exp)
    im2 = Image.open(io.BytesIO(data))
    im2.seek(0)
    assert im2.convert("RGBA").tobytes() == exp, "interscan.gif Pillow cross-check failed"
    write_rgba("interscan.gif", exp)
    exact.append(("interscan.gif", w, h, exp))

    # -- JPEG --------------------------------------------------------------
    def mk_grad(size, mode):
        im = Image.new("RGB", size)
        im.putdata([((x * 255) // (size[0] - 1), (y * 255) // (size[1] - 1),
                     ((x + y) * 255) // (size[0] + size[1] - 2))
                    for y in range(size[1]) for x in range(size[0])])
        return im

    def jpeg_case(name, size, make, q, sub=None, progressive=False):
        im = make(size, "RGB")
        buf = io.BytesIO()
        kw = {"quality": q}
        if sub is not None:
            kw["subsampling"] = sub
        if progressive:
            kw["progressive"] = True
        im.save(buf, format="JPEG", **kw)
        data = buf.getvalue()
        write(name, data)
        return data

    for (name, size, q, sub, tol) in (
            ("grad420.jpg", (128, 96), 85, 2, 48),
            ("grad422.jpg", (96, 64), 88, 1, 32),
            ("rgb444.jpg", (96, 64), 90, 0, 8)):
        data = jpeg_case(name, size, mk_grad, q, sub)
        im2 = Image.open(io.BytesIO(data)).convert("RGBA")
        exp = im2.tobytes()
        write_rgba(name, exp)
        tolerant.append((name, size[0], size[1], exp, tol))

    data = jpeg_case("gray.jpg", (96, 64), mk_grad, 85)
    im2 = Image.open(io.BytesIO(data)).convert("RGBA")
    exp = im2.tobytes()
    write_rgba("gray.jpg", exp)
    tolerant.append(("gray.jpg", 96, 64, exp, 6))

    jpeg_case("progressive.jpg", (96, 64), mk_grad, 85, progressive=True)

    # Progressive scans are compared against a block-mean reference: the
    # decode keeps only DC, so a block paints flat.
    prog_cases(tolerant)

    # -- WebP --------------------------------------------------------------
    # Lossless files must decode bit-exactly; the lossy VP8 key frame payload
    # is rejected by the decoder, so it is only checked for None.
    def webp_case(name, size, mode, make, lossless=True, quality=80):
        im = make(size, mode)
        buf = io.BytesIO()
        im.save(buf, format="WEBP", lossless=lossless, quality=quality,
                method=6)
        data = buf.getvalue()
        write(name, data)
        return data

    def mk_webp(size, mode):
        w, h = size
        out = []
        for y in range(h):
            for x in range(w):
                r = ((x * 7) ^ (y * 13)) & 0xff
                g = (x * 3 + y * 5) & 0xff
                b = (x * y) & 0xff
                if mode == "RGBA":
                    a = 255 if (x // 4 + y // 4) % 3 else 96
                    out.append((r, g, b, a))
                else:
                    out.append((r, g, b))
        im = Image.new(mode, size)
        im.putdata(out)
        return im

    for (name, size, mode) in (("lossless_rgb.webp", (64, 48), "RGB"),
                               ("lossless_rgba.webp", (48, 40), "RGBA")):
        data = webp_case(name, size, mode, mk_webp)
        im2 = Image.open(io.BytesIO(data)).convert("RGBA")
        exp = im2.tobytes()
        write_rgba(name, exp)
        exact.append((name, size[0], size[1], exp))

    # Palette and colour-cache coverage: few distinct colours make libwebp emit
    # the palette transform; the same colours repeated in blocks make it use the
    # colour cache. Both are exercised by decoding them back to back below.
    def mk_pal(size, mode):
        w, h = size
        cols = [(230, 25, 75, 255), (60, 180, 75, 255), (255, 225, 25, 255),
                (0, 130, 200, 255), (245, 130, 48, 255), (145, 30, 180, 255),
                (70, 240, 240, 255), (240, 50, 230, 255)]
        out = []
        for y in range(h):
            for x in range(w):
                out.append(cols[((x // 3) * 3 + (y // 5)) % len(cols)])
        im = Image.new("RGBA", size)
        im.putdata(out)
        return im

    for (name, size) in (("lossless_pal.webp", (40, 32)),):
        data = webp_case(name, size, "RGBA", mk_pal)
        im2 = Image.open(io.BytesIO(data)).convert("RGBA")
        exp = im2.tobytes()
        write_rgba(name, exp)
        exact.append((name, size[0], size[1], exp))

    # RGBA noise makes libwebp enable the colour cache (cache_bits > 0), so this
    # fixture exercises the cache reset between images.
    data = webp_case("lossless_cache.webp", (64, 40), "RGBA", mk_webp)
    im2 = Image.open(io.BytesIO(data)).convert("RGBA")
    exp = im2.tobytes()
    write_rgba("lossless_cache.webp", exp)
    exact.append(("lossless_cache.webp", 64, 40, exp))

    webp_case("lossy.webp", (64, 48), "RGB", mk_webp, lossless=False,
              quality=75)

    # -- APNG: the first frame must paint ----------------------------------
    fr1 = Image.new("RGBA", (32, 24))
    for yy in range(24):
        for xx in range(32):
            fr1.putpixel((xx, yy), ((xx * 8) % 256, (yy * 10) % 256, 90, 255))
    fr2 = fr1.transpose(Image.FLIP_LEFT_RIGHT)
    ap = os.path.join(FIX, "apng.png")
    fr1.save(ap, save_all=True, append_images=[fr2], duration=80, loop=0)
    with open(ap, "rb") as f:
        assert b"acTL" in f.read(), "Pillow did not write an APNG"
    exact.append(("apng.png", 32, 24, fr1.tobytes()))

    # -- ICO entries -------------------------------------------------------
    def ico_container(entries, kind=1):
        n = len(entries)
        out = struct.pack("<HHH", 0, kind, n)
        off = 6 + 16 * n
        body = b""
        for (w, h, bpp, payload) in entries:
            out += struct.pack(
                "<BBBBHHII", 0 if w == 256 else w, 0 if h == 256 else h,
                0, 0, 1, bpp, len(payload), off + len(body))
            body += payload
        return out + body

    def dib32(w, h, pix):
        stride = w * 4
        rows = b""
        for yy in range(h - 1, -1, -1):
            for xx in range(w):
                r, g, b2, a = pix(xx, yy)
                rows += bytes((b2, g, r, a))
        mask = ((w + 31) // 32) * 4
        hdr = struct.pack("<IiiHHIIiiII", 40, w, 2 * h, 1, 32, 0,
                          stride * h + mask * h, 0, 0, 0, 0)
        return hdr + rows + b"\x00" * (mask * h)

    def dib8(w, h, idx, palette):
        pal = b""
        for (r, g, b2) in palette:
            pal += bytes((b2, g, r, 0))
        stride = (w + 3) & ~3
        rows = b""
        for yy in range(h - 1, -1, -1):
            rows += bytes(idx(xx, yy) for xx in range(w))
            rows += b"\x00" * (stride - w)
        mask = ((w + 31) // 32) * 4
        hdr = struct.pack("<IiiHHIIiiII", 40, w, 2 * h, 1, 8, 0, 0, 0, 0,
                          len(palette), 0)
        return hdr + pal + rows + b"\x00" * (mask * h)

    png32 = png_bytes(32, 32, 8, 6, raw_rows(
        32, 32, 4, 8,
        lambda x, y: bytes(((x * 8) % 256, (y * 8) % 256, 128, 255))))
    with open(os.path.join(FIX, "icon_png.ico"), "wb") as f:
        f.write(ico_container([(32, 32, 32, png32)]))
    d32 = dib32(16, 16, lambda x, y: (200, 40, 40, 255) if (x + y) % 2
                else (20, 60, 200, 255))
    with open(os.path.join(FIX, "icon_bmp32.ico"), "wb") as f:
        f.write(ico_container([(16, 16, 32, d32)]))
    palette8 = [(0, 0, 0), (255, 255, 255), (10, 120, 240), (240, 200, 10)]
    d8 = dib8(16, 16, lambda x, y: (x // 4 + y // 4) % 4, palette8)
    with open(os.path.join(FIX, "icon_bmp8.ico"), "wb") as f:
        f.write(ico_container([(16, 16, 8, d8)]))
    # CUR shares the container, but the entry carries the hot spot in the
    # planes/bit-count fields; the decoder ignores it.
    with open(os.path.join(FIX, "icon_cursor.cur"), "wb") as f:
        f.write(ico_container([(16, 16, 32, d32)], kind=2))
    print("ico fixtures: icon_png.ico, icon_bmp32.ico, icon_bmp8.ico, icon_cursor.cur; apng.png")

    # -- real-world files --------------------------------------------------
    # `image.rs` decodes anything taller/wider than a per-image cap at a
    # power-of-two reduction (nearest neighbour), so references for such
    # files must be reduced the same way.
    def scale_div(rw, rh):
        # Mirrors `image.rs::scale_div`, whose cap is `MAX_IMG_PX / 8` with
        # `MAX_IMG_PX = 4 * 1024 * 1024` in `web/mod.rs`.
        cap = (4 * 1024 * 1024) // 8
        d = 1
        while (rw // d) * (rh // d) > cap and d < 8:
            d *= 2
        return d, rw // d, rh // d

    def reduce_ref(rim, rd):
        # Must match `image.rs`: the decoder keeps the source pixel at
        # (x * d, y * d), it does not use Pillow's half-pixel NEAREST rule.
        if rd == 1:
            return rim, rim.tobytes()
        rw, rh = rim.size
        sw, sh = rw // rd, rh // rd
        raw = rim.tobytes()
        out = bytearray(sw * sh * 4)
        i = 0
        for y in range(sh):
            row = (y * rd) * rw * 4
            for x in range(sw):
                o = row + (x * rd) * 4
                out[i:i + 4] = raw[o:o + 4]
                i += 4
        return None, bytes(out)

    real = []
    png_paths = []
    for dirpath, dirnames, filenames in os.walk(REPO):
        dirnames[:] = [d for d in dirnames
                       if not d.startswith(".") and d not in
                       ("target", "node_modules", "fixtures", "__pycache__")]
        for fn in filenames:
            if fn.lower().endswith(".png"):
                png_paths.append(os.path.join(dirpath, fn))
    png_paths.sort()
    if os.path.isdir(WALL):
        for dirpath, dirnames, filenames in os.walk(WALL):
            if dirpath.count(os.sep) > WALL.count(os.sep) + 2:
                dirnames[:] = []
                continue
            for fn in filenames:
                if fn.lower().endswith((".png", ".jpg", ".jpeg", ".gif", ".bmp")):
                    png_paths.append(os.path.join(dirpath, fn))

    for path in png_paths:
        try:
            im = Image.open(path)
            im.load()
        except Exception:
            continue
        w, h = im.size
        if w <= 0 or h <= 0 or w > 4096 or h > 4096:
            continue
        if im.mode not in ("1", "L", "LA", "P", "RGB", "RGBA"):
            continue
        try:
            im2 = im.convert("RGBA")
        except Exception:
            continue
        rd, sw, sh = scale_div(w, h)
        try:
            _, exp = reduce_ref(im2, rd)
        except Exception:
            continue
        if len(exp) != sw * sh * 4:
            continue
        name = path
        if path.lower().endswith((".jpg", ".jpeg")):
            real.append((name, w, h, exp, "TOL"), )
        else:
            real.append((name, w, h, exp, "EXACT"))
        if len(real) >= 40:
            break

    # -- emit expected.rs --------------------------------------------------
    def rust_str(s):
        if '"#' not in s:
            return 'r#"' + s + '"#'
        return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'

    lines = []
    lines.append("// Generated by gen_fixtures.py. Do not edit by hand.")
    lines.append("")
    lines.append("pub struct Case {")
    lines.append("    pub name: &'static str,")
    lines.append("    pub path: &'static str,")
    lines.append("    pub w: u32,")
    lines.append("    pub h: u32,")
    lines.append("    pub hash: u64,")
    lines.append("    pub sum: u64,")
    lines.append("    pub tol: u32,")
    lines.append("    pub sidecar: &'static str,")
    lines.append("}")
    lines.append("")
    lines.append("pub const CASES: &[Case] = &[")
    for (name, w, h, exp) in exact:
        side = os.path.join(FIX, name + ".rgba")
        lines.append('    Case { name: %s, path: %s, w: %d, h: %d, hash: 0x%016x, '
                     'sum: %d, tol: 0, sidecar: %s },'
                     % (rust_str(name), rust_str(os.path.join(FIX, name)), w, h,
                        fnv(exp), px_sum(exp), rust_str(side)))
    for (name, w, h, exp, tol) in tolerant:
        side = os.path.join(FIX, name + ".rgba")
        lines.append('    Case { name: %s, path: %s, w: %d, h: %d, hash: 0x%016x, '
                     'sum: %d, tol: %d, sidecar: %s },'
                     % (rust_str(name), rust_str(os.path.join(FIX, name)), w, h,
                        fnv(exp), px_sum(exp), tol, rust_str(side)))
    lines.append("];")
    lines.append("")
    lines.append("pub const REAL: &[Case] = &[")
    nreal = 0
    for (path, w, h, exp, kind) in real:
        if kind == "EXACT":
            side = ""
            tol = 0
            hval = fnv(exp)
        else:
            if w * h <= 120000:
                side = os.path.join(FIX, "real_%d.rgba" % nreal)
                with open(side, "wb") as f:
                    f.write(exp)
                # libjpeg uses fancy (triangle) chroma upsampling while the
                # decoder replicates chroma, so photo edges differ.
                tol = 40
                hval = fnv(exp)
            else:
                side = ""
                tol = 0
                hval = 0
        lines.append('    Case { name: %s, path: %s, w: %d, h: %d, hash: 0x%016x, '
                     'sum: %d, tol: %d, sidecar: %s },'
                     % (rust_str(os.path.basename(path)), rust_str(path), w, h,
                        hval, px_sum(exp), tol, rust_str(side)))
        nreal += 1
    lines.append("];")
    lines.append("")
    with open(os.path.join(SRC, "expected.rs"), "w", newline="\n") as f:
        f.write("\n".join(lines))

    print("fixtures: %d exact, %d tolerant, %d real files"
          % (len(exact), len(tolerant), nreal))
    for (name, w, h, exp) in exact:
        print("  exact    %-20s %4dx%-4d hash=%016x" % (name, w, h, fnv(exp)))
    for (name, w, h, exp, tol) in tolerant:
        print("  tolerant %-20s %4dx%-4d hash=%016x tol=%d" % (name, w, h, fnv(exp), tol))


if __name__ == "__main__":
    sys.exit(main())