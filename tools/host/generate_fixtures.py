"""Generate image fixtures for the browser engine render harness."""
import math
import os

from PIL import Image

ROOT = r"C:\Users\Siu\AppData\Local\Temp\kimiroot"
os.makedirs(ROOT, exist_ok=True)


def checker(w, h, cell=10):
    img = Image.new("RGB", (w, h), (255, 255, 255))
    px = img.load()
    for y in range(h):
        for x in range(w):
            cx, cy = x // cell, y // cell
            if (cx + cy) % 2 == 0:
                px[x, y] = (200, 40, 40)
            else:
                px[x, y] = (240, 210, 60)
    return img


def stripes(w, h):
    img = Image.new("RGB", (w, h), (20, 30, 60))
    px = img.load()
    for y in range(h):
        for x in range(w):
            if (x // 4) % 2 == 0:
                px[x, y] = (30, 120, 200)
    return img


def alpha_disc(size=96):
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    px = img.load()
    c = size / 2.0
    for y in range(size):
        for x in range(size):
            d = math.hypot(x - c, y - c)
            if d < c - 1:
                a = 255 if d < c - 12 else int(255 * (c - d) / 12)
                px[x, y] = (40, 200, 120, max(0, min(255, a)))
    return img


checker(120, 80).save(os.path.join(ROOT, "img1.png"))
stripes(160, 100).save(os.path.join(ROOT, "img2.jpg"), quality=92)
alpha_disc(96).save(os.path.join(ROOT, "img3.png"))
checker(80, 80, 8).convert("P").save(os.path.join(ROOT, "img4.gif"))
print("fixtures:", sorted(os.listdir(ROOT)))