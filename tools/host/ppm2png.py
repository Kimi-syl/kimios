import struct
import sys
import zlib

path = sys.argv[1]
out = sys.argv[2]
data = open(path, "rb").read()
if not data.startswith(b"P6"):
    raise SystemExit("not P6")
i = 2
vals = []
while len(vals) < 3:
    while data[i:i + 1] in b" \t\r\n":
        i += 1
    if data[i:i + 1] == b"#":
        while data[i:i + 1] != b"\n":
            i += 1
        continue
    j = i
    while data[j:j + 1] not in b" \t\r\n":
        j += 1
    vals.append(int(data[i:j]))
    i = j
# The P6 spec puts exactly one whitespace byte after maxval; a wider skip
# eats the first pixel byte and produces a truncated PNG.
i += 1
w, h, _maxv = vals
px = data[i:i + w * h * 3]
raw = b""
for y in range(h):
    raw += b"\x00" + px[y * w * 3:(y + 1) * w * 3]


def chunk(ty, body):
    return (struct.pack(">I", len(body)) + ty + body
            + struct.pack(">I", zlib.crc32(ty + body) & 0xFFFFFFFF))


png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
       + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b""))
open(out, "wb").write(png)
print("wrote %s %dx%d" % (out, w, h))