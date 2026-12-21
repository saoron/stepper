#!/usr/bin/env python3
"""Regenerate the raster brand assets from the SVG sources.

    python3 packaging/make_assets.py

Needs rsvg-convert (brew install librsvg) and Pillow.

Sources:   packaging/logo.svg  (mark + wordmark)
           packaging/mark.svg  (mark only)
Outputs:   packaging/icon.png           1024x1024 app icon (mark on a white squircle)
           crates/app/assets/logo.png   logo for the empty window, 2x of 380 pt wide
           crates/app/assets/mark.png   toolbar mark, 2x of 22 pt tall
"""
import io
import pathlib
import subprocess

from PIL import Image, ImageDraw, ImageFilter

ROOT = pathlib.Path(__file__).resolve().parent.parent
PKG = ROOT / "packaging"
ASSETS = ROOT / "crates" / "app" / "assets"


def render(svg: pathlib.Path, *, width=None, height=None) -> Image.Image:
    args = ["rsvg-convert", str(svg)]
    if width:
        args += ["-w", str(width)]
    if height:
        args += ["-h", str(height)]
    png = subprocess.run(args, check=True, capture_output=True).stdout
    return Image.open(io.BytesIO(png)).convert("RGBA")


def save_png(img: Image.Image, path: pathlib.Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    img.save(path, optimize=True)
    print(f"wrote {path.relative_to(ROOT)} {img.size[0]}x{img.size[1]}")


def app_icon() -> Image.Image:
    S = 1024
    SS = 4  # supersampling
    N = S * SS
    # Apple icon grid: 824 px body centred in the 1024 canvas.
    inset = 100 * SS
    radius = int((N - 2 * inset) * 0.225)
    box = [inset, inset, N - inset, N - inset]

    mask = Image.new("L", (N, N), 0)
    ImageDraw.Draw(mask).rounded_rectangle(box, radius=radius, fill=255)

    # Soft drop shadow.
    shadow = Image.new("RGBA", (N, N), (3, 21, 56, 0))
    sm = mask.point(lambda v: v * 70 // 255).filter(ImageFilter.GaussianBlur(14 * SS))
    shadow.putalpha(sm)
    canvas = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    canvas.alpha_composite(shadow, (0, 10 * SS))

    # Body: white, fading to a cool light blue at the bottom.
    top, bottom = (255, 255, 255), (228, 237, 245)
    grad = Image.new("RGB", (1, N))
    for y in range(N):
        t = min(max((y - inset) / (N - 2 * inset), 0.0), 1.0)
        grad.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)))
    body = grad.resize((N, N)).convert("RGBA")
    body.putalpha(mask)
    canvas.alpha_composite(body)

    # Hairline edge so the white body still reads on white backgrounds.
    edge = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    ImageDraw.Draw(edge).rounded_rectangle(
        box, radius=radius, outline=(3, 21, 56, 28), width=3 * SS
    )
    canvas.alpha_composite(edge)

    # The mark, centred.
    mark = render(PKG / "mark.svg", height=600 * SS)
    canvas.alpha_composite(mark, ((N - mark.width) // 2, (N - mark.height) // 2))
    return canvas.resize((S, S), Image.LANCZOS)


def main() -> None:
    save_png(app_icon(), PKG / "icon.png")
    save_png(render(PKG / "logo.svg", width=760), ASSETS / "logo.png")
    save_png(render(PKG / "mark.svg", height=44), ASSETS / "mark.png")


if __name__ == "__main__":
    main()
