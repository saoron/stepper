// Stepper shaders: shaded faces, flat drawing fills, B-rep edges and drawing
// lines, ghosts of hidden objects, id picking, background.

struct Globals {
    view_proj: mat4x4<f32>,
    // Camera basis in world space (xyz) — w unused.
    cam_pos: vec4<f32>,
    cam_fwd: vec4<f32>,
    cam_up: vec4<f32>,
    light_dir: vec4<f32>,
    // x: ortho (1/0), y: line depth scale, z: edge darkness, w: highlight mix
    params: vec4<f32>,
    sel_color: vec4<f32>,
    bg_top: vec4<f32>,
    bg_bottom: vec4<f32>,
    // x: explode amount
    explode: vec4<f32>,
    // Section planes: xyz normal toward the removed side, w offset.
    cut: array<vec4<f32>, 3>,
    // xy: tangents of the half field of view (ortho: half extents), z: hatch
    // spacing, w: size of a pixel at distance 1 (ortho: anywhere)
    lens: vec4<f32>,
    // Light cards that coated glass mirrors, and the coatings.
    cards: array<Card, 16>,
    coats: array<array<vec4<f32>, 9>, 6>,
};

struct Card {
    // w: 0 none, 1 round, 2 rectangular.
    center: vec4<f32>,
    // Sides: dot products with them are 1 at the border.
    u: vec4<f32>,
    v: vec4<f32>,
    light: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
// Per-instance-id flags: bit0 hidden, bit1 selected, bit2 hovered,
// bit3 no ghost.
@group(0) @binding(1) var<storage, read> flags: array<u32>;
// Per-instance-id explode offset (world units at explode = 1).
@group(0) @binding(2) var<storage, read> offsets: array<vec4<f32>>;

struct Inst {
    @location(4) r0: vec4<f32>,
    @location(5) r1: vec4<f32>,
    @location(6) r2: vec4<f32>,
    @location(7) id: u32,
    // Coated glass: its place in g.coats, plus one. Else 0.
    @location(9) coat: u32,
};

fn xform_point(i: Inst, p: vec3<f32>) -> vec3<f32> {
    let h = vec4<f32>(p, 1.0);
    return vec3<f32>(dot(i.r0, h), dot(i.r1, h), dot(i.r2, h));
}

fn xform_dir(i: Inst, n: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(i.r0.xyz, n), dot(i.r1.xyz, n), dot(i.r2.xyz, n));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn flag_of(id: u32) -> u32 {
    let n = arrayLength(&flags);
    if (id < n) { return flags[id]; }
    return 0u;
}

fn offset_of(id: u32) -> vec3<f32> {
    if (g.explode.x == 0.0 || id >= arrayLength(&offsets)) { return vec3<f32>(0.0); }
    return offsets[id].xyz * g.explode.x;
}

// Flat fills (zero normal) carry their draw order in nrm.w: later fills sit
// a hair nearer the viewer so overlapping, coplanar fills stack in order.
fn fill_bias(c: vec4<f32>, n: vec4<f32>) -> vec4<f32> {
    if (dot(n.xyz, n.xyz) > 1e-6) { return c; }
    var o = c;
    if (g.params.x > 0.5) {
        o.z = o.z + n.w * 2e-5 * o.w;
    } else {
        o.z = o.z * (1.0 + n.w * 2e-4);
    }
    return o;
}

// Lines nudge toward the viewer so they win over their faces; drawing lines
// (coloured) also clear the flat fills under them.
fn line_nudge(c: vec4<f32>, drawing: bool) -> vec4<f32> {
    var o = c;
    var k = 1e-7;
    if (drawing && g.params.x > 0.5) { k = 4e-5; }
    o.z = o.z * g.params.y + k * o.w;
    return o;
}

// ---------------------------------------------------------------------------

struct MeshIn {
    @location(0) pos: vec3<f32>,
    @location(1) nrm: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) id: u32,
};

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) nrm: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) @interpolate(flat) flags: u32,
    @location(4) @interpolate(flat) coat: u32,
};

@vertex
fn vs_mesh(v: MeshIn, i: Inst) -> MeshOut {
    var o: MeshOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    let w = xform_point(i, v.pos) + offset_of(id);
    o.world = w;
    o.nrm = xform_dir(i, v.nrm.xyz);
    o.coat = i.coat;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    o.flags = f;
    if ((f & 1u) != 0u) {
        o.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    } else {
        o.clip = fill_bias(g.view_proj * vec4<f32>(w, 1.0), v.nrm);
    }
    return o;
}

// Highlights roll off to white without a shift in hue below them (Khronos
// PBR Neutral, the view transform of product renders).
fn neutral(color: vec3<f32>) -> vec3<f32> {
    let x = min(color.r, min(color.g, color.b));
    var c = color - vec3<f32>(select(0.04, x - 6.25 * x * x, x < 0.08));
    let start = 0.8 - 0.04;
    let peak = max(c.r, max(c.g, c.b));
    if (peak < start) { return c; }
    let d = 1.0 - start;
    let to = 1.0 - d * d / (peak + d - start);
    c = c * to / peak;
    return mix(c, vec3<f32>(to), 1.0 - 1.0 / (0.15 * (peak - to) + 1.0));
}

// Coated glass: a tinted mirror of the light cards, near black where it
// mirrors none, with the parts behind it showing through.
fn glass(in: MeshOut, n: vec3<f32>, v: vec3<f32>) -> vec4<f32> {
    let facing = dot(n, v);
    // Only the front is coated; the back of the pane is clear.
    if (facing <= 0.0) { return vec4<f32>(0.0); }
    let r = reflect(-v, n);
    var light = vec3<f32>(0.017, 0.019, 0.022);
    var nearest = 1e30;
    for (var k = 0u; k < 16u; k++) {
        let c = g.cards[k];
        if (c.center.w == 0.0) { break; }
        let normal = cross(c.u.xyz, c.v.xyz);
        let t = dot(c.center.xyz - in.world, normal) / dot(r, normal);
        if (!(t > 0.0 && t < nearest)) { continue; }
        let q = in.world + r * t - c.center.xyz;
        let p = abs(vec2<f32>(dot(q, c.u.xyz), dot(q, c.v.xyz)));
        let e = select(max(p.x, p.y), length(p), c.center.w == 1.0);
        // The coating is not a perfect mirror: the border is a little soft.
        let soft = 0.008 * t * length(c.u.xyz);
        let hit = 1.0 - smoothstep(1.0 - soft, 1.0 + soft, e);
        if (hit > 0.0) {
            light = mix(light, c.light.rgb, hit);
            nearest = t;
        }
    }
    var coat = g.coats[in.coat - 1u];
    let at = (1.0 - facing) * 7.0;
    let k = min(u32(at), 6u);
    let tint = mix(coat[k].rgb, coat[k + 1u].rgb, at - f32(k));
    var c = neutral(tint * light * 1.035);
    // Light reaches what is behind through the pane, and comes back through it.
    let through = dot(coat[8].rgb * coat[8].rgb, vec3<f32>(0.3333));
    let a = clamp(max(1.0 - through, max(c.r, max(c.g, c.b))), 0.01, 1.0);
    if ((in.flags & 2u) != 0u) {
        c = mix(c, g.sel_color.rgb, g.params.w);
    } else if ((in.flags & 4u) != 0u) {
        c = mix(c, g.sel_color.rgb, 0.25);
    }
    return vec4<f32>(c / a, a);
}

fn shade(in: MeshOut) -> vec4<f32> {
    // Flat fill: its own colour, unlit.
    if (dot(in.nrm, in.nrm) < 1e-10) {
        var c = in.color.rgb;
        if ((in.flags & 2u) != 0u) {
            c = mix(c, g.sel_color.rgb, 0.8);
        } else if ((in.flags & 4u) != 0u) {
            c = mix(c, g.sel_color.rgb, 0.4);
        }
        return vec4<f32>(c, in.color.a);
    }
    var n = normalize(in.nrm);
    var v: vec3<f32>;
    if (g.params.x > 0.5) {
        v = -g.cam_fwd.xyz;
    } else {
        v = normalize(g.cam_pos.xyz - in.world);
    }
    if (in.coat != 0u) { return glass(in, n, v); }
    // Two-sided lighting: open shells and flipped faces still read correctly.
    if (dot(n, v) < 0.0) { n = -n; }
    let l = g.light_dir.xyz;
    let diff = max(dot(n, l), 0.0);
    let h = normalize(l + v);
    let spec = pow(max(dot(n, h), 0.0), 48.0) * 0.22;
    let hemi = 0.5 + 0.5 * dot(n, g.cam_up.xyz);
    let ambient = mix(0.22, 0.42, hemi);
    var base = in.color.rgb;
    if ((in.flags & 2u) != 0u) {
        base = mix(base, g.sel_color.rgb, g.params.w);
    } else if ((in.flags & 4u) != 0u) {
        base = mix(base, g.sel_color.rgb, 0.25);
    }
    // Soft rim to separate silhouettes from the background.
    let rim = pow(1.0 - max(dot(n, v), 0.0), 3.0) * 0.08;
    let c = base * (ambient + 0.68 * diff) + vec3<f32>(spec + rim);
    return vec4<f32>(c, in.color.a);
}

@fragment
fn fs_mesh(in: MeshOut) -> @location(0) vec4<f32> {
    return shade(in);
}

// ---------------------------------------------------------------------------

struct LineIn {
    @location(0) pos: vec3<f32>,
    // Alpha 0: a B-rep edge, drawn in the edge colour.
    @location(2) color: vec4<f32>,
    @location(3) id: u32,
};

struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) flags: u32,
    @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>,
};

@vertex
fn vs_line(v: LineIn, i: Inst) -> LineOut {
    var o: LineOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    o.flags = f;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    o.world = xform_point(i, v.pos) + offset_of(id);
    if ((f & 1u) != 0u) {
        o.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    } else {
        let c = g.view_proj * vec4<f32>(o.world, 1.0);
        o.clip = line_nudge(c, v.color.a > 0.0);
    }
    return o;
}

fn shade_line(in: LineOut) -> vec4<f32> {
    if (in.color.a > 0.0) {
        var c = in.color.rgb;
        if ((in.flags & 2u) != 0u) {
            c = mix(c, g.sel_color.rgb, 0.8);
        } else if ((in.flags & 4u) != 0u) {
            c = mix(c, g.sel_color.rgb, 0.45);
        }
        return vec4<f32>(c, 1.0);
    }
    if ((in.flags & 2u) != 0u) {
        return vec4<f32>(g.sel_color.rgb * 0.6, 1.0);
    }
    let d = g.params.z;
    return vec4<f32>(d, d, d * 1.05, 1.0);
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
    return shade_line(in);
}

// ---------------------------------------------------------------------------
// Ghosts: hidden objects drawn faint and see-through, most opaque along
// their outline, so what was hidden stays in view as a contour. Only hidden
// objects that may leave a ghost pass; everything else collapses.

fn ghost_clip(f: u32, c: vec4<f32>) -> vec4<f32> {
    if ((f & 9u) != 1u) { return vec4<f32>(0.0, 0.0, -2.0, 1.0); }
    return c;
}

@vertex
fn vs_ghost(v: MeshIn, i: Inst) -> MeshOut {
    var o: MeshOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    let w = xform_point(i, v.pos) + offset_of(id);
    o.world = w;
    o.nrm = xform_dir(i, v.nrm.xyz);
    o.coat = i.coat;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    o.flags = f;
    o.clip = ghost_clip(f, fill_bias(g.view_proj * vec4<f32>(w, 1.0), v.nrm));
    return o;
}

fn shade_ghost(in: MeshOut) -> vec4<f32> {
    var v: vec3<f32>;
    if (g.params.x > 0.5) {
        v = -g.cam_fwd.xyz;
    } else {
        v = normalize(g.cam_pos.xyz - in.world);
    }
    // Faces seen edge-on (the silhouette) are the most opaque.
    var a = 0.05;
    if (dot(in.nrm, in.nrm) > 1e-10) {
        let rim = 1.0 - abs(dot(normalize(in.nrm), v));
        a = 0.03 + 0.42 * rim * rim * rim;
    }
    var c = mix(in.color.rgb, vec3<f32>(0.30, 0.40, 0.55), 0.45);
    if ((in.flags & 2u) != 0u) {
        c = g.sel_color.rgb;
        a = a * 1.6 + 0.06;
    }
    return vec4<f32>(c, a);
}

@fragment
fn fs_ghost(in: MeshOut) -> @location(0) vec4<f32> {
    return shade_ghost(in);
}

@vertex
fn vs_ghost_line(v: LineIn, i: Inst) -> LineOut {
    var o: LineOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    o.flags = f;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    o.world = xform_point(i, v.pos) + offset_of(id);
    let c = g.view_proj * vec4<f32>(o.world, 1.0);
    o.clip = ghost_clip(f, line_nudge(c, v.color.a > 0.0));
    return o;
}

fn shade_ghost_line(in: LineOut) -> vec4<f32> {
    if ((in.flags & 2u) != 0u) {
        return vec4<f32>(g.sel_color.rgb, 0.55);
    }
    if (in.color.a > 0.0) {
        return vec4<f32>(in.color.rgb, 0.25);
    }
    // A B-rep edge: the edge colour, faint.
    let d = g.params.z;
    return vec4<f32>(d, d, d * 1.05, 0.40);
}

@fragment
fn fs_ghost_line(in: LineOut) -> @location(0) vec4<f32> {
    return shade_ghost_line(in);
}

// ---------------------------------------------------------------------------
// Picking: object id (instance id + 1) into an R32Uint target.

struct PickOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) id: u32,
    @location(1) world: vec3<f32>,
};

@vertex
fn vs_pick(v: MeshIn, i: Inst) -> PickOut {
    var o: PickOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    o.id = id;
    o.world = xform_point(i, v.pos) + offset_of(id);
    if ((f & 1u) != 0u) {
        o.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    } else {
        o.clip = fill_bias(g.view_proj * vec4<f32>(o.world, 1.0), v.nrm);
    }
    return o;
}

@vertex
fn vs_pick_line(v: LineIn, i: Inst) -> PickOut {
    var o: PickOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    o.id = id;
    o.world = xform_point(i, v.pos) + offset_of(id);
    if ((f & 1u) != 0u) {
        o.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    } else {
        let c = g.view_proj * vec4<f32>(o.world, 1.0);
        o.clip = line_nudge(c, true);
    }
    return o;
}

@fragment
fn fs_pick(in: PickOut) -> @location(0) u32 {
    return in.id;
}

// ---------------------------------------------------------------------------
// Section view. What lies on the removed side of every plane is dropped, and
// solids that were cut open are closed again with a cap on the plane.
//
// The caps need no geometry. Where the view ray leaves the removed region it
// enters the kept part of the model; the solids it is then inside of are
// those it later leaves once more often than it enters. So one additive pass
// over everything beyond that point, +1 for faces seen from inside and -1
// from outside, counts the solids cut there. Colour and object id are summed
// with the same signs, which leaves those of the solid itself.

struct Exit {
    // Distance along the ray; plane is -1 when the ray never comes out.
    t: f32,
    plane: i32,
};

// As `section::exit`.
fn cut_exit(o: vec3<f32>, d: vec3<f32>, start: f32) -> Exit {
    var enter = start;
    var e = Exit(1e30, -1);
    var miss = false;
    for (var i = 0; i < 3; i++) {
        let p = g.cut[i];
        let s = dot(p.xyz, o) - p.w;
        let k = dot(p.xyz, d);
        if (k == 0.0) {
            if (s <= 0.0) { miss = true; }
        } else if (k < 0.0) {
            if (-s / k < e.t) { e = Exit(-s / k, i); }
        } else {
            enter = max(enter, -s / k);
        }
    }
    if (miss || e.t <= enter) { e.plane = -1; }
    return e;
}

// Above 0: removed.
fn cut_side(p: vec3<f32>) -> f32 {
    let q = vec4<f32>(p, -1.0);
    return min(dot(g.cut[0], q), min(dot(g.cut[1], q), dot(g.cut[2], q)));
}

struct MaskOut {
    @location(0) color: vec4<f32>,
    @builtin(sample_mask) mask: u32,
};

// The samples of a pixel on the kept side, so the cut's rim is as smooth as
// any other edge (4x MSAA, standard positions).
fn cut_mask(p: vec3<f32>, dx: vec3<f32>, dy: vec3<f32>) -> u32 {
    var m = 0u;
    if (cut_side(p - dx * 0.125 - dy * 0.375) <= 0.0) { m |= 1u; }
    if (cut_side(p + dx * 0.375 - dy * 0.125) <= 0.0) { m |= 2u; }
    if (cut_side(p - dx * 0.375 + dy * 0.125) <= 0.0) { m |= 4u; }
    if (cut_side(p + dx * 0.125 + dy * 0.375) <= 0.0) { m |= 8u; }
    return m;
}

@fragment
fn fs_mesh_cut(in: MeshOut) -> MaskOut {
    let m = cut_mask(in.world, dpdx(in.world), dpdy(in.world));
    if (m == 0u) { discard; }
    return MaskOut(shade(in), m);
}

@fragment
fn fs_line_cut(in: LineOut) -> @location(0) vec4<f32> {
    if (cut_side(in.world) > 0.0) { discard; }
    return shade_line(in);
}

@fragment
fn fs_ghost_cut(in: MeshOut) -> @location(0) vec4<f32> {
    if (cut_side(in.world) > 0.0) { discard; }
    return shade_ghost(in);
}

@fragment
fn fs_ghost_line_cut(in: LineOut) -> @location(0) vec4<f32> {
    if (cut_side(in.world) > 0.0) { discard; }
    return shade_ghost_line(in);
}

@fragment
fn fs_pick_cut(in: PickOut) -> @location(0) u32 {
    if (cut_side(in.world) > 0.0) { discard; }
    return in.id;
}

struct CountOut {
    // rgb: colour, a: solids
    @location(0) color: vec4<f32>,
    // Object id in base 128, low digit first.
    @location(1) id: vec4<f32>,
};

struct CountIn {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) color: vec3<f32>,
    @location(2) @interpolate(flat) solid: f32,
    @location(3) @interpolate(flat) id: u32,
};

@vertex
fn vs_count(v: MeshIn, i: Inst, @location(8) cap: u32) -> CountIn {
    var o: CountIn;
    let id = v.id + i.id;
    let f = flag_of(id);
    o.world = xform_point(i, v.pos) + offset_of(id);
    // The body's colour, not the face's: only what a whole body shares
    // cancels out.
    var c = srgb_to_linear(unpack4x8unorm(cap).rgb);
    if ((f & 2u) != 0u) {
        c = mix(c, g.sel_color.rgb, g.params.w);
    } else if ((f & 4u) != 0u) {
        c = mix(c, g.sel_color.rgb, 0.25);
    }
    o.color = c;
    // 0 for an open surface, else which way it winds; a mirroring instance
    // turns that over.
    let winds = cap >> 24u;
    o.solid = 0.0;
    if (winds != 0u) {
        o.solid = (f32(winds) * 2.0 - 3.0) * sign(dot(cross(i.r0.xyz, i.r1.xyz), i.r2.xyz));
    }
    o.id = id;
    if ((f & 1u) != 0u || o.solid == 0.0) {
        o.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    } else {
        o.clip = g.view_proj * vec4<f32>(o.world, 1.0);
    }
    return o;
}

@fragment
fn fs_count(in: CountIn, @builtin(front_facing) front: bool) -> CountOut {
    // The view ray, scaled so that this fragment is at `t`.
    var e: Exit;
    var t = 1.0;
    if (g.params.x > 0.5) {
        e = cut_exit(in.world, g.cam_fwd.xyz, -1e30);
        t = 0.0;
    } else {
        e = cut_exit(g.cam_pos.xyz, in.world - g.cam_pos.xyz, 0.0);
    }
    if (e.plane < 0 || e.t >= t) { discard; }
    let outside = front == (in.solid > 0.0);
    let s = select(1.0, -1.0, outside);
    // Whole numbers, so the sums cancel exactly in half floats.
    let c = round(pow(max(in.color, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2)) * 127.0);
    let id = vec3<f32>(vec3<u32>(in.id, in.id >> 7u, in.id >> 14u) & vec3<u32>(127u));
    return CountOut(vec4<f32>(c, 1.0) * s, vec4<f32>(id, 0.0) * s);
}

@group(1) @binding(0) var count_color: texture_2d<f32>;
@group(1) @binding(1) var count_id: texture_2d<f32>;

// Which solids are cut at a pixel: summed id digits, and how many.
fn cap_key(p: vec2<i32>, size: vec2<i32>) -> vec4<f32> {
    let q = clamp(p, vec2<i32>(0), size - vec2<i32>(1));
    let n = textureLoad(count_color, q, 0).a;
    if (n < 0.5) { return vec4<f32>(0.0); }
    return vec4<f32>(textureLoad(count_id, q, 0).xyz, n);
}

fn same(a: vec4<f32>, b: vec4<f32>) -> bool {
    return all(abs(a - b) < vec4<f32>(0.5));
}

struct CapOut {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@fragment
fn fs_cap(@builtin(position) pos: vec4<f32>) -> CapOut {
    let size = vec2<i32>(textureDimensions(count_color));
    let px = vec2<i32>(pos.xy);
    var ring = array<vec2<i32>, 8>(
        vec2<i32>(-1, -1), vec2<i32>(0, -1), vec2<i32>(1, -1), vec2<i32>(1, 0),
        vec2<i32>(1, 1), vec2<i32>(0, 1), vec2<i32>(-1, 1), vec2<i32>(-1, 0));
    var keys: array<vec4<f32>, 8>;
    for (var i = 0; i < 8; i++) { keys[i] = cap_key(px + ring[i], size); }
    var at = px;
    var key = cap_key(px, size);
    // A pixel unlike all around it slipped through a crack between two
    // faces; it takes after its neighbours.
    var alike = 0;
    var left = 0;
    var right = 0;
    for (var i = 0; i < 8; i++) {
        if (same(keys[i], key)) { alike++; }
        if (same(keys[i], keys[7])) { left++; }
        if (same(keys[i], keys[3])) { right++; }
    }
    if (alike <= 2 && left >= 5) {
        at = px + ring[7];
        key = keys[7];
    } else if (alike <= 2 && right >= 5) {
        at = px + ring[3];
        key = keys[3];
    }
    var differ = 0.0;
    for (var i = 0; i < 8; i++) {
        if (!same(keys[i], key)) { differ += 1.0; }
    }
    // Outline where one cut part ends, on both sides of the border.
    let line = clamp((differ - 1.0) * 0.5, 0.0, 1.0);
    let solid = key.w > 0.5;
    if (!solid && line <= 0.0) { discard; }

    let ndc = vec2<f32>(pos.x / f32(size.x) * 2.0 - 1.0, 1.0 - pos.y / f32(size.y) * 2.0);
    let across = cross(g.cam_fwd.xyz, g.cam_up.xyz) * (ndc.x * g.lens.x) + g.cam_up.xyz * (ndc.y * g.lens.y);
    var o = g.cam_pos.xyz;
    var d = g.cam_fwd.xyz;
    var start = 0.0;
    if (g.params.x > 0.5) {
        o += across;
        start = -1e30;
    } else {
        d += across;
    }
    let e = cut_exit(o, d, start);
    if (e.plane < 0) { discard; }
    let p = o + d * e.t;
    let c = g.view_proj * vec4<f32>(p, 1.0);
    var out: CapOut;
    out.depth = clamp(c.z / c.w, 0.0, 1.0);
    let ink = vec3<f32>(g.params.z, g.params.z, g.params.z * 1.05);
    if (!solid) {
        out.color = vec4<f32>(ink, line);
        return out;
    }
    // The cut face, lit like any other but without gloss.
    let n = g.cut[e.plane].xyz;
    let hemi = 0.5 + 0.5 * dot(n, g.cam_up.xyz);
    let light = mix(0.22, 0.42, hemi) + 0.68 * max(dot(n, g.light_dir.xyz), 0.0);
    let base = pow(max(textureLoad(count_color, clamp(at, vec2<i32>(0), size - vec2<i32>(1)), 0).rgb
        / (127.0 * key.w), vec3<f32>(0.0)), vec3<f32>(2.2));
    var col = base * max(light, 0.55);
    // Hatching, as cut material is drawn: it slants the other way in every
    // second part, and fades out where the face is seen too flat to hold it.
    var uv = p.xy;
    if (abs(n.x) > 0.5) { uv = p.yz; } else if (abs(n.y) > 0.5) { uv = p.xz; }
    let slant = select(1.0, -1.0, (i32(round(key.x)) & 1) == 1);
    let h = (uv.x + slant * uv.y) / g.lens.z;
    let facing = abs(dot(n, normalize(d)));
    var pixel = g.lens.w / max(facing, 0.05);
    if (g.params.x < 0.5) { pixel *= e.t; }
    let dist = abs(fract(h + 0.5) - 0.5) * g.lens.z * 0.7071;
    let hatch = (1.0 - smoothstep(0.35 * pixel, 1.35 * pixel, dist)) * smoothstep(3.0, 7.0, g.lens.z / pixel);
    // Darker on light parts, lighter on dark ones.
    let dark = dot(col, vec3<f32>(0.2126, 0.7152, 0.0722)) < 0.05;
    col = mix(col, select(col * 0.35, col + vec3<f32>(0.10), dark), hatch * 0.6);
    out.color = vec4<f32>(mix(col, ink, line), 1.0);
    return out;
}

// ---------------------------------------------------------------------------
// Background gradient (fullscreen triangle).

struct BgOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) t: f32,
};

@vertex
fn vs_bg(@builtin(vertex_index) vi: u32) -> BgOut {
    var o: BgOut;
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    o.clip = vec4<f32>(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0);
    o.t = y;
    return o;
}

@fragment
fn fs_bg(in: BgOut) -> @location(0) vec4<f32> {
    let t = clamp(in.t, 0.0, 1.0);
    return mix(g.bg_bottom, g.bg_top, t * t * (3.0 - 2.0 * t));
}

// The section view's planes, in world space.
struct PlaneOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_plane(@location(0) p: vec3<f32>, @location(1) color: vec4<f32>) -> PlaneOut {
    var o: PlaneOut;
    o.pos = g.view_proj * vec4<f32>(p, 1.0);
    o.color = color;
    return o;
}

@fragment
fn fs_plane(i: PlaneOut) -> @location(0) vec4<f32> {
    return i.color;
}
