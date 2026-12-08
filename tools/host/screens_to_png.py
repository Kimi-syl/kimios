"""Convert the screen gallery's PPM frames to PNG for review.

    python tools/host/screens_to_png.py [src_dir] [dst_dir]

Defaults: tools/host/out/screens and tools/host/out/screens (in place). The
renderer writes binary P6 PPMs because that needs no encoder in the guest; PNG
is only needed so the images can be opened, so the conversion lives here, off
the device. Both Pillow and the standard library are fine - Pillow is used when
it is importable, otherwise a minimal zlib-based encoder does the same job.
"""
import os
import struct
import sys
import zlib


def read_ppm(path):
    with open(path, "rb") as handle:
        data = handle.read()
    if not data.startswith(b"P6"):
        raise ValueError("not a P6 PPM: %s" % path)
    fields, at = [], 2
    while len(fields) < 3:
        while at < len(data) and data[at : at + 1].isspace():
            at += 1
        if at < len(data) and data[at : at + 1] == b"#":
            while at < len(data) and data[at : at + 1] != b"\n":
                at += 1
            continue
        start = at
        while at < len(data) and not data[at : at + 1].isspace():
            at += 1
        fields.append(int(data[start:at]))
    at += 1
    width, height, maxval = fields
    if maxval != 255:
        raise ValueError("unsupported maxval %d" % maxval)
    pixels = data[at : at + width * height * 3]
    if len(pixels) != width * height * 3:
        raise ValueError("short pixel data in %s" % path)
    return width, height, pixels


def write_png(path, width, height, pixels):
    def chunk(kind, payload):
        body = kind + payload
        return (
            struct.pack(">I", len(payload))
            + body
            + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)
        )

    rows = bytearray()
    stride = width * 3
    for y in range(height):
        rows.append(0)
        rows += pixels[y * stride : (y + 1) * stride]
    out = b"\x89PNG\r\n\x1a\n"
    out += chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
    out += chunk(b"IDAT", zlib.compress(bytes(rows), 6))
    out += chunk(b"IEND", b"")
    with open(path, "wb") as handle:
        handle.write(out)


def main(argv):
    src = argv[1] if len(argv) > 1 else os.path.join("tools", "host", "out", "screens")
    dst = argv[2] if len(argv) > 2 else src
    if not os.path.isdir(src):
        print("no such directory: %s" % src)
        return 1
    os.makedirs(dst, exist_ok=True)
    names = sorted(n for n in os.listdir(src) if n.lower().endswith(".ppm"))
    if not names:
        print("no .ppm frames in %s" % src)
        return 1
    for name in names:
        width, height, pixels = read_ppm(os.path.join(src, name))
        out = os.path.join(dst, os.path.splitext(name)[0] + ".png")
        write_png(out, width, height, pixels)
        print("%s  %dx%d  %d bytes" % (out, width, height, os.path.getsize(out)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))