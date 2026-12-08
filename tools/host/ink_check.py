"""Inspect a raw RGBA dump written by `tools/imagedec dump`.

Usage: python tools/host/ink_check.py <file.rgba> <w> <h> [ascii]

Prints the lit-pixel count, coverage, bounding box and (with `ascii`) a
character map where each cell is the largest alpha in a small tile, so a blank
rasteriser result is obvious at a glance.
"""
import sys


def main():
    path, w, h = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    show = len(sys.argv) > 4
    with open(path, "rb") as f:
        data = f.read()
    if len(data) < w * h * 4:
        print("short file: %d bytes, want %d" % (len(data), w * h * 4))
        return 1
    lit = 0
    x0, y0, x1, y1 = w, h, -1, -1
    colors = {}
    for y in range(h):
        for x in range(w):
            o = (y * w + x) * 4
            r, g, b, a = data[o], data[o + 1], data[o + 2], data[o + 3]
            if a:
                lit += 1
                if x < x0:
                    x0 = x
                if x > x1:
                    x1 = x
                if y < y0:
                    y0 = y
                if y > y1:
                    y1 = y
                key = (r, g, b, a)
                colors[key] = colors.get(key, 0) + 1
    print("%s %dx%d lit=%d (%.1f%%) bbox=%s"
          % (path, w, h, lit, 100.0 * lit / (w * h),
             "none" if x1 < 0 else "%d,%d..%d,%d" % (x0, y0, x1, y1)))
    top = sorted(colors.items(), key=lambda kv: -kv[1])[:3]
    for c, n in top:
        print("  color #%02x%02x%02x a=%d x%d" % (c[0], c[1], c[2], c[3], n))
    if show and x1 >= 0:
        steps = " .:-=+*#%@"
        cols = min(w, 60)
        rows = min(h, 40)
        for ry in range(rows):
            line = []
            for rx in range(cols):
                xa = rx * w // cols
                xb = max(xa + 1, (rx + 1) * w // cols)
                ya = ry * h // rows
                yb = max(ya + 1, (ry + 1) * h // rows)
                best = 0
                for yy in range(ya, yb):
                    for xx in range(xa, xb):
                        a = data[(yy * w + xx) * 4 + 3]
                        if a > best:
                            best = a
                line.append(steps[min(len(steps) - 1, best * len(steps) // 256)])
            print("".join(line))
    return 0


if __name__ == "__main__":
    sys.exit(main())