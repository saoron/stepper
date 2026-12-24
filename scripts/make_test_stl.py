#!/usr/bin/env python3
"""Write testdata/solids.stl and testdata/solids-binary.stl: a made-up 40 x 20
x 10 mm block with a pin (radius 5, 15 high) standing on it.

The ASCII file holds them as two solids. The binary file holds the same
triangles as one, coloured per facet the VisCAM way (block blue, pin red),
and its header opens with "solid", as many exporters' do.

Standard library only; the generated files are committed.
"""

import math
import pathlib
import struct

OUT = pathlib.Path(__file__).resolve().parent.parent / "testdata"
SIDES = 32


def block(w, d, h):
    p = [(x, y, z) for z in (0, h) for y in (0, d) for x in (0, w)]
    quads = [(0, 2, 3, 1), (4, 5, 7, 6), (0, 1, 5, 4), (2, 6, 7, 3), (0, 4, 6, 2), (1, 3, 7, 5)]
    for a, b, c, d in quads:
        yield p[a], p[b], p[c]
        yield p[a], p[c], p[d]


def pin(cx, cy, z0, z1, r):
    ring = [
        (round(cx + r * math.cos(t), 6), round(cy + r * math.sin(t), 6))
        for t in (2 * math.pi * i / SIDES for i in range(SIDES))
    ]
    for (ax, ay), (bx, by) in zip(ring, ring[1:] + ring[:1]):
        yield (ax, ay, z0), (bx, by, z0), (bx, by, z1)
        yield (ax, ay, z0), (bx, by, z1), (ax, ay, z1)
        yield (cx, cy, z1), (ax, ay, z1), (bx, by, z1)
        yield (cx, cy, z0), (bx, by, z0), (ax, ay, z0)


def normal(t):
    (a, b, c) = t
    u = [b[i] - a[i] for i in range(3)]
    v = [c[i] - a[i] for i in range(3)]
    n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
    length = math.hypot(*n)
    return [x / length for x in n]


solids = [("Block", list(block(40, 20, 10)), 0x801F), ("Pin", list(pin(20, 10, 10, 25, 5)), 0xFC00)]

with open(OUT / "solids.stl", "w", newline="\n") as f:
    for name, tris, _ in solids:
        f.write(f"solid {name}\n")
        for t in tris:
            f.write("  facet normal {:.6e} {:.6e} {:.6e}\n    outer loop\n".format(*normal(t)))
            for v in t:
                f.write("      vertex {:.6e} {:.6e} {:.6e}\n".format(*v))
            f.write("    endloop\n  endfacet\n")
        f.write(f"endsolid {name}\n")

with open(OUT / "solids-binary.stl", "wb") as f:
    f.write(b"solid made by make_test_stl.py".ljust(80, b" "))
    f.write(struct.pack("<I", sum(len(s[1]) for s in solids)))
    for _, tris, color in solids:
        for t in tris:
            f.write(struct.pack("<12fH", *normal(t), *(c for v in t for c in v), color))
