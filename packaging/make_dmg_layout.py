#!/usr/bin/env python3
"""Regenerate the look of the macOS disk image's "drag to Applications" window.

    python3 packaging/make_dmg_layout.py        (on a Mac)

Needs rsvg-convert, Pillow, ds_store and mac_alias (pip install ds_store).

Outputs, copied into every disk image by scripts/dmg.sh:
    packaging/dmg/background.tiff   the window's picture, 1x and 2x
    packaging/dmg/DS_Store          Finder's window size and icon positions

The layout finds its picture by volume name and path, so the volume must be
called "Stepper" and the picture ".background.tiff".
"""
import io
import pathlib
import plistlib
import subprocess
import tempfile

from ds_store import DSStore
from mac_alias import Alias
from PIL import Image, ImageDraw, ImageFont

OUT = pathlib.Path(__file__).resolve().parent / "dmg"
VOLUME = pathlib.Path("/Volumes/Stepper")
W, H = 660, 430
TITLE_BAR = 28
ICON = 128
# Icon centres; the name sits below each.
APP, APPS = (170, 238), (490, 238)
CARD_W, CARD_H = 208, 206

FONT = "/System/Library/Fonts/SFNS.ttf"
NAVY, GREY = (0x24, 0x30, 0x4A), (0x5C, 0x68, 0x7E)


def svg() -> str:
    cards = "".join(
        f'<rect x="{x - CARD_W / 2}" y="{y - 92}" width="{CARD_W}" height="{CARD_H}" rx="30" '
        f'fill="#fff" filter="url(#shadow)"/>'
        for x, y in (APP, APPS)
    )
    y = APP[1]
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}">
<defs>
 <linearGradient id="sky" x2="0" y2="1"><stop stop-color="#c3dade"/><stop offset="1" stop-color="#f0f7ff"/></linearGradient>
 <filter id="shadow" x="-30%" y="-30%" width="160%" height="170%">
  <feDropShadow dx="0" dy="8" stdDeviation="12" flood-color="#28467f" flood-opacity=".16"/></filter>
</defs>
<rect width="{W}" height="{H}" fill="url(#sky)"/>
{cards}
<circle cx="330" cy="{y}" r="27" fill="#0062ff"/>
<path d="M319 {y}H341M332.5 {y - 8.5}L341 {y}L332.5 {y + 8.5}" fill="none" stroke="#fff"
 stroke-width="2.8" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"""


def background(scale: int) -> Image.Image:
    png = subprocess.run(
        ["rsvg-convert", "-w", str(W * scale)], input=svg().encode(), check=True, capture_output=True
    ).stdout
    img = Image.open(io.BytesIO(png)).convert("RGB")
    draw = ImageDraw.Draw(img)

    def text(y: float, s: str, size: float, weight: int, color) -> None:
        font = ImageFont.truetype(FONT, round(size * scale))
        values = {b"Weight": weight, b"Optical Size": size}
        font.set_variation_by_axes([values.get(a["name"], a["default"]) for a in font.get_variation_axes()])
        draw.text((W * scale / 2, y * scale), s, font=font, fill=color, anchor="mm")

    text(54, "Drag Stepper to Applications", 26, 640, NAVY)
    text(88, "Then open it from there. That’s all.", 14, 400, GREY)
    return img


def main() -> None:
    OUT.mkdir(exist_ok=True)
    tiff = OUT / "background.tiff"
    with tempfile.TemporaryDirectory() as tmp:
        tmp = pathlib.Path(tmp)
        background(1).save(tmp / "bg.png", dpi=(72, 72))
        background(2).save(tmp / "bg@2x.png", dpi=(144, 144))
        subprocess.run(
            ["tiffutil", "-cathidpicheck", tmp / "bg.png", tmp / "bg@2x.png", "-out", tmp / "raw.tiff"],
            check=True, capture_output=True,
        )
        subprocess.run(["tiffutil", "-lzw", tmp / "raw.tiff", "-out", tiff], check=True, capture_output=True)

        # The picture's alias has to be made on a volume of the right name.
        if VOLUME.exists():
            raise SystemExit(f"{VOLUME} is in use: eject it first")
        stage = tmp / "stage"
        stage.mkdir()
        (stage / ".background.tiff").write_bytes(tiff.read_bytes())
        dmg = tmp / "layout.dmg"
        subprocess.run(["hdiutil", "create", "-quiet", "-volname", "Stepper", "-fs", "HFS+",
                        "-srcfolder", stage, "-format", "UDRW", dmg], check=True)
        subprocess.run(["hdiutil", "attach", "-quiet", "-nobrowse", dmg], check=True)
        try:
            picture = str(VOLUME / ".background.tiff")
            alias = Alias.for_file(picture).to_bytes()
        finally:
            subprocess.run(["hdiutil", "detach", "-quiet", VOLUME], check=True)

        store = tmp / "DS_Store"
        with DSStore.open(str(store), "w+") as d:
            d["."]["bwsp"] = {
                "WindowBounds": f"{{{{240, 180}}, {{{W}, {H + TITLE_BAR}}}}}",
                "ShowToolbar": False, "ShowSidebar": False, "ShowStatusBar": False,
                "ShowPathbar": False, "ShowTabView": False, "ContainerShowSidebar": False,
                "PreviewPaneVisibility": False, "SidebarWidth": 0,
            }
            d["."]["icvp"] = {
                "viewOptionsVersion": 1, "arrangeBy": "none", "iconSize": float(ICON),
                "textSize": 13.0, "labelOnBottom": True, "showIconPreview": False,
                "showItemInfo": False, "gridSpacing": 100.0, "gridOffsetX": 0.0, "gridOffsetY": 0.0,
                "backgroundType": 2, "backgroundImageAlias": alias,
                "backgroundColorRed": 1.0, "backgroundColorGreen": 1.0, "backgroundColorBlue": 1.0,
            }
            # Without this Finder leaves the picture out. (It does so too with a
            # "pBBk" bookmark, which only holds for the volume it was made on.)
            d["."]["icvl"] = ("type", b"icnv")
            d["."]["vSrn"] = ("long", 1)
            d["Stepper.app"]["Iloc"] = APP
            d["Applications"]["Iloc"] = APPS
        (OUT / "DS_Store").write_bytes(store.read_bytes())
    print("wrote packaging/dmg/background.tiff and packaging/dmg/DS_Store")


if __name__ == "__main__":
    main()
