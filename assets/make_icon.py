"""Renders the icon (same design as icon.svg) with Pillow: icon.ico (16-256) + icon.png (512).
Flat: a pale outer ring, a navy disc, and the Wi-Fi symbol tone-on-tone in the disc.
Usage: python make_icon.py <assets folder>"""
import sys
from PIL import Image, ImageDraw

OUTER, INNER, WIFI = (232, 238, 245), (30, 58, 138), (52, 86, 182)
S = 1024
k = S / 256  # 256-unit design grid, drawn at 4x for smooth edges

img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
d.ellipse([8 * k, 8 * k, 248 * k, 248 * k], fill=OUTER)

disc = Image.new("RGBA", (S, S), (0, 0, 0, 0))
dd = ImageDraw.Draw(disc)
dd.ellipse([28 * k, 28 * k, 228 * k, 228 * k], fill=INNER)
# Wi-Fi symbol: dot + three arcs fanning up from a point low in the disc
cx, cy = 128 * k, 176 * k
for r in (52, 86, 120):
    rr = r * k
    dd.arc([cx - rr, cy - rr, cx + rr, cy + rr], 225, 315, fill=WIFI, width=int(20 * k))
dd.ellipse([cx - 14 * k, cy - 14 * k, cx + 14 * k, cy + 14 * k], fill=WIFI)
mask = Image.new("L", (S, S), 0)
ImageDraw.Draw(mask).ellipse([28 * k, 28 * k, 228 * k, 228 * k], fill=255)
img.paste(disc, (0, 0), mask)

out = sys.argv[1]
img.resize((512, 512), Image.LANCZOS).save(out + "/icon.png")
img.resize((256, 256), Image.LANCZOS).save(out + "/icon.ico", sizes=[(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (128, 128), (256, 256)])
print("ok")
