# Regenerate: python3 packaging/make_icon.py packaging/icon.png  (needs numpy + Pillow)
# Procedural app icon: an isometric shaded cube on a deep-blue macOS squircle.
import numpy as np
from PIL import Image, ImageDraw, ImageFilter
import sys
S = 1024
SS = 4  # supersampling
N = S * SS

def squircle_mask(n, inset, radius_frac=0.225):
    img = Image.new("L", (n, n), 0)
    d = ImageDraw.Draw(img)
    r = int((n - 2 * inset) * radius_frac)
    d.rounded_rectangle([inset, inset, n - inset, n - inset], radius=r, fill=255)
    return img

inset = int(100 * SS)  # Apple grid: 824px body inside 1024 canvas
mask = squircle_mask(N, inset)

# Background gradient (top lighter blue -> bottom deep navy).
y = np.linspace(0, 1, N)[:, None]
top = np.array([62, 120, 214], float)
bot = np.array([18, 38, 92], float)

bg = np.zeros((N, N, 3))
for c in range(3):
    bg[:, :, c] = top[c] * (1 - y[:, 0])[:, None] + bot[c] * y[:, 0][:, None]
# Soft radial highlight upper-left.
yy, xx = np.mgrid[0:N, 0:N] / N
glow = np.exp(-(((xx - 0.35) ** 2 + (yy - 0.25) ** 2) / 0.08))
bg += glow[:, :, None] * np.array([40, 50, 60])
bg = np.clip(bg, 0, 255).astype(np.uint8)
base = Image.fromarray(bg, "RGB").convert("RGBA")

# Isometric cube.
cx, cy = N * 0.5, N * 0.53
a = N * 0.255  # edge length in screen units
import math
dx = a * math.cos(math.radians(30))
dy = a * math.sin(math.radians(30))
top_c = (cx, cy - a)          # top vertex of hexagon
P = {
    "t": (cx, cy - a),
    "tl": (cx - dx, cy - a + dy),
    "tr": (cx + dx, cy - a + dy),
    "c": (cx, cy - a + 2 * dy),
    "bl": (cx - dx, cy + dy),
    "br": (cx + dx, cy + dy),
    "b": (cx, cy + 2 * dy),
}
cube = Image.new("RGBA", (N, N), (0, 0, 0, 0))
d = ImageDraw.Draw(cube)
# Shadow under the cube.
sh = Image.new("RGBA", (N, N), (0, 0, 0, 0))
ds = ImageDraw.Draw(sh)
ds.ellipse([cx - dx * 1.15, cy + dy * 1.55, cx + dx * 1.15, cy + dy * 2.65], fill=(0, 0, 20, 120))
sh = sh.filter(ImageFilter.GaussianBlur(N * 0.02))
# Faces: top (light), left (mid), right (dark) - CAD grey-blue.
d.polygon([P["t"], P["tr"], P["c"], P["tl"]], fill=(236, 241, 248, 255))
d.polygon([P["tl"], P["c"], P["b"], P["bl"]], fill=(170, 184, 204, 255))
d.polygon([P["c"], P["tr"], P["br"], P["b"]], fill=(110, 126, 152, 255))
# A cylindrical bore on the top face (ellipse in iso), to read as "CAD".
ex, ey = (P["t"][0] + P["c"][0]) / 2, (P["t"][1] + P["c"][1]) / 2
rw, rh = dx * 0.42, dy * 0.42
# Bore: dark far wall, lighter floor offset downward, both clipped to the rim.
bore = Image.new("RGBA", (N, N), (0, 0, 0, 0))
db = ImageDraw.Draw(bore)
db.ellipse([ex - rw, ey - rh, ex + rw, ey + rh], fill=(64, 78, 104, 255))
db.ellipse([ex - rw, ey - rh + rh * 0.75, ex + rw, ey + rh + rh * 0.75], fill=(120, 136, 164, 255))
rim = Image.new("L", (N, N), 0)
ImageDraw.Draw(rim).ellipse([ex - rw, ey - rh, ex + rw, ey + rh], fill=255)
cube.paste(bore, (0, 0), rim)
# Feature edges.
w = int(N * 0.006)
edge = (30, 40, 60, 255)
for p, q in [("t", "tr"), ("tr", "br"), ("br", "b"), ("b", "bl"), ("bl", "tl"), ("tl", "t"), ("tl", "c"), ("c", "tr"), ("c", "b")]:
    d.line([P[p], P[q]], fill=edge, width=w)
d.ellipse([ex - rw, ey - rh, ex + rw, ey + rh], outline=edge, width=w)

# Speed streaks to the left.
st = Image.new("RGBA", (N, N), (0, 0, 0, 0))
dst = ImageDraw.Draw(st)
for i, (yo, ln, al) in enumerate([(-0.10, 0.20, 150), (0.02, 0.27, 120), (0.14, 0.17, 90)]):
    yv = cy + yo * N
    x1 = P["bl"][0] - N * 0.03
    dst.rounded_rectangle([x1 - ln * N, yv - N * 0.008, x1, yv + N * 0.008], radius=N * 0.008, fill=(170, 205, 255, al))

out = base.copy()
out.alpha_composite(sh)
out.alpha_composite(st)
out.alpha_composite(cube)
# Apply squircle mask; add a subtle drop shadow outside the body.
body = Image.new("RGBA", (N, N), (0, 0, 0, 0))
body.paste(out, (0, 0), mask)
shadow = Image.new("RGBA", (N, N), (0, 0, 0, 0))
shadow.paste((0, 0, 0, 90), (0, int(N * 0.012)), mask)
shadow = shadow.filter(ImageFilter.GaussianBlur(N * 0.012))
final = Image.new("RGBA", (N, N), (0, 0, 0, 0))
final.alpha_composite(shadow)
final.alpha_composite(body)
final = final.resize((S, S), Image.LANCZOS)
final.save(sys.argv[1])
print("ok")
