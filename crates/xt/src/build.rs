//! Decoded XT nodes -> `stepper_kernel::Model`.

use crate::parse::{Doc, N, type_name};
use crate::schema::F;
use glam::{DMat4, DVec2, DVec3, DVec4};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeMap;
use stepper_kernel::nurbs::expand_knots;
use stepper_kernel::surface::{Extrusion, NurbsSurf, Offset, Projector, Revolution};
use stepper_kernel::{
    Brep, Curve, Edge, Face, Frame, Loop, Model, Node, NurbsCurve, NurbsSurface, Part, Rgba,
    Surface,
};

mod ty {
    pub const ASSEMBLY: u16 = 10;
    pub const INSTANCE: u16 = 11;
    pub const BODY: u16 = 12;
    pub const LINE: u16 = 30;
    pub const CIRCLE: u16 = 31;
    pub const ELLIPSE: u16 = 32;
    pub const INTERSECTION: u16 = 38;
    pub const PLANE: u16 = 50;
    pub const CYLINDER: u16 = 51;
    pub const CONE: u16 = 52;
    pub const SPHERE: u16 = 53;
    pub const TORUS: u16 = 54;
    pub const BLENDED_EDGE: u16 = 56;
    pub const OFFSET: u16 = 60;
    pub const SWEPT: u16 = 67;
    pub const SPUN: u16 = 68;
    pub const POINTER_LIS_BLOCK: u16 = 74;
    pub const ATTRIBUTE: u16 = 81;
    pub const WORLD: u16 = 101;
    pub const B_SURFACE: u16 = 124;
    pub const TRIMMED: u16 = 133;
    pub const B_CURVE: u16 = 134;
    pub const SP_CURVE: u16 = 137;
    pub const PART_XMT_BLOCK: u16 = 176;
}

const CHAIN_GUARD: usize = 1 << 22;

// ---------------------------------------------------------------- attributes

/// Walk a node's attribute chain; `f(identifier, attribute)` returns true to stop.
fn for_attrs(doc: &Doc, n: N, mut f: impl FnMut(&[u8], N) -> bool) {
    if !doc.has(n, F::Attributes) {
        return;
    }
    let mut a = doc.ptr(n, F::Attributes);
    let mut guard = 0;
    while let Some(x) = a {
        guard += 1;
        if guard > 100_000 {
            break;
        }
        if doc.ty(x) == ty::ATTRIBUTE
            && let Some(id) = doc
                .ptr(x, F::Definition)
                .and_then(|d| doc.ptr(d, F::Identifier))
            && f(doc.string(id, F::String), x)
        {
            return;
        }
        a = doc.ptr(x, F::Next);
    }
}

fn attr_reals<'d>(doc: &'d Doc, n: N, name: &[u8]) -> Option<&'d [f64]> {
    let mut out = None;
    for_attrs(doc, n, |id, a| {
        if id == name {
            out = doc.ptr_at(a, F::Fields, 0).map(|v| doc.arr(v, F::Values));
            return true;
        }
        false
    });
    out
}

fn colour(doc: &Doc, n: N, colour: &[u8], translucency: &[u8]) -> Option<Rgba> {
    let c = attr_reals(doc, n, colour)?;
    if c.len() < 3 || !c[..3].iter().all(|v| v.is_finite()) {
        return None;
    }
    let mut rgba = [
        c[0].clamp(0.0, 1.0) as f32,
        c[1].clamp(0.0, 1.0) as f32,
        c[2].clamp(0.0, 1.0) as f32,
        1.0,
    ];
    if let Some(t) = attr_reals(doc, n, translucency).and_then(|t| t.first().copied())
        && t.is_finite()
    {
        rgba[3] = (1.0 - t).clamp(0.05, 1.0) as f32;
    }
    Some(rgba)
}

fn face_colour(doc: &Doc, n: N) -> Option<Rgba> {
    colour(doc, n, b"SDL/TYSA_COLOUR", b"SDL/TYSA_TRANSLUCENCY")
}

fn part_colour(doc: &Doc, n: N) -> Option<Rgba> {
    colour(doc, n, b"SDL/TYSA_COLOUR_2", b"SDL/TYSA_TRANSLUCENCY_2")
        .or_else(|| colour(doc, n, b"SDL/TYSA_COLOUR", b"SDL/TYSA_TRANSLUCENCY"))
}

fn name(doc: &Doc, n: N) -> Option<String> {
    let mut out = None;
    for_attrs(doc, n, |id, a| {
        let v = doc.ptr_at(a, F::Fields, 0);
        match id {
            b"SDL/TYSA_UNAME" => {
                let w: Vec<u16> = v
                    .map(|v| doc.arr(v, F::Values))
                    .unwrap_or(&[])
                    .iter()
                    .filter(|x| x.is_finite())
                    .map(|&x| x as u16)
                    .collect();
                let s = String::from_utf16_lossy(&w).trim().to_string();
                if !s.is_empty() {
                    out = Some(s);
                    return true;
                }
            }
            b"SDL/TYSA_NAME" => {
                let s = v.map(|v| doc.string(v, F::Values)).unwrap_or(&[]);
                let s = String::from_utf8_lossy(s).trim().to_string();
                if !s.is_empty() && out.is_none() {
                    out = Some(s);
                }
            }
            _ => {}
        }
        false
    });
    out
}

// ------------------------------------------------------------------ geometry

fn nurbs_curve(doc: &Doc, nc: N) -> Result<(NurbsCurve, usize), String> {
    let deg = doc.int(nc, F::Degree).ok_or("B-curve without degree")? as usize;
    let nv = doc
        .int(nc, F::NVertices)
        .ok_or("B-curve without vertex count")? as usize;
    let dim = doc
        .int(nc, F::VertexDim)
        .ok_or("B-curve without dimension")? as usize;
    let nk = doc.int(nc, F::NKnots).ok_or("B-curve without knot count")? as usize;
    let rational = doc.real(nc, F::Rational) == 1.0;
    let verts = doc
        .ptr(nc, F::BsplineVertices)
        .map(|v| doc.arr(v, F::Vertices))
        .unwrap_or(&[]);
    let mults = doc
        .ptr(nc, F::KnotMult)
        .map(|v| doc.arr(v, F::Mult))
        .unwrap_or(&[]);
    let knots = doc
        .ptr(nc, F::Knots)
        .map(|v| doc.arr(v, F::Knots))
        .unwrap_or(&[]);
    if verts.len() < nv * dim || mults.len() < nk || knots.len() < nk || !(2..=4).contains(&dim) {
        return Err("inconsistent B-curve".into());
    }
    let sd = if rational { dim - 1 } else { dim };
    if !(2..=3).contains(&sd) {
        return Err("unsupported B-curve dimension".into());
    }
    let mut pts = Vec::with_capacity(nv);
    let mut ws = Vec::with_capacity(nv);
    for i in 0..nv {
        let v = &verts[i * dim..(i + 1) * dim];
        let w = if rational { v[dim - 1] } else { 1.0 };
        let p = DVec3::new(v[0], v[1], if sd == 3 { v[2] } else { 0.0 }) / w;
        pts.push(p);
        ws.push(w);
    }
    let m: Vec<u32> = mults[..nk].iter().map(|&m| m.max(0.0) as u32).collect();
    let kv = expand_knots(&knots[..nk], &m);
    let c = NurbsCurve::new(deg, &pts, rational.then_some(&ws[..]), kv)
        .ok_or("invalid B-curve knots")?;
    Ok((c, sd))
}

fn nurbs_surface(doc: &Doc, ns: N) -> Result<NurbsSurface, String> {
    let g = |f| doc.int(ns, f).ok_or("incomplete B-surface");
    let (du, dv) = (g(F::UDegree)? as usize, g(F::VDegree)? as usize);
    let (nu, nv) = (g(F::NUVertices)? as usize, g(F::NVVertices)? as usize);
    let (nku, nkv) = (g(F::NUKnots)? as usize, g(F::NVKnots)? as usize);
    let dim = g(F::VertexDim)? as usize;
    let rational = doc.real(ns, F::Rational) == 1.0;
    let arr = |f, vf| doc.ptr(ns, f).map(|v| doc.arr(v, vf)).unwrap_or(&[]);
    let verts = arr(F::BsplineVertices, F::Vertices);
    let (mu, mv) = (arr(F::UKnotMult, F::Mult), arr(F::VKnotMult, F::Mult));
    let (ku, kv) = (arr(F::UKnots, F::Knots), arr(F::VKnots, F::Knots));
    let sd = if rational { dim.saturating_sub(1) } else { dim };
    if sd != 3 || verts.len() < nu * nv * dim || mu.len() < nku || mv.len() < nkv {
        return Err("inconsistent B-surface".into());
    }
    if ku.len() < nku || kv.len() < nkv {
        return Err("inconsistent B-surface knots".into());
    }
    let mut pts = Vec::with_capacity(nu * nv);
    let mut ws = Vec::with_capacity(nu * nv);
    for i in 0..nu * nv {
        let v = &verts[i * dim..(i + 1) * dim];
        let w = if rational { v[3] } else { 1.0 };
        pts.push(DVec3::new(v[0], v[1], v[2]) / w);
        ws.push(w);
    }
    let m = |m: &[f64]| m.iter().map(|&x| x.max(0.0) as u32).collect::<Vec<u32>>();
    let knots_u = expand_knots(&ku[..nku], &m(&mu[..nku]));
    let knots_v = expand_knots(&kv[..nkv], &m(&mv[..nkv]));
    NurbsSurface::new(
        du,
        dv,
        nu,
        nv,
        &pts,
        rational.then_some(&ws[..]),
        knots_u,
        knots_v,
    )
    .ok_or_else(|| "invalid B-surface".into())
}

/// Parameters covering `[t0, t1]` of a NURBS curve: every span subdivided.
fn nurbs_params(c: &NurbsCurve, t0: f64, t1: f64, per_span: usize) -> Vec<f64> {
    let (lo, hi) = (t0.min(t1), t0.max(t1));
    let mut br: Vec<f64> = c
        .breakpoints()
        .into_iter()
        .filter(|&b| b > lo && b < hi)
        .collect();
    br.insert(0, lo);
    br.push(hi);
    let mut out = Vec::with_capacity(br.len() * per_span);
    let per = per_span.max(1).min((4096 / br.len()).max(2));
    for w in br.windows(2) {
        for k in 0..per {
            out.push(w[0] + (w[1] - w[0]) * k as f64 / per as f64);
        }
    }
    out.push(hi);
    if t1 < t0 {
        out.reverse();
    }
    out
}

/// Curve geometry in the XT curve's natural parameter direction.
enum Geom {
    /// Exact kernel curve; `rev`: kernel parameter runs against the XT one.
    Kernel(Curve, bool),
    /// Ordered points (chart polyline, sampled SP-curve).
    Points(Vec<DVec3>, bool),
}

/// Closest point parameter on a polyline (fractional segment index).
fn locate(pts: &[DVec3], p: DVec3) -> f64 {
    let mut best = (f64::MAX, 0.0);
    for (i, w) in pts.windows(2).enumerate() {
        let d = w[1] - w[0];
        let l2 = d.length_squared();
        let s = if l2 > 0.0 {
            ((p - w[0]).dot(d) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dist = (w[0] + d * s).distance_squared(p);
        if dist < best.0 {
            best = (dist, i as f64 + s);
        }
    }
    best.1
}

/// Piece of an ordered point list from `a` to `b`; `forward` = along the
/// list order. `full` = closed edge starting and ending at `a`.
fn clip(pts: &[DVec3], closed: bool, a: DVec3, b: DVec3, forward: bool, full: bool) -> Vec<DVec3> {
    let mut p: Vec<DVec3> = pts.to_vec();
    if !forward {
        p.reverse();
    }
    if closed && p.len() > 2 && p[0].distance(*p.last().unwrap()) > 0.0 {
        p.push(p[0]);
    }
    if p.len() < 2 {
        return vec![a, b];
    }
    let last = (p.len() - 1) as f64;
    let ta = locate(&p, a);
    let tb = if full { ta } else { locate(&p, b) };
    let eps = 1e-9;
    let mut out = vec![a];
    let push_range = |out: &mut Vec<DVec3>, lo: f64, hi: f64| {
        // indices strictly inside (lo, hi)
        let s = (lo + eps).floor() as i64 + 1;
        let e = (hi - eps).ceil() as i64 - 1;
        for k in s.max(0)..=e.min(last as i64) {
            out.push(p[k as usize]);
        }
    };
    if !full && tb >= ta {
        push_range(&mut out, ta, tb);
    } else if closed {
        push_range(&mut out, ta, last);
        if ta < last - eps {
            out.push(p[p.len() - 1]);
        }
        push_range(&mut out, 0.0, tb);
    } else {
        // Direction disagrees with the point order: walk backwards.
        let s = (ta - eps).ceil() as i64 - 1;
        let e = (tb + eps).floor() as i64 + 1;
        let mut k = s;
        while k >= e {
            out.push(p[k as usize]);
            k -= 1;
        }
    }
    out.push(if full { a } else { b });
    out
}

/// Closest point on a polyline whose end segments extend to infinity.
fn nearest_extrapolated(pts: &[DVec3], p: DVec3) -> DVec3 {
    let n = pts.len();
    if n == 1 {
        return pts[0];
    }
    let mut best = (f64::MAX, pts[0]);
    for (i, w) in pts.windows(2).enumerate() {
        let d = w[1] - w[0];
        let l2 = d.length_squared();
        let mut s = if l2 > 0.0 {
            (p - w[0]).dot(d) / l2
        } else {
            0.0
        };
        if i > 0 {
            s = s.max(0.0);
        }
        if i + 2 < n {
            s = s.min(1.0);
        }
        let q = w[0] + d * s;
        let dist = q.distance_squared(p);
        if dist < best.0 {
            best = (dist, q);
        }
    }
    best.1
}

/// Parameters of the point of `k` closest to `p` (the kernel projector maps
/// points that lie on the surface; for cones it keeps the axial height, which
/// is not the foot for points off the surface).
fn closest(pr: &mut Projector, k: &Surface, p: DVec3, hint: Option<DVec2>) -> DVec2 {
    match k {
        Surface::Cone { f, r, tan_a } => {
            let q = f.local(p);
            let rho = (q.x * q.x + q.y * q.y).sqrt();
            let v = ((rho - r) * tan_a + q.z) / (1.0 + tan_a * tan_a);
            DVec2::new(q.y.atan2(q.x), v)
        }
        Surface::Offset(o) if matches!(o.base, Surface::Cone { .. }) => {
            let Surface::Cone { f, r, tan_a } = &o.base else {
                unreachable!()
            };
            let q = f.local(p);
            let rho = (q.x * q.x + q.y * q.y).sqrt();
            // Offset cone = cone with radius shifted along the slant normal.
            let ca = 1.0 / (1.0 + tan_a * tan_a).sqrt();
            let r2 = r + o.dist / ca;
            let v = ((rho - r2) * tan_a + q.z) / (1.0 + tan_a * tan_a);
            // Base parameter v shifts with the normal's axial component.
            let v = v + o.dist * tan_a * ca;
            DVec2::new(q.y.atan2(q.x), v)
        }
        _ => pr.project(p, hint),
    }
}

/// Rolling-ball tube: spine samples and radius.
type Tube = (Vec<DVec3>, f64);

/// Surface conversion result.
#[derive(Clone, Copy)]
struct SInfo {
    idx: u32,
    /// Kernel natural normal is opposite to the XT natural normal.
    flip: bool,
    /// XT (u, v) is kernel (v, u).
    swap: bool,
    /// Approximated blend: no XT parameterisation, orientation is geometric.
    blend: bool,
}

#[derive(Default)]
struct Counts {
    skipped: BTreeMap<String, usize>,
    notes: BTreeMap<String, usize>,
}

impl Counts {
    fn skip(&mut self, why: impl Into<String>) {
        *self.skipped.entry(why.into()).or_default() += 1;
    }
    fn note(&mut self, why: impl Into<String>) {
        *self.notes.entry(why.into()).or_default() += 1;
    }
}

struct Body<'a> {
    doc: &'a Doc,
    brep: Brep,
    vmap: FxHashMap<N, u32>,
    smap: FxHashMap<N, Result<SInfo, String>>,
    emap: FxHashMap<N, Option<u32>>,
    /// Approximated blends: their tube.
    spines: FxHashMap<u32, Tube>,
    counts: Counts,
}

impl<'a> Body<'a> {
    fn new(doc: &'a Doc) -> Self {
        Body {
            doc,
            brep: Brep::default(),
            vmap: FxHashMap::default(),
            smap: FxHashMap::default(),
            emap: FxHashMap::default(),
            spines: FxHashMap::default(),
            counts: Counts::default(),
        }
    }

    fn frame(&self, n: N, origin: F, axis: F) -> Option<Frame> {
        let d = self.doc;
        let o = d.v3(n, origin)?;
        let z = d.v3(n, axis)?;
        Some(Frame::new(o, z, d.v3(n, F::XAxis)))
    }

    /// Exact curve geometry in natural parameterisation.
    fn geom(&mut self, c: N, depth: u32) -> Result<Geom, String> {
        let d = self.doc;
        if depth > 8 {
            return Err("curve nesting too deep".into());
        }
        let bad = || format!("bad {}", d.type_name(c));
        Ok(match d.ty(c) {
            ty::LINE => {
                let o = d.v3(c, F::Pvec).ok_or_else(bad)?;
                let dir = d.v3(c, F::Direction).ok_or_else(bad)?;
                Geom::Kernel(
                    Curve::Line {
                        o,
                        d: dir.try_normalize().ok_or_else(bad)?,
                    },
                    false,
                )
            }
            ty::CIRCLE => {
                let f = self.frame(c, F::Centre, F::Normal).ok_or_else(bad)?;
                let r = d.real(c, F::Radius);
                if !r.is_finite() {
                    return Err(bad());
                }
                Geom::Kernel(Curve::Circle { f, r }, false)
            }
            ty::ELLIPSE => {
                let f = self.frame(c, F::Centre, F::Normal).ok_or_else(bad)?;
                let (a, b) = (d.real(c, F::MajorRadius), d.real(c, F::MinorRadius));
                if !(a.is_finite() && b.is_finite()) {
                    return Err(bad());
                }
                Geom::Kernel(Curve::Ellipse { f, a, b }, false)
            }
            ty::B_CURVE => {
                let nc = d.ptr(c, F::Nurbs).ok_or_else(bad)?;
                let (n, sd) = nurbs_curve(d, nc)?;
                if sd != 3 {
                    return Err("2D B-curve used as a 3D curve".into());
                }
                Geom::Kernel(Curve::Nurbs(n), false)
            }
            ty::INTERSECTION => {
                let (pts, closed) = self.chart(c).ok_or("intersection without chart")?;
                Geom::Points(pts, closed)
            }
            ty::SP_CURVE => {
                let (pts, closed) = self.sp_points(c, None)?;
                Geom::Points(pts, closed)
            }
            ty::TRIMMED => {
                let b = d.ptr(c, F::BasisCurve).ok_or_else(bad)?;
                let (t1, t2) = (d.real(c, F::Parm1), d.real(c, F::Parm2));
                let (p1, p2) = (d.v3(c, F::Point1), d.v3(c, F::Point2));
                match self.geom(b, depth + 1)? {
                    Geom::Kernel(k, _) => {
                        // Sample the basis between the parms (XT direction p1 -> p2).
                        let ts = if t1.is_finite() && t2.is_finite() {
                            (t1, t2)
                        } else {
                            k.domain()
                        };
                        let n = 64;
                        let mut pts: Vec<DVec3> = (0..=n)
                            .map(|i| k.eval(ts.0 + (ts.1 - ts.0) * i as f64 / n as f64))
                            .collect();
                        if let (Some(a), Some(b)) = (p1, p2) {
                            pts[0] = a;
                            pts[n] = b;
                        }
                        Geom::Points(pts, false)
                    }
                    Geom::Points(pts, closed) => {
                        let (Some(a), Some(b)) = (p1, p2) else {
                            return Ok(Geom::Points(pts, closed));
                        };
                        let fwd = !(t1.is_finite() && t2.is_finite()) || t2 >= t1;
                        let full = a.distance(b) < 1e-12 && closed;
                        Geom::Points(clip(&pts, closed, a, b, fwd, full), false)
                    }
                }
            }
            t => return Err(format!("unsupported curve {}", type_name(t))),
        })
    }

    /// Chart polyline of an intersection curve, extended to its limits.
    fn chart(&self, c: N) -> Option<(Vec<DVec3>, bool)> {
        let d = self.doc;
        let ch = d.ptr(c, F::Chart)?;
        let hv = d.arr(ch, F::Hvec);
        let n = (hv.len() / 3).min(d.int(ch, F::ChartCount).unwrap_or(i64::MAX).max(0) as usize);
        let mut pts: Vec<DVec3> = (0..n)
            .map(|i| DVec3::new(hv[3 * i], hv[3 * i + 1], hv[3 * i + 2]))
            .filter(|p| p.is_finite())
            .collect();
        let lim = |f| -> Option<(u8, DVec3)> {
            let l = d.ptr(c, f)?;
            let h = d.arr(l, F::Hvec);
            if h.len() < 3 {
                return None;
            }
            let p = DVec3::new(h[0], h[1], h[2]);
            p.is_finite().then_some((d.chr(l, F::Type), p))
        };
        let (s, e) = (lim(F::Start), lim(F::End));
        let mut closed = false;
        let tiny = 1e-12;
        if let Some((t, p)) = s {
            closed |= t == b'H';
            if t != b'H' && pts.first().is_none_or(|q| q.distance(p) > tiny) {
                pts.insert(0, p);
            }
        }
        if let Some((t, p)) = e {
            closed |= t == b'H';
            if t != b'H' && pts.last().is_none_or(|q| q.distance(p) > tiny) {
                pts.push(p);
            }
        }
        if pts.len() > 2 && pts[0].distance(*pts.last().unwrap()) <= tiny {
            closed = true;
        }
        (pts.len() >= 2).then_some((pts, closed))
    }

    /// Evaluate a surface at XT parameters.
    fn xt_eval(&self, s: SInfo, u: f64, v: f64) -> DVec3 {
        let k = &self.brep.surfaces[s.idx as usize];
        if s.swap { k.eval(v, u) } else { k.eval(u, v) }
    }

    /// 3D points of an SP-curve (optionally restricted to `[t0, t1]`).
    fn sp_points(
        &mut self,
        sp: N,
        range: Option<(f64, f64)>,
    ) -> Result<(Vec<DVec3>, bool), String> {
        let d = self.doc;
        let s = d.ptr(sp, F::Surface).ok_or("SP-curve without surface")?;
        let si = self.surface(s, 1)?;
        if si.blend {
            return Err("SP-curve on approximated blend".into());
        }
        let bc = d.ptr(sp, F::BCurve).ok_or("SP-curve without B-curve")?;
        let nc = d.ptr(bc, F::Nurbs).ok_or("SP-curve without NURBS")?;
        let (c, _) = nurbs_curve(d, nc)?;
        let (a, b) = c.domain();
        let (t0, t1) = match range {
            Some((t0, t1)) if t0.is_finite() && t1.is_finite() => (t0, t1),
            _ => (a, b),
        };
        let per = (c.degree * 4).clamp(4, 16);
        let pts: Vec<DVec3> = nurbs_params(&c, t0, t1, per)
            .into_iter()
            .map(|t| {
                let uv = c.eval(t);
                self.xt_eval(si, uv.x, uv.y)
            })
            .collect();
        if pts.iter().any(|p| !p.is_finite()) {
            return Err("SP-curve evaluation failed".into());
        }
        let closed =
            range.is_none() && pts.len() > 2 && pts[0].distance(*pts.last().unwrap()) < 1e-9;
        Ok((pts, closed))
    }

    // -------------------------------------------------------------- surfaces

    fn surface(&mut self, s: N, depth: u32) -> Result<SInfo, String> {
        if let Some(r) = self.smap.get(&s) {
            return r.clone();
        }
        let r = self
            .make_surface(s, depth)
            .map(|(surf, flip, swap, blend, spine)| {
                let idx = self.brep.surfaces.len() as u32;
                self.brep.surfaces.push(surf);
                if let Some(sp) = spine {
                    self.spines.insert(idx, sp);
                }
                SInfo {
                    idx,
                    flip,
                    swap,
                    blend,
                }
            });
        self.smap.insert(s, r.clone());
        r
    }

    #[allow(clippy::type_complexity)]
    fn make_surface(
        &mut self,
        s: N,
        depth: u32,
    ) -> Result<(Surface, bool, bool, bool, Option<Tube>), String> {
        let d = self.doc;
        if depth > 6 {
            return Err("surface nesting too deep".into());
        }
        let bad = || format!("bad {}", d.type_name(s));
        let plain = |x: Surface| Ok((x, false, false, false, None));
        match d.ty(s) {
            ty::PLANE => plain(Surface::Plane(
                self.frame(s, F::Pvec, F::Normal).ok_or_else(bad)?,
            )),
            ty::CYLINDER => {
                let f = self.frame(s, F::Pvec, F::Axis).ok_or_else(bad)?;
                let r = d.real(s, F::Radius);
                if !r.is_finite() {
                    return Err(bad());
                }
                plain(Surface::Cylinder { f, r })
            }
            ty::CONE => {
                let f = self.frame(s, F::Pvec, F::Axis).ok_or_else(bad)?;
                let r = d.real(s, F::Radius);
                let (sa, ca) = (d.real(s, F::SinHalfAngle), d.real(s, F::CosHalfAngle));
                let tan_a = sa / ca;
                if !(r.is_finite() && tan_a.is_finite()) {
                    return Err(bad());
                }
                plain(Surface::Cone { f, r, tan_a })
            }
            ty::SPHERE => {
                let f = self.frame(s, F::Centre, F::Axis).ok_or_else(bad)?;
                let r = d.real(s, F::Radius);
                if !r.is_finite() {
                    return Err(bad());
                }
                plain(Surface::Sphere { f, r })
            }
            ty::TORUS => {
                let f = self.frame(s, F::Centre, F::Axis).ok_or_else(bad)?;
                let (major, minor) = (d.real(s, F::MajorRadius), d.real(s, F::MinorRadius));
                if !(major.is_finite() && minor.is_finite()) {
                    return Err(bad());
                }
                plain(Surface::Torus { f, major, minor })
            }
            ty::B_SURFACE => {
                let ns = d.ptr(s, F::Nurbs).ok_or_else(bad)?;
                plain(Surface::Nurbs(Box::new(NurbsSurf::new(nurbs_surface(
                    d, ns,
                )?))))
            }
            ty::SWEPT => {
                let sec = d.ptr(s, F::Section).ok_or_else(bad)?;
                let dir = d.v3(s, F::Sweep).ok_or_else(bad)?;
                match self.geom(sec, depth + 1)? {
                    Geom::Kernel(c, rev) => Ok((
                        Surface::Extrusion(Box::new(Extrusion::new(c, dir))),
                        rev,
                        false,
                        false,
                        None,
                    )),
                    Geom::Points(..) => Err("swept surface of sampled curve".into()),
                }
            }
            ty::SPUN => {
                let prof = d.ptr(s, F::Profile).ok_or_else(bad)?;
                let base = d.v3(s, F::Base).ok_or_else(bad)?;
                let axis = d.v3(s, F::Axis).ok_or_else(bad)?;
                match self.geom(prof, depth + 1)? {
                    Geom::Kernel(c, rev) => Ok((
                        Surface::Revolution(Box::new(Revolution::new(
                            c,
                            Frame::new(base, axis, None),
                        ))),
                        !rev,
                        true,
                        false,
                        None,
                    )),
                    Geom::Points(..) => Err("spun surface of sampled curve".into()),
                }
            }
            ty::OFFSET => {
                let b = d.ptr(s, F::Surface).ok_or_else(bad)?;
                let dist = d.real(s, F::Offset);
                if !dist.is_finite() {
                    return Err(bad());
                }
                let sigma = if d.sense(s) { 1.0 } else { -1.0 };
                let (base, flip, swap, blend, _) = self.make_surface(b, depth + 1)?;
                if blend {
                    return Err("offset of a blend".into());
                }
                let kd = dist * sigma * if flip { -1.0 } else { 1.0 };
                Ok((
                    Surface::Offset(Box::new(Offset { base, dist: kd })),
                    flip,
                    swap,
                    false,
                    None,
                ))
            }
            ty::BLENDED_EDGE => {
                let (surf, spine) = self.blend(s, depth)?;
                Ok((surf, false, false, true, Some(spine)))
            }
            t => Err(format!("unsupported surface {}", type_name(t))),
        }
    }

    /// Spine samples of a blend; a line spine yields two points (callers
    /// extrapolate). `Err` for unbounded spines when `bounded` is required.
    fn spine_points(
        &mut self,
        s: N,
        depth: u32,
        bounded: bool,
    ) -> Result<(Vec<DVec3>, bool), String> {
        let spine_n = self.doc.ptr(s, F::Spine).ok_or("blend without spine")?;
        Ok(match self.geom(spine_n, depth + 1)? {
            Geom::Points(p, c) => (p, c),
            Geom::Kernel(c, _) => {
                let closed =
                    matches!(c, Curve::Circle { .. } | Curve::Ellipse { .. }) || c.is_closed(1e-9);
                let (a, b) = match &c {
                    Curve::Circle { .. } | Curve::Ellipse { .. } => (0.0, std::f64::consts::TAU),
                    Curve::Line { o, d } => {
                        if bounded {
                            return Err("blend with unbounded line spine".into());
                        }
                        return Ok((vec![*o, *o + *d], false));
                    }
                    _ => c.domain(),
                };
                let n = 128;
                let pts: Vec<DVec3> = (0..=n)
                    .map(|i| c.eval(a + (b - a) * i as f64 / n as f64))
                    .collect();
                (pts, closed)
            }
        })
    }

    fn blend_range(&self, s: N) -> f64 {
        self.doc
            .arr(s, F::Range)
            .iter()
            .filter(|v| v.is_finite())
            .fold(0.0f64, |m, v| m.max(v.abs()))
    }

    /// A blend support: a surface, or a tube around a blend's spine (blend
    /// supports, and zero-radius cliff-edge supports).
    fn support(&mut self, sup: N, depth: u32) -> Result<(Surface, Option<Tube>), String> {
        if self.doc.ty(sup) == ty::BLENDED_EDGE && self.blend_range(sup) == 0.0 {
            let (pts, _) = self.spine_points(sup, depth + 1, false)?;
            return Ok((Surface::Plane(Frame::WORLD), Some((pts, 0.0))));
        }
        let si = self.surface(sup, depth + 1)?;
        let tube = self.spines.get(&si.idx).filter(|_| si.blend).cloned();
        Ok((self.brep.surfaces[si.idx as usize].clone(), tube))
    }

    /// Rolling-ball blend as a NURBS: linear along spine samples, exact
    /// rational arcs between the contact points across. Its natural normal
    /// points away from the spine, as the XT blend's does.
    fn blend(&mut self, s: N, depth: u32) -> Result<(Surface, Tube), String> {
        let d = self.doc;
        let (Some(s0), Some(s1)) = (d.ptr_at(s, F::Surface, 0), d.ptr_at(s, F::Surface, 1)) else {
            return Err("blend without supports".into());
        };
        let r_nom = self.blend_range(s);
        if r_nom == 0.0 {
            return Err("zero-radius blend".into());
        }
        let (k0, tube0) = self.support(s0, depth)?;
        let (k1, tube1) = self.support(s1, depth)?;
        let (mut spine, closed) = self.spine_points(s, depth, true)?;
        if spine.len() > 800 {
            let step = spine.len() as f64 / 800.0;
            let last = *spine.last().unwrap();
            spine = (0..800)
                .map(|i| spine[(i as f64 * step) as usize])
                .collect();
            spine.push(last);
        }
        if closed && spine.len() > 2 && spine[0].distance(*spine.last().unwrap()) > 0.0 {
            spine.push(spine[0]);
        }
        if spine.len() < 2 {
            return Err("blend spine too short".into());
        }
        let (mut p0, mut p1) = (Projector::new(&k0), Projector::new(&k1));
        let (mut h0, mut h1) = (None, None);
        // (centre, contact 0, contact 1)
        let mut rows: Vec<(DVec3, DVec3, DVec3)> = Vec::with_capacity(spine.len());
        for &c in &spine {
            let ok = |p: DVec3| {
                p.is_finite() && (r_nom == 0.0 || (p.distance(c) - r_nom).abs() < 0.25 * r_nom)
            };
            // Feet whose distance is off (approximate supports, spines
            // running past a support's domain) keep their direction but
            // are put on the rolling ball.
            let rescue = |p: DVec3| -> Option<DVec3> {
                if ok(p) {
                    return Some(p);
                }
                let v = p - c;
                let l = v.length();
                (r_nom > 0.0 && l.is_finite() && l > 0.2 * r_nom && l < 5.0 * r_nom)
                    .then(|| c + v * (r_nom / l))
            };
            let tube = |t: &Tube| -> Option<DVec3> {
                let a = nearest_extrapolated(&t.0, c);
                let p = if t.1 == 0.0 {
                    a
                } else {
                    a + (c - a).try_normalize()? * t.1
                };
                rescue(p)
            };
            let foot = |pr: &mut Projector, k: &Surface, h: &mut Option<DVec2>| {
                let mut uv = closest(pr, k, c, *h);
                let mut p = k.eval(uv.x, uv.y);
                if !ok(p) && h.is_some() {
                    uv = closest(pr, k, c, None);
                    p = k.eval(uv.x, uv.y);
                }
                let p = rescue(p)?;
                *h = Some(uv);
                Some(p)
            };
            let a = match &tube0 {
                Some(t) => tube(t),
                None => foot(&mut p0, &k0, &mut h0),
            };
            let b = match &tube1 {
                Some(t) => tube(t),
                None => foot(&mut p1, &k1, &mut h1),
            };
            if let (Some(a), Some(b)) = (a, b) {
                rows.push((c, a, b));
            }
        }
        if rows.len() < 2 || rows.len() * 3 < spine.len() {
            return Err("blend contact projection failed".into());
        }
        if closed && rows[0].0.distance(rows.last().unwrap().0) > 0.0 {
            rows.push(rows[0]);
        }
        // Orientation: want Su x Sv along (P - C).
        let mut s_or = 0.0;
        for k in 0..rows.len() {
            let t = rows[(k + 1).min(rows.len() - 1)].0 - rows[k.saturating_sub(1)].0;
            let (c, a, b) = rows[k];
            s_or += (a - c).cross(b - c).dot(t);
        }
        if s_or > 0.0 {
            rows.reverse();
        }
        let nu = rows.len();
        let nv = 5;
        let mut pts = Vec::with_capacity(nu * nv);
        let mut ws = Vec::with_capacity(nu * nv);
        for &(c, a, b) in &rows {
            let (da, db) = (a - c, b - c);
            let r = 0.5 * (da.length() + db.length());
            let x = da.try_normalize().unwrap_or(DVec3::X);
            let y = (db - x * db.dot(x))
                .try_normalize()
                .unwrap_or_else(|| x.any_orthonormal_vector());
            let theta = db.dot(y).atan2(db.dot(x)).clamp(0.0, std::f64::consts::PI);
            let al = theta / 2.0;
            let w = (al / 2.0).cos();
            let at = |ang: f64, rr: f64| c + (x * ang.cos() + y * ang.sin()) * rr;
            pts.extend([a, at(al / 2.0, r / w), at(al, r), at(1.5 * al, r / w), b]);
            ws.extend([1.0, w, 1.0, w, 1.0]);
        }
        let mut ku = vec![0.0, 0.0];
        let mut acc = 0.0;
        for k in 1..nu - 1 {
            acc += rows[k].0.distance(rows[k - 1].0).max(1e-12);
            ku.push(acc);
        }
        acc += rows[nu - 1].0.distance(rows[nu - 2].0).max(1e-12);
        ku.extend([acc, acc]);
        let kv = vec![0.0, 0.0, 0.0, 0.5, 0.5, 1.0, 1.0, 1.0];
        let ns = NurbsSurface::new(1, 2, nu, nv, &pts, Some(&ws), ku, kv)
            .ok_or("blend NURBS construction failed")?;
        let spine_pts: Vec<DVec3> = rows.iter().map(|r| r.0).collect();
        let r_avg = rows.iter().map(|r| r.1.distance(r.0)).sum::<f64>() / nu as f64;
        Ok((
            Surface::Nurbs(Box::new(NurbsSurf::new(ns))),
            (spine_pts, r_avg),
        ))
    }

    // -------------------------------------------------------------- topology

    fn vertex(&mut self, v: Option<N>) -> Option<u32> {
        let v = v?;
        if let Some(&i) = self.vmap.get(&v) {
            return Some(i);
        }
        let p = self
            .doc
            .ptr(v, F::Point)
            .and_then(|p| self.doc.v3(p, F::Pvec))?;
        let i = self.brep.vertices.len() as u32;
        self.brep.vertices.push(p);
        self.vmap.insert(v, i);
        Some(i)
    }

    fn add_vertex(&mut self, p: DVec3) -> u32 {
        self.brep.vertices.push(p);
        (self.brep.vertices.len() - 1) as u32
    }

    /// Unreferenced vertices so `Brep::bounds` (tolerances, fit) covers
    /// geometry that has no real vertices: ring edges, loopless faces.
    fn extent_of_curve(&mut self, c: &Curve) {
        let (a, b) = match c {
            Curve::Circle { .. } | Curve::Ellipse { .. } => (0.0, std::f64::consts::TAU),
            Curve::Nurbs(n) => n.domain(),
            _ => return,
        };
        for k in 1..8 {
            let p = c.eval(a + (b - a) * k as f64 / 8.0);
            if p.is_finite() {
                self.brep.vertices.push(p);
            }
        }
    }

    fn extent_of_surface(&mut self, s: &Surface) {
        let (f, ext) = match s {
            Surface::Sphere { f, r } => (f, DVec3::splat(r.abs())),
            Surface::Torus { f, major, minor } => {
                let o = major.abs() + minor.abs();
                (f, DVec3::new(o, o, minor.abs()))
            }
            Surface::Nurbs(n) => {
                for i in [0, n.s.nu - 1] {
                    for j in [0, n.s.nv / 2, n.s.nv - 1] {
                        self.brep.vertices.push(n.s.cp(i, j));
                    }
                }
                return;
            }
            _ => return,
        };
        for sx in [-1.0, 1.0] {
            for sy in [-1.0, 1.0] {
                for sz in [-1.0, 1.0] {
                    let p = f.o + f.x * (sx * ext.x) + f.y * (sy * ext.y) + f.z * (sz * ext.z);
                    self.brep.vertices.push(p);
                }
            }
        }
    }

    fn add_curve(&mut self, c: Curve) -> u32 {
        self.brep.curves.push(c);
        (self.brep.curves.len() - 1) as u32
    }

    fn edge(&mut self, e: N) -> Option<u32> {
        if let Some(&r) = self.emap.get(&e) {
            return r;
        }
        let r = self.make_edge(e);
        if let Some(i) = r {
            debug_assert!(i < self.brep.edges.len() as u32);
        }
        self.emap.insert(e, r);
        r
    }

    fn make_edge(&mut self, e: N) -> Option<u32> {
        let d = self.doc;
        let h = d.ptr(e, F::Halfedge);
        let ho = h.and_then(|h| d.ptr(h, F::Other));
        // Positive fin's vertex = edge end; its partner's = edge start.
        let (hp, hm) = match (h, ho) {
            (Some(h), o) if d.sense(h) => (Some(h), o),
            (Some(h), o) => (o, Some(h)),
            _ => (None, None),
        };
        let mut vs = self.vertex(hm.and_then(|f| d.ptr(f, F::Vertex)));
        let mut ve = self.vertex(hp.and_then(|f| d.ptr(f, F::Vertex)));
        if vs.is_none() && ve.is_some() {
            vs = ve;
        }
        if ve.is_none() && vs.is_some() {
            ve = vs;
        }
        let ring = vs.is_none();
        let curve = d.ptr(e, F::Curve);
        let edge = match curve {
            Some(c) if d.ty(c) == ty::TRIMMED => {
                // Trimmed curve runs point_1 -> point_2, i.e. along the basis
                // parameter iff parm_2 > parm_1.
                let sense = d.sense(c);
                let (t1, t2) = (d.real(c, F::Parm1), d.real(c, F::Parm2));
                let inc = !(t1.is_finite() && t2.is_finite()) || t2 >= t1;
                let geom = d
                    .ptr(c, F::BasisCurve)
                    .ok_or_else(|| "trimmed curve without basis".to_string())
                    .and_then(|b| self.geom(b, 1));
                match geom {
                    Ok(Geom::Kernel(k, rev)) => {
                        let (v0, v1) = match (vs, ve) {
                            (Some(a), Some(b)) => (a, b),
                            _ => {
                                let p = d.v3(c, F::Point1).unwrap_or_else(|| k.eval(t1));
                                let v = self.add_vertex(p);
                                self.extent_of_curve(&k);
                                (v, v)
                            }
                        };
                        Edge {
                            curve: Some(self.add_curve(k)),
                            v0,
                            v1,
                            same_sense: (inc == sense) != rev,
                        }
                    }
                    Ok(Geom::Points(pts, closed)) => {
                        self.points_edge(pts, closed, vs, ve, inc == sense, ring)?
                    }
                    Err(msg) => self.fallback_edge(h, vs, ve, &msg)?,
                }
            }
            Some(c) => {
                let sense = d.sense(c);
                match self.geom(c, 0) {
                    Ok(Geom::Kernel(k, rev)) => {
                        let (v0, v1) = match (vs, ve) {
                            (Some(a), Some(b)) => (a, b),
                            _ => {
                                let (a, _) = k.domain();
                                let a = if a.is_finite() { a } else { 0.0 };
                                let v = self.add_vertex(k.eval(a));
                                self.extent_of_curve(&k);
                                (v, v)
                            }
                        };
                        Edge {
                            curve: Some(self.add_curve(k)),
                            v0,
                            v1,
                            same_sense: sense != rev,
                        }
                    }
                    Ok(Geom::Points(pts, closed)) => {
                        self.points_edge(pts, closed, vs, ve, sense, ring)?
                    }
                    Err(msg) => self.fallback_edge(h, vs, ve, &msg)?,
                }
            }
            None => match self.tolerant_edge(e, h, vs, ve, ring) {
                Some(edge) => edge,
                None => {
                    if ring {
                        self.counts.note("tolerant ring edge without SP-curve");
                        return None;
                    }
                    let (v0, v1) = (vs?, ve?);
                    let (a, b) = (
                        self.brep.vertices[v0 as usize],
                        self.brep.vertices[v1 as usize],
                    );
                    match self.projected_chord(h, a, b) {
                        Some(pts) => Edge {
                            curve: Some(self.add_curve(Curve::Polyline(pts))),
                            v0,
                            v1,
                            same_sense: true,
                        },
                        None => {
                            if v0 != v1 {
                                self.counts.note("tolerant edge drawn straight");
                            }
                            Edge {
                                curve: None,
                                v0,
                                v1,
                                same_sense: true,
                            }
                        }
                    }
                }
            },
        };
        self.brep.edges.push(edge);
        Some((self.brep.edges.len() - 1) as u32)
    }

    fn fallback_edge(
        &mut self,
        h: Option<N>,
        vs: Option<u32>,
        ve: Option<u32>,
        msg: &str,
    ) -> Option<Edge> {
        let (v0, v1) = (vs?, ve?);
        let (a, b) = (
            self.brep.vertices[v0 as usize],
            self.brep.vertices[v1 as usize],
        );
        let pts = self.projected_chord(h, a, b);
        self.counts.note(format!(
            "edge curve {} ({msg})",
            if pts.is_some() {
                "approximated"
            } else {
                "drawn straight"
            }
        ));
        Some(Edge {
            curve: pts.map(|p| self.add_curve(Curve::Polyline(p))),
            v0,
            v1,
            same_sense: true,
        })
    }

    fn points_edge(
        &mut self,
        pts: Vec<DVec3>,
        closed: bool,
        vs: Option<u32>,
        ve: Option<u32>,
        forward: bool,
        ring: bool,
    ) -> Option<Edge> {
        if pts.len() < 2 {
            return None;
        }
        let (v0, v1, poly) = if ring {
            let mut p = pts;
            if !forward {
                p.reverse();
            }
            if p[0].distance(*p.last().unwrap()) > 0.0 {
                p.push(p[0]);
            }
            let v = self.add_vertex(p[0]);
            let n = p.len();
            for k in 1..4 {
                self.brep.vertices.push(p[k * n / 4]);
            }
            (v, v, p)
        } else {
            let (v0, v1) = (vs?, ve?);
            let (a, b) = (
                self.brep.vertices[v0 as usize],
                self.brep.vertices[v1 as usize],
            );
            (v0, v1, clip(&pts, closed, a, b, forward, v0 == v1))
        };
        Some(Edge {
            curve: Some(self.add_curve(Curve::Polyline(poly))),
            v0,
            v1,
            same_sense: true,
        })
    }

    /// Edge without curve: use a fin's trimmed SP-curve.
    fn tolerant_edge(
        &mut self,
        _e: N,
        h: Option<N>,
        vs: Option<u32>,
        ve: Option<u32>,
        ring: bool,
    ) -> Option<Edge> {
        let d = self.doc;
        let mut fins = Vec::new();
        let mut f = h;
        while let Some(x) = f {
            if fins.contains(&x) || fins.len() > 16 {
                break;
            }
            fins.push(x);
            f = d.ptr(x, F::Other);
        }
        for fin in fins {
            let Some(tc) = d.ptr(fin, F::Curve) else {
                continue;
            };
            let (sp, range) = if d.ty(tc) == ty::TRIMMED {
                let Some(b) = d.ptr(tc, F::BasisCurve) else {
                    continue;
                };
                (b, Some((d.real(tc, F::Parm1), d.real(tc, F::Parm2))))
            } else {
                (tc, None)
            };
            if d.ty(sp) != ty::SP_CURVE {
                continue;
            }
            let Ok((mut pts, _)) = self.sp_points(sp, range) else {
                continue;
            };
            if pts.len() < 2 {
                continue;
            }
            if ring {
                return self.points_edge(pts, true, None, None, d.sense(fin), true);
            }
            let (v0, v1) = (vs?, ve?);
            let (a, b) = (
                self.brep.vertices[v0 as usize],
                self.brep.vertices[v1 as usize],
            );
            // The fin's trimmed SP-curve runs along the fin (checked on 51,700
            // tolerant edges), i.e. against the edge when the fin sense is '-'.
            if !d.sense(fin) {
                pts.reverse();
            }
            let n = pts.len();
            pts[0] = a;
            pts[n - 1] = b;
            return Some(Edge {
                curve: Some(self.add_curve(Curve::Polyline(pts))),
                v0,
                v1,
                same_sense: true,
            });
        }
        None
    }

    /// Fallback geometry for an edge whose curve is unusable: the chord
    /// between its vertices pulled onto the surfaces of its faces by
    /// alternating projection (lands on their intersection).
    fn projected_chord(&mut self, h: Option<N>, a: DVec3, b: DVec3) -> Option<Vec<DVec3>> {
        let d = self.doc;
        let mut surfs: Vec<u32> = Vec::new();
        let mut f = h;
        let mut n = 0;
        while let Some(x) = f {
            n += 1;
            if n > 8 {
                break;
            }
            if let Some(s) = d
                .ptr(x, F::Loop)
                .and_then(|l| d.ptr(l, F::Face))
                .and_then(|fc| d.ptr(fc, F::Surface))
                && let Ok(si) = self.surface(s, 0)
                && !surfs.contains(&si.idx)
            {
                surfs.push(si.idx);
            }
            f = d.ptr(x, F::Other);
            if f == h {
                break;
            }
        }
        if surfs.is_empty() || a.distance(b) == 0.0 {
            return None;
        }
        let ks: Vec<Surface> = surfs
            .iter()
            .take(2)
            .map(|&i| self.brep.surfaces[i as usize].clone())
            .collect();
        let mut prs: Vec<Projector> = ks.iter().map(Projector::new).collect();
        let m = 24;
        let mut out = Vec::with_capacity(m + 1);
        let mut hints: Vec<Option<DVec2>> = vec![None; ks.len()];
        for i in 0..=m {
            let mut p = a.lerp(b, i as f64 / m as f64);
            if i > 0 && i < m {
                for _ in 0..if ks.len() > 1 { 12 } else { 1 } {
                    for (k, pr) in prs.iter_mut().enumerate() {
                        let uv = closest(pr, &ks[k], p, hints[k]);
                        let q = ks[k].eval(uv.x, uv.y);
                        if q.is_finite() {
                            p = q;
                            hints[k] = Some(uv);
                        }
                    }
                }
            }
            out.push(p);
        }
        // Reject if the pull moved points absurdly far (projection failure).
        let len = a.distance(b);
        out.iter()
            .all(|p| p.is_finite() && (p.distance(a) + p.distance(b)) < 4.0 * len)
            .then_some(out)
    }

    fn collect_faces(&self, body: N) -> Vec<N> {
        let d = self.doc;
        let mut faces = Vec::new();
        let mut seen = FxHashSet::default();
        let mut shells = Vec::new();
        let mut r = d.ptr(body, F::Region);
        let mut guard = 0;
        while let Some(reg) = r {
            guard += 1;
            if guard > CHAIN_GUARD {
                break;
            }
            let mut s = d.ptr(reg, F::Shell);
            while let Some(sh) = s {
                if !seen.insert(sh) {
                    break;
                }
                shells.push(sh);
                s = d.ptr(sh, F::Next);
            }
            r = d.ptr(reg, F::Next);
        }
        if shells.is_empty() {
            let mut s = d.ptr(body, F::Shell);
            while let Some(sh) = s {
                if !seen.insert(sh) {
                    break;
                }
                shells.push(sh);
                s = d.ptr(sh, F::Next);
            }
        }
        seen.clear();
        for sh in shells {
            for (head, next) in [(F::Face, F::Next), (F::FrontFace, F::NextFront)] {
                let mut f = d.ptr(sh, head);
                while let Some(x) = f {
                    if !seen.insert(x) {
                        break;
                    }
                    faces.push(x);
                    f = d.ptr(x, next);
                }
            }
        }
        faces
    }

    fn face(&mut self, f: N) {
        let d = self.doc;
        let Some(s) = d.ptr(f, F::Surface) else {
            self.counts.skip("face without surface");
            return;
        };
        let si = match self.surface(s, 0) {
            Ok(si) => si,
            Err(msg) => {
                self.counts.skip(msg);
                return;
            }
        };
        let mut loops = Vec::new();
        let mut l = d.ptr(f, F::Loop);
        let mut guard = 0;
        let mut seen_loops = FxHashSet::default();
        while let Some(lp) = l {
            if !seen_loops.insert(lp) {
                break;
            }
            let mut edges = Vec::new();
            let h0 = d.ptr(lp, F::Halfedge);
            let mut h = h0;
            while let Some(fin) = h {
                guard += 1;
                if guard > CHAIN_GUARD {
                    break;
                }
                if let Some(e) = d.ptr(fin, F::Edge)
                    && let Some(ei) = self.edge(e)
                {
                    edges.push((ei, d.sense(fin)));
                }
                h = d.ptr(fin, F::Forward);
                if h == h0 {
                    break;
                }
            }
            if !edges.is_empty() {
                loops.push(Loop { edges });
            }
            l = d.ptr(lp, F::Next);
        }
        // Blends: the XT natural normal points away from the spine (checked
        // against tangent neighbours on ~7000 faces), as does the NURBS built
        // here, so the usual sense rule applies.
        let same_sense = (d.sense(f) == d.sense(s)) != si.flip;
        if loops.is_empty() {
            let k = self.brep.surfaces[si.idx as usize].clone();
            self.extent_of_surface(&k);
        }
        self.brep.faces.push(Face {
            surface: si.idx,
            same_sense,
            loops,
            color: face_colour(d, f),
        });
    }
}

pub struct BodyOut {
    pub brep: Brep,
    skipped: BTreeMap<String, usize>,
    notes: BTreeMap<String, usize>,
}

fn build_body(doc: &Doc, body: N) -> BodyOut {
    let mut b = Body::new(doc);
    for f in b.collect_faces(body) {
        b.face(f);
    }
    BodyOut {
        brep: b.brep,
        skipped: b.counts.skipped,
        notes: b.counts.notes,
    }
}

// ----------------------------------------------------------------- assembly

fn transform(doc: &Doc, t: Option<N>) -> DMat4 {
    let Some(t) = t else { return DMat4::IDENTITY };
    let m = doc.arr(t, F::RotationMatrix);
    let tr = doc.v3(t, F::TranslationVector).unwrap_or(DVec3::ZERO);
    let s = doc.real(t, F::Scale);
    let s = if s.is_finite() && s != 0.0 { s } else { 1.0 };
    let r = if m.len() == 9 && m.iter().all(|v| v.is_finite()) {
        m
    } else {
        &[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0][..]
    };
    // x' = (R x + t) * s, R row-major.
    DMat4::from_cols(
        DVec4::new(r[0], r[3], r[6], 0.0) * s,
        DVec4::new(r[1], r[4], r[7], 0.0) * s,
        DVec4::new(r[2], r[5], r[8], 0.0) * s,
        (tr * s).extend(1.0),
    )
}

/// Instances of an assembly: (instance node, part node).
fn instances(doc: &Doc, a: N) -> Vec<(N, N)> {
    let mut out = Vec::new();
    let mut seen = FxHashSet::default();
    let mut i = doc.ptr(a, F::SubInstance);
    while let Some(x) = i {
        if !seen.insert(x) || doc.ty(x) != ty::INSTANCE {
            break;
        }
        if let Some(p) = doc.ptr(x, F::Part) {
            out.push((x, p));
        }
        i = doc.ptr(x, F::NextInPart);
    }
    out
}

fn top_parts(doc: &Doc) -> Vec<N> {
    let mut tops = Vec::new();
    let is_part = |n: N| matches!(doc.ty(n), ty::BODY | ty::ASSEMBLY);
    if let Some(root) = doc.node(1) {
        match doc.ty(root) {
            ty::BODY | ty::ASSEMBLY => tops.push(root),
            ty::POINTER_LIS_BLOCK | ty::PART_XMT_BLOCK => {
                let mut b = Some(root);
                let mut seen = FxHashSet::default();
                while let Some(x) = b {
                    if !seen.insert(x) {
                        break;
                    }
                    let n = doc.int(x, F::NEntries).unwrap_or(i64::MAX).max(0) as usize;
                    let e = doc.arr(x, F::Entries);
                    for k in 0..n.min(e.len()) {
                        if let Some(p) = doc.ptr_at(x, F::Entries, k)
                            && is_part(p)
                        {
                            tops.push(p);
                        }
                    }
                    b = if doc.has(x, F::NextBlock) {
                        doc.ptr(x, F::NextBlock)
                    } else {
                        None
                    };
                }
            }
            ty::WORLD => {
                for f in [F::Assembly, F::Body] {
                    let mut p = doc.ptr(root, f);
                    let mut seen = FxHashSet::default();
                    while let Some(x) = p {
                        if !seen.insert(x) || !is_part(x) {
                            break;
                        }
                        tops.push(x);
                        p = doc.ptr(x, F::Next);
                    }
                }
            }
            _ => {}
        }
    }
    if tops.is_empty() {
        tops = (0..doc.nodes.len() as u32)
            .filter(|&n| is_part(n))
            .collect();
    }
    // Drop parts instanced by another listed assembly.
    if tops.len() > 1 {
        let mut used = FxHashSet::default();
        for &t in &tops {
            if doc.ty(t) == ty::ASSEMBLY {
                for (_, p) in instances(doc, t) {
                    used.insert(p);
                }
            }
        }
        let kept: Vec<N> = tops.iter().copied().filter(|t| !used.contains(t)).collect();
        if !kept.is_empty() {
            tops = kept;
        }
    }
    let mut seen = FxHashSet::default();
    tops.retain(|t| seen.insert(*t));
    tops
}

struct Tree<'a> {
    doc: &'a Doc,
    model: Model,
    part_of: FxHashMap<N, u32>,
    budget: usize,
}

impl Tree<'_> {
    fn node(
        &mut self,
        p: N,
        name: Option<String>,
        m: DMat4,
        depth: u32,
        stack: &mut Vec<N>,
    ) -> Option<u32> {
        let doc = self.doc;
        if depth > 64 || self.budget == 0 || stack.contains(&p) {
            return None;
        }
        self.budget -= 1;
        let own = name.or_else(|| self::name(doc, p));
        match doc.ty(p) {
            ty::BODY => {
                let pid = *self.part_of.get(&p)?;
                let name = own.unwrap_or_else(|| self.model.parts[pid as usize].name.clone());
                Some(self.model.add_node(Node {
                    name,
                    transform: m,
                    parts: vec![pid],
                    children: vec![],
                    color: None,
                }))
            }
            ty::ASSEMBLY => {
                stack.push(p);
                let mut kids = Vec::new();
                for (inst, part) in instances(doc, p) {
                    let t = transform(doc, doc.ptr(inst, F::Transform));
                    let nm = self::name(doc, inst);
                    if let Some(k) = self.node(part, nm, t, depth + 1, stack) {
                        kids.push(k);
                    }
                }
                stack.pop();
                if kids.is_empty() {
                    return None;
                }
                Some(self.model.add_node(Node {
                    name: own.unwrap_or_else(|| "Assembly".into()),
                    transform: m,
                    parts: vec![],
                    children: kids,
                    color: part_colour(doc, p),
                }))
            }
            _ => None,
        }
    }
}

pub fn convert(doc: &Doc) -> Result<Model, String> {
    let tops = top_parts(doc);
    // Bodies reachable from the tops.
    let mut bodies = Vec::new();
    let mut seen = FxHashSet::default();
    let mut stack: Vec<N> = tops.clone();
    while let Some(p) = stack.pop() {
        if !seen.insert(p) {
            continue;
        }
        match doc.ty(p) {
            ty::BODY => bodies.push(p),
            ty::ASSEMBLY => stack.extend(instances(doc, p).into_iter().map(|(_, q)| q)),
            _ => {}
        }
    }
    bodies.sort_unstable();
    let built: Vec<BodyOut> = bodies.par_iter().map(|&b| build_body(doc, b)).collect();

    let mut model = Model {
        unit_to_mm: 1000.0,
        warnings: doc.warnings.clone(),
        ..Default::default()
    };
    let mut part_of = FxHashMap::default();
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    let mut notes: BTreeMap<String, usize> = BTreeMap::new();
    for (k, (&b, out)) in bodies.iter().zip(built).enumerate() {
        for (w, c) in out.skipped {
            *skipped.entry(w).or_default() += c;
        }
        for (w, c) in out.notes {
            *notes.entry(w).or_default() += c;
        }
        if out.brep.is_empty() {
            continue;
        }
        part_of.insert(b, model.parts.len() as u32);
        model.parts.push(Part {
            name: name(doc, b).unwrap_or_else(|| format!("Body {}", k + 1)),
            brep: out.brep,
            color: part_colour(doc, b),
        });
    }
    for (w, c) in skipped {
        model.warnings.push(format!("{c} face(s) skipped: {w}"));
    }
    for (w, c) in notes {
        model.warnings.push(format!("{c}x {w}"));
    }
    let mut tree = Tree {
        doc,
        model,
        part_of,
        budget: 4_000_000,
    };
    for &t in &tops {
        if let Some(n) = tree.node(t, None, DMat4::IDENTITY, 0, &mut Vec::new()) {
            tree.model.roots.push(n);
        }
    }
    let model = tree.model;
    if model.parts.is_empty() {
        return Err(format!(
            "no renderable bodies found (schema {})",
            doc.schema_key
        ));
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_open_and_closed() {
        let pts: Vec<DVec3> = (0..5).map(|i| DVec3::new(i as f64, 0.0, 0.0)).collect();
        let c = clip(
            &pts,
            false,
            DVec3::new(0.5, 0.0, 0.0),
            DVec3::new(3.2, 0.0, 0.0),
            true,
            false,
        );
        assert_eq!(c.len(), 5); // a, 1, 2, 3, b
        let c = clip(
            &pts,
            false,
            DVec3::new(3.2, 0.0, 0.0),
            DVec3::new(0.5, 0.0, 0.0),
            false,
            false,
        );
        assert_eq!(c[1].x, 3.0);
        assert_eq!(c.len(), 5);
        let sq = [DVec3::ZERO, DVec3::X, DVec3::new(1.0, 1.0, 0.0), DVec3::Y];
        // Closed: from near the end around through the start.
        let c = clip(
            &sq,
            true,
            DVec3::new(0.0, 0.5, 0.0),
            DVec3::new(0.5, 0.0, 0.0),
            true,
            false,
        );
        assert_eq!(
            c,
            vec![
                DVec3::new(0.0, 0.5, 0.0),
                DVec3::ZERO,
                DVec3::new(0.5, 0.0, 0.0)
            ]
        );
        let c = clip(
            &sq,
            true,
            DVec3::new(0.5, 0.0, 0.0),
            DVec3::ZERO,
            true,
            true,
        );
        assert_eq!(c.len(), 6);
    }

    #[test]
    fn row_major_transform() {
        // Rotation of 90 degrees about z, row-major, plus translation.
        let text = b"T51 : TRANSMIT FILE created by modeller version 120000017 SCH_1200000_120060 \
100 5 0 0 0 0 0 -1 0 1 0 0 0 0 1 .1 0 0 1 3 ?1 0 ";
        let doc = crate::parse::parse_doc(text).unwrap();
        let m = transform(&doc, doc.node(5));
        let p = m.transform_point3(DVec3::X);
        assert!((p - DVec3::new(0.1, 1.0, 0.0)).length() < 1e-12, "{p}");
    }
}
