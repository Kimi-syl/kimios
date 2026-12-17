import sys
from PIL import Image, ImageEnhance

src = sys.argv[1]
out = sys.argv[2]
box = tuple(int(v) for v in sys.argv[3].split(','))
scale = float(sys.argv[4]) if len(sys.argv) > 4 else 1.0
boost = float(sys.argv[5]) if len(sys.argv) > 5 else 1.0

im = Image.open(src).convert('RGB')
im = im.crop(box)
if scale != 1.0:
    im = im.resize((int(im.width * scale), int(im.height * scale)), Image.LANCZOS)
if boost != 1.0:
    im = ImageEnhance.Brightness(im).enhance(boost)
im.save(out)
print('wrote', out, im.size)