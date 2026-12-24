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
    // x: explode amount, y: dark background (1/0)
    explode: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
// Per-instance-id flags: bit0 hidden, bit1 selected, bit2 hovered.
@group(0) @binding(1) var<storage, read> flags: array<u32>;
// Per-instance-id explode offset (world units at explode = 1).
@group(0) @binding(2) var<storage, read> offsets: array<vec4<f32>>;

struct Inst {
    @location(4) r0: vec4<f32>,
    @location(5) r1: vec4<f32>,
    @location(6) r2: vec4<f32>,
    @location(7) id: u32,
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
};

@vertex
fn vs_mesh(v: MeshIn, i: Inst) -> MeshOut {
    var o: MeshOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    let w = xform_point(i, v.pos) + offset_of(id);
    o.world = w;
    o.nrm = xform_dir(i, v.nrm.xyz);
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    o.flags = f;
    if ((f & 1u) != 0u) {
        o.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    } else {
        o.clip = fill_bias(g.view_proj * vec4<f32>(w, 1.0), v.nrm);
    }
    return o;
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
    let rim = pow(1.0 - max(dot(n, v), 0.0), 3.0) * mix(0.08, 0.2, g.explode.y);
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
};

@vertex
fn vs_line(v: LineIn, i: Inst) -> LineOut {
    var o: LineOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    o.flags = f;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    if ((f & 1u) != 0u) {
        o.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    } else {
        let c = g.view_proj * vec4<f32>(xform_point(i, v.pos) + offset_of(id), 1.0);
        o.clip = line_nudge(c, v.color.a > 0.0);
    }
    return o;
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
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

// ---------------------------------------------------------------------------
// Ghosts: hidden objects drawn faint and see-through, most opaque along
// their outline, so what was hidden stays in view as a contour. Only hidden
// objects pass; everything else collapses.

fn ghost_clip(f: u32, c: vec4<f32>) -> vec4<f32> {
    if ((f & 1u) == 0u) { return vec4<f32>(0.0, 0.0, -2.0, 1.0); }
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
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    o.flags = f;
    o.clip = ghost_clip(f, fill_bias(g.view_proj * vec4<f32>(w, 1.0), v.nrm));
    return o;
}

@fragment
fn fs_ghost(in: MeshOut) -> @location(0) vec4<f32> {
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
        a = 0.025 + 0.30 * rim * rim * rim;
    }
    var c = mix(in.color.rgb, vec3<f32>(0.92, 0.95, 1.0), 0.45);
    if ((in.flags & 2u) != 0u) {
        c = g.sel_color.rgb;
        a = a * 1.6 + 0.06;
    }
    return vec4<f32>(c, a);
}

@vertex
fn vs_ghost_line(v: LineIn, i: Inst) -> LineOut {
    var o: LineOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    o.flags = f;
    o.color = vec4<f32>(srgb_to_linear(v.color.rgb), v.color.a);
    let c = g.view_proj * vec4<f32>(xform_point(i, v.pos) + offset_of(id), 1.0);
    o.clip = ghost_clip(f, line_nudge(c, v.color.a > 0.0));
    return o;
}

@fragment
fn fs_ghost_line(in: LineOut) -> @location(0) vec4<f32> {
    if ((in.flags & 2u) != 0u) {
        return vec4<f32>(g.sel_color.rgb, 0.55);
    }
    if (in.color.a > 0.0) {
        return vec4<f32>(in.color.rgb, 0.25);
    }
    // A B-rep edge: the edge colour, faint.
    let d = mix(g.params.z, 0.7, g.explode.y);
    return vec4<f32>(d, d, d * 1.05, 0.22);
}

// ---------------------------------------------------------------------------
// Picking: object id (instance id + 1) into an R32Uint target.

struct PickOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) id: u32,
};

@vertex
fn vs_pick(v: MeshIn, i: Inst) -> PickOut {
    var o: PickOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    o.id = id;
    if ((f & 1u) != 0u) {
        o.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    } else {
        o.clip = fill_bias(g.view_proj * vec4<f32>(xform_point(i, v.pos) + offset_of(id), 1.0), v.nrm);
    }
    return o;
}

@vertex
fn vs_pick_line(v: LineIn, i: Inst) -> PickOut {
    var o: PickOut;
    let id = v.id + i.id;
    let f = flag_of(id);
    o.id = id;
    if ((f & 1u) != 0u) {
        o.clip = vec4<f32>(0.0, 0.0, -2.0, 1.0);
    } else {
        let c = g.view_proj * vec4<f32>(xform_point(i, v.pos) + offset_of(id), 1.0);
        o.clip = line_nudge(c, true);
    }
    return o;
}

@fragment
fn fs_pick(in: PickOut) -> @location(0) u32 {
    return in.id;
}

// ---------------------------------------------------------------------------
// Background gradient (fullscreen triangle).

struct BgOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) t: f32,
    @location(1) x: f32,
};

@vertex
fn vs_bg(@builtin(vertex_index) vi: u32) -> BgOut {
    var o: BgOut;
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    o.clip = vec4<f32>(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0);
    o.t = y;
    o.x = x;
    return o;
}

@fragment
fn fs_bg(in: BgOut) -> @location(0) vec4<f32> {
    let t = clamp(in.t, 0.0, 1.0);
    let c = mix(g.bg_bottom, g.bg_top, t * t * (3.0 - 2.0 * t));
    if (g.explode.y < 0.5) { return c; }
    // Dark: soft light falling in diagonally from the top right.
    let d = in.x + 0.45 * t;
    let a = (d - 1.25) / 0.28;
    let b = (d - 0.88) / 0.11;
    let e = (d - 0.55) / 0.22;
    let k = 0.85 + 0.55 * exp(-a * a) - 0.32 * exp(-b * b) + 0.18 * exp(-e * e);
    // A little noise hides the steps an 8-bit gradient this dark would show.
    let n = fract(52.9829189 * fract(dot(in.clip.xy, vec2<f32>(0.06711056, 0.00583715)))) - 0.5;
    return vec4<f32>(c.rgb * k + vec3<f32>(n * 0.0009), 1.0);
}
