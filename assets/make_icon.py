"""Renders assets/icon.svg's design with Pillow (no SVG renderer here): icon.ico (16-256) + icon.png (512)."""
import math, sys
from PIL import Image, ImageDraw, ImageChops, ImageFilter

out = sys.argv[1]
S = 1024  # draw at 4x of the 256 design grid
k = S / 256

def grad(c1, c2, diag):
    g = Image.new("RGBA", (S, S))
    px = g.load()
    a, b = [int(c1[i:i+2], 16) for i in (1, 3, 5)], [int(c2[i:i+2], 16) for i in (1, 3, 5)]
    for y in range(S):
        for x in range(0, S, 1) if diag else [0]:
            t = (x + y) / (2 * S) if diag else y / S
            col = tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3)) + (255,)
            if diag:
                px[x, y] = col
        if not diag:
            ImageDraw.Draw(g).line([(0, y), (S, y)], fill=col)
    return g

def mask(draw_fn):
    m = Image.new("L", (S, S), 0)
    draw_fn(ImageDraw.Draw(m))
    return m

img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
bg = grad("#16202e", "#05080d", True)
img.paste(bg, (0, 0), mask(lambda d: d.rounded_rectangle([8*k, 8*k, 248*k, 248*k], radius=56*k, fill=255)))


# dashed geofence ring
ring = Image.new("RGBA", (S, S), (0, 0, 0, 0))
rd = ImageDraw.Draw(ring)
box = [50*k, 180*k, 206*k, 220*k]
for start in range(0, 360, 24):
    rd.arc(box, start, start + 14, fill=(26, 163, 255, 150), width=int(6*k))
img.alpha_composite(ring)

pin = grad("#5ff0d4", "#1aa3ff", False)
cx, cy, r, tip = 128*k, 96*k, 66*k, (128*k, 202*k)
d = tip[1] - cy
ang = math.acos(r / d)  # tangent points from the tip
pts = [tip] + [(cx + r * math.sin(s * ang), cy + r * math.cos(ang) * 1.0 * (1)) for s in (-1, 1)]
pts = [tip, (cx - r * math.sin(ang), cy + r * math.cos(ang)), (cx + r * math.sin(ang), cy + r * math.cos(ang))]
pm = mask(lambda dr: (dr.ellipse([cx - r, cy - r, cx + r, cy + r], fill=255), dr.polygon(pts, fill=255)))
hole = mask(lambda dr: dr.ellipse([cx - 44*k, cy - 44*k, cx + 44*k, cy + 44*k], fill=255))
glow = Image.new("RGBA", (S, S), (40, 200, 230, 0)); glow.putalpha(pm.filter(ImageFilter.GaussianBlur(22*k)).point(lambda v: v * 110 // 255))
img.alpha_composite(glow)
img.paste(pin, (0, 0), ImageChops.subtract(pm, hole))
img.paste((11, 18, 28, 255), (0, 0), hole)

# wifi arcs + dot, in the pin gradient
arcs = mask(lambda dr: (
    dr.arc([128*k - 40*k, 120*k - 40*k, 128*k + 40*k, 120*k + 40*k], 225, 315, fill=255, width=int(9*k)),
    dr.arc([128*k - 24*k, 120*k - 24*k, 128*k + 24*k, 120*k + 24*k], 225, 315, fill=255, width=int(9*k)),
    dr.ellipse([121*k, 113*k, 135*k, 127*k], fill=255)))
img.paste(pin, (0, 0), arcs)

img.resize((512, 512), Image.LANCZOS).save(out + "/icon.png")
img.resize((256, 256), Image.LANCZOS).save(out + "/icon.ico", sizes=[(16, 16), (20, 20), (24, 24), (32, 32), (40, 40), (48, 48), (64, 64), (128, 128), (256, 256)])
print("ok")
