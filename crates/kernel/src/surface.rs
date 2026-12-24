//! Parametric surfaces: evaluation, normals, point inversion and sampling density.

use crate::curve::{Curve, Frame, angle_step};
use crate::nurbs::NurbsSurface;
use glam::{DVec2, DVec3};
use std::f64::consts::{FRAC_PI_2, TAU};

#[derive(Clone, Debug)]
pub struct NurbsSurf {
    pub s: NurbsSurface,
    pub closed_u: bool,
    pub closed_v: bool,
}

impl NurbsSurf {
    pub fn new(s: NurbsSurface) -> Self {
        let ((u0, u1), (v0, v1)) = s.domain();
        let size = bbox_diag(&s);
        let tol = (size * 1e-7).max(1e-12);
        let closed_u = (0..=8).all(|k| {
            let v = v0 + (v1 - v0) * k as f64 / 8.0;
            s.eval(u0, v).distance(s.eval(u1, v)) <= tol
        });
        let closed_v = (0..=8).all(|k| {
            let u = u0 + (u1 - u0) * k as f64 / 8.0;
            s.eval(u, v0).distance(s.eval(u, v1)) <= tol
        });
        NurbsSurf {
            s,
            closed_u,
            closed_v,
        }
    }
}

fn bbox_diag(s: &NurbsSurface) -> f64 {
    let mut lo = DVec3::splat(f64::MAX);
    let mut hi = DVec3::splat(f64::MIN);
    for i in 0..s.nu {
        for j in 0..s.nv {
            let p = s.cp(i, j);
            lo = lo.min(p);
            hi = hi.max(p);
        }
    }
    (hi - lo).length()
}

#[derive(Clone, Debug)]
pub struct Revolution {
    pub profile: Curve,
    /// Axis frame: `o` on the axis, `z` along it.
    pub axis: Frame,
    /// Period of a closed profile (v direction).
    pub profile_period: Option<f64>,
}

impl Revolution {
    pub fn new(profile: Curve, axis: Frame) -> Self {
        let profile_period = curve_period(&profile);
        Revolution {
            profile,
            axis,
            profile_period,
        }
    }
}

/// Period of a closed curve's parameterization, if it is closed.
pub fn curve_period(c: &Curve) -> Option<f64> {
    if let Some(p) = c.period() {
        return Some(p);
    }
    let (a, b) = c.domain();
    if !(a.is_finite() && b.is_finite()) {
        return None;
    }
    let size = c.eval(a).distance(c.eval(0.5 * (a + b))).max(1e-9);
    c.is_closed(size * 1e-7).then_some(b - a)
}

#[inline]
fn wrap_param(c: &Curve, period: Option<f64>, t: f64) -> f64 {
    match (period, c) {
        (Some(p), Curve::Nurbs(_) | Curve::Polyline(_)) => {
            let (a, b) = c.domain();
            if t < a || t > b {
                (t - a).rem_euclid(p) + a
            } else {
                t
            }
        }
        _ => t,
    }
}

#[derive(Clone, Debug)]
pub struct Extrusion {
    pub profile: Curve,
    /// Extrusion vector (S = C(u) + v * dir).
    pub dir: DVec3,
    /// Period of a closed profile (u direction).
    pub profile_period: Option<f64>,
}

impl Extrusion {
    pub fn new(profile: Curve, dir: DVec3) -> Self {
        let profile_period = curve_period(&profile);
        Extrusion {
            profile,
            dir,
            profile_period,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Offset {
    pub base: Surface,
    pub dist: f64,
}

#[derive(Clone, Debug)]
pub enum Surface {
    /// `o + u x + v y`
    Plane(Frame),
    /// `o + r (cos u x + sin u y) + v z`
    Cylinder {
        f: Frame,
        r: f64,
    },
    /// `o + (r + v tan a)(cos u x + sin u y) + v z`
    Cone {
        f: Frame,
        r: f64,
        tan_a: f64,
    },
    /// `o + r (cos v (cos u x + sin u y) + sin v z)`
    Sphere {
        f: Frame,
        r: f64,
    },
    /// `o + (R + r cos v)(cos u x + sin u y) + r sin v z`
    Torus {
        f: Frame,
        major: f64,
        minor: f64,
    },
    Nurbs(Box<NurbsSurf>),
    /// `u` = rotation angle, `v` = profile parameter.
    Revolution(Box<Revolution>),
    /// `u` = profile parameter, `v` along the extrusion vector.
    Extrusion(Box<Extrusion>),
    Offset(Box<Offset>),
}

/// Axis-aligned box in parameter space.
#[derive(Clone, Copy, Debug)]
pub struct UvBox {
    pub min: DVec2,
    pub max: DVec2,
}

impl UvBox {
    pub fn empty() -> Self {
        UvBox {
            min: DVec2::splat(f64::MAX),
            max: DVec2::splat(f64::MIN),
        }
    }
    pub fn add(&mut self, p: DVec2) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }
}

impl Surface {
    pub fn eval(&self, u: f64, v: f64) -> DVec3 {
        match self {
            Surface::Plane(f) => f.o + f.x * u + f.y * v,
            Surface::Cylinder { f, r } => {
                let (s, c) = u.sin_cos();
                f.o + (f.x * c + f.y * s) * *r + f.z * v
            }
            Surface::Cone { f, r, tan_a } => {
                let (s, c) = u.sin_cos();
                f.o + (f.x * c + f.y * s) * (*r + v * tan_a) + f.z * v
            }
            Surface::Sphere { f, r } => {
                let (s, c) = u.sin_cos();
                let (sv, cv) = v.sin_cos();
                f.o + ((f.x * c + f.y * s) * cv + f.z * sv) * *r
            }
            Surface::Torus { f, major, minor } => {
                let (s, c) = u.sin_cos();
                let (sv, cv) = v.sin_cos();
                f.o + (f.x * c + f.y * s) * (*major + minor * cv) + f.z * (minor * sv)
            }
            Surface::Nurbs(n) => {
                let (u, v) = wrap_nurbs(n, u, v);
                n.s.eval(u, v)
            }
            _ => self.eval_d1(u, v).0,
        }
    }

    /// Point and unit normal in one evaluation (one basis-function pass for
    /// NURBS instead of two).
    pub fn eval_normal(&self, u: f64, v: f64) -> (DVec3, DVec3) {
        match self {
            Surface::Nurbs(_) | Surface::Revolution(_) | Surface::Extrusion(_) => {
                let (p, su, sv) = self.eval_d1(u, v);
                match su.cross(sv).try_normalize() {
                    Some(n) => (p, n),
                    None => (p, self.normal(u, v)),
                }
            }
            _ => (self.eval(u, v), self.normal(u, v)),
        }
    }

    /// Point and partial derivatives (Su, Sv).
    pub fn eval_d1(&self, u: f64, v: f64) -> (DVec3, DVec3, DVec3) {
        match self {
            Surface::Plane(f) => (f.o + f.x * u + f.y * v, f.x, f.y),
            Surface::Cylinder { f, r } => {
                let (s, c) = u.sin_cos();
                let radial = f.x * c + f.y * s;
                let tangent = f.y * c - f.x * s;
                (f.o + radial * *r + f.z * v, tangent * *r, f.z)
            }
            Surface::Cone { f, r, tan_a } => {
                let (s, c) = u.sin_cos();
                let radial = f.x * c + f.y * s;
                let tangent = f.y * c - f.x * s;
                let rad = *r + v * tan_a;
                (
                    f.o + radial * rad + f.z * v,
                    tangent * rad,
                    radial * *tan_a + f.z,
                )
            }
            Surface::Sphere { f, r } => {
                let (s, c) = u.sin_cos();
                let (sv, cv) = v.sin_cos();
                let radial = f.x * c + f.y * s;
                let tangent = f.y * c - f.x * s;
                (
                    f.o + (radial * cv + f.z * sv) * *r,
                    tangent * (cv * r),
                    (f.z * cv - radial * sv) * *r,
                )
            }
            Surface::Torus { f, major, minor } => {
                let (s, c) = u.sin_cos();
                let (sv, cv) = v.sin_cos();
                let radial = f.x * c + f.y * s;
                let tangent = f.y * c - f.x * s;
                let rad = *major + minor * cv;
                (
                    f.o + radial * rad + f.z * (minor * sv),
                    tangent * rad,
                    (f.z * cv - radial * sv) * *minor,
                )
            }
            Surface::Nurbs(n) => {
                let (u, v) = wrap_nurbs(n, u, v);
                n.s.eval_d1(u, v)
            }
            Surface::Revolution(r) => {
                let (s, c) = u.sin_cos();
                let (p, dp) = r
                    .profile
                    .eval_d1(wrap_param(&r.profile, r.profile_period, v));
                let a = r.axis;
                let rot = |q: DVec3| {
                    let along = a.z * q.dot(a.z);
                    let perp = q - along;
                    let k = a.z.cross(perp);
                    (along + perp * c + k * s, k * c - perp * s)
                };
                let (pr, dpr_du) = rot(p - a.o);
                let (dvr, _) = rot(dp);
                (a.o + pr, dpr_du, dvr)
            }
            Surface::Extrusion(e) => {
                let (p, dp) = e
                    .profile
                    .eval_d1(wrap_param(&e.profile, e.profile_period, u));
                (p + e.dir * v, dp, e.dir)
            }
            Surface::Offset(o) => {
                let (p, su, sv) = o.base.eval_d1(u, v);
                let n = o.base.normal(u, v);
                (p + n * o.dist, su, sv)
            }
        }
    }

    /// Unit normal along `Su x Sv` (the natural orientation).
    pub fn normal(&self, u: f64, v: f64) -> DVec3 {
        match self {
            Surface::Plane(f) => f.z,
            Surface::Cylinder { f, r } => {
                let (s, c) = u.sin_cos();
                (f.x * c + f.y * s) * r.signum()
            }
            Surface::Cone { f, r, tan_a } => {
                let (s, c) = u.sin_cos();
                let rad = *r + v * tan_a;
                let sign = if rad < 0.0 { -1.0 } else { 1.0 };
                ((f.x * c + f.y * s) - f.z * *tan_a).normalize() * sign
            }
            Surface::Sphere { f, .. } => {
                let (s, c) = u.sin_cos();
                let (sv, cv) = v.sin_cos();
                (f.x * c + f.y * s) * cv + f.z * sv
            }
            Surface::Torus { f, major, minor } => {
                let (s, c) = u.sin_cos();
                let (sv, cv) = v.sin_cos();
                let n = (f.x * c + f.y * s) * cv + f.z * sv;
                if *major + minor * cv < 0.0 { -n } else { n }
            }
            _ => {
                let (_, su, sv) = self.eval_d1(u, v);
                if let Some(n) = su.cross(sv).try_normalize() {
                    return n;
                }
                // Degenerate point (pole): nudge toward the interior of the domain.
                let (du, dv) = self.nudge();
                for (a, b) in [
                    (du, dv),
                    (-du, dv),
                    (du, -dv),
                    (-du, -dv),
                    (du, 0.0),
                    (0.0, dv),
                    (-du, 0.0),
                    (0.0, -dv),
                ] {
                    let (_, su, sv) = self.eval_d1(u + a, v + b);
                    if let Some(n) = su.cross(sv).try_normalize() {
                        return n;
                    }
                }
                DVec3::Z
            }
        }
    }

    fn nudge(&self) -> (f64, f64) {
        match self {
            Surface::Nurbs(n) => {
                let ((u0, u1), (v0, v1)) = n.s.domain();
                ((u1 - u0) * 1e-5, (v1 - v0) * 1e-5)
            }
            _ => (1e-5, 1e-5),
        }
    }

    pub fn period_u(&self) -> Option<f64> {
        match self {
            Surface::Cylinder { .. }
            | Surface::Cone { .. }
            | Surface::Sphere { .. }
            | Surface::Torus { .. } => Some(TAU),
            Surface::Revolution(_) => Some(TAU),
            Surface::Nurbs(n) if n.closed_u => {
                let ((a, b), _) = n.s.domain();
                Some(b - a)
            }
            Surface::Extrusion(e) => e.profile_period,
            Surface::Offset(o) => o.base.period_u(),
            _ => None,
        }
    }

    pub fn period_v(&self) -> Option<f64> {
        match self {
            Surface::Torus { .. } => Some(TAU),
            Surface::Nurbs(n) if n.closed_v => {
                let (_, (a, b)) = n.s.domain();
                Some(b - a)
            }
            Surface::Revolution(r) => r.profile_period,
            Surface::Offset(o) => o.base.period_v(),
            _ => None,
        }
    }

    /// Bounded parameter range in v (for closing faces at poles / domain edges).
    pub fn v_range(&self) -> Option<(f64, f64)> {
        match self {
            Surface::Sphere { .. } => Some((-FRAC_PI_2, FRAC_PI_2)),
            Surface::Nurbs(n) => Some(n.s.domain().1),
            Surface::Revolution(r) => Some(r.profile.domain()),
            Surface::Cone { r, tan_a, .. } if tan_a.abs() > 1e-12 => {
                // Apex at r + v tan a = 0; the cone continues to infinity on the other side.
                let apex = -r / tan_a;
                if apex < 0.0 {
                    Some((apex, f64::INFINITY))
                } else {
                    Some((f64::NEG_INFINITY, apex))
                }
            }
            Surface::Offset(o) => o.base.v_range(),
            _ => None,
        }
    }

    pub fn u_range(&self) -> Option<(f64, f64)> {
        match self {
            Surface::Nurbs(n) => Some(n.s.domain().0),
            Surface::Extrusion(e) => Some(e.profile.domain()),
            Surface::Offset(o) => o.base.u_range(),
            _ => None,
        }
    }

    /// Approximate 3D length per unit of u and v, for metric-aware triangulation.
    pub fn metric_scale(&self, bbox: &UvBox) -> (f64, f64) {
        let s = match self {
            Surface::Plane(_) => (1.0, 1.0),
            Surface::Cylinder { r, .. } => (r.abs(), 1.0),
            Surface::Cone { r, tan_a, .. } => {
                let vm = 0.5 * (bbox.min.y + bbox.max.y);
                (
                    (r + vm * tan_a).abs().max(r.abs() * 0.1),
                    (1.0 + tan_a * tan_a).sqrt(),
                )
            }
            Surface::Sphere { r, .. } => (r.abs(), r.abs()),
            Surface::Torus { major, minor, .. } => (major.abs() + minor.abs(), minor.abs()),
            _ => {
                let mut su = 0.0;
                let mut sv = 0.0;
                let mut n = 0.0;
                for i in 0..3 {
                    for j in 0..3 {
                        let u = bbox.min.x + (bbox.max.x - bbox.min.x) * (i as f64 + 0.5) / 3.0;
                        let v = bbox.min.y + (bbox.max.y - bbox.min.y) * (j as f64 + 0.5) / 3.0;
                        let (_, du, dv) = self.eval_d1(u, v);
                        su += du.length();
                        sv += dv.length();
                        n += 1.0;
                    }
                }
                (su / n, sv / n)
            }
        };
        (
            finite_or(s.0, 1.0).max(1e-12),
            finite_or(s.1, 1.0).max(1e-12),
        )
    }

    /// Characteristic size (for relative thresholds).
    pub fn scale_hint(&self) -> f64 {
        match self {
            Surface::Cylinder { r, .. } | Surface::Sphere { r, .. } | Surface::Cone { r, .. } => {
                r.abs().max(1e-9)
            }
            Surface::Torus { major, minor, .. } => major.abs().max(minor.abs()),
            Surface::Nurbs(n) => bbox_diag(&n.s).max(1e-9),
            _ => 1.0,
        }
    }

    /// Interior grid lines (u values, v values) covering `bbox`, spaced so
    /// that flat triangles stay within `tol` and turn less than `max_angle`.
    /// An empty list in either direction means "no interior points needed".
    pub fn grid(&self, bbox: &UvBox, tol: f64, max_angle: f64) -> (Vec<f64>, Vec<f64>) {
        let lines = |lo: f64, hi: f64, step: f64| -> Vec<f64> {
            let span = hi - lo;
            if !(span > 0.0) || !step.is_finite() || step <= 0.0 {
                return Vec::new();
            }
            let n = (span / step).ceil().min(512.0) as usize;
            (1..n).map(|i| lo + span * i as f64 / n as f64).collect()
        };
        match self {
            Surface::Plane(_)
            | Surface::Cylinder { .. }
            | Surface::Cone { .. }
            | Surface::Extrusion(_) => (Vec::new(), Vec::new()),
            Surface::Sphere { r, .. } => {
                let a = angle_step(*r, tol, max_angle);
                (
                    lines(bbox.min.x, bbox.max.x, a),
                    lines(bbox.min.y, bbox.max.y, a),
                )
            }
            Surface::Torus { major, minor, .. } => {
                let au = angle_step(major.abs() + minor.abs(), tol, max_angle);
                let av = angle_step(*minor, tol, max_angle);
                (
                    lines(bbox.min.x, bbox.max.x, au),
                    lines(bbox.min.y, bbox.max.y, av),
                )
            }
            Surface::Revolution(rv) => {
                let (a, b) = rv.profile.domain();
                let mut rmax: f64 = 0.0;
                for k in 0..=16 {
                    let t = a + (b - a) * k as f64 / 16.0;
                    let q = rv.profile.eval(t) - rv.axis.o;
                    rmax = rmax.max((q - rv.axis.z * q.dot(rv.axis.z)).length());
                }
                let au = angle_step(rmax, tol, max_angle);
                let mut vs: Vec<f64> = Vec::new();
                for shift in period_shifts(rv.profile_period, a, bbox.min.y, bbox.max.y) {
                    let lo = (bbox.min.y - shift).max(a);
                    let hi = (bbox.max.y - shift).min(b);
                    if hi > lo {
                        // The domain end between two turns is an interior line.
                        if !vs.is_empty() {
                            vs.push(lo + shift);
                        }
                        let p = rv.profile.sample_params(lo, hi, tol, max_angle);
                        vs.extend(p[1..p.len().saturating_sub(1)].iter().map(|t| t + shift));
                    }
                }
                // Straight profiles (cones/cylinders of revolution) need no v lines.
                let vs = if matches!(rv.profile, Curve::Line { .. }) {
                    Vec::new()
                } else {
                    vs
                };
                (lines(bbox.min.x, bbox.max.x, au), vs)
            }
            Surface::Nurbs(n) => nurbs_grid(n, bbox, tol, max_angle),
            Surface::Offset(o) => o.base.grid(bbox, tol, max_angle),
        }
    }
}

#[inline]
fn finite_or(x: f64, d: f64) -> f64 {
    if x.is_finite() { x } else { d }
}

#[inline]
fn wrap_nurbs(n: &NurbsSurf, mut u: f64, mut v: f64) -> (f64, f64) {
    let ((u0, u1), (v0, v1)) = n.s.domain();
    if n.closed_u && (u < u0 || u > u1) {
        u = (u - u0).rem_euclid(u1 - u0) + u0;
    }
    if n.closed_v && (v < v0 || v > v1) {
        v = (v - v0).rem_euclid(v1 - v0) + v0;
    }
    (u, v)
}

/// Offsets that repeat a domain starting at `a` over all of `lo..hi`.
///
/// On a closed surface a face may be unrolled outside the natural domain (a
/// tube whose seam is walked upward first lies one period below it), and grid
/// lines have to follow it there. Just 0 when the direction is not periodic.
fn period_shifts(period: Option<f64>, a: f64, lo: f64, hi: f64) -> impl Iterator<Item = f64> {
    let (first, last, p) = match period {
        Some(p) if p > 0.0 && lo.is_finite() && hi.is_finite() => {
            // A face spans about one period; the cap only guards against a
            // runaway parameter.
            let first = ((lo - a) / p).floor();
            (first, ((hi - a) / p).floor().min(first + 8.0), p)
        }
        _ => (0.0, 0.0, 0.0),
    };
    (first as i64..=last as i64).map(move |k| k as f64 * p)
}

/// Most grid lines per direction on one NURBS face.
const MAX_GRID_LINES: usize = 600;

/// Drop crowded grid lines until at most `MAX_GRID_LINES` are left.
///
/// Goes by distance on the surface, not by count: knot spans can differ wildly
/// in length (a routed cable: 80 tiny ones, then one for half its run), and
/// keeping every nth line would starve the long ones.
fn thin_lines(n: &NurbsSurf, bbox: &UvBox, dir_u: bool, lines: &mut Vec<f64>) {
    const ACROSS: usize = 4;
    let row = |t: f64| -> [DVec3; ACROSS] {
        std::array::from_fn(|k| {
            let f = (k as f64 + 0.5) / ACROSS as f64;
            let q = bbox.min.lerp(bbox.max, f);
            let (u, v) = if dir_u { wrap_nurbs(n, t, q.y) } else { wrap_nurbs(n, q.x, t) };
            n.s.eval(u, v)
        })
    };
    // Distance along the surface from the first line to each line.
    let mut prev = row(lines[0]);
    let mut total = 0.0;
    let along: Vec<f64> = lines
        .iter()
        .map(|&t| {
            let r = row(t);
            total += r.iter().zip(&prev).map(|(a, b)| a.distance(*b)).fold(0.0, f64::max);
            prev = r;
            total
        })
        .collect();
    let gap = total / (MAX_GRID_LINES - 1) as f64;
    let mut next = 0.0;
    let mut i = 0;
    lines.retain(|_| {
        let keep = along[i] >= next;
        if keep {
            next = along[i] + gap;
        }
        i += 1;
        keep
    });
    lines.truncate(MAX_GRID_LINES);
}

/// Per-span subdivision from control-net second differences (NURBS Book bound).
fn nurbs_grid(n: &NurbsSurf, bbox: &UvBox, tol: f64, max_angle: f64) -> (Vec<f64>, Vec<f64>) {
    let s = &n.s;
    let count = |dir_u: bool| -> usize {
        let (p, n_main, n_other) = if dir_u {
            (s.degree_u, s.nu, s.nv)
        } else {
            (s.degree_v, s.nv, s.nu)
        };
        let cp = |main: usize, other: usize| {
            if dir_u {
                s.cp(main, other)
            } else {
                s.cp(other, main)
            }
        };
        let mut m2: f64 = 0.0;
        let mut turn: f64 = 0.0;
        for o in 0..n_other {
            let mut t = 0.0;
            for i in 1..n_main.saturating_sub(1) {
                let a = cp(i - 1, o);
                let b = cp(i, o);
                let c = cp(i + 1, o);
                m2 = m2.max((a - 2.0 * b + c).length());
                if let (Some(d1), Some(d2)) = ((b - a).try_normalize(), (c - b).try_normalize()) {
                    t += d1.dot(d2).clamp(-1.0, 1.0).acos();
                }
            }
            turn = turn.max(t);
        }
        let spans = s.breakpoints(dir_u).len().saturating_sub(1).max(1) as f64;
        let pf = p as f64;
        let by_dev = ((pf * (pf - 1.0).max(1.0) / 8.0) * m2 / tol.max(1e-12)).sqrt();
        let by_ang = turn / max_angle / spans;
        (by_dev.max(by_ang).ceil() as usize).clamp(1, 24)
    };
    let mk = |dir_u: bool, lo: f64, hi: f64| -> Vec<f64> {
        let per = count(dir_u);
        let bps = s.breakpoints(dir_u);
        let (a, b) = (bps[0], bps[bps.len() - 1]);
        let closed = if dir_u { n.closed_u } else { n.closed_v };
        let mut out = Vec::new();
        for shift in period_shifts(closed.then_some(b - a), a, lo, hi) {
            for w in bps.windows(2) {
                for k in 0..per {
                    let t = w[0] + (w[1] - w[0]) * k as f64 / per as f64 + shift;
                    if t > lo && t < hi {
                        out.push(t);
                    }
                }
            }
        }
        if out.len() > MAX_GRID_LINES {
            thin_lines(n, bbox, dir_u, &mut out);
        }
        out
    };
    (
        mk(true, bbox.min.x, bbox.max.x),
        mk(false, bbox.min.y, bbox.max.y),
    )
}

/// Point inversion with a reusable coarse grid for numeric surfaces.
pub struct Projector<'a> {
    pub surf: &'a Surface,
    inner: Option<Box<Projector<'a>>>,
    grid: Option<Vec<(DVec2, DVec3)>>,
    pu: Option<f64>,
    pv: Option<f64>,
    scale: f64,
    /// Partials at the parameter returned by the last `project`, when it
    /// had to evaluate them anyway (Newton-based surfaces).
    d1: Option<(DVec3, DVec3)>,
}

impl<'a> Projector<'a> {
    pub fn new(surf: &'a Surface) -> Self {
        let inner = match surf {
            Surface::Offset(o) => Some(Box::new(Projector::new(&o.base))),
            _ => None,
        };
        Projector {
            surf,
            inner,
            grid: None,
            pu: surf.period_u(),
            pv: surf.period_v(),
            scale: surf.scale_hint(),
            d1: None,
        }
    }

    /// Partial derivatives (Su, Sv) at the parameter the last `project` call
    /// returned, if that call computed them; saves callers an evaluation.
    #[inline]
    pub fn last_derivs(&self) -> Option<(DVec3, DVec3)> {
        self.d1
    }

    /// Parameters of `p` (assumed on or near the surface). `hint` is the
    /// parameter of a nearby point, used as Newton start when available.
    pub fn project(&mut self, p: DVec3, hint: Option<DVec2>) -> DVec2 {
        self.d1 = None;
        let s = self.surf;
        match s {
            Surface::Plane(f) => {
                let q = p - f.o;
                DVec2::new(q.dot(f.x), q.dot(f.y))
            }
            Surface::Cylinder { f, .. } => {
                let q = f.local(p);
                DVec2::new(q.y.atan2(q.x), q.z)
            }
            Surface::Cone { f, .. } => {
                let q = f.local(p);
                DVec2::new(q.y.atan2(q.x), q.z)
            }
            Surface::Sphere { f, .. } => {
                let q = f.local(p);
                DVec2::new(q.y.atan2(q.x), q.z.atan2((q.x * q.x + q.y * q.y).sqrt()))
            }
            Surface::Torus { f, major, .. } => {
                let q = f.local(p);
                let rho = (q.x * q.x + q.y * q.y).sqrt() - major;
                DVec2::new(q.y.atan2(q.x), q.z.atan2(rho))
            }
            Surface::Offset(o) => {
                // The closest base point shares parameters with the offset point.
                let n = self.inner.as_mut().unwrap();
                let uv = n.project(p, hint);
                let q = p - o.base.normal(uv.x, uv.y) * o.dist;
                let r = n.project(q, Some(uv));
                self.d1 = None;
                r
            }
            Surface::Revolution(r) => {
                let init = hint.or_else(|| {
                    let a = r.axis;
                    let q = p - a.o;
                    let h = q.dot(a.z);
                    let rho = (q - a.z * h).length();
                    let (d0, d1) = r.profile.domain();
                    let q0 = r.profile.eval(0.5 * (d0 + d1)) - a.o;
                    let e0 = (q0 - a.z * q0.dot(a.z)).try_normalize().unwrap_or(a.x);
                    let pp = a.o + a.z * h + e0 * rho;
                    let v = r.profile.param_of(pp);
                    let c = r.profile.eval(v) - a.o;
                    let cr = c - a.z * c.dot(a.z);
                    let qr = q - a.z * h;
                    let u = a.z.dot(cr.cross(qr)).atan2(cr.dot(qr));
                    Some(DVec2::new(u, v))
                });
                self.newton_with_fallback(p, init.unwrap())
            }
            Surface::Extrusion(e) => {
                let init = hint.unwrap_or_else(|| {
                    let d = e.dir.try_normalize().unwrap_or(DVec3::Z);
                    let (a, b) = e.profile.domain();
                    let c0 = e.profile.eval(if a.is_finite() && b.is_finite() {
                        0.5 * (a + b)
                    } else {
                        0.0
                    });
                    let flat = p - d * (p - c0).dot(d);
                    let u = e.profile.param_of(flat);
                    let v = (p - e.profile.eval(u)).dot(e.dir) / e.dir.length_squared().max(1e-300);
                    DVec2::new(u, v)
                });
                self.newton_with_fallback(p, init)
            }
            Surface::Nurbs(_) => {
                if let Some(h) = hint {
                    let (uv, err, d1) = self.newton(p, h);
                    if err <= self.scale * 1e-6 {
                        self.d1 = Some(d1);
                        return uv;
                    }
                }
                let init = self.grid_nearest(p);
                let (uv, _, d1) = self.newton(p, init);
                self.d1 = Some(d1);
                uv
            }
        }
    }

    fn newton_with_fallback(&mut self, p: DVec3, init: DVec2) -> DVec2 {
        let (uv, err, d1) = self.newton(p, init);
        if err <= self.scale * 1e-6 || !matches!(self.surf, Surface::Revolution(_)) {
            self.d1 = Some(d1);
            return uv;
        }
        let g = self.grid_nearest(p);
        let (uv2, err2, d2) = self.newton(p, g);
        if err2 < err {
            self.d1 = Some(d2);
            uv2
        } else {
            self.d1 = Some(d1);
            uv
        }
    }

    fn grid_nearest(&mut self, p: DVec3) -> DVec2 {
        if self.grid.is_none() {
            self.grid = Some(self.build_grid());
        }
        let g = self.grid.as_ref().unwrap();
        let mut best = (f64::MAX, DVec2::ZERO);
        for (uv, q) in g {
            let d = q.distance_squared(p);
            if d < best.0 {
                best = (d, *uv);
            }
        }
        best.1
    }

    fn build_grid(&self) -> Vec<(DVec2, DVec3)> {
        let s = self.surf;
        let (us, vs): (Vec<f64>, Vec<f64>) = match s {
            Surface::Nurbs(n) => {
                let sub = |bps: Vec<f64>, k: usize| {
                    let mut out = Vec::new();
                    for w in bps.windows(2) {
                        for i in 0..k {
                            out.push(w[0] + (w[1] - w[0]) * i as f64 / k as f64);
                        }
                    }
                    out.push(*bps.last().unwrap());
                    out
                };
                let bu = n.s.breakpoints(true);
                let bv = n.s.breakpoints(false);
                let ku = (48 / bu.len().max(1)).clamp(2, 8);
                let kv = (48 / bv.len().max(1)).clamp(2, 8);
                (sub(bu, ku), sub(bv, kv))
            }
            Surface::Revolution(r) => {
                let (a, b) = r.profile.domain();
                (
                    (0..32).map(|i| TAU * i as f64 / 32.0).collect(),
                    (0..=32).map(|i| a + (b - a) * i as f64 / 32.0).collect(),
                )
            }
            _ => (vec![0.0], vec![0.0]),
        };
        let mut out = Vec::with_capacity(us.len() * vs.len());
        for &u in &us {
            for &v in &vs {
                out.push((DVec2::new(u, v), s.eval(u, v)));
            }
        }
        out
    }

    /// Gauss-Newton on |S(u,v) - p|^2; returns (uv, distance, (Su, Sv)).
    fn newton(&self, p: DVec3, mut uv: DVec2) -> (DVec2, f64, (DVec3, DVec3)) {
        let s = self.surf;
        let (ur, vr) = (s.u_range(), s.v_range());
        let clamp = |mut q: DVec2| {
            if self.pu.is_none() {
                if let Some((a, b)) = ur {
                    q.x = q.x.clamp(a, b);
                }
            }
            if self.pv.is_none() {
                if let Some((a, b)) = vr {
                    if a.is_finite() && b.is_finite() {
                        q.y = q.y.clamp(a, b);
                    }
                }
            }
            q
        };
        uv = clamp(uv);
        let (mut pt, mut su, mut sv) = s.eval_d1(uv.x, uv.y);
        let mut err = pt.distance(p);
        let tiny = 1e-10 * (1.0 + self.scale);
        let tiny2 = tiny * tiny;
        for _ in 0..24 {
            let r = p - pt;
            let a11 = su.dot(su);
            let a12 = su.dot(sv);
            let a22 = sv.dot(sv);
            let b1 = su.dot(r);
            let b2 = sv.dot(r);
            let det = a11 * a22 - a12 * a12;
            let step = if det.abs() > 1e-30 * (a11 * a22).max(1e-300) {
                DVec2::new((b1 * a22 - b2 * a12) / det, (a11 * b2 - a12 * b1) / det)
            } else if a11 > a22 && a11 > 0.0 {
                DVec2::new(b1 / a11, 0.0)
            } else if a22 > 0.0 {
                DVec2::new(0.0, b2 / a22)
            } else {
                break;
            };
            // Converged: the step would move the point by a negligible
            // amount, so take it without paying for another evaluation (the
            // partials barely change over such a step).
            if (su * step.x + sv * step.y).length_squared() <= tiny2 {
                uv = clamp(uv + step);
                break;
            }
            // Damped update: halve until the residual decreases.
            let mut lambda = 1.0;
            let mut improved = false;
            for _ in 0..8 {
                let cand = clamp(uv + step * lambda);
                let (cp, cu, cv) = s.eval_d1(cand.x, cand.y);
                let ce = cp.distance(p);
                if ce < err || ce == 0.0 {
                    uv = cand;
                    pt = cp;
                    su = cu;
                    sv = cv;
                    let gain = err - ce;
                    err = ce;
                    improved = gain > 1e-15 * (1.0 + self.scale);
                    break;
                }
                lambda *= 0.5;
            }
            if !improved || err < 1e-12 * (1.0 + self.scale) {
                break;
            }
        }
        (uv, err, (su, sv))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nurbs::NurbsCurve;

    /// Closed rational quadratic circle of radius 1 in the plane `at` maps
    /// (x, y) to: control points, weights, knots on 0..4.
    fn circle(at: impl Fn(f64, f64) -> DVec3) -> (Vec<DVec3>, Vec<f64>, Vec<f64>) {
        let xy = [(1., 0.), (1., 1.), (0., 1.), (-1., 1.), (-1., 0.), (-1., -1.), (0., -1.), (1., -1.), (1., 0.)];
        let w = std::f64::consts::FRAC_1_SQRT_2;
        (
            xy.iter().map(|&(x, y)| at(x, y)).collect(),
            (0..9).map(|i| if i % 2 == 0 { 1.0 } else { w }).collect(),
            vec![0., 0., 0., 1., 1., 2., 2., 3., 3., 4., 4., 4.],
        )
    }

    /// Grid lines over `lo..hi` must be the ones over the natural domain,
    /// moved by whole periods.
    fn check_shifted(lines: impl Fn(f64, f64) -> Vec<f64>, period: f64) {
        let home = lines(0.0, period);
        assert!(home.len() >= 8, "{home:?}");
        for k in [-2.0, -1.0, 1.0] {
            let moved = lines(k * period, (k + 1.0) * period);
            assert_eq!(moved.len(), home.len(), "period {k}");
            for (m, h) in moved.iter().zip(&home) {
                assert!((m - h - k * period).abs() < 1e-9);
            }
        }
        // Straddling the domain start: increasing, both sides covered.
        let mid = lines(-0.5 * period, 0.5 * period);
        assert!(mid.windows(2).all(|w| w[0] < w[1]), "{mid:?}");
        assert!(mid.iter().any(|&t| t < 0.0) && mid.iter().any(|&t| t > 0.0));
        assert!(mid.iter().any(|&t| t.abs() < 1e-9), "{mid:?}");
    }

    #[test]
    fn nurbs_grid_follows_the_period() {
        let (ring, w, knots) = circle(|x, y| DVec3::new(x, y, 0.0));
        let pts: Vec<DVec3> = ring.iter().flat_map(|&p| [p, p + DVec3::Z * 5.0]).collect();
        let ws: Vec<f64> = w.iter().flat_map(|&w| [w, w]).collect();
        let s = NurbsSurface::new(2, 1, 9, 2, &pts, Some(&ws), knots, vec![0., 0., 1., 1.]).unwrap();
        let surf = Surface::Nurbs(Box::new(NurbsSurf::new(s)));
        assert_eq!(surf.period_u(), Some(4.0));
        check_shifted(
            |lo, hi| {
                let b = UvBox { min: DVec2::new(lo, 0.0), max: DVec2::new(hi, 1.0) };
                surf.grid(&b, 0.01, 0.35).0
            },
            4.0,
        );
    }

    /// Half of a coil in 100 tiny spans, the other half in a single one: going
    /// over the line budget must not leave the long span bare.
    #[test]
    fn nurbs_grid_over_budget_keeps_long_spans() {
        let spans = 100;
        let p = 11;
        let mut kv = vec![0.0; p + 1];
        kv.extend((1..=spans).map(|i| 0.5 * i as f64 / spans as f64));
        kv.extend(vec![1.0; p + 1]);
        let nv = kv.len() - p - 1;
        // Control points at the Greville abscissae follow the coil.
        let at = |j: usize| {
            let t = kv[j + 1..=j + p].iter().sum::<f64>() / p as f64;
            let (s, c) = (t * 4.0 * TAU).sin_cos();
            DVec3::new(30.0 * c, 30.0 * s, 40.0 * t)
        };
        let pts: Vec<DVec3> = [0.0, 1.0].iter().flat_map(|&z| (0..nv).map(move |j| at(j) + DVec3::Z * z)).collect();
        let s = NurbsSurface::new(1, p, 2, nv, &pts, None, vec![0., 0., 1., 1.], kv.clone()).unwrap();
        let b = UvBox { min: DVec2::ZERO, max: DVec2::ONE };
        let (_, vs) = nurbs_grid(&NurbsSurf::new(s), &b, 0.001, 0.35);
        assert!(vs.len() <= MAX_GRID_LINES, "{}", vs.len());
        let long = vs.iter().filter(|&&v| v > 0.5).count();
        assert!(long >= 20, "{long} of {} lines in the long span", vs.len());
    }

    #[test]
    fn revolution_grid_follows_the_profile_period() {
        let (pts, w, knots) = circle(|x, y| DVec3::new(5.0 + x, 0.0, y));
        let profile = Curve::Nurbs(NurbsCurve::new(2, &pts, Some(&w), knots).unwrap());
        let axis = Frame::new(DVec3::ZERO, DVec3::Z, Some(DVec3::X));
        let surf = Surface::Revolution(Box::new(Revolution::new(profile, axis)));
        assert_eq!(surf.period_v(), Some(4.0));
        check_shifted(
            |lo, hi| {
                let b = UvBox { min: DVec2::new(0.0, lo), max: DVec2::new(1.0, hi) };
                surf.grid(&b, 0.01, 0.35).1
            },
            4.0,
        );
    }
}
