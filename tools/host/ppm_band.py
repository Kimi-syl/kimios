import sys
from collections import Counter

path = sys.argv[1]
data = open(path, "rb").read()
i = 2
vals = []
while len(vals) < 3:
    while data[i:i + 1] in b" \t\r\n":
        i += 1
    j = i
    while data[j:j + 1] not in b" \t\r\n":
        j += 1
    vals.append(int(data[i:j]))
    i = j
while data[i:i + 1] in b" \t\r\n":
    i += 1
w, h, _ = vals
px = data[i:]
print("size", w, h)
for band in [(0, 195, 480, 240), (150, 195, 480, 240), (8, 200, 160, 232)]:
    x0, y0, x1, y1 = band
    c = Counter()
    for y in range(y0, y1):
        for x in range(x0, x1):
            o = (y * w + x) * 3
            c[px[o:o + 3]] += 1
    print("band", band, "top:", [(k.hex(), v) for k, v in c.most_common(5)])