#!/usr/bin/env python3
"""Write testdata/drawing.dxf: a small, made-up 2D drawing that exercises
the DXF reader, plus the same drawing as binary DXF (layers on / off / frozen, colours, blocks with BYBLOCK
contents and attributes, arrays, arcs and bulges, splines, ellipses, wide
polylines, solid and pattern hatches, SOLID, TEXT and MTEXT alignment, and a
dimension).

Needs ezdxf (`pip install ezdxf`); the generated file is committed, so the
tests do not.
"""

import pathlib

import ezdxf
from ezdxf.enums import TextEntityAlignment

OUT = pathlib.Path(__file__).resolve().parent.parent / "testdata" / "drawing.dxf"
OUT_BINARY = OUT.with_name("drawing-binary.dxf")


def main() -> None:
    doc = ezdxf.new("R2018", setup=True, units=4)  # millimetres
    msp = doc.modelspace()

    layers = {
        "Outline": 7,  # white: drawn as ink on a light background
        "Holes": 5,
        "Hatch": 8,
        "Text": 3,
        "Dims": 30,
        "Fill": 1,
        "Construction": 4,
        "Frozen": 6,
    }
    for name, color in layers.items():
        doc.layers.add(name, color=color)
    doc.layers.get("Construction").off()
    doc.layers.get("Frozen").freeze()

    # Plate outline with rounded corners (bulge 0.4142 = 90 degree arcs).
    r, w, h = 6.0, 120.0, 80.0
    b = 0.41421356
    msp.add_lwpolyline(
        [
            (r, 0, 0, 0, 0), (w - r, 0, 0, 0, b),
            (w, r, 0, 0, 0), (w, h - r, 0, 0, b),
            (w - r, h, 0, 0, 0), (r, h, 0, 0, b),
            (0, h - r, 0, 0, 0), (0, r, 0, 0, b),
        ],
        format="xyseb",
        close=True,
        dxfattribs={"layer": "Outline"},
    )

    # A bolt symbol: circle and cross in BYBLOCK colour, on layer 0.
    bolt = doc.blocks.new("BOLT", base_point=(0, 0))
    bolt.add_circle((0, 0), 3, dxfattribs={"layer": "0", "color": 0})
    bolt.add_line((-4.5, 0), (4.5, 0), dxfattribs={"layer": "0", "color": 0})
    bolt.add_line((0, -4.5), (0, 4.5), dxfattribs={"layer": "0", "color": 0})
    bolt.add_attdef("TAG", (3.5, 3.5), dxfattribs={"height": 2.5, "layer": "0"})
    for i, (x, y) in enumerate([(10, 10), (110, 10), (110, 70), (10, 70)]):
        ref = msp.add_blockref("BOLT", (x, y), dxfattribs={"layer": "Holes"})
        ref.add_auto_attribs({"TAG": f"H{i + 1}"})

    # A 2 x 3 array of small pins (MINSERT), rotated a little.
    pin = doc.blocks.new("PIN", base_point=(0, 0))
    pin.add_circle((0, 0), 1.0, dxfattribs={"layer": "0"})
    arr = msp.add_blockref(
        "PIN", (84, 24), dxfattribs={"layer": "Holes", "rotation": 0, "color": 2}
    )
    arr.grid(size=(3, 2), spacing=(6, 6))

    # Centre bore, an arc around it, and an obround slot.
    msp.add_circle((60, 40), 15, dxfattribs={"layer": "Holes"})
    msp.add_arc((60, 40), 20, 200, 340, dxfattribs={"layer": "Outline"})
    msp.add_lwpolyline(
        [(25, 52, 1.0), (45, 52, 0), (45, 60, 1.0), (25, 60, 0)],
        format="xyb",
        close=True,
        dxfattribs={"layer": "Holes"},
    )

    # Section hatch (ANSI31) on a square with a round hole.
    hatch = msp.add_hatch(color=256, dxfattribs={"layer": "Hatch"})
    hatch.set_pattern_fill("ANSI31", scale=0.5)
    hatch.paths.add_polyline_path([(14, 20), (34, 20), (34, 40), (14, 40)], is_closed=True)
    edge = hatch.paths.add_edge_path()
    edge.add_arc((24, 30), 4, 0, 360)

    # Solid fill: a triangle with a triangular hole.
    fill = msp.add_hatch(color=256, dxfattribs={"layer": "Fill"})
    fill.paths.add_polyline_path([(90, 50), (106, 50), (98, 64)], is_closed=True)
    fill.paths.add_polyline_path([(95, 53), (101, 53), (98, 58)], is_closed=True)

    # SOLID quad (corner order 1, 2, 4, 3) and a wide polyline "trace".
    msp.add_solid([(40, 8), (52, 8), (40, 14), (52, 14)], dxfattribs={"layer": "Fill"})
    msp.add_lwpolyline(
        [(56, 8), (70, 8), (76, 14)], dxfattribs={"layer": "Fill", "const_width": 1.5}
    )

    # Curves: an ellipse and a spline through fit points.
    msp.add_ellipse((60, 70), major_axis=(10, 0), ratio=0.4, dxfattribs={"layer": "Outline"})
    msp.add_spline(
        [(20, 70), (28, 76), (36, 66), (44, 74)], dxfattribs={"layer": "Outline"}
    )

    # Text: aligned single lines and a wrapped MTEXT note.
    msp.add_text(
        "MOUNTING PLATE", height=5, dxfattribs={"layer": "Text"}
    ).set_placement((60, -12), align=TextEntityAlignment.MIDDLE_CENTER)
    msp.add_text(
        "%%c30 BORE", height=2.5, dxfattribs={"layer": "Text", "rotation": 90}
    ).set_placement((80, 32))
    msp.add_text("SCALE 1:1", height=2.5, dxfattribs={"layer": "Text"}).set_placement(
        (120, -12), align=TextEntityAlignment.BOTTOM_RIGHT
    )
    msp.add_mtext(
        "NOTES:\\PBreak all sharp edges.\\PMaterial: aluminium, 3 mm.",
        dxfattribs={"layer": "Text", "char_height": 2.5, "width": 40, "insert": (0, -20)},
    )

    # A linear dimension across the plate (its picture is an anonymous block).
    dim = msp.add_linear_dim(
        base=(0, 90), p1=(0, 80), p2=(120, 80), dxfattribs={"layer": "Dims"}
    )
    dim.render()

    # Hidden content: a construction line (layer off) and a frozen circle.
    msp.add_line((0, 40), (120, 40), dxfattribs={"layer": "Construction"})
    msp.add_circle((60, 40), 30, dxfattribs={"layer": "Frozen"})

    doc.header["$INSUNITS"] = 4
    doc.saveas(OUT)
    doc.saveas(OUT_BINARY, fmt="bin")
    for p in (OUT, OUT_BINARY):
        print(f"wrote {p} ({p.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
