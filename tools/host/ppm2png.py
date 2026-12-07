"""Convert a binary PPM (P6) written by the render harness into a PNG."""
import sys

from PIL import Image


def main():
    src = sys.argv[1]
    dst = sys.argv[2]
    with open(src, "rb") as f:
        data = f.read()
    # Parse the P6 header: magic, width, height, maxval.
    fields = []
    i = 0
    while len(fields) < 4:
        while i < len(data) and data[i : i + 1].isspace():
            i += 1
        if data[i : i + 1] == b"#":
            while data[i : i + 1] not in (b"\n", b""):
                i += 1
            continue
        start = i
        while i < len(data) and not data[i : i + 1].isspace():
            i += 1
        fields.append(data[start:i])
    i += 1
    w, h = int(fields[1]), int(fields[2])
    pix = data[i : i + w * h * 3]
    img = Image.frombytes("RGB", (w, h), pix)
    img.save(dst)
    print("wrote", dst, img.size)


if __name__ == "__main__":
    main()