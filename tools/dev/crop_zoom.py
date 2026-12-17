"""Crop and enlarge a region of a screenshot so small UI text can be read.

Usage: python crop_zoom.py <in.png> <out.png> <left> <top> <right> <bottom> [zoom]

Coordinates are physical pixels of the screenshot.
"""

import sys

from PIL import Image


def main(argv):
    if len(argv) < 7:
        print(__doc__)
        return 2
    src, dst = argv[1], argv[2]
    l, t, r, b = (int(v) for v in argv[3:7])
    zoom = int(argv[7]) if len(argv) > 7 else 2
    im = Image.open(src).convert("RGB")
    crop = im.crop((l, t, r, b))
    crop = crop.resize((crop.width * zoom, crop.height * zoom), Image.NEAREST)
    crop.save(dst)
    print("wrote %s (%dx%d)" % (dst, crop.width, crop.height))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))