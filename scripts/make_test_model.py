#!/usr/bin/env python3
"""Write testdata/stairs.step, a small public STEP assembly for tests and CI.

    python3 scripts/make_test_model.py

Structure (all boxes, AP214, millimetres):

    Stepper test assembly
    ├── Base plate
    ├── Stairs            (a sub-assembly)
    │   └── Block × 10    (one part, placed ten times)
    └── Cube

It covers the assembly tree, instancing, placements and colours with
nothing but planar faces, so the expected counts are exact: 3 parts
(18 faces) placed as 12 instances, 144 triangles.
"""
import pathlib

OUT = pathlib.Path(__file__).resolve().parent.parent / "testdata" / "stairs.step"


class Writer:
    def __init__(self):
        self.lines = []

    def add(self, text: str) -> int:
        self.lines.append(text)
        return len(self.lines)

    def ref(self, n: int) -> str:
        return f"#{n}"

    def point(self, p) -> int:
        return self.add("CARTESIAN_POINT('',(%s));" % ",".join(f"{v:.1f}" for v in p))

    def direction(self, d) -> int:
        return self.add("DIRECTION('',(%s));" % ",".join(f"{v:.1f}" for v in d))

    def axis(self, origin=(0, 0, 0), z=(0, 0, 1), x=(1, 0, 0)) -> int:
        p, dz, dx = self.point(origin), self.direction(z), self.direction(x)
        return self.add(f"AXIS2_PLACEMENT_3D('',#{p},#{dz},#{dx});")

    def text(self) -> str:
        body = "\n".join(f"#{i}={line}" for i, line in enumerate(self.lines, 1))
        return (
            "ISO-10303-21;\nHEADER;\n"
            "FILE_DESCRIPTION(('Stepper test model'),'2;1');\n"
            "FILE_NAME('stairs.step','2026-01-01T00:00:00',(''),(''),"
            "'make_test_model.py','','');\n"
            "FILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));\n"
            f"ENDSEC;\nDATA;\n{body}\nENDSEC;\nEND-ISO-10303-21;\n"
        )


def box(w: Writer, name: str, size) -> int:
    """A MANIFOLD_SOLID_BREP box from the origin to `size`."""
    dx, dy, dz = size
    verts = {}
    for i in (0, 1):
        for j in (0, 1):
            for k in (0, 1):
                p = w.point((i * dx, j * dy, k * dz))
                verts[(i, j, k)] = w.add(f"VERTEX_POINT('',#{p});")
    edges = {}

    def edge(a, b):
        key = (min(a, b), max(a, b))
        if key not in edges:
            lo, hi = key
            start = tuple(c * s for c, s in zip(lo, size))
            d = tuple(h - l for h, l in zip(hi, lo))
            length = sum(abs(c * s) for c, s in zip(d, size))
            p = w.point(start)
            v = w.add(f"VECTOR('',#{w.direction(d)},{length:.1f});")
            line = w.add(f"LINE('',#{p},#{v});")
            edges[key] = w.add(f"EDGE_CURVE('',#{verts[lo]},#{verts[hi]},#{line},.T.);")
        forward = (a, b) == (min(a, b), max(a, b))
        return w.add(f"ORIENTED_EDGE('',*,*,#{edges[(min(a, b), max(a, b))]},{'.T.' if forward else '.F.'});")

    # Corner loops, counter-clockwise seen from outside, with outward normals.
    faces = [
        ([(0, 0, 0), (0, 1, 0), (1, 1, 0), (1, 0, 0)], (0, 0, -1)),
        ([(0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)], (0, 0, 1)),
        ([(0, 0, 0), (1, 0, 0), (1, 0, 1), (0, 0, 1)], (0, -1, 0)),
        ([(0, 1, 0), (0, 1, 1), (1, 1, 1), (1, 1, 0)], (0, 1, 0)),
        ([(0, 0, 0), (0, 0, 1), (0, 1, 1), (0, 1, 0)], (-1, 0, 0)),
        ([(1, 0, 0), (1, 1, 0), (1, 1, 1), (1, 0, 1)], (1, 0, 0)),
    ]
    face_ids = []
    for loop, n in faces:
        oes = [edge(loop[i], loop[(i + 1) % 4]) for i in range(4)]
        el = w.add("EDGE_LOOP('',(%s));" % ",".join(f"#{e}" for e in oes))
        bound = w.add(f"FACE_OUTER_BOUND('',#{el},.T.);")
        origin = tuple(c * s for c, s in zip(loop[0], size))
        ref = (1, 0, 0) if n[0] == 0 else (0, 1, 0)
        plane = w.add(f"PLANE('',#{w.axis(origin, n, ref)});")
        face_ids.append(w.add(f"ADVANCED_FACE('',(#{bound}),#{plane},.T.);"))
    shell = w.add("CLOSED_SHELL('',(%s));" % ",".join(f"#{f}" for f in face_ids))
    return w.add(f"MANIFOLD_SOLID_BREP('{name}',#{shell});")


def main() -> None:
    w = Writer()
    app = w.add("APPLICATION_CONTEXT('automotive design');")
    w.add(f"APPLICATION_PROTOCOL_DEFINITION('international standard','automotive_design',2000,#{app});")
    mm = w.add("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));")
    rad = w.add("(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.));")
    sr = w.add("(NAMED_UNIT(*)SI_UNIT($,.STERADIAN.)SOLID_ANGLE_UNIT());")
    unc = w.add(
        f"UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-07),#{mm},"
        "'distance_accuracy_value','confusion accuracy');"
    )
    ctx = w.add(
        f"(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#{unc}))"
        f"GLOBAL_UNIT_ASSIGNED_CONTEXT((#{mm},#{rad},#{sr}))"
        "REPRESENTATION_CONTEXT('Context3D','3D Context with UNIT and UNCERTAINTY'));"
    )
    prod_ctx = w.add(f"PRODUCT_CONTEXT('',#{app},'mechanical');")
    pd_ctx = w.add(f"PRODUCT_DEFINITION_CONTEXT('part definition',#{app},'design');")
    styled = []

    def product(name: str, solid=None, colour=None):
        p = w.add(f"PRODUCT('{name}','{name}','',(#{prod_ctx}));")
        pdf = w.add(f"PRODUCT_DEFINITION_FORMATION('','',#{p});")
        pd = w.add(f"PRODUCT_DEFINITION('design','',#{pdf},#{pd_ctx});")
        pds = w.add(f"PRODUCT_DEFINITION_SHAPE('','',#{pd});")
        origin = w.axis()
        if solid is None:
            rep = w.add(f"SHAPE_REPRESENTATION('{name}',(#{origin}),#{ctx});")
        else:
            rep = w.add(f"ADVANCED_BREP_SHAPE_REPRESENTATION('{name}',(#{origin},#{solid}),#{ctx});")
            r, g, b = colour
            rgb = w.add(f"COLOUR_RGB('',{r:.3f},{g:.3f},{b:.3f});")
            fasc = w.add(f"FILL_AREA_STYLE_COLOUR('',#{rgb});")
            fas = w.add(f"FILL_AREA_STYLE('',(#{fasc}));")
            ssfa = w.add(f"SURFACE_STYLE_FILL_AREA(#{fas});")
            sss = w.add(f"SURFACE_SIDE_STYLE('',(#{ssfa}));")
            ssu = w.add(f"SURFACE_STYLE_USAGE(.BOTH.,#{sss});")
            psa = w.add(f"PRESENTATION_STYLE_ASSIGNMENT((#{ssu}));")
            styled.append(w.add(f"STYLED_ITEM('color',(#{psa}),#{solid});"))
        w.add(f"SHAPE_DEFINITION_REPRESENTATION(#{pds},#{rep});")
        return {"pd": pd, "rep": rep, "origin": origin}

    count = [0]

    def place(parent, child, at, name):
        count[0] += 1
        axis = w.axis(at)
        nauo = w.add(
            f"NEXT_ASSEMBLY_USAGE_OCCURRENCE('NAUO{count[0]}','{name}','',"
            f"#{parent['pd']},#{child['pd']},$);"
        )
        pds = w.add(f"PRODUCT_DEFINITION_SHAPE('Placement','',#{nauo});")
        idt = w.add(f"ITEM_DEFINED_TRANSFORMATION('','',#{child['origin']},#{axis});")
        rel = w.add(
            f"(REPRESENTATION_RELATIONSHIP('','',#{child['rep']},#{parent['rep']})"
            f"REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#{idt})"
            "SHAPE_REPRESENTATION_RELATIONSHIP());"
        )
        w.add(f"CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#{rel},#{pds});")

    top = product("Stepper test assembly")
    plate = product("Base plate", box(w, "Base plate", (140, 80, 6)), (0.80, 0.83, 0.87))
    stairs = product("Stairs")
    block = product("Block", box(w, "Block", (24, 60, 12)), (0.0, 0.443, 0.957))
    cube = product("Cube", box(w, "Cube", (24, 24, 24)), (0.0, 0.60, 0.965))

    place(top, plate, (0, 0, 0), "Base plate")
    place(top, stairs, (8, 10, 6), "Stairs")
    place(top, cube, (110, 28, 6), "Cube")
    n = 0
    for col in range(4):
        for level in range(col + 1):
            n += 1
            place(stairs, block, (col * 26, 0, level * 12), f"Block {n}")

    w.add(
        "MECHANICAL_DESIGN_GEOMETRIC_PRESENTATION_REPRESENTATION('',(%s),#%d);"
        % (",".join(f"#{s}" for s in styled), ctx)
    )
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(w.text())
    print(f"wrote {OUT} ({OUT.stat().st_size} bytes, {len(w.lines)} entities)")


if __name__ == "__main__":
    main()
