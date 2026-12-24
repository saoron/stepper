#!/usr/bin/env python3
"""Regenerate the raster brand assets from the SVG sources.

    python3 packaging/make_assets.py

Needs rsvg-convert (brew install librsvg) and Pillow.

Sources:   packaging/logo.svg  (mark + wordmark)
           packaging/mark.svg  (mark only)
Outputs:   packaging/icon.png           1024x1024 app icon (mark on a white squircle)
           packaging/windows/stepper.ico  Windows icon, 16-256 px
           crates/app/assets/logo.png   logo for the empty window, 2x of 380 pt wide
           crates/app/assets/mark.png   toolbar mark, 2x of 22 pt tall
"""
import io
import pathlib
import struct
import subprocess

from PIL import Image, ImageDraw, ImageFilter

ROOT = pathlib.Path(__file__).resolve().parent.parent
PKG = ROOT / "packaging"
ASSETS = ROOT / "crates" / "app" / "assets"


def render(svg: pathlib.Path, *, width=None, height=None, on_dark=False) -> Image.Image:
    """`on_dark` draws the navy wordmark and outline in white."""
    source = svg.read_text()
    if on_dark:
        source = source.replace("#031538", "#f4f4f6")
    args = ["rsvg-convert"]
    if width:
        args += ["-w", str(width)]
    if height:
        args += ["-h", str(height)]
    png = subprocess.run(args, input=source.encode(), check=True, capture_output=True).stdout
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


def windows_icon_image(size: int) -> Image.Image:
    """One size of the Windows icon. Windows icons fill more of the canvas
    than Apple's; the smallest sizes drop the margin and enlarge the mark
    so it stays readable (the plate keeps it visible on dark taskbars)."""
    SS = 4
    N = size * SS
    small = size <= 24
    canvas = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    inset = 0 if small else round(N * 0.04)
    radius = round((N - 2 * inset) * 0.2)
    box = [inset, inset, N - inset - 1, N - inset - 1]
    mask = Image.new("L", (N, N), 0)
    ImageDraw.Draw(mask).rounded_rectangle(box, radius=radius, fill=255)
    top, bottom = (255, 255, 255), (228, 237, 245)
    grad = Image.new("RGB", (1, N))
    for y in range(N):
        t = min(max((y - inset) / (N - 2 * inset), 0.0), 1.0)
        grad.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)))
    body = grad.resize((N, N)).convert("RGBA")
    body.putalpha(mask)
    canvas.alpha_composite(body)
    edge = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    ImageDraw.Draw(edge).rounded_rectangle(
        box, radius=radius, outline=(3, 21, 56, 60), width=max(SS, N // 128)
    )
    canvas.alpha_composite(edge)
    mark = render(PKG / "mark.svg", height=round(N * (0.84 if small else 0.7)))
    canvas.alpha_composite(mark, ((N - mark.width) // 2, (N - mark.height) // 2))
    return canvas.resize((size, size), Image.LANCZOS)


def save_ico(path: pathlib.Path, sizes) -> None:
    """An .ico of PNG-compressed images (Windows Vista and later)."""
    pngs = []
    for size in sizes:
        buf = io.BytesIO()
        windows_icon_image(size).save(buf, format="PNG", optimize=True)
        pngs.append((size, buf.getvalue()))
    out = struct.pack("<HHH", 0, 1, len(pngs))
    offset = 6 + 16 * len(pngs)
    for size, data in pngs:
        dim = 0 if size >= 256 else size
        out += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    out += b"".join(data for _, data in pngs)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(out)
    print(f"wrote {path.relative_to(ROOT)} {', '.join(str(s) for s in sizes)}")


def main() -> None:
    save_png(app_icon(), PKG / "icon.png")
    save_ico(PKG / "windows" / "stepper.ico", [16, 20, 24, 32, 40, 48, 64, 96, 128, 256])
    save_png(render(PKG / "logo.svg", width=760, on_dark=True), ASSETS / "logo.png")
    save_png(render(PKG / "mark.svg", height=44, on_dark=True), ASSETS / "mark.png")


if __name__ == "__main__":
    main()
