"""Print the distinct colours inside a rect of a P6 PPM.

Usage: python tools/host/ppm_rect.py <in.ppm> <x0,y0,x1,y1>
"""
import sys


def read_ppm(path):
    with open(path, "rb") as f:
        data = f.read()
    if data[:2] != b"P6":
        raise SystemExit("not P6")
    pos = 2
    vals = []
    while len(vals) < 3:
        while pos < len(data) and data[pos:pos + 1].isspace():
            pos += 1
        if data[pos:pos + 1] == b"#":
            while data[pos:pos + 1] not in (b"\n", b""):
                pos += 1
            continue
        start = pos
        while pos < len(data) and not data[pos:pos + 1].isspace():
            pos += 1
        vals.append(int(data[start:pos]))
    pos += 1
    w, h, _max = vals
    return w, h, data[pos:]


def main():
    path = sys.argv[1]
    x0, y0, x1, y1 = [int(v) for v in sys.argv[2].split(",")]
    w, h, px = read_ppm(path)
    counts = {}
    for y in range(y0, min(y1, h)):
        for x in range(x0, min(x1, w)):
            o = (y * w + x) * 3
            c = (px[o], px[o + 1], px[o + 2])
            counts[c] = counts.get(c, 0) + 1
    for c, n in sorted(counts.items(), key=lambda kv: -kv[1])[:8]:
        print("#%02x%02x%02x x%d" % (c[0], c[1], c[2], n))
    return 0


if __name__ == "__main__":
    sys.exit(main())