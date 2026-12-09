import sys
import zlib
import struct

path = sys.argv[1]
out = sys.argv[2]
x0, y0, x1, y1 = [int(v) for v in sys.argv[3:7]]
scale = int(sys.argv[7]) if len(sys.argv) > 7 else 2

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
while data[i:i + 1] in b" \t\r\n":
    i += 1
w, h, _ = vals
px = data[i:i + w * h * 3]

cw = x1 - x0
ch = y1 - y0
ow = cw * scale
oh = ch * scale
raw = b""
for y in range(oh):
    row = bytearray(b"\x00")
    sy = y0 + y // scale
    for x in range(ow):
        sx = x0 + x // scale
        o = (sy * w + sx) * 3
        row += px[o:o + 3]
    raw += bytes(row)


def chunk(ty, body):
    return (struct.pack(">I", len(body)) + ty + body
            + struct.pack(">I", zlib.crc32(ty + body) & 0xFFFFFFFF))


png = (b"\x89PNG\r\n\x1a\n"
       + chunk(b"IHDR", struct.pack(">IIBBBBB", ow, oh, 8, 2, 0, 0, 0))
       + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))
open(out, "wb").write(png)
print("wrote %s %dx%d from %s" % (out, ow, oh, path))