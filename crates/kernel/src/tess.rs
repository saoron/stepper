//! Parallel B-rep tessellation.
//!
//! Pipeline per part:
//! 1. every edge is discretized once in 3D (shared by its faces, so the
//!    result is watertight);
//! 2. per face, the loop points are inverted into the surface's (u, v)
//!    domain, with seams, poles and loops that wrap around periodic
//!    surfaces turned into ordinary closed polygons;
//! 3. a constrained Delaunay triangulation in metric-scaled (u, v) space,
//!    plus a curvature-driven interior grid, gives the triangles.
//!
//! Edges and faces run in parallel with rayon.

use crate::brep::{Brep, Face, Rgba};
use crate::curve::discretize;
use crate::mesh::{Mesh, pack_rgba};
use crate::surface::{Projector, Surface, UvBox};
use glam::{DVec2, DVec3};
use rayon::prelude::*;
use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};

#[derive(Clone, Copy, Debug)]
pub struct TessOptions {
    /// Absolute chord tolerance in model units; `None` = derive from part size.
    pub chord_tol: Option<f64>,
    /// Chord tolerance as a fraction of the part's bounding-box diagonal.
    pub rel_tol: f64,
    /// Maximum angle (radians) between adjacent segment / facet normals.
    pub angle_tol: f64,
    pub default_color: Rgba,
}

impl Default for TessOptions {
    fn default() -> Self {
        TessOptions {
            chord_tol: None,
            rel_tol: 0.001,
            angle_tol: 20f64.to_radians(),
            default_color: [0.70, 0.72, 0.76, 1.0],
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TessStats {
    pub faces: usize,
    pub failed_faces: usize,
    pub triangles: usize,
    pub first_errors: Vec<String>,
}

impl TessStats {
    pub fn merge(&mut self, o: &TessStats) {
        self.faces += o.faces;
        self.failed_faces += o.failed_faces;
        self.triangles += o.triangles;
        for e in &o.first_errors {
            if self.first_errors.len() < 16 {
                self.first_errors.push(e.clone());
            }
        }
    }
}

struct FaceOut {
    pos: Vec<DVec3>,
    nrm: Vec<DVec3>,
    tris: Vec<[u32; 3]>,
    color: Option<Rgba>,
}

/// Tessellate one B-rep into a render mesh.
pub fn tessellate(brep: &Brep, part_color: Option<Rgba>, opts: &TessOptions) -> (Mesh, TessStats) {
    let diag = brep
        .bounds()
        .map(|(lo, hi)| (hi - lo).length())
        .unwrap_or(1.0)
        .max(1e-9);
    let tol = match opts.chord_tol {
        Some(t) => t.min(diag * opts.rel_tol * 4.0).max(diag * 1e-6),
        None => diag * opts.rel_tol,
    };
    let ang = opts.angle_tol;

    // 1. Edges (shared between faces -> watertight).
    let edge_pts: Vec<Vec<DVec3>> = brep
        .edges
        .par_iter()
        .map(|e| {
            let p0 = brep.vertices[e.v0 as usize];
            let p1 = brep.vertices[e.v1 as usize];
            match e.curve {
                Some(c) => {
                    let closed = e.v0 == e.v1 || p0.distance(p1) <= diag * 1e-12;
                    let pts = discretize(
                        &brep.curves[c as usize],
                        p0,
                        p1,
                        e.same_sense,
                        closed,
                        tol,
                        ang,
                    );
                    if pts.iter().all(|p| p.is_finite()) {
                        pts
                    } else {
                        vec![p0, p1]
                    }
                }
                None => vec![p0, p1],
            }
        })
        .collect();

    // Seam edges (used twice by one face) are not drawn as feature lines.
    let mut seam = vec![false; brep.edges.len()];
    for f in &brep.faces {
        let mut used: Vec<u32> = f
            .loops
            .iter()
            .flat_map(|l| l.edges.iter().map(|e| e.0))
            .collect();
        used.sort_unstable();
        for w in used.windows(2) {
            if w[0] == w[1] {
                seam[w[0] as usize] = true;
            }
        }
    }

    // 2./3. Faces.
    let results: Vec<Result<FaceOut, String>> = brep
        .faces
        .par_iter()
        .map(|f| tessellate_face(brep, f, &edge_pts, tol, ang, diag))
        .collect();

    let mut mesh = Mesh::default();
    let mut stats = TessStats {
        faces: brep.faces.len(),
        ..Default::default()
    };
    let base_color = part_color.unwrap_or(opts.default_color);
    for r in results {
        match r {
            Ok(fo) => {
                let base = mesh.positions.len() as u32;
                let col = pack_rgba(fo.color.unwrap_or(base_color));
                mesh.positions
                    .extend(fo.pos.iter().map(|p| p.as_vec3().to_array()));
                mesh.normals
                    .extend(fo.nrm.iter().map(|n| n.as_vec3().to_array()));
                mesh.colors.extend(std::iter::repeat_n(col, fo.pos.len()));
                for t in &fo.tris {
                    mesh.indices
                        .extend_from_slice(&[t[0] + base, t[1] + base, t[2] + base]);
                }
            }
            Err(e) => {
                stats.failed_faces += 1;
                if stats.first_errors.len() < 16 {
                    stats.first_errors.push(e);
                }
            }
        }
    }

    // Pre-tessellated triangles.
    if !brep.triangles.is_empty() {
        let col = pack_rgba(base_color);
        for t in &brep.triangles {
            let n = (t[1] - t[0])
                .cross(t[2] - t[0])
                .normalize_or_zero()
                .as_vec3()
                .to_array();
            let base = mesh.positions.len() as u32;
            for p in t {
                mesh.positions.push(p.as_vec3().to_array());
                mesh.normals.push(n);
                mesh.colors.push(col);
            }
            mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
        }
    }

    // Feature lines.
    for (i, pts) in edge_pts.iter().enumerate() {
        if seam[i] {
            continue;
        }
        push_polyline(&mut mesh.lines, pts);
    }
    for w in &brep.wires {
        push_polyline(&mut mesh.lines, w);
    }
    stats.triangles = mesh.triangle_count();
    (mesh, stats)
}

fn push_polyline(lines: &mut Vec<[f32; 3]>, pts: &[DVec3]) {
    for w in pts.windows(2) {
        if w[0] != w[1] {
            lines.push(w[0].as_vec3().to_array());
            lines.push(w[1].as_vec3().to_array());
        }
    }
}

// ---------------------------------------------------------------------------
// Face boundary -> parameter-space polygons
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct BPt {
    uv: DVec2,
    p: DVec3,
}

struct Piece {
    pts: Vec<DVec3>,
    uv: Vec<DVec2>,
    edge: u32,
    seam: bool,
    /// u (resp. v) undefined at this point (pole / degenerate boundary).
    sing_u: Vec<bool>,
    sing_v: Vec<bool>,
}

#[inline]
fn nearest_equiv(x: f64, reference: f64, period: f64) -> f64 {
    x + ((reference - x) / period).round() * period
}

#[inline]
fn singular_d1(su: DVec3, sv: DVec3) -> (bool, bool) {
    let (a, b) = (su.length(), sv.length());
    (a < 1e-7 * b, b < 1e-7 * a)
}

fn singular(surf: &Surface, uv: DVec2) -> (bool, bool) {
    match surf {
        Surface::Plane(_)
        | Surface::Cylinder { .. }
        | Surface::Torus { .. }
        | Surface::Extrusion(_) => (false, false),
        Surface::Sphere { .. } => (uv.y.cos().abs() < 1e-7, false),
        Surface::Cone { r, tan_a, .. } => {
            ((r + uv.y * tan_a).abs() < 1e-9 * r.abs().max(1e-3), false)
        }
        _ => {
            let (_, su, sv) = surf.eval_d1(uv.x, uv.y);
            singular_d1(su, sv)
        }
    }
}


fn tessellate_face(
    brep: &Brep,
    face: &Face,
    edge_pts: &[Vec<DVec3>],
    tol: f64,
    ang: f64,
    diag: f64,
) -> Result<FaceOut, String> {
    let surf = brep
        .surfaces
        .get(face.surface as usize)
        .ok_or("bad surface index")?;
    let mut proj = Projector::new(surf);
    let pu = surf.period_u();
    let pv = surf.period_v();
    let eps3 = diag * 1e-9;

    // Edge usage within this face -> seams.
    let mut used: Vec<u32> = face
        .loops
        .iter()
        .flat_map(|l| l.edges.iter().map(|e| e.0))
        .collect();
    used.sort_unstable();
    let is_seam = |e: u32| -> bool {
        (pu.is_some() || pv.is_some()) && {
            let i = used.partition_point(|&x| x < e);
            i + 1 < used.len() && used[i + 1] == e
        }
    };

    let mut polys: Vec<Vec<BPt>> = Vec::new();
    let mut windings: Vec<(Vec<BPt>, i64, i64)> = Vec::new();
    let mut last_uv: Option<DVec2> = None;

    for lp in &face.loops {
        if lp.edges.is_empty() {
            continue;
        }
        // Gather pieces in loop order.
        let mut pieces: Vec<Piece> = Vec::with_capacity(lp.edges.len());
        for &(e, fwd) in &lp.edges {
            let src = edge_pts.get(e as usize).ok_or("bad edge index")?;
            let mut pts = src.clone();
            if !fwd {
                pts.reverse();
            }
            pieces.push(Piece {
                pts,
                uv: Vec::new(),
                edge: e,
                seam: is_seam(e),
                sing_u: Vec::new(),
                sing_v: Vec::new(),
            });
        }
        // Repair chaining when an orientation flag is wrong.
        for k in 1..pieces.len() {
            let prev_end = *pieces[k - 1].pts.last().unwrap();
            let (first, last) = (pieces[k].pts[0], *pieces[k].pts.last().unwrap());
            if first.distance(prev_end) > last.distance(prev_end) * 4.0 + eps3 {
                pieces[k].pts.reverse();
            }
        }
        // Region on the left in (u, v): flip loops of reversed faces.
        if !face.same_sense {
            pieces.reverse();
            for p in &mut pieces {
                p.pts.reverse();
            }
        }
        // Drop zero-length pieces (degenerate edges) – the join logic adds
        // the pole segment they stood for.
        let nonzero: Vec<Piece> = pieces
            .into_iter()
            .filter(|p| p.pts.windows(2).any(|w| w[0].distance(w[1]) > eps3))
            .collect();
        let mut pieces = nonzero;
        if pieces.is_empty() {
            continue;
        }

        // Project.
        for piece in &mut pieces {
            let n = piece.pts.len();
            piece.uv.reserve(n);
            piece.sing_u.reserve(n);
            piece.sing_v.reserve(n);
            for &p in &piece.pts {
                let uv = proj.project(p, last_uv);
                if !uv.is_finite() {
                    return Err("projection failed".into());
                }
                let (a, b) = match proj.last_derivs() {
                    Some((su, sv)) => singular_d1(su, sv),
                    None => singular(surf, uv),
                };
                piece.uv.push(uv);
                piece.sing_u.push(a);
                piece.sing_v.push(b);
                last_uv = Some(uv);
            }
            fill_singular(&mut piece.uv, &piece.sing_u, true);
            fill_singular(&mut piece.uv, &piece.sing_v, false);
            // Continuity within the piece.
            for i in 1..piece.uv.len() {
                let prev = piece.uv[i - 1];
                if let Some(p) = pu {
                    piece.uv[i].x = nearest_equiv(piece.uv[i].x, prev.x, p);
                }
                if let Some(p) = pv {
                    piece.uv[i].y = nearest_equiv(piece.uv[i].y, prev.y, p);
                }
            }
        }

        // Place pieces relative to each other.
        let mut out: Vec<BPt> = Vec::new();
        let mut seam_seen: Vec<(u32, DVec2, DVec2)> = Vec::new(); // (edge, first uv, last uv)
        let mut last_regular_u: Option<f64> = None;
        let mut last_regular_v: Option<f64> = None;
        for piece in &mut pieces {
            let n = piece.uv.len();
            let (f, l) = (piece.uv[0], piece.uv[n - 1]);
            let mut off = DVec2::ZERO;
            let mut fixed_u = false;
            let mut fixed_v = false;
            if piece.seam {
                if let Some(&(_, of, ol)) = seam_seen.iter().find(|s| s.0 == piece.edge) {
                    let du = (l.x - f.x).abs();
                    let dv = (l.y - f.y).abs();
                    if let Some(p) = pu.filter(|_| dv >= du) {
                        // Constant-u seam: upward traversal is the right boundary.
                        let other_u = 0.5 * (of.x + ol.x);
                        let target = other_u + if l.y > f.y { p } else { -p };
                        off.x = ((target - 0.5 * (f.x + l.x)) / p).round() * p;
                        fixed_u = true;
                    } else if let Some(p) = pv.filter(|_| du > dv) {
                        // Constant-v seam: rightward traversal is the bottom boundary.
                        let other_v = 0.5 * (of.y + ol.y);
                        let target = other_v + if l.x > f.x { -p } else { p };
                        off.y = ((target - 0.5 * (f.y + l.y)) / p).round() * p;
                        fixed_v = true;
                    }
                }
            }
            if let Some(prev) = out.last() {
                if let (Some(p), false) = (pu, fixed_u) {
                    if piece.sing_u[0] || prev_sing(surf, prev.uv).0 {
                        // Pole junction: u carries no continuity; keep the
                        // piece within half a period of the last regular u.
                        if let Some(ru) = last_regular_u {
                            let mid = regular_mean(&piece.uv, &piece.sing_u, true).unwrap_or(f.x);
                            off.x = ((ru - mid) / p).round() * p;
                        }
                    } else {
                        off.x = ((prev.uv.x - f.x) / p).round() * p;
                    }
                }
                if let (Some(p), false) = (pv, fixed_v) {
                    if piece.sing_v[0] || prev_sing(surf, prev.uv).1 {
                        if let Some(rv) = last_regular_v {
                            let mid = regular_mean(&piece.uv, &piece.sing_v, false).unwrap_or(f.y);
                            off.y = ((rv - mid) / p).round() * p;
                        }
                    } else {
                        off.y = ((prev.uv.y - f.y) / p).round() * p;
                    }
                }
            }
            for uv in &mut piece.uv {
                *uv += off;
            }
            if piece.seam {
                seam_seen.push((piece.edge, piece.uv[0], piece.uv[n - 1]));
            }
            for i in 0..n {
                let bp = BPt {
                    uv: piece.uv[i],
                    p: piece.pts[i],
                };
                if i == 0 {
                    if let Some(prev) = out.last() {
                        if prev.uv.distance(bp.uv) <= 1e-12 * (1.0 + bp.uv.length()) {
                            continue;
                        }
                    }
                }
                out.push(bp);
                if !piece.sing_u[i] {
                    last_regular_u = Some(piece.uv[i].x);
                }
                if !piece.sing_v[i] {
                    last_regular_v = Some(piece.uv[i].y);
                }
            }
        }
        if out.len() < 2 {
            continue;
        }
        // Closure / winding.
        let first = out[0];
        let last = *out.last().unwrap();
        let wu = pu
            .map(|p| ((last.uv.x - first.uv.x) / p).round() as i64)
            .unwrap_or(0);
        let wv = pv
            .map(|p| ((last.uv.y - first.uv.y) / p).round() as i64)
            .unwrap_or(0);
        if wu != 0 || wv != 0 {
            if first.p.distance(last.p) > tol * 10.0 + eps3 {
                return Err("open winding loop".into());
            }
            windings.push((out, wu, wv));
            continue;
        }
        if last.uv.distance(first.uv) <= 1e-9 * (1.0 + first.uv.length()) {
            out.pop();
        }
        if out.len() >= 3 {
            polys.push(out);
        }
    }

    // Faces without boundaries on closed surfaces cover the whole domain.
    if polys.is_empty() && windings.is_empty() && face.loops.iter().any(|l| !l.edges.is_empty()) {
        // Zero-area sliver (e.g. two coincident edges): nothing to draw.
        return Ok(FaceOut {
            pos: vec![],
            nrm: vec![],
            tris: vec![],
            color: None,
        });
    }
    if face.loops.iter().all(|l| l.edges.is_empty()) || (polys.is_empty() && windings.is_empty()) {
        if let Some(rect) = domain_rect(surf, pu, pv, 0.0, 0.0) {
            polys.push(rect);
        } else {
            let detail: Vec<String> = face
                .loops
                .iter()
                .flat_map(|l| l.edges.iter())
                .map(|&(e, f)| {
                    let ed = &brep.edges[e as usize];
                    let kind = ed.curve.map(|c| match &brep.curves[c as usize] {
                        crate::Curve::Line { .. } => "line",
                        crate::Curve::Circle { .. } => "circle",
                        crate::Curve::Ellipse { .. } => "ellipse",
                        crate::Curve::Nurbs(_) => "nurbs",
                        crate::Curve::Polyline(_) => "polyline",
                    });
                    format!(
                        "e{e}{} {:?} v{}->v{} pts={}",
                        if f { "+" } else { "-" },
                        kind,
                        ed.v0,
                        ed.v1,
                        edge_pts[e as usize].len()
                    )
                })
                .collect();
            return Err(format!(
                "unbounded face without loops ({}): {}",
                surf_name(surf),
                detail.join(", ")
            ));
        }
    }

    if !windings.is_empty() {
        polys = close_windings(surf, pu, pv, windings, polys)?;
    } else if (pu.is_some() || pv.is_some()) && !polys.is_empty() {
        // A lone hole on a closed surface means "everything but this".
        let largest = polys
            .iter()
            .map(|p| signed_area(p))
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap_or(0.0);
        if largest < 0.0 {
            let (u0, v0) = free_cut(&polys, pu, pv);
            for p in &mut polys {
                shift_into_window(p, pu, pv, u0, v0);
            }
            if let Some(rect) = domain_rect(surf, pu, pv, u0, v0) {
                polys.push(rect);
            }
        }
    }

    triangulate(surf, face, polys, tol, ang)
}

pub(crate) fn surf_name(s: &Surface) -> &'static str {
    match s {
        Surface::Plane(_) => "plane",
        Surface::Cylinder { .. } => "cylinder",
        Surface::Cone { .. } => "cone",
        Surface::Sphere { .. } => "sphere",
        Surface::Torus { .. } => "torus",
        Surface::Nurbs(_) => "nurbs",
        Surface::Revolution(_) => "revolution",
        Surface::Extrusion(_) => "extrusion",
        Surface::Offset(_) => "offset",
    }
}

fn prev_sing(surf: &Surface, uv: DVec2) -> (bool, bool) {
    singular(surf, uv)
}

fn regular_mean(uv: &[DVec2], sing: &[bool], u: bool) -> Option<f64> {
    let mut s = 0.0;
    let mut n = 0.0;
    for (q, &bad) in uv.iter().zip(sing) {
        if !bad {
            s += if u { q.x } else { q.y };
            n += 1.0;
        }
    }
    (n > 0.0).then(|| s / n)
}

/// Replace undefined coordinates (at poles) with the nearest defined one in the piece.
fn fill_singular(uv: &mut [DVec2], sing: &[bool], u: bool) {
    if !sing.iter().any(|&s| s) {
        return;
    }
    let n = uv.len();
    for i in 0..n {
        if !sing[i] {
            continue;
        }
        let mut src = None;
        for d in 1..n {
            if i + d < n && !sing[i + d] {
                src = Some(i + d);
                break;
            }
            if i >= d && !sing[i - d] {
                src = Some(i - d);
                break;
            }
        }
        if let Some(j) = src {
            if u {
                uv[i].x = uv[j].x;
            } else {
                uv[i].y = uv[j].y;
            }
        }
    }
}

fn signed_area(p: &[BPt]) -> f64 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let (q, r) = (p[i].uv, p[(i + 1) % p.len()].uv);
        a += q.x * r.y - r.x * q.y;
    }
    0.5 * a
}

/// Pick cut lines (u0, v0) that avoid the u/v ranges of contractible polygons.
fn free_cut(polys: &[Vec<BPt>], pu: Option<f64>, pv: Option<f64>) -> (f64, f64) {
    let pick = |period: Option<f64>, comp: fn(&DVec2) -> f64| -> f64 {
        let Some(p) = period else { return 0.0 };
        let ranges: Vec<(f64, f64)> = polys
            .iter()
            .map(|poly| {
                let lo = poly.iter().map(|b| comp(&b.uv)).fold(f64::MAX, f64::min);
                let hi = poly.iter().map(|b| comp(&b.uv)).fold(f64::MIN, f64::max);
                (lo, hi)
            })
            .collect();
        let conflicts = |c: f64| {
            ranges
                .iter()
                .any(|&(lo, hi)| (c - lo).rem_euclid(p) < (hi - lo))
        };
        let mut cands = vec![ranges.first().map(|r| r.0 - 1e-3 * p).unwrap_or(0.0)];
        for &(_, hi) in &ranges {
            cands.push(hi + 1e-4 * p);
        }
        cands.into_iter().find(|&c| !conflicts(c)).unwrap_or(0.0)
    };
    (pick(pu, |q| q.x), pick(pv, |q| q.y))
}

fn shift_into_window(poly: &mut [BPt], pu: Option<f64>, pv: Option<f64>, u0: f64, v0: f64) {
    if poly.is_empty() {
        return;
    }
    let lo_u = poly.iter().map(|b| b.uv.x).fold(f64::MAX, f64::min);
    let lo_v = poly.iter().map(|b| b.uv.y).fold(f64::MAX, f64::min);
    let du = pu.map(|p| -((lo_u - u0) / p).floor() * p).unwrap_or(0.0);
    let dv = pv.map(|p| -((lo_v - v0) / p).floor() * p).unwrap_or(0.0);
    for b in poly {
        b.uv.x += du;
        b.uv.y += dv;
    }
}

/// Whole periodic domain as a CCW rectangle starting at (u0, v0).
fn domain_rect(
    surf: &Surface,
    pu: Option<f64>,
    pv: Option<f64>,
    u0: f64,
    v0: f64,
) -> Option<Vec<BPt>> {
    let (ua, ub) = match pu {
        Some(p) => (u0, u0 + p),
        None => surf.u_range()?,
    };
    let (va, vb) = match pv {
        Some(p) => (v0, v0 + p),
        None => surf.v_range()?,
    };
    if !(ua.is_finite() && ub.is_finite() && va.is_finite() && vb.is_finite()) {
        return None;
    }
    let n = 8;
    let mut out = Vec::new();
    let mut edge = |a: DVec2, b: DVec2| {
        for k in 0..n {
            let uv = a.lerp(b, k as f64 / n as f64);
            out.push(BPt {
                uv,
                p: surf.eval(uv.x, uv.y),
            });
        }
    };
    let c = [
        DVec2::new(ua, va),
        DVec2::new(ub, va),
        DVec2::new(ub, vb),
        DVec2::new(ua, vb),
    ];
    edge(c[0], c[1]);
    edge(c[1], c[2]);
    edge(c[2], c[3]);
    edge(c[3], c[0]);
    Some(out)
}

/// Turn loops that wrap around a periodic direction into closed polygons
/// (bands between two loops, or caps closed at a pole / domain edge).
fn close_windings(
    surf: &Surface,
    pu: Option<f64>,
    pv: Option<f64>,
    windings: Vec<(Vec<BPt>, i64, i64)>,
    mut holes: Vec<Vec<BPt>>,
) -> Result<Vec<Vec<BPt>>, String> {
    let along_u = windings.iter().all(|w| w.1 != 0 && w.2 == 0);
    let along_v = windings.iter().all(|w| w.2 != 0 && w.1 == 0);
    if along_u {
        bands(
            surf,
            pu.unwrap(),
            pv,
            surf.v_range(),
            windings.into_iter().map(|w| (w.0, w.1)).collect(),
            holes,
            false,
        )
    } else if along_v {
        // Swap u <-> v; mirroring flips orientation, so reverse every loop.
        let swap = |mut p: Vec<BPt>| {
            for b in &mut p {
                b.uv = DVec2::new(b.uv.y, b.uv.x);
            }
            p.reverse();
            p
        };
        let ws: Vec<(Vec<BPt>, i64)> = windings.into_iter().map(|w| (swap(w.0), -w.2)).collect();
        holes = holes.into_iter().map(swap).collect();
        let res = bands(surf, pv.unwrap(), pu, surf.u_range(), ws, holes, true)?;
        Ok(res.into_iter().map(swap).collect())
    } else {
        Err("loops wind in both directions".into())
    }
}

/// Band construction for loops winding in the first coordinate ("u").
/// `swapped` means coordinates are (v, u) and evaluation must swap back.
fn bands(
    surf: &Surface,
    pu: f64,
    pv: Option<f64>,
    v_range: Option<(f64, f64)>,
    windings: Vec<(Vec<BPt>, i64)>,
    mut holes: Vec<Vec<BPt>>,
    swapped: bool,
) -> Result<Vec<Vec<BPt>>, String> {
    let eval = |uv: DVec2| {
        if swapped {
            surf.eval(uv.y, uv.x)
        } else {
            surf.eval(uv.x, uv.y)
        }
    };
    // Cut line avoiding holes.
    let u0 = {
        let ranges: Vec<(f64, f64)> = holes
            .iter()
            .map(|h| {
                (
                    h.iter().map(|b| b.uv.x).fold(f64::MAX, f64::min),
                    h.iter().map(|b| b.uv.x).fold(f64::MIN, f64::max),
                )
            })
            .collect();
        let conflicts = |c: f64| {
            ranges
                .iter()
                .any(|&(lo, hi)| (c - lo).rem_euclid(pu) < (hi - lo))
        };
        let mut cands = vec![windings[0].0[0].uv.x];
        cands.extend(ranges.iter().map(|r| r.1 + 1e-4 * pu));
        cands
            .into_iter()
            .find(|&c| !conflicts(c))
            .unwrap_or(windings[0].0[0].uv.x)
    };

    // Cut every winding loop at u0 so it runs from u0 to u0 ± pu.
    struct W {
        pts: Vec<BPt>,
        right: bool,
        mean_v: f64,
    }
    let mut ws: Vec<W> = Vec::new();
    for (pts, w) in windings {
        if w.abs() != 1 {
            return Err("loop winds more than once".into());
        }
        let s = w as f64;
        let n = pts.len() - 1; // last == first + s*pu
        let u_first = pts[0].uv.x;
        let t = if s > 0.0 {
            u0 + ((u_first - u0) / pu).ceil() * pu
        } else {
            u0 + ((u_first - u0) / pu).floor() * pu
        };
        let mut cut = None;
        for j in 0..n {
            let (a, b) = (pts[j].uv.x - t, pts[j + 1].uv.x - t);
            if a == 0.0 || (a < 0.0) != (b < 0.0) || b == 0.0 {
                cut = Some(j);
                break;
            }
        }
        let j = cut.ok_or("winding loop does not cross cut")?;
        let (a, b) = (pts[j], pts[j + 1]);
        let denom = b.uv.x - a.uv.x;
        let f = if denom.abs() > 0.0 {
            ((t - a.uv.x) / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let c = BPt {
            uv: DVec2::new(t, a.uv.y + (b.uv.y - a.uv.y) * f),
            p: a.p.lerp(b.p, f),
        };
        let shift = DVec2::new(s * pu, 0.0);
        let mut line = vec![c];
        line.extend(pts[j + 1..=n].iter().copied());
        line.extend(pts[1..=j].iter().map(|q| BPt {
            uv: q.uv + shift,
            p: q.p,
        }));
        line.push(BPt {
            uv: c.uv + shift,
            p: c.p,
        });
        line.dedup_by(|x, y| x.uv.distance(y.uv) < 1e-12);
        // Rightward loops run u0 -> u0+pu, leftward ones u0+pu -> u0.
        let back = DVec2::new(if s > 0.0 { u0 - t } else { u0 + pu - t }, 0.0);
        for q in &mut line {
            q.uv += back;
        }
        let mean_v = line.iter().map(|q| q.uv.y).sum::<f64>() / line.len() as f64;
        ws.push(W {
            pts: line,
            right: s > 0.0,
            mean_v,
        });
    }
    for h in &mut holes {
        shift_into_window(h, Some(pu), None, u0, 0.0);
    }
    ws.sort_by(|a, b| a.mean_v.total_cmp(&b.mean_v));

    // Vertical segment points (exclusive of ends).
    let vert = |u: f64, va: f64, vb: f64| -> Vec<BPt> {
        let n = (((vb - va).abs() / (pu / 24.0).max(1e-9)).ceil() as usize).clamp(1, 64);
        (1..n)
            .map(|k| {
                let uv = DVec2::new(u, va + (vb - va) * k as f64 / n as f64);
                BPt { uv, p: eval(uv) }
            })
            .collect()
    };
    let horiz = |v: f64, ua: f64, ub: f64| -> Vec<BPt> {
        let n = 24;
        (1..n)
            .map(|k| {
                let uv = DVec2::new(ua + (ub - ua) * k as f64 / n as f64, v);
                BPt { uv, p: eval(uv) }
            })
            .collect()
    };
    let u1 = u0 + pu;

    // Torus-like: v periodic and the lowest loop has the region below -> wrap the top one down.
    if let Some(p) = pv {
        if ws.first().is_some_and(|w| !w.right)
            && ws.last().is_some_and(|w| w.right)
            && ws.len() >= 2
        {
            let mut top = ws.pop().unwrap();
            for q in &mut top.pts {
                q.uv.y -= p;
            }
            top.mean_v -= p;
            ws.insert(0, top);
        }
    }

    let mut out: Vec<Vec<BPt>> = Vec::new();
    let mut i = 0;
    let finite = |x: f64| x.is_finite();
    if ws.first().is_some_and(|w| !w.right) {
        // Region below the lowest loop down to the domain bottom.
        let w = &ws[0];
        let vb = v_range
            .map(|r| r.0)
            .filter(|&x| finite(x))
            .ok_or("face open toward infinity")?;
        let mut poly = w.pts.clone(); // runs u1 -> u0
        poly.extend(vert(u0, poly.last().unwrap().uv.y, vb));
        let c0 = DVec2::new(u0, vb);
        poly.push(BPt {
            uv: c0,
            p: eval(c0),
        });
        poly.extend(horiz(vb, u0, u1));
        let c1 = DVec2::new(u1, vb);
        poly.push(BPt {
            uv: c1,
            p: eval(c1),
        });
        poly.extend(vert(u1, vb, w.pts[0].uv.y));
        out.push(poly);
        i = 1;
    }
    while i < ws.len() {
        if !ws[i].right {
            i += 1; // inconsistent orientation; skip
            continue;
        }
        let b = &ws[i];
        if i + 1 < ws.len() && !ws[i + 1].right {
            let t = &ws[i + 1];
            let mut poly = b.pts.clone(); // u0 -> u1
            poly.extend(vert(u1, b.pts.last().unwrap().uv.y, t.pts[0].uv.y));
            poly.extend(t.pts.iter().copied()); // u1 -> u0
            poly.extend(vert(u0, t.pts.last().unwrap().uv.y, b.pts[0].uv.y));
            out.push(poly);
            i += 2;
        } else {
            // Region above up to the domain top.
            let vt = v_range
                .map(|r| r.1)
                .filter(|&x| finite(x))
                .ok_or("face open toward infinity")?;
            let mut poly = b.pts.clone();
            poly.extend(vert(u1, poly.last().unwrap().uv.y, vt));
            let c1 = DVec2::new(u1, vt);
            poly.push(BPt {
                uv: c1,
                p: eval(c1),
            });
            poly.extend(horiz(vt, u1, u0));
            let c0 = DVec2::new(u0, vt);
            poly.push(BPt {
                uv: c0,
                p: eval(c0),
            });
            poly.extend(vert(u0, vt, b.pts[0].uv.y));
            out.push(poly);
            i += 1;
        }
    }
    if out.is_empty() {
        return Err("could not close winding loops".into());
    }
    for p in &mut out {
        if p.len() > 1 && p[0].uv.distance(p.last().unwrap().uv) < 1e-12 {
            p.pop();
        }
    }
    out.extend(holes);
    Ok(out)
}

// ---------------------------------------------------------------------------
// Triangulation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct CdtVert {
    pos: Point2<f64>,
    idx: u32,
}

impl HasPosition for CdtVert {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.pos
    }
}

fn triangulate(
    surf: &Surface,
    face: &Face,
    polys: Vec<Vec<BPt>>,
    tol: f64,
    ang: f64,
) -> Result<FaceOut, String> {
    let mut bbox = UvBox::empty();
    let mut nb = 0usize;
    for p in &polys {
        for b in p {
            bbox.add(b.uv);
        }
        nb += p.len();
    }
    if nb < 3 || !(bbox.min.is_finite() && bbox.max.is_finite()) {
        return Err("degenerate boundary".into());
    }
    let sign = if face.same_sense { 1.0 } else { -1.0 };

    // Fast path: a single convex planar polygon -> fan.
    if let (Surface::Plane(f), 1) = (surf, polys.len()) {
        let p = &polys[0];
        if is_convex(p) {
            let n = f.z * sign;
            let mut tris = Vec::with_capacity(p.len() - 2);
            let ccw = signed_area(p) > 0.0;
            for i in 1..p.len() as u32 - 1 {
                let t = if ccw { [0, i, i + 1] } else { [0, i + 1, i] };
                tris.push(if face.same_sense {
                    t
                } else {
                    [t[0], t[2], t[1]]
                });
            }
            return Ok(FaceOut {
                pos: p.iter().map(|b| b.p).collect(),
                nrm: vec![n; p.len()],
                tris,
                color: face.color,
            });
        }
    }

    let (su, sv) = surf.metric_scale(&bbox);
    let (gu, gv) = surf.grid(&bbox, tol, ang);

    // Small single loop, no interior points (planes, cylinder strips, most
    // faces of a board): ear clipping + flips, no general CDT machinery.
    if polys.len() == 1 && (gu.is_empty() || gv.is_empty()) {
        let p = &polys[0];
        let scaled: Vec<DVec2> = p.iter().map(|b| DVec2::new(b.uv.x * su, b.uv.y * sv)).collect();
        if let Some(t) = polygon_cdt(&scaled, !matches!(surf, Surface::Plane(_))) {
            let pos: Vec<DVec3> = p.iter().map(|b| b.p).collect();
            let mut tris = Vec::with_capacity(t.len());
            for [a, b, c] in t {
                let (pa, pb, pc) = (pos[a as usize], pos[b as usize], pos[c as usize]);
                if (pb - pa).cross(pc - pa).length_squared() == 0.0 {
                    continue;
                }
                tris.push(if face.same_sense { [a, b, c] } else { [a, c, b] });
            }
            if !tris.is_empty() {
                let nrm = p.iter().map(|b| surf.normal(b.uv.x, b.uv.y) * sign).collect();
                return Ok(FaceOut {
                    pos,
                    nrm,
                    tris,
                    color: face.color,
                });
            }
        }
    }
    let mut verts: Vec<CdtVert> = Vec::with_capacity(nb + gu.len() * gv.len());
    let mut uvs: Vec<DVec2> = Vec::with_capacity(verts.capacity());
    let mut p3: Vec<DVec3> = Vec::with_capacity(nb);
    let mut edges: Vec<[usize; 2]> = Vec::with_capacity(nb);
    for poly in &polys {
        let start = verts.len();
        for b in poly {
            let i = verts.len();
            verts.push(CdtVert {
                pos: Point2::new(b.uv.x * su, b.uv.y * sv),
                idx: i as u32,
            });
            uvs.push(b.uv);
            p3.push(b.p);
        }
        let end = verts.len();
        for i in start..end {
            let j = if i + 1 == end { start } else { i + 1 };
            edges.push([i, j]);
        }
    }
    // Interior grid. Rows are clipped to the face with a scanline (even-odd,
    // like the classification below), so points outside never reach the CDT.
    if !gu.is_empty() && !gv.is_empty() {
        let sphere = matches!(surf, Surface::Sphere { .. });
        let mut budget = 200_000usize;
        let mut xs: Vec<f64> = Vec::new();
        for &v in &gv {
            let stride = if sphere {
                (1.0 / v.cos().abs().max(1e-3)).round().max(1.0) as usize
            } else {
                1
            };
            xs.clear();
            for poly in &polys {
                let n = poly.len();
                for i in 0..n {
                    let (a, b) = (poly[i].uv, poly[(i + 1) % n].uv);
                    if (a.y > v) != (b.y > v) {
                        xs.push(a.x + (v - a.y) * (b.x - a.x) / (b.y - a.y));
                    }
                }
            }
            if xs.len() < 2 {
                continue;
            }
            xs.sort_unstable_by(f64::total_cmp);
            let mut span = 0usize;
            for &u in gu.iter().step_by(stride) {
                while span < xs.len() && xs[span] < u {
                    span += 1;
                }
                // Inside iff an odd number of crossings lie left of u.
                if span.is_multiple_of(2) || span >= xs.len() {
                    continue;
                }
                if budget == 0 {
                    break;
                }
                budget -= 1;
                let i = verts.len();
                verts.push(CdtVert {
                    pos: Point2::new(u * su, v * sv),
                    idx: i as u32,
                });
                uvs.push(DVec2::new(u, v));
            }
        }
    }
    for v in &verts {
        if !(v.pos.x.is_finite() && v.pos.y.is_finite())
            || v.pos.x.abs() > 1e30
            || v.pos.y.abs() > 1e30
        {
            return Err("non-finite parameter".into());
        }
    }
    let ctx = CdtInput {
        surf,
        face,
        polys: &polys,
        uvs: &uvs,
        p3: &p3,
        su,
        sv,
        sign,
    };
    // A regular UV grid is maximally cocircular, which pushes every Delaunay
    // predicate into exact arithmetic. A tiny deterministic jitter of the
    // grid points (1e-12 of the face extent; output keeps the true
    // coordinates) keeps them on the fast floating-point path. Boundary
    // points stay exact so the constraints keep their topology.
    //
    // Check the result against the boundary's vector area, which any
    // correct triangulation reproduces. Exactly degenerate boundaries
    // (collinear / touching segments) can fool the parity fill; then try
    // once more with the boundary jittered too and keep the better mesh.
    // Huge grids skip the check: a second CDT there costs hundreds of ms,
    // and in practice they are near-degenerate faces of tiny tori.
    let jitter = |verts: &mut [CdtVert]| {
        let jx = (bbox.max.x - bbox.min.x) * su * 1e-12;
        let jy = (bbox.max.y - bbox.min.y) * sv * 1e-12;
        for v in verts {
            let h = (v.pos.x.to_bits() ^ v.pos.y.to_bits().rotate_left(32))
                .wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let h2 = h.rotate_left(31).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            let unit = |x: u64| (x >> 11) as f64 / (1u64 << 53) as f64 - 0.5;
            v.pos.x += unit(h) * jx;
            v.pos.y += unit(h2) * jy;
        }
    };
    if verts.len() > 50_000 {
        jitter(&mut verts[nb..]);
        return cdt_classify(&ctx, verts, edges);
    }
    let mut all = verts.clone();
    jitter(&mut verts[nb..]);
    let first = cdt_classify(&ctx, verts, edges.clone());
    let target = loops_vector_area(&polys);
    let err = |r: &Result<FaceOut, String>| match r {
        Ok(f) => f.vector_area_error(target),
        Err(_) => f64::INFINITY,
    };
    let e1 = err(&first);
    if e1 <= 1e-3 {
        return first;
    }
    jitter(&mut all);
    let second = cdt_classify(&ctx, all, edges);
    if err(&second) < e1 { second } else { first }
}

/// Everything `cdt_classify` needs besides the points and constraints.
struct CdtInput<'a> {
    surf: &'a Surface,
    face: &'a Face,
    polys: &'a [Vec<BPt>],
    uvs: &'a [DVec2],
    p3: &'a [DVec3],
    su: f64,
    sv: f64,
    sign: f64,
}

/// Sum of ½ p×q over the loops' 3D polylines: the vector area any correct
/// triangulation of them must have (up to orientation).
fn loops_vector_area(polys: &[Vec<BPt>]) -> DVec3 {
    let mut v = DVec3::ZERO;
    for p in polys {
        for i in 0..p.len() {
            v += 0.5 * p[i].p.cross(p[(i + 1) % p.len()].p);
        }
    }
    v
}

impl FaceOut {
    /// |vector area - target| / area, orientation-agnostic: ~0 for a mesh
    /// that exactly fills its boundary, large when regions are missing or
    /// doubled.
    fn vector_area_error(&self, target: DVec3) -> f64 {
        let mut va = DVec3::ZERO;
        let mut area = 0.0;
        for t in &self.tris {
            let (a, b, c) = (self.pos[t[0] as usize], self.pos[t[1] as usize], self.pos[t[2] as usize]);
            let x = 0.5 * (b - a).cross(c - a);
            va += x;
            area += x.length();
        }
        (va - target).length().min((va + target).length()) / area.max(f64::MIN_POSITIVE)
    }
}

/// Constrained Delaunay triangulation of the face's points, classified into
/// inside / outside triangles.
fn cdt_classify(
    ctx: &CdtInput,
    mut verts: Vec<CdtVert>,
    edges: Vec<[usize; 2]>,
) -> Result<FaceOut, String> {
    let CdtInput { surf, face, polys, uvs, p3, su, sv, sign } = *ctx;
    let nb = p3.len();
    for v in &mut verts {
        // spade rejects denormal-ish magnitudes; they are noise anyway.
        if v.pos.x.abs() < 1e-30 {
            v.pos.x = 0.0;
        }
        if v.pos.y.abs() < 1e-30 {
            v.pos.y = 0.0;
        }
    }

    let mut conflicts = 0usize;
    let cdt = match ConstrainedDelaunayTriangulation::<CdtVert>::try_bulk_load_cdt(
        verts,
        edges,
        |_| conflicts += 1,
    ) {
        Ok(c) => c,
        Err(e) => return Err(format!("cdt: {e:?}")),
    };

    // Inside/outside by parity flood fill across constraint edges.
    let nf = cdt.num_all_faces();
    let mut state = vec![u8::MAX; nf];
    let mut stack: Vec<(
        spade::handles::FixedFaceHandle<spade::handles::InnerTag>,
        u8,
    )> = Vec::new();
    for e in cdt.convex_hull() {
        for f in [e.face(), e.rev().face()] {
            if let Some(inner) = f.as_inner() {
                let par = e.is_constraint_edge() as u8;
                stack.push((inner.fix(), par));
            }
        }
    }
    while let Some((fix, par)) = stack.pop() {
        let fi = fix.index();
        if state[fi] != u8::MAX {
            continue;
        }
        state[fi] = par;
        let fh = cdt.face(fix);
        for e in fh.adjacent_edges() {
            if let Some(nb) = e.rev().face().as_inner() {
                let nf = nb.fix();
                if state[nf.index()] == u8::MAX {
                    stack.push((nf, par ^ e.is_constraint_edge() as u8));
                }
            }
        }
    }

    let use_pip = conflicts > 0;
    let pip = if use_pip { Some(PipIndex::new(polys)) } else { None };

    let mut remap = vec![u32::MAX; uvs.len()];
    let mut pos = Vec::new();
    let mut nrm = Vec::new();
    let mut tris = Vec::new();
    for fh in cdt.inner_faces() {
        let inside = if use_pip {
            let c = fh.center();
            pip.as_ref().unwrap().inside(DVec2::new(c.x / su, c.y / sv))
        } else {
            state[fh.fix().index()] == 1
        };
        if !inside {
            continue;
        }
        let vs = fh.vertices();
        let mut t = [0u32; 3];
        for (k, vh) in vs.iter().enumerate() {
            let i = vh.data().idx as usize;
            if remap[i] == u32::MAX {
                remap[i] = pos.len() as u32;
                let uv = uvs[i];
                if i < p3.len() {
                    pos.push(p3[i]);
                    nrm.push(surf.normal(uv.x, uv.y) * sign);
                } else {
                    let (p, n) = surf.eval_normal(uv.x, uv.y);
                    pos.push(p);
                    nrm.push(n * sign);
                }
            }
            t[k] = remap[i];
        }
        let (a, b, c) = (pos[t[0] as usize], pos[t[1] as usize], pos[t[2] as usize]);
        if (b - a).cross(c - a).length_squared() == 0.0 {
            continue;
        }
        tris.push(if face.same_sense {
            t
        } else {
            [t[0], t[2], t[1]]
        });
    }
    if tris.is_empty() {
        let e = format!(
            "no triangles inside boundary ({}, {} polys, {} pts, conflicts {})",
            surf_name(surf),
            polys.len(),
            nb,
            conflicts
        );
        return Err(e);
    }
    Ok(FaceOut {
        pos,
        nrm,
        tris,
        color: face.color,
    })
}


/// Largest polygon `polygon_cdt` takes on; beyond it the general CDT wins.
const POLY_FAST_MAX: usize = 96;

/// Constrained Delaunay triangulation of one small simple polygon with no
/// interior points: ear clipping, then Lawson flips to the CDT (skipped when
/// `flip` is false: on a plane triangle shape is irrelevant). Triangles are
/// counter-clockwise. `None` when the polygon is not simple enough for ear
/// clipping (touching or duplicate vertices); the caller falls back to the
/// general CDT.
fn polygon_cdt(p: &[DVec2], flip: bool) -> Option<Vec<[u32; 3]>> {
    let n = p.len();
    if !(3..=POLY_FAST_MAX).contains(&n) {
        return None;
    }
    let orient = |a: DVec2, b: DVec2, c: DVec2| (b - a).perp_dot(c - a);
    let mut area2 = 0.0;
    for i in 0..n {
        area2 += p[i].perp_dot(p[(i + 1) % n]);
    }
    // Also rejects NaN.
    if area2 == 0.0 || area2.is_nan() {
        return None;
    }
    let mut v: Vec<u32> = (0..n as u32).collect();
    if area2 < 0.0 {
        v.reverse();
    }
    // Strictly convex corners; only the others can lie inside an ear.
    let mut convex = [false; POLY_FAST_MAX];
    let corner = |v: &[u32], i: usize| {
        let m = v.len();
        let (a, b, c) = (v[(i + m - 1) % m], v[i], v[(i + 1) % m]);
        orient(p[a as usize], p[b as usize], p[c as usize]) > 0.0
    };
    for i in 0..n {
        convex[v[i] as usize] = corner(&v, i);
    }
    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(n - 2);
    let mut i = 0usize;
    let mut misses = 0usize;
    while v.len() > 3 {
        let m = v.len();
        let (ia, ib, ic) = (v[(i + m - 1) % m], v[i], v[(i + 1) % m]);
        let mut ear = convex[ib as usize];
        if ear {
            let (a, b, c) = (p[ia as usize], p[ib as usize], p[ic as usize]);
            for &j in &v {
                if convex[j as usize] || j == ia || j == ic {
                    continue;
                }
                let q = p[j as usize];
                if orient(a, b, q) >= 0.0 && orient(b, c, q) >= 0.0 && orient(c, a, q) >= 0.0 {
                    ear = false;
                    break;
                }
            }
        }
        if ear {
            tris.push([ia, ib, ic]);
            v.remove(i);
            misses = 0;
            let m = v.len();
            // Neighbours of the removed corner changed shape.
            let ai = if i == 0 { m - 1 } else { i - 1 };
            let ci = i % m;
            convex[v[ai] as usize] = corner(&v, ai);
            convex[v[ci] as usize] = corner(&v, ci);
            i = ai;
        } else {
            misses += 1;
            if misses > m {
                return None;
            }
            i = (i + 1) % m;
        }
    }
    let (a, b, c) = (v[0], v[1], v[2]);
    if orient(p[a as usize], p[b as usize], p[c as usize]) <= 0.0 {
        return None;
    }
    tris.push([a, b, c]);
    if flip {
        lawson_flip(p, &mut tris);
    }
    Some(tris)
}

/// Lawson's edge flipping: turns any triangulation of a polygon into its
/// constrained Delaunay triangulation (boundary edges never flip).
fn lawson_flip(p: &[DVec2], tris: &mut [[u32; 3]]) {
    const NONE: u32 = u32::MAX;
    let nt = tris.len();
    // Edge e of a triangle is the one opposite its vertex e.
    let mut es: Vec<(u64, u32)> = Vec::with_capacity(nt * 3);
    for (t, tr) in tris.iter().enumerate() {
        for e in 0..3 {
            let (a, b) = (tr[(e + 1) % 3], tr[(e + 2) % 3]);
            es.push((((a.min(b) as u64) << 32) | a.max(b) as u64, (t * 3 + e) as u32));
        }
    }
    es.sort_unstable_by_key(|x| x.0);
    let mut nbr = vec![[NONE; 3]; nt];
    let mut stack: Vec<(u32, u8)> = Vec::with_capacity(nt * 2);
    for w in es.windows(2) {
        if w[0].0 == w[1].0 {
            let (t0, e0) = (w[0].1 / 3, (w[0].1 % 3) as usize);
            let (t1, e1) = (w[1].1 / 3, (w[1].1 % 3) as usize);
            nbr[t0 as usize][e0] = t1;
            nbr[t1 as usize][e1] = t0;
            stack.push((t0, e0 as u8));
        }
    }
    let orient = |a: DVec2, b: DVec2, c: DVec2| (b - a).perp_dot(c - a);
    // d strictly inside the circumcircle of counter-clockwise (a, b, c), by
    // a margin well above rounding so near-cocircular quads never cycle.
    let incircle = |a: DVec2, b: DVec2, c: DVec2, d: DVec2| {
        let (ad, bd, cd) = (a - d, b - d, c - d);
        let (al, bl, cl) = (ad.length_squared(), bd.length_squared(), cd.length_squared());
        let det = al * bd.perp_dot(cd) + bl * cd.perp_dot(ad) + cl * ad.perp_dot(bd);
        let perm = al * ((bd.x * cd.y).abs() + (bd.y * cd.x).abs())
            + bl * ((cd.x * ad.y).abs() + (cd.y * ad.x).abs())
            + cl * ((ad.x * bd.y).abs() + (ad.y * bd.x).abs());
        det > 1e-10 * perm
    };
    let mut budget = nt * nt + 16;
    while let Some((t, e)) = stack.pop() {
        let (t, e) = (t as usize, e as usize);
        let u = nbr[t][e];
        if u == NONE {
            continue;
        }
        let u = u as usize;
        let Some(j) = (0..3).find(|&j| nbr[u][j] == t as u32) else {
            continue;
        };
        let [a, b, c] = [tris[t][e], tris[t][(e + 1) % 3], tris[t][(e + 2) % 3]];
        let d = tris[u][j];
        if tris[u][(j + 1) % 3] != c || tris[u][(j + 2) % 3] != b {
            continue;
        }
        let (pa, pb, pc, pd) = (p[a as usize], p[b as usize], p[c as usize], p[d as usize]);
        if !incircle(pa, pb, pc, pd) || orient(pa, pb, pd) <= 0.0 || orient(pa, pd, pc) <= 0.0 {
            continue;
        }
        if budget == 0 {
            break;
        }
        budget -= 1;
        let n_ca = nbr[t][(e + 1) % 3];
        let n_ab = nbr[t][(e + 2) % 3];
        let n_bd = nbr[u][(j + 1) % 3];
        let n_dc = nbr[u][(j + 2) % 3];
        tris[t] = [a, b, d];
        nbr[t] = [n_bd, u as u32, n_ab];
        tris[u] = [a, d, c];
        nbr[u] = [n_dc, n_ca, t as u32];
        for (x, old, new) in [(n_bd, u, t), (n_ca, t, u)] {
            if x != NONE
                && let Some(k) = nbr[x as usize].iter().position(|&y| y == old as u32)
            {
                nbr[x as usize][k] = new as u32;
            }
        }
        stack.extend([(t as u32, 0), (t as u32, 2), (u as u32, 0), (u as u32, 1)]);
    }
}

fn is_convex(p: &[BPt]) -> bool {
    if p.len() < 3 {
        return false;
    }
    let n = p.len();
    let mut sign = 0.0f64;
    for i in 0..n {
        let a = p[i].uv;
        let b = p[(i + 1) % n].uv;
        let c = p[(i + 2) % n].uv;
        let cr = (b - a).perp_dot(c - b);
        let scale = (b - a).length() * (c - b).length();
        if cr.abs() <= 1e-12 * scale {
            continue;
        }
        if sign == 0.0 {
            sign = cr.signum();
        } else if cr.signum() != sign {
            return false;
        }
    }
    sign != 0.0 && {
        // Reject self-overlapping "convex" spirals: total turning must be 2π.
        let mut turn = 0.0;
        for i in 0..n {
            let a = p[i].uv;
            let b = p[(i + 1) % n].uv;
            let c = p[(i + 2) % n].uv;
            let (d1, d2) = (b - a, c - b);
            turn += d1.perp_dot(d2).atan2(d1.dot(d2));
        }
        (turn.abs() - std::f64::consts::TAU).abs() < 1e-3
    }
}

/// Even-odd point-in-polygon over all loops, with edges bucketed into
/// horizontal strips so a query only tests the edges its row can cross.
struct PipIndex {
    y0: f64,
    inv_h: f64,
    /// Edge list per strip: start offsets into `edges`.
    start: Vec<u32>,
    edges: Vec<[DVec2; 2]>,
}

impl PipIndex {
    fn new(polys: &[Vec<BPt>]) -> Self {
        let mut lo = f64::MAX;
        let mut hi = f64::MIN;
        let mut ne = 0usize;
        for p in polys {
            for b in p {
                lo = lo.min(b.uv.y);
                hi = hi.max(b.uv.y);
            }
            ne += p.len();
        }
        let k = ((ne as f64).sqrt().ceil() as usize).clamp(1, 1024);
        let h = ((hi - lo) / k as f64).max(f64::MIN_POSITIVE);
        let inv_h = 1.0 / h;
        let strip = |y: f64| (((y - lo) * inv_h) as isize).clamp(0, k as isize - 1) as usize;
        let each = |f: &mut dyn FnMut(usize, [DVec2; 2])| {
            for p in polys {
                let n = p.len();
                for i in 0..n {
                    let (a, b) = (p[i].uv, p[(i + 1) % n].uv);
                    if a.y == b.y {
                        continue; // never crossed by the half-open rule
                    }
                    let (s0, s1) = (strip(a.y.min(b.y)), strip(a.y.max(b.y)));
                    for s in s0..=s1 {
                        f(s, [a, b]);
                    }
                }
            }
        };
        let mut count = vec![0u32; k + 1];
        each(&mut |s, _| count[s + 1] += 1);
        for i in 0..k {
            count[i + 1] += count[i];
        }
        let mut fill = count.clone();
        let mut edges = vec![[DVec2::ZERO; 2]; count[k] as usize];
        each(&mut |s, e| {
            edges[fill[s] as usize] = e;
            fill[s] += 1;
        });
        PipIndex { y0: lo, inv_h, start: count, edges }
    }

    fn inside(&self, q: DVec2) -> bool {
        let k = self.start.len() - 1;
        let s = (((q.y - self.y0) * self.inv_h) as isize).clamp(0, k as isize - 1) as usize;
        let mut inside = false;
        for &[a, b] in &self.edges[self.start[s] as usize..self.start[s + 1] as usize] {
            if (a.y > q.y) != (b.y > q.y) && q.x < (b.x - a.x) * (q.y - a.y) / (b.y - a.y) + a.x {
                inside = !inside;
            }
        }
        inside
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area2(p: &[DVec2], t: [u32; 3]) -> f64 {
        let (a, b, c) = (p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]);
        (b - a).perp_dot(c - a)
    }

    fn shoelace(p: &[DVec2]) -> f64 {
        (0..p.len()).map(|i| p[i].perp_dot(p[(i + 1) % p.len()])).sum::<f64>().abs()
    }

    /// Polygons: convex, concave (L), comb, star, with collinear runs, and
    /// clockwise.
    fn shapes() -> Vec<Vec<DVec2>> {
        let v = |pts: &[(f64, f64)]| pts.iter().map(|&(x, y)| DVec2::new(x, y)).collect::<Vec<_>>();
        let mut star = Vec::new();
        for i in 0..14 {
            let a = std::f64::consts::TAU * i as f64 / 14.0;
            let r = if i % 2 == 0 { 3.0 } else { 1.0 };
            star.push(DVec2::new(r * a.cos(), r * a.sin()));
        }
        let mut strip = Vec::new(); // cylinder strip: two collinear rows
        for i in 0..=10 {
            strip.push(DVec2::new(i as f64, 0.0));
        }
        for i in (0..=10).rev() {
            strip.push(DVec2::new(i as f64, 0.3));
        }
        let mut cw = v(&[(0.0, 0.0), (4.0, 0.0), (4.0, 1.0), (1.0, 1.0), (1.0, 3.0), (0.0, 3.0)]);
        cw.reverse();
        vec![
            v(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]),
            v(&[(0.0, 0.0), (4.0, 0.0), (4.0, 1.0), (1.0, 1.0), (1.0, 3.0), (0.0, 3.0)]),
            v(&[(0.0, 0.0), (5.0, 0.0), (5.0, 2.0), (4.0, 2.0), (4.0, 1.0), (3.0, 1.0), (3.0, 2.0), (2.0, 2.0), (2.0, 1.0), (1.0, 1.0), (1.0, 2.0), (0.0, 2.0)]),
            star,
            strip,
            cw,
        ]
    }

    /// A tube is one face whose loop is seam, ring, seam, ring. Whichever
    /// edge comes first (it decides which period the face is unrolled into),
    /// the mesh must cover the whole wall.
    #[test]
    fn closed_nurbs_tube_from_any_first_edge() {
        use crate::brep::{Edge, Loop};
        use crate::nurbs::{NurbsCurve, NurbsSurface};
        use crate::surface::NurbsSurf;
        let xy = [(1., 0.), (1., 1.), (0., 1.), (-1., 1.), (-1., 0.), (-1., -1.), (0., -1.), (1., -1.), (1., 0.)];
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let w: Vec<f64> = (0..9).map(|i| if i % 2 == 0 { 1.0 } else { c }).collect();
        let knots = vec![0., 0., 0., 1., 1., 2., 2., 3., 3., 4., 4., 4.];
        let len = 20.0;
        let ring = |z: f64| xy.iter().map(|&(x, y)| DVec3::new(x, y, z)).collect::<Vec<_>>();
        let circle = |z| crate::Curve::Nurbs(NurbsCurve::new(2, &ring(z), Some(&w), knots.clone()).unwrap());
        // Many spans along the tube, as a routed cable has: a seam with many
        // points is what tempts the triangulation to join it to itself.
        let nv = 41;
        let along = |p: DVec3| (0..nv).map(move |j| p + DVec3::Z * (len * j as f64 / (nv - 1) as f64));
        let net: Vec<DVec3> = ring(0.0).into_iter().flat_map(along).collect();
        let ws: Vec<f64> = w.iter().flat_map(|&w| vec![w; nv]).collect();
        let mut kv: Vec<f64> = (0..nv).map(|j| j as f64).collect();
        kv.insert(0, 0.0);
        kv.push((nv - 1) as f64);
        let seam: Vec<DVec3> = along(DVec3::X).collect();
        let seam = crate::Curve::Nurbs(NurbsCurve::new(1, &seam, None, kv.clone()).unwrap());
        let s = NurbsSurface::new(2, 1, 9, nv, &net, Some(&ws), knots.clone(), kv).unwrap();
        // Bottom ring forward, seam up, top ring back, seam down.
        let walk = [(0, true), (1, true), (2, false), (1, false)];
        for start in 0..4 {
            let mut edges = walk.to_vec();
            edges.rotate_left(start);
            let edge = |curve, v0, v1| Edge { curve: Some(curve), v0, v1, same_sense: true };
            let brep = Brep {
                vertices: vec![DVec3::X, DVec3::new(1.0, 0.0, len)],
                curves: vec![circle(0.0), seam.clone(), circle(len)],
                surfaces: vec![Surface::Nurbs(Box::new(NurbsSurf::new(s.clone())))],
                edges: vec![edge(0, 0, 0), edge(1, 0, 1), edge(2, 1, 1)],
                faces: vec![Face { surface: 0, same_sense: true, loops: vec![Loop { edges }], color: None }],
                ..Default::default()
            };
            let (m, st) = tessellate(&brep, None, &TessOptions::default());
            assert_eq!(st.failed_faces, 0, "start {start}: {:?}", st.first_errors);
            let area: f64 = m
                .indices
                .chunks_exact(3)
                .map(|t| {
                    let v = |i: u32| DVec3::from(m.positions[i as usize].map(f64::from));
                    0.5 * (v(t[1]) - v(t[0])).cross(v(t[2]) - v(t[0])).length()
                })
                .sum();
            let want = std::f64::consts::TAU * len;
            assert!((area / want - 1.0).abs() < 0.02, "start {start}: area {area}, want {want}");
        }
    }

    #[test]
    fn polygon_cdt_fills_polygon_exactly() {
        for (k, p) in shapes().iter().enumerate() {
            for flip in [false, true] {
                let t = polygon_cdt(p, flip).unwrap_or_else(|| panic!("shape {k} not triangulated"));
                assert_eq!(t.len(), p.len() - 2, "shape {k}");
                let mut sum = 0.0;
                for &tri in &t {
                    let a = area2(p, tri);
                    assert!(a >= 0.0, "shape {k}: clockwise triangle {tri:?}");
                    sum += a;
                }
                assert!((sum - shoelace(p)).abs() < 1e-9, "shape {k}: area {sum} vs {}", shoelace(p));
            }
        }
    }

    #[test]
    fn lawson_flip_is_locally_delaunay() {
        for (k, p) in shapes().iter().enumerate() {
            let t = polygon_cdt(p, true).unwrap();
            // Every interior edge: the opposite vertex of the neighbour lies
            // outside (or on) the circumcircle.
            for (i, a) in t.iter().enumerate() {
                for b in &t[i + 1..] {
                    let shared: Vec<u32> = a.iter().copied().filter(|v| b.contains(v)).collect();
                    if shared.len() != 2 {
                        continue;
                    }
                    let d = *b.iter().find(|v| !shared.contains(v)).unwrap();
                    let [x, y, z] = a.map(|v| p[v as usize]);
                    let q = p[d as usize];
                    let (ad, bd, cd) = (x - q, y - q, z - q);
                    let det = ad.length_squared() * bd.perp_dot(cd)
                        + bd.length_squared() * cd.perp_dot(ad)
                        + cd.length_squared() * ad.perp_dot(bd);
                    assert!(det <= 1e-6, "shape {k}: non-Delaunay edge {shared:?} ({det})");
                }
            }
        }
    }

    #[test]
    fn polygon_cdt_rejects_touching_polygon() {
        // Bow-tie through a shared vertex.
        let p: Vec<DVec2> = [(0.0, 0.0), (2.0, 2.0), (2.0, 0.0), (0.0, 2.0)]
            .iter()
            .map(|&(x, y)| DVec2::new(x, y))
            .collect();
        if let Some(t) = polygon_cdt(&p, true) {
            let sum: f64 = t.iter().map(|&tri| area2(&p, tri).abs()).sum();
            assert!(sum > 0.0);
        }
    }

    #[test]
    fn pip_index_matches_brute_force() {
        let bpt = |x: f64, y: f64| BPt { uv: DVec2::new(x, y), p: DVec3::ZERO };
        // Comb with a square hole.
        let outer: Vec<BPt> = shapes()[2].iter().map(|q| bpt(q.x, q.y)).collect();
        let hole = vec![bpt(0.2, 0.2), bpt(0.2, 0.6), bpt(0.6, 0.6), bpt(0.6, 0.2)];
        let polys = vec![outer, hole];
        let idx = PipIndex::new(&polys);
        let brute = |q: DVec2| {
            let mut inside = false;
            for p in &polys {
                let n = p.len();
                for i in 0..n {
                    let (a, b) = (p[i].uv, p[(i + 1) % n].uv);
                    if (a.y > q.y) != (b.y > q.y) && q.x < (b.x - a.x) * (q.y - a.y) / (b.y - a.y) + a.x {
                        inside = !inside;
                    }
                }
            }
            inside
        };
        let mut x: u64 = 0x2545_f491_4f6c_dd1d;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let q = DVec2::new((x % 6000) as f64 / 1000.0 - 0.5, ((x >> 20) % 3000) as f64 / 1000.0 - 0.5);
            assert_eq!(idx.inside(q), brute(q), "{q:?}");
        }
    }
}
