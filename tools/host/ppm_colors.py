import sys

path = sys.argv[1]
with open(path, "rb") as f:
    data = f.read()
# P6 header: magic, w h, maxval
parts = data.split(b"\n", 3)
magic = parts[0]
w, h = [int(x) for x in parts[1].split()]
px = parts[3]
print("ppm", w, h, "bytes", len(px))
if len(sys.argv) > 2:
    want = tuple(int(v) for v in sys.argv[2].split(","))
    n = 0
    xs, ys = [], []
    for y in range(h):
        row = px[y * w * 3:(y + 1) * w * 3]
        for x in range(w):
            if (row[x * 3], row[x * 3 + 1], row[x * 3 + 2]) == want:
                n += 1
                xs.append(x)
                ys.append(y)
    print("exact %s px %d" % (want, n))
    if n:
        print("bbox", min(xs), min(ys), max(xs), max(ys))
    raise SystemExit

counts = {}
for y in range(h):
    row = px[y * w * 3:(y + 1) * w * 3]
    for x in range(w):
        r, g, b = row[x * 3], row[x * 3 + 1], row[x * 3 + 2]
        if (r, g, b) not in ((255, 255, 255), (0, 0, 0)):
            counts[(r, g, b)] = counts.get((r, g, b), 0) + 1
top = sorted(counts.items(), key=lambda kv: -kv[1])[:6]
for c, n in top:
    print("colour", c, "px", n)
# bounding box of the dominant non-grey colour
if top:
    target = top[0][0]
    xs, ys = [], []
    for y in range(h):
        row = px[y * w * 3:(y + 1) * w * 3]
        for x in range(w):
            if (row[x * 3], row[x * 3 + 1], row[x * 3 + 2]) == target:
                xs.append(x)
                ys.append(y)
    print("bbox", min(xs), min(ys), max(xs), max(ys))