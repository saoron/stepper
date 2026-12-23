#!/usr/bin/env python3
"""Write testdata/assembly.glb: a small, made-up glTF assembly that exercises
the GLB reader, and the same model compressed with meshopt:
assembly-meshopt.glb (EXT_meshopt_compression, codec version 0) and
assembly-meshopt-v1.glb (KHR_meshopt_compression, version 1: channel modes,
control modes and the colour filter).

The model has two scene roots, matrix and TRS transforms, a mesh used twice,
EXT_mesh_gpu_instancing, KHR_node_visibility, materials (opaque, BLEND, MASK
kept and MASK cut away, none), COLOR_0, KHR_mesh_quantization, meshes
without normals, a triangle strip and fan, a line loop, points, a sparse
accessor, u8 / u16 / u32 indices and an interleaved buffer view. It is in
metres and Y-up, as glTF asks; Stepper shows it in millimetres, Z-up.

The meshopt encoders below are ports of meshoptimizer's
(https://github.com/zeux/meshoptimizer, MIT, Arseny Kapoulkine)
meshopt_encodeVertexBuffer, meshopt_encodeIndexBuffer,
meshopt_encodeIndexSequence and filter encoders.

Standard library only; the generated files are committed.
"""

import json
import math
import pathlib
import struct

OUT = pathlib.Path(__file__).resolve().parent.parent / "testdata"

FLOAT, BYTE, UBYTE, SHORT, USHORT, UINT = 5126, 5120, 5121, 5122, 5123, 5125
ARRAY, ELEMENTS = 34962, 34963

# ---------------------------------------------------------------------------
# meshopt: vertex codec


def zigzag(v, bits):
    m = (1 << bits) - 1
    return ((v << 1) ^ -(v >> (bits - 1))) & m


def group_measure(g, bits):
    if bits == 0:
        return 0 if not any(g) else 1 << 30
    if bits == 8:
        return 16
    sentinel = (1 << bits) - 1
    return 2 * bits + sum(1 for x in g if x >= sentinel)


def group_encode(g, bits):
    if bits == 0:
        return b""
    if bits == 8:
        return bytes(g)
    sentinel = (1 << bits) - 1
    per = 8 // bits
    out = bytearray()
    for i in range(0, 16, per):
        byte = 0
        for x in g[i : i + per]:
            byte = (byte << bits) | min(x, sentinel)
        if bits == 1:  # 1-bit groups are stored least significant bit first
            byte = int(f"{byte:08b}"[::-1], 2)
        out.append(byte)
    out += bytes(x for x in g if x >= sentinel)
    return bytes(out)


def encode_bytes(buf, bits):
    """Groups of 16 bytes, each with the cheapest of the four bit widths."""
    groups = len(buf) // 16
    header = bytearray((groups + 3) // 4)
    body = bytearray()
    last_bits = -1
    for gi in range(groups):
        g = buf[gi * 16 : gi * 16 + 16]
        best_k, best = 3, group_measure(g, bits[3])
        for k in range(3):
            s = group_measure(g, bits[k])
            if s < best or (s == best and bits[k] == last_bits and bits[best_k] != 8):
                best_k, best = k, s
        header[gi // 4] |= best_k << ((gi % 4) * 2)
        body += group_encode(g, bits[best_k])
        last_bits = bits[best_k]
    return bytes(header + body)


BITS_V0 = [0, 2, 4, 8]
BITS_V1 = [0, 1, 2, 4, 8]


def estimate_control(buf, count):
    if not any(buf):
        return 2  # all zero
    header = (len(buf) // 16 + 3) // 4
    est0 = est1 = header
    for gi in range(0, len(buf), 16):
        g = buf[gi : gi + 16]
        s = {b: group_measure(g, b) for b in (0, 1, 2, 4, 8)}
        s124 = min(s[1], s[2], s[4])
        est0 += min(s124, s[0])
        est1 += min(s124, s[8])
    if est0 < count or est1 < count:
        return 0 if est0 < est1 else 1
    return 3  # literal


def deltas(block, prev, k, channel, n, stride):
    """The four byte columns k..k+3 of a block, as deltas from the vertex
    before: bytes (0), 16-bit words (1) or rotated 32-bit xor (2)."""
    cols = [[0] * n for _ in range(4)]
    for i in range(n):
        v = block[i * stride : (i + 1) * stride]
        mode = channel & 3
        if mode == 0:
            for j in range(4):
                cols[j][i] = zigzag((v[k + j] - prev[k + j]) & 0xFF, 8)
        elif mode == 1:
            for j in (0, 2):
                a = v[k + j] | v[k + j + 1] << 8
                b = prev[k + j] | prev[k + j + 1] << 8
                z = zigzag((a - b) & 0xFFFF, 16)
                cols[j][i], cols[j + 1][i] = z & 0xFF, z >> 8
        else:
            rot = channel >> 4
            x = int.from_bytes(v[k : k + 4], "little") ^ int.from_bytes(
                prev[k : k + 4], "little"
            )
            x = ((x << rot) | (x >> ((32 - rot) & 31))) & 0xFFFFFFFF
            for j in range(4):
                cols[j][i] = (x >> (8 * j)) & 0xFF
        prev = v
    return cols


def encode_block(block, n, stride, prev, channels, version):
    aligned = (n + 15) & ~15
    control = bytearray(stride // 4 if version else 0)
    body = bytearray()
    for k in range(0, stride, 4):
        cols = deltas(block, prev, k, channels[k // 4] if version else 0, n, stride)
        for j in range(4):
            col = cols[j] + [0] * (aligned - n)
            if version == 0:
                body += encode_bytes(col, BITS_V0)
                continue
            ctrl = estimate_control(col, n)
            control[k // 4] |= ctrl << (j * 2)
            if ctrl == 3:
                body += bytes(col[:n])
            elif ctrl != 2:
                body += encode_bytes(col, BITS_V1[ctrl : ctrl + 4])
    return bytes(control + body)


def blocks(data, count, stride):
    size = min((8192 // stride) & ~15, 256)
    prev = data[:stride]
    for off in range(0, count, size):
        n = min(size, count - off)
        block = data[off * stride : (off + n) * stride]
        yield block, n, prev
        prev = block[(n - 1) * stride :]


def choose_channels(data, count, stride):
    """Per 4-byte column, the channel mode that encodes smallest."""
    out = []
    for k in range(0, stride, 4):
        best, best_size = 0, None
        for ch in [0, 1] + [2 | rot << 4 for rot in range(8)]:
            size = 0
            for block, n, prev in blocks(data, count, stride):
                aligned = (n + 15) & ~15
                for col in deltas(block, prev, k, ch, n, stride):
                    col = col + [0] * (aligned - n)
                    ctrl = estimate_control(col, n)
                    if ctrl == 3:
                        size += n
                    elif ctrl != 2:
                        size += len(encode_bytes(col, BITS_V1[ctrl : ctrl + 4]))
            if best_size is None or size < best_size:
                best, best_size = ch, size
        out.append(best)
    return out


def encode_vertices(data, count, stride, version):
    assert stride % 4 == 0 and len(data) == count * stride
    channels = choose_channels(data, count, stride) if version and count > 1 else [0] * (stride // 4)
    out = bytearray([0xA0 | version])
    for block, n, prev in blocks(data, count, stride):
        out += encode_block(block, n, stride, prev, channels, version)
    tail = stride + (stride // 4 if version else 0)
    out += bytes(max(0, (24 if version else 32) - tail))
    out += data[:stride]
    if version:
        out += bytes(channels)
    return bytes(out), channels


# ---------------------------------------------------------------------------
# meshopt: index codecs


def vbyte(v):
    out = bytearray()
    while True:
        out.append((v & 127) | (128 if v > 127 else 0))
        v >>= 7
        if not v:
            return bytes(out)


def index_delta(index, last):
    d = (index - last) & 0xFFFFFFFF
    return vbyte(((d << 1) ^ (0xFFFFFFFF if d >> 31 else 0)) & 0xFFFFFFFF)


CODEAUX = [0x00, 0x76, 0x87, 0x56, 0x67, 0x78, 0xA9, 0x86,
           0x65, 0x89, 0x68, 0x98, 0x01, 0x69, 0x00, 0x00]


def encode_triangles(indices):
    """meshopt_encodeIndexBuffer, version 1."""
    assert len(indices) % 3 == 0
    edges = [(0xFFFFFFFF, 0xFFFFFFFF)] * 16
    verts = [0xFFFFFFFF] * 16
    eo = vo = 0
    nxt = last = 0
    codes = bytearray()
    data = bytearray()
    rotations = [0, 1, 2, 0, 1]

    def edge_hit(a, b, c):
        for i in range(16):
            e = edges[(eo - 1 - i) & 15]
            for r, pair in enumerate(((a, b), (b, c), (c, a))):
                if e == pair:
                    return (i << 2) | r
        return -1

    def vert_hit(v):
        for i in range(16):
            if verts[(vo - 1 - i) & 15] == v:
                return i
        return -1

    def push_edge(a, b):
        nonlocal eo
        edges[eo] = (a, b)
        eo = (eo + 1) & 15

    def push_vert(v):
        nonlocal vo
        verts[vo] = v
        vo = (vo + 1) & 15

    for t in range(0, len(indices), 3):
        tri = indices[t : t + 3]
        fer = edge_hit(*tri)
        if fer >= 0 and (fer >> 2) < 15:
            o = rotations[fer & 3 :]
            a, b, c = tri[o[0]], tri[o[1]], tri[o[2]]
            fe = fer >> 2
            fc = vert_hit(c)
            if 1 <= fc < 13:
                fec = fc
            elif c == nxt:
                fec, nxt = 0, nxt + 1
            else:
                fec = 15
            if fec == 15:
                if c + 1 == last:
                    fec, last = 13, c
                if c == last + 1:
                    fec, last = 14, c
            codes.append((fe << 4) | fec)
            if fec == 15:
                data += index_delta(c, last)
                last = c
            if fec == 0 or fec >= 13:
                push_vert(c)
            push_edge(c, b)
            push_edge(a, c)
        else:
            rot = 1 if tri[1] == nxt else (2 if tri[2] == nxt else 0)
            o = rotations[rot:]
            a, b, c = tri[o[0]], tri[o[1]], tri[o[2]]
            reset = False
            if (a, b, c) == (0, 1, 2) and nxt > 0:
                reset, nxt = True, 0
                verts = [0xFFFFFFFF] * 16
            fb, fc = vert_hit(b), vert_hit(c)
            if a == nxt:
                fea, nxt = 0, nxt + 1
            else:
                fea = 15
            if 0 <= fb < 14:
                feb = fb + 1
            elif b == nxt:
                feb, nxt = 0, nxt + 1
            else:
                feb = 15
            if 0 <= fc < 14:
                fec = fc + 1
            elif c == nxt:
                fec, nxt = 0, nxt + 1
            else:
                fec = 15
            aux = (feb << 4) | fec
            k = CODEAUX.index(aux) if aux in CODEAUX[:14] else -1
            if fea == 0 and 0 <= k < 14 and not reset:
                codes.append(0xF0 | k)
            else:
                codes.append(0xF0 | 14 | (1 if fea == 15 else 0))
                data.append(aux)
            for v, fe in ((a, fea), (b, feb), (c, fec)):
                if fe == 15:
                    data += index_delta(v, last)
                    last = v
            for v, fe in ((a, fea), (b, feb), (c, fec)):
                if fe in (0, 15):
                    push_vert(v)
            push_edge(b, a)
            push_edge(c, b)
            push_edge(a, c)
    return bytes([0xE1]) + bytes(codes) + bytes(data) + bytes(CODEAUX)


def encode_sequence(indices):
    """meshopt_encodeIndexSequence, version 1."""
    last = [0, 0]
    cur = 0
    out = bytearray([0xD1])
    for index in indices:
        cd = index - last[cur]
        cur ^= abs(cd) >= 30
        d = (index - last[cur]) & 0xFFFFFFFF
        v = ((d << 1) ^ (0xFFFFFFFF if d >> 31 else 0)) & 0xFFFFFFFF
        out += vbyte((v << 1) | cur)
        last[cur] = index
    return bytes(out) + bytes(4)


# ---------------------------------------------------------------------------
# meshopt: filters (they turn floats into the integers the codec stores)


def snorm(v, bits):
    s = (1 << (bits - 1)) - 1
    v = max(-1.0, min(1.0, v))
    return int(v * s + (0.5 if v >= 0 else -0.5))


def unorm(v, bits):
    s = (1 << bits) - 1
    v = max(0.0, min(1.0, v))
    return int(v * s + 0.5)


def filter_oct8(normals):
    out = bytearray()
    for nx, ny, nz in normals:
        nl = abs(nx) + abs(ny) + abs(nz)
        s = 0 if nl == 0 else 1 / nl
        nx, ny = nx * s, ny * s
        sx = 1.0 if nx >= 0 else -1.0
        sy = 1.0 if ny >= 0 else -1.0
        u = nx if nz >= 0 else (1 - abs(ny)) * sx
        v = ny if nz >= 0 else (1 - abs(nx)) * sy
        out += struct.pack("<4b", snorm(u, 8), snorm(v, 8), snorm(1.0, 8), 0)
    return bytes(out)


def filter_quat16(quats, bits=12):
    out = bytearray()
    for q in quats:
        qc = max(range(4), key=lambda i: (abs(q[i]), -i))
        sign = -1.0 if q[qc] < 0 else 1.0
        r2 = math.sqrt(2)
        out += struct.pack(
            "<4h",
            snorm(q[(qc + 1) & 3] * r2 * sign, bits),
            snorm(q[(qc + 2) & 3] * r2 * sign, bits),
            snorm(q[(qc + 3) & 3] * r2 * sign, bits),
            (snorm(1.0, bits) & ~3) | qc,
        )
    return bytes(out)


def filter_exp(values, bits=16):
    """EXPONENTIAL filter, one exponent per component."""
    out = bytearray()
    for v in values:
        for x in v:
            f = struct.unpack("<I", struct.pack("<f", x))[0]
            e = (f >> 23 & 0xFF) - 127 + 1 if x != 0 else 0
            e -= bits - 1
            m = int(x * 2.0 ** -e + (0.5 if x >= 0 else -0.5))
            m = min(m, (1 << 23) - 1)
            out += struct.pack("<I", (m & 0xFFFFFF) | ((e & 0xFF) << 24))
    return bytes(out)


def filter_color8(colors):
    out = bytearray()
    for c in colors:
        r, g, b = (unorm(x, 8) for x in c[:3])
        co = int((r - b) / 2)
        tmp = b + co
        cg = int((g - tmp) / 2)
        y = tmp + cg
        a = (unorm(c[3], 8) >> 1) | 0x80
        out += struct.pack("<BbbB", y, co, cg, a)
    return bytes(out)


# ---------------------------------------------------------------------------
# Geometry (metres, Y-up)


def box(size, center=(0.0, 0.0, 0.0)):
    """A box with flat faces: 24 corners, normals, 36 indices."""
    h = [s / 2 for s in size]
    faces = [
        ((1, 0, 0), (0, 1, 0), (0, 0, 1)),
        ((-1, 0, 0), (0, 0, 1), (0, 1, 0)),
        ((0, 1, 0), (0, 0, 1), (1, 0, 0)),
        ((0, -1, 0), (1, 0, 0), (0, 0, 1)),
        ((0, 0, 1), (1, 0, 0), (0, 1, 0)),
        ((0, 0, -1), (0, 1, 0), (1, 0, 0)),
    ]
    pos, nrm, idx = [], [], []
    for n, u, v in faces:
        base = len(pos)
        for su, sv in ((-1, -1), (1, -1), (1, 1), (-1, 1)):
            pos.append([center[i] + (n[i] + su * u[i] + sv * v[i]) * h[i] for i in range(3)])
            nrm.append(list(map(float, n)))
        idx += [base, base + 1, base + 2, base, base + 2, base + 3]
    return pos, nrm, idx


def corners(size):
    """A box as its 8 corners and 12 triangles (no normals: drawn flat)."""
    h = [s / 2 for s in size]
    pos = [[(x * 2 - 1) * h[0], (y * 2 - 1) * h[1], (z * 2 - 1) * h[2]]
           for y in (0, 1) for z in (0, 1) for x in (0, 1)]
    idx = [0, 1, 3, 0, 3, 2, 4, 6, 7, 4, 7, 5,  # bottom, top
           0, 4, 5, 0, 5, 1, 2, 3, 7, 2, 7, 6,  # back, front
           0, 2, 6, 0, 6, 4, 1, 5, 7, 1, 7, 3]  # left, right
    return pos, idx


def hex_prism(r, height):
    pos = [[r * math.cos(i * math.pi / 3), y, r * math.sin(i * math.pi / 3)]
           for y in (0.0, height) for i in range(6)]
    idx = []
    for i in range(1, 5):
        idx += [0, i + 1, i, 6, 6 + i, 6 + i + 1]
    for i in range(6):
        j = (i + 1) % 6
        idx += [i, j, 6 + j, i, 6 + j, 6 + i]
    return pos, idx


def sphere(r, seg, rings):
    pos, nrm, idx = [], [], []
    # The seam and the poles repeat their vertices exactly, as exporters do.
    ring = [(math.cos(2 * math.pi * i / seg), math.sin(2 * math.pi * i / seg)) for i in range(seg)]
    for j in range(rings + 1):
        t = math.pi * j / rings
        st, ct = (0.0, 1.0 - 2.0 * (j > 0)) if j in (0, rings) else (math.sin(t), math.cos(t))
        for i in range(seg + 1):
            cp, sp = ring[i % seg]
            n = [st * cp, ct, st * sp]
            nrm.append(n)
            pos.append([r * c for c in n])
    for j in range(rings):
        for i in range(seg):
            a = j * (seg + 1) + i
            b = a + seg + 1
            if j > 0:  # no zero-area triangles at the poles
                idx += [a, a + 1, b]
            if j < rings - 1:
                idx += [a + 1, b + 1, b]
    return pos, nrm, idx


# ---------------------------------------------------------------------------
# The document


class Doc:
    def __init__(self, variant):
        self.variant = variant  # "plain", "v0" or "v1"
        self.views, self.accessors, self.meshes, self.nodes = [], [], [], []

    @property
    def packed(self):
        return self.variant != "plain"

    def view(self, data, stride=None, target=None, mode=None, elem=None, count=None, filt=None):
        self.views.append(dict(data=bytes(data), stride=stride, target=target,
                               mode=mode, elem=elem, count=count, filter=filt))
        return len(self.views) - 1

    def accessor(self, view, ctype, kind, count, normalized=False, offset=0, bounds=None, sparse=None):
        a = {"componentType": ctype, "type": kind, "count": count}
        if view is not None:
            a["bufferView"] = view
        if offset:
            a["byteOffset"] = offset
        if normalized:
            a["normalized"] = True
        if bounds:
            a["min"], a["max"] = bounds
        if sparse:
            a["sparse"] = sparse
        self.accessors.append(a)
        return len(self.accessors) - 1

    def positions(self, pts):
        data = b"".join(struct.pack("<3f", *p) for p in pts)
        v = self.view(data, target=ARRAY, mode="ATTRIBUTES", elem=12, count=len(pts))
        lo = [min(p[i] for p in pts) for i in range(3)]
        hi = [max(p[i] for p in pts) for i in range(3)]
        return self.accessor(v, FLOAT, "VEC3", len(pts), bounds=(lo, hi))

    def normals(self, nrm):
        if self.packed:
            v = self.view(filter_oct8(nrm), stride=4, target=ARRAY, mode="ATTRIBUTES",
                          elem=4, count=len(nrm), filt="OCTAHEDRAL")
            return self.accessor(v, BYTE, "VEC3", len(nrm), normalized=True)
        data = b"".join(struct.pack("<3f", *n) for n in nrm)
        v = self.view(data, target=ARRAY, mode="ATTRIBUTES", elem=12, count=len(nrm))
        return self.accessor(v, FLOAT, "VEC3", len(nrm))

    def indices(self, idx, ctype, mode="TRIANGLES"):
        fmt, size = {UBYTE: ("B", 1), USHORT: ("H", 2), UINT: ("I", 4)}[ctype]
        data = struct.pack(f"<{len(idx)}{fmt}", *idx)
        v = self.view(data, target=ELEMENTS, mode=None if size == 1 else mode,
                      elem=size, count=len(idx))
        return self.accessor(v, ctype, "SCALAR", len(idx))

    def mesh(self, name, *prims):
        self.meshes.append({"name": name, "primitives": list(prims)})
        return len(self.meshes) - 1

    def node(self, name, **kw):
        self.nodes.append({"name": name, **kw})
        return len(self.nodes) - 1


MATERIALS = [
    ("Steel", [0.42, 0.45, 0.5, 1.0], None),
    ("Black oxide", [0.03, 0.03, 0.035, 1.0], None),
    ("Anodized blue", [0.05, 0.2, 0.6, 1.0], None),
    ("Rubber", [0.6, 0.1, 0.08, 1.0], "MASK"),  # kept: alpha 1 >= cutoff
    ("Smoked glass", [0.2, 0.25, 0.3, 0.35], "BLEND"),
    ("Cut away", [1.0, 1.0, 1.0, 0.2], "MASK"),  # alpha < cutoff: not drawn
    ("Dial white", [0.85, 0.85, 0.8, 1.0], None),
    ("Marking", [1.0, 0.8, 0.0, 1.0], None),
    ("Brass", [0.7, 0.5, 0.15, 1.0], None),
]
M = {name: i for i, (name, _, _) in enumerate(MATERIALS)}

TOP = 0.005  # the plate's top face, in the plate node's space


def model(d):
    # Base plate: 100 x 10 x 60 mm, centred, lifted by a matrix to sit on y = 0.
    p, n, i = box((0.1, 0.01, 0.06))
    plate = d.mesh("Plate", {"attributes": {"POSITION": d.positions(p), "NORMAL": d.normals(n)},
                             "indices": d.indices(i, USHORT), "material": M["Steel"]})

    # Bolts: one hexagonal prism without normals, placed four times by
    # EXT_mesh_gpu_instancing (the last one taller).
    p, i = hex_prism(0.004, 0.008)
    bolt = d.mesh("Bolt", {"attributes": {"POSITION": d.positions(p)},
                           "indices": d.indices(i, UBYTE), "material": M["Black oxide"]})
    spots = [(-0.04, TOP, -0.022), (0.04, TOP, -0.022), (-0.04, TOP, 0.022), (0.04, TOP, 0.022)]
    quats = [[0.0, math.sin(a / 2), 0.0, math.cos(a / 2)] for a in (0.0, 0.3, 0.6, 0.9)]
    scales = [(1.0, 1.0, 1.0)] * 3 + [(1.0, 1.25, 1.0)]
    if d.packed:
        t = d.view(filter_exp(spots), mode="ATTRIBUTES", elem=12, count=4, filt="EXPONENTIAL")
        r = d.view(filter_quat16(quats), mode="ATTRIBUTES", elem=8, count=4, filt="QUATERNION")
        r = d.accessor(r, SHORT, "VEC4", 4, normalized=True)
    else:
        t = d.view(b"".join(struct.pack("<3f", *s) for s in spots))
        r = d.view(b"".join(struct.pack("<4f", *q) for q in quats))
        r = d.accessor(r, FLOAT, "VEC4", 4)
    s = d.view(b"".join(struct.pack("<3f", *s) for s in scales), mode="ATTRIBUTES", elem=12, count=4)
    bolts = d.node("Bolts", mesh=bolt, extensions={"EXT_mesh_gpu_instancing": {"attributes": {
        "TRANSLATION": d.accessor(t, FLOAT, "VEC3", 4),
        "ROTATION": r,
        "SCALE": d.accessor(s, FLOAT, "VEC3", 4)}}})

    # Block: positions and normals interleaved in one view, u32 indices;
    # used by two nodes.
    p, n, i = box((0.01, 0.01, 0.01))
    inter = b"".join(struct.pack("<6f", *a, *b) for a, b in zip(p, n))
    v = d.view(inter, stride=24, target=ARRAY, mode="ATTRIBUTES", elem=24, count=len(p))
    lo = [min(q[k] for q in p) for k in range(3)]
    hi = [max(q[k] for q in p) for k in range(3)]
    block = d.mesh("Block", {"attributes": {
        "POSITION": d.accessor(v, FLOAT, "VEC3", len(p), bounds=(lo, hi)),
        "NORMAL": d.accessor(v, FLOAT, "VEC3", len(p), offset=12)},
        "indices": d.indices(i, UINT), "material": M["Anodized blue"]})
    block_a = d.node("Block A", mesh=block, translation=[-0.02, TOP + 0.005, 0.0])
    s45 = math.sin(math.pi / 8)
    block_b = d.node("Block B", mesh=block, translation=[0.02, TOP + 0.005, 0.0],
                     rotation=[0.0, s45, 0.0, math.cos(math.pi / 8)])

    # Knob: a smooth sphere, enough vertices for several codec blocks.
    p, n, i = sphere(0.008, 32, 16)
    knob = d.mesh("Knob", {"attributes": {"POSITION": d.positions(p), "NORMAL": d.normals(n)},
                           "indices": d.indices(i, USHORT), "material": M["Rubber"]})
    knob = d.node("Knob", mesh=knob, translation=[0.0, TOP + 0.008, 0.0])

    # Cover: see-through; its second primitive is cut away by MASK.
    p, n, i = box((0.03, 0.02, 0.03))
    label_p, label_n, label_i = box((0.01, 0.001, 0.01), (0.0, 0.0105, 0.0))
    cover = d.mesh("Cover",
                   {"attributes": {"POSITION": d.positions(p), "NORMAL": d.normals(n)},
                    "indices": d.indices(i, USHORT), "material": M["Smoked glass"]},
                   {"attributes": {"POSITION": d.positions(label_p), "NORMAL": d.normals(label_n)},
                    "indices": d.indices(label_i, USHORT), "material": M["Cut away"]})
    cover = d.node("Cover", mesh=cover, translation=[0.0, TOP + 0.01, 0.0])

    # Indicator: a quantized triangle strip coloured by COLOR_0, scaled to
    # size by its node.
    cols = 11
    p = [[-1.0 + 2.0 * k / (cols - 1), 0.0, z] for k in range(cols) for z in (-1.0, 1.0)]
    qpos = b"".join(struct.pack("<3hxx", *(snorm(c, 16) for c in q)) for q in p)
    pv = d.view(qpos, stride=8, target=ARRAY, mode="ATTRIBUTES", elem=8, count=len(p))
    colors = [[1.0 - k / (cols - 1), k / (cols - 1), 0.1, 1.0] for k in range(cols) for _ in (0, 1)]
    if d.variant == "v1":
        cv = d.view(filter_color8(colors), stride=4, target=ARRAY, mode="ATTRIBUTES",
                    elem=4, count=len(p), filt="COLOR")
    else:
        cdata = b"".join(struct.pack("<4B", *(unorm(c, 8) for c in q)) for q in colors)
        cv = d.view(cdata, stride=4, target=ARRAY, mode="ATTRIBUTES", elem=4, count=len(p))
    up = [[0.0, 1.0, 0.0]] * len(p)
    if d.packed:
        nacc = d.normals(up)
    else:
        nv = d.view(b"".join(struct.pack("<3bx", 0, 127, 0) for _ in up), stride=4,
                    target=ARRAY, mode="ATTRIBUTES", elem=4, count=len(p))
        nacc = d.accessor(nv, BYTE, "VEC3", len(p), normalized=True)
    strip = d.mesh("Indicator", {"mode": 5, "attributes": {
        "POSITION": d.accessor(pv, SHORT, "VEC3", len(p), normalized=True,
                               bounds=([-32767, 0, -32767], [32767, 0, 32767])),
        "NORMAL": nacc,
        "COLOR_0": d.accessor(cv, UBYTE, "VEC4", len(p), normalized=True)},
        "indices": d.indices(list(range(len(p))), USHORT, mode="INDICES")})
    indicator = d.node("Indicator", mesh=strip, translation=[0.0, TOP + 0.0001, 0.024],
                       scale=[0.03, 1.0, 0.003])

    # Dial: a triangle fan.
    rim = 16
    p = [[0.0, 0.0, 0.0]] + [[0.006 * math.cos(2 * math.pi * k / rim), 0.0,
                             -0.006 * math.sin(2 * math.pi * k / rim)] for k in range(rim + 1)]
    dial = d.mesh("Dial", {"mode": 6, "attributes": {
        "POSITION": d.positions(p), "NORMAL": d.normals([[0.0, 1.0, 0.0]] * len(p))},
        "indices": d.indices(list(range(len(p))), USHORT, mode="INDICES"),
        "material": M["Dial white"]})
    dial = d.node("Dial", mesh=dial, translation=[0.035, TOP + 0.0001, 0.01])

    # Wedge: a box whose two top back corners a sparse accessor lowers.
    p, i = corners((0.012, 0.008, 0.012))
    moved = [[-0.006, -0.002, -0.006], [0.006, -0.002, -0.006]]
    si = d.view(bytes([4, 5]))
    sv = d.view(b"".join(struct.pack("<3f", *q) for q in moved))
    base = d.positions(p)
    d.accessors[base]["sparse"] = {"count": 2, "indices": {"bufferView": si, "componentType": UBYTE},
                                   "values": {"bufferView": sv}}
    wedge = d.mesh("Wedge", {"attributes": {"POSITION": base},
                             "indices": d.indices(i, USHORT), "material": M["Brass"]})
    wedge = d.node("Wedge", mesh=wedge, translation=[-0.035, TOP + 0.004, -0.01])

    # Clearance envelope: hidden in the file, no material, no indices.
    p, _, i = box((0.024, 0.016, 0.024))
    flat = [p[k] for k in i]
    env = d.mesh("Envelope", {"attributes": {"POSITION": d.positions(flat)}})
    env = d.node("Clearance envelope", mesh=env, translation=[0.0, TOP + 0.009, 0.0],
                 extensions={"KHR_node_visibility": {"visible": False}})

    root = d.node("Base plate", mesh=plate,
                  matrix=[1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0.005, 0, 1],
                  children=[bolts, block_a, block_b, knob, cover, indicator, dial, wedge, env])

    # Outline: a second scene root, a line loop on the plate's top, and the
    # same corners as points (which are not drawn).
    p = [[x, 0.0101, z] for x, z in ((-0.049, -0.029), (0.049, -0.029), (0.049, 0.029), (-0.049, 0.029))]
    pa = d.positions(p)
    outline = d.mesh("Outline",
                     {"mode": 2, "attributes": {"POSITION": pa},
                      "indices": d.indices([0, 1, 2, 3], USHORT, mode="INDICES"),
                      "material": M["Marking"]},
                     {"mode": 0, "attributes": {"POSITION": pa}, "material": M["Marking"]})
    outline = d.node("Outline", mesh=outline)
    return [root, outline]


def write(variant, path):
    d = Doc(variant)
    roots = model(d)
    ext = {"v0": "EXT_meshopt_compression", "v1": "KHR_meshopt_compression"}.get(variant)

    binary = bytearray()
    fallback = 0
    views = []
    used_channels = set()
    for v in d.views:
        out = {"byteLength": len(v["data"])}
        if v["stride"]:
            out["byteStride"] = v["stride"]
        if v["target"]:
            out["target"] = v["target"]
        if ext and v["mode"]:
            if v["mode"] == "ATTRIBUTES":
                enc, ch = encode_vertices(v["data"], v["count"], v["elem"], 1 if variant == "v1" else 0)
                used_channels.update(c & 3 for c in ch)
            else:
                width = v["elem"]
                idx = list(struct.unpack(f"<{v['count']}{'H' if width == 2 else 'I'}", v["data"]))
                enc = encode_triangles(idx) if v["mode"] == "TRIANGLES" else encode_sequence(idx)
            binary += bytes(-len(binary) % 4)
            m = {"buffer": 0, "byteOffset": len(binary), "byteLength": len(enc),
                 "byteStride": v["elem"], "count": v["count"], "mode": v["mode"]}
            if v["filter"]:
                m["filter"] = v["filter"]
            binary += enc
            fallback += -fallback % 4
            out.update({"buffer": 1, "byteOffset": fallback, "extensions": {ext: m}})
            fallback += len(v["data"])
        else:
            binary += bytes(-len(binary) % 4)
            out.update({"buffer": 0, "byteOffset": len(binary)})
            binary += v["data"]
        views.append(dict(sorted(out.items(), key=lambda kv: kv[0] != "buffer")))
    binary += bytes(-len(binary) % 4)

    buffers = [{"byteLength": len(binary)}]
    used = ["KHR_mesh_quantization", "EXT_mesh_gpu_instancing", "KHR_node_visibility"]
    required = ["KHR_mesh_quantization"]
    if ext:
        buffers.append({"byteLength": fallback, "extensions": {ext: {"fallback": True}}})
        used.append(ext)
        required.append(ext)

    doc = {
        "asset": {"version": "2.0", "generator": "stepper scripts/make_test_glb.py"},
        "extensionsUsed": used,
        "extensionsRequired": required,
        "scene": 0,
        "scenes": [{"nodes": roots}],
        "nodes": d.nodes,
        "meshes": d.meshes,
        "materials": [
            {"name": name, "pbrMetallicRoughness": {"baseColorFactor": c, "metallicFactor": 0.0},
             **({"alphaMode": mode} if mode else {})}
            for name, c, mode in MATERIALS
        ],
        "accessors": d.accessors,
        "bufferViews": views,
        "buffers": buffers,
    }
    text = json.dumps(doc, separators=(",", ":")).encode()
    text += b" " * (-len(text) % 4)
    out = struct.pack("<4sII", b"glTF", 2, 12 + 8 + len(text) + 8 + len(binary))
    out += struct.pack("<I4s", len(text), b"JSON") + text
    out += struct.pack("<I4s", len(binary), b"BIN\0") + binary
    path.write_bytes(out)
    note = f", channel modes {sorted(used_channels)}" if used_channels and variant == "v1" else ""
    print(f"wrote {path.name}: {len(out)} bytes{note}")


def main():
    write("plain", OUT / "assembly.glb")
    write("v0", OUT / "assembly-meshopt.glb")
    write("v1", OUT / "assembly-meshopt-v1.glb")


if __name__ == "__main__":
    main()
