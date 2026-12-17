"""Convert a raw 0xRRGGBBAA splash dump into a PNG.

Usage: python tools/host/splash2png.py <in.rgba> <out.png> [w] [h]

The splash hook always paints 480x800 logical pixels at 1x.
"""
import struct
import sys
import zlib


def png(w, h, rgb_rows):
    def chunk(tag, data):
        out = struct.pack(">I", len(data)) + tag + data
        return out + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    raw = b"".join(b"\x00" + row for row in rgb_rows)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def main():
    src, out = sys.argv[1], sys.argv[2]
    w = int(sys.argv[3]) if len(sys.argv) > 3 else 480
    h = int(sys.argv[4]) if len(sys.argv) > 4 else 800
    data = open(src, "rb").read()
    if len(data) < w * h * 4:
        raise SystemExit(f"{src}: expected {w*h*4} bytes, got {len(data)}")
    rows = []
    for y in range(h):
        row = bytearray()
        off = y * w * 4
        for x in range(w):
            px = struct.unpack_from("<I", data, off + x * 4)[0]
            row += bytes(((px >> 16) & 0xFF, (px >> 8) & 0xFF, px & 0xFF))
        rows.append(bytes(row))
    open(out, "wb").write(png(w, h, rows))
    print(f"wrote {out} ({w}x{h})")


if __name__ == "__main__":
    main()