"""Build one contact sheet from the screen gallery.

    python tools/host/screens_sheet.py <png dir> <out.png> [columns]

Each frame is scaled down and labelled, so a whole UI review is one image
instead of many separate captures.
"""
import os
import sys

from PIL import Image, ImageDraw

NAMES = [
    "Music", "Clock", "Settings", "Calculator", "Notes", "Maps", "Photos",
    "Files", "Weather", "Terminal", "Browser", "Apk", "Dvm", "Market",
    "Monitor", "Plugins", "AI", "OpenCode", "Pet", "Home 1", "Home 2", "Lock",
    "Recents", "Shade", "Banner", "Wallpaper", "Appearance", "Display",
    "Home & Lock", "Navigation", "Alerts", "About", "Wi-Fi", "Bluetooth",
    "Search", "Spring", "Shortcuts", "Pet on Home", "Light", "Lock (empty)",
    "Shade (empty)", "Edit", "Sunset", "Lantern", "Snowfall", "Rainy",
    "Coding agents", "Command tools", "Code session", "Session key",
    "Free themes", "Home preview", "Lock preview", "My library", "Imported theme",
]


def main(argv):
    src = argv[1] if len(argv) > 1 else "."
    out = argv[2] if len(argv) > 2 else os.path.join(src, "sheet.png")
    cols = int(argv[3]) if len(argv) > 3 else 6

    paths = []
    for index in range(len(NAMES)):
        path = os.path.join(src, "s%02d.png" % index)
        if os.path.exists(path):
            paths.append((index, path))
    if not paths:
        print("no sNN.png frames in %s" % src)
        return 1

    cell_w, pad, label_h = 216, 8, 22
    with Image.open(paths[0][1]) as first:
        cell_h = round(cell_w * first.height / first.width)
    rows = (len(paths) + cols - 1) // cols
    sheet = Image.new(
        "RGB",
        (cols * (cell_w + pad) + pad, rows * (cell_h + label_h + pad) + pad),
        (24, 24, 28),
    )
    draw = ImageDraw.Draw(sheet)
    for slot, (index, path) in enumerate(paths):
        frame = Image.open(path).convert("RGB")
        frame.thumbnail((cell_w, cell_h), Image.LANCZOS)
        x = pad + (slot % cols) * (cell_w + pad)
        y = pad + (slot // cols) * (cell_h + label_h + pad)
        sheet.paste(frame, (x + (cell_w - frame.width) // 2, y + (cell_h - frame.height) // 2))
        draw.rectangle([x, y, x + cell_w - 1, y + cell_h - 1], outline=(70, 70, 80))
        draw.text((x + 2, y + cell_h + 4), NAMES[index], fill=(230, 230, 235))
    sheet.save(out)
    print("%s  %dx%d" % (out, sheet.width, sheet.height))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
