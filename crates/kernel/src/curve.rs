//! 3D curves used as edge geometry, with point inversion and adaptive sampling.

use crate::nurbs::NurbsCurve;
use glam::DVec3;
use std::f64::consts::{PI, TAU};

/// Orthonormal right-handed placement.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub o: DVec3,
    pub x: DVec3,
    pub y: DVec3,
    pub z: DVec3,
}

impl Frame {
    pub const WORLD: Frame = Frame {
        o: DVec3::ZERO,
        x: DVec3::X,
        y: DVec3::Y,
        z: DVec3::Z,
    };

    /// Build from origin, axis (z) and a reference direction (x hint).
    pub fn new(o: DVec3, z: DVec3, x_hint: Option<DVec3>) -> Frame {
        let z = z.try_normalize().unwrap_or(DVec3::Z);
        let mut x = x_hint
            .map(|h| h - z * h.dot(z))
            .and_then(|h| h.try_normalize());
        if x.is_none() {
            x = Some(z.any_orthonormal_vector());
        }
        let x = x.unwrap();
        let y = z.cross(x);
        Frame { o, x, y, z }
    }

    #[inline]
    pub fn local(&self, p: DVec3) -> DVec3 {
        let q = p - self.o;
        DVec3::new(q.dot(self.x), q.dot(self.y), q.dot(self.z))
    }
}

#[derive(Clone, Debug)]
pub enum Curve {
    /// `o + t d`, `d` unit length.
    Line {
        o: DVec3,
        d: DVec3,
    },
    /// `o + r (cos t x + sin t y)`
    Circle {
        f: Frame,
        r: f64,
    },
    /// `o + a cos t x + b sin t y`
    Ellipse {
        f: Frame,
        a: f64,
        b: f64,
    },
    Nurbs(NurbsCurve),
    /// Parameter is the (fractional) segment index.
    Polyline(Vec<DVec3>),
}

/// Angular step that keeps chord deviation under `tol` on radius `r`.
#[inline]
pub fn angle_step(r: f64, tol: f64, max_angle: f64) -> f64 {
    let r = r.abs();
    if r <= tol {
        return max_angle;
    }
    let c = (1.0 - tol / r).clamp(-1.0, 1.0);
    (2.0 * c.acos()).min(max_angle).max(1e-3)
}

impl Curve {
    pub fn eval(&self, t: f64) -> DVec3 {
        match self {
            Curve::Line { o, d } => *o + *d * t,
            Curve::Circle { f, r } => f.o + (f.x * t.cos() + f.y * t.sin()) * *r,
            Curve::Ellipse { f, a, b } => f.o + f.x * (*a * t.cos()) + f.y * (*b * t.sin()),
            Curve::Nurbs(n) => n.eval(t),
            Curve::Polyline(p) => {
                if p.len() == 1 {
                    return p[0];
                }
                let t = t.clamp(0.0, (p.len() - 1) as f64);
                let i = (t.floor() as usize).min(p.len() - 2);
                p[i].lerp(p[i + 1], t - i as f64)
            }
        }
    }

    pub fn eval_d1(&self, t: f64) -> (DVec3, DVec3) {
        match self {
            Curve::Line { o, d } => (*o + *d * t, *d),
            Curve::Circle { f, r } => {
                let (s, c) = t.sin_cos();
                (f.o + (f.x * c + f.y * s) * *r, (f.y * c - f.x * s) * *r)
            }
            Curve::Ellipse { f, a, b } => {
                let (s, c) = t.sin_cos();
                (
                    f.o + f.x * (*a * c) + f.y * (*b * s),
                    f.y * (*b * c) - f.x * (*a * s),
                )
            }
            Curve::Nurbs(n) => n.eval_d1(t),
            Curve::Polyline(p) => {
                if p.len() < 2 {
                    return (p[0], DVec3::ZERO);
                }
                let t = t.clamp(0.0, (p.len() - 1) as f64);
                let i = (t.floor() as usize).min(p.len() - 2);
                (p[i].lerp(p[i + 1], t - i as f64), p[i + 1] - p[i])
            }
        }
    }

    /// Period of the parameterization for closed analytic curves.
    pub fn period(&self) -> Option<f64> {
        match self {
            Curve::Circle { .. } | Curve::Ellipse { .. } => Some(TAU),
            _ => None,
        }
    }

    pub fn domain(&self) -> (f64, f64) {
        match self {
            Curve::Line { .. } => (-1e300, 1e300),
            Curve::Circle { .. } | Curve::Ellipse { .. } => (0.0, TAU),
            Curve::Nurbs(n) => n.domain(),
            Curve::Polyline(p) => (0.0, (p.len().max(1) - 1) as f64),
        }
    }

    /// True when the curve's start and end coincide (closed NURBS / polyline).
    pub fn is_closed(&self, tol: f64) -> bool {
        match self {
            Curve::Circle { .. } | Curve::Ellipse { .. } => true,
            Curve::Line { .. } => false,
            Curve::Nurbs(_) | Curve::Polyline(_) => {
                let (a, b) = self.domain();
                self.eval(a).distance(self.eval(b)) <= tol
            }
        }
    }

    /// Parameter of the point on the curve closest to `p`.
    pub fn param_of(&self, p: DVec3) -> f64 {
        match self {
            Curve::Line { o, d } => (p - *o).dot(*d),
            Curve::Circle { f, .. } => {
                let q = f.local(p);
                let t = q.y.atan2(q.x);
                if t < 0.0 { t + TAU } else { t }
            }
            Curve::Ellipse { f, a, b } => {
                let q = f.local(p);
                let mut t = (q.y / b).atan2(q.x / a);
                if t < 0.0 {
                    t += TAU;
                }
                // Refine: the scaled angle is only exact for points on the ellipse.
                self.newton(p, t, (0.0, TAU), true)
            }
            Curve::Nurbs(n) => {
                let (a, b) = n.domain();
                // Coarse search over spans, then Newton.
                let bps = n.breakpoints();
                let sub = (n.degree * 2).max(4);
                let mut best = (f64::MAX, a);
                for w in bps.windows(2) {
                    for k in 0..=sub {
                        let t = w[0] + (w[1] - w[0]) * k as f64 / sub as f64;
                        let d = n.eval(t).distance_squared(p);
                        if d < best.0 {
                            best = (d, t);
                        }
                    }
                }
                self.newton(p, best.1, (a, b), false)
            }
            Curve::Polyline(pts) => {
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
        }
    }

    fn newton(&self, p: DVec3, mut t: f64, (a, b): (f64, f64), periodic: bool) -> f64 {
        for _ in 0..12 {
            let (c, d) = self.eval_d1(t);
            let dd = d.length_squared();
            if dd < 1e-30 {
                break;
            }
            let step = (p - c).dot(d) / dd;
            t += step;
            if periodic {
                t = t.rem_euclid(b - a) + a;
            } else {
                t = t.clamp(a, b);
            }
            if step.abs() < 1e-12 * (1.0 + t.abs()) {
                break;
            }
        }
        t
    }

    /// Sample parameters from `t0` to `t1` (either order) honoring the
    /// chord tolerance and maximum turning angle. Includes both ends.
    pub fn sample_params(&self, t0: f64, t1: f64, tol: f64, max_angle: f64) -> Vec<f64> {
        match self {
            Curve::Line { .. } => vec![t0, t1],
            Curve::Circle { r, .. } => {
                let step = angle_step(*r, tol, max_angle);
                uniform(t0, t1, ((t1 - t0).abs() / step).ceil().max(1.0) as usize)
            }
            Curve::Ellipse { a, b, .. } => {
                // Curvature radius is smallest at the major vertex: b^2/a.
                let rmin = (a * a).min(b * b) / a.max(*b);
                let rmax = a.max(*b);
                let step = angle_step(rmax, tol, max_angle)
                    .min(angle_step(rmin, tol, max_angle) * rmax / rmin.max(1e-12));
                uniform(
                    t0,
                    t1,
                    ((t1 - t0).abs() / step).ceil().clamp(1.0, 4096.0) as usize,
                )
            }
            Curve::Nurbs(n) => sample_nurbs(n, t0, t1, tol, max_angle),
            Curve::Polyline(pts) => {
                let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
                let mut out = vec![lo];
                let mut i = lo.floor() + 1.0;
                while i < hi - 1e-9 {
                    out.push(i);
                    i += 1.0;
                }
                out.push(hi);
                let _ = pts;
                if t0 > t1 {
                    out.reverse();
                }
                out
            }
        }
    }
}

fn uniform(t0: f64, t1: f64, n: usize) -> Vec<f64> {
    (0..=n)
        .map(|i| t0 + (t1 - t0) * i as f64 / n as f64)
        .collect()
}

fn sample_nurbs(n: &NurbsCurve, t0: f64, t1: f64, tol: f64, max_angle: f64) -> Vec<f64> {
    let (lo, hi) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
    if hi - lo <= 0.0 {
        return vec![t0, t1];
    }
    // Seeds: span boundaries inside [lo, hi], each span split into `degree` pieces.
    let mut seeds = vec![lo];
    let sub = n.degree.max(1);
    let bps = n.breakpoints();
    let push_span = |a: f64, b: f64, seeds: &mut Vec<f64>| {
        for k in 1..=sub {
            seeds.push(a + (b - a) * k as f64 / sub as f64);
        }
    };
    let mut cur = lo;
    for &bp in &bps {
        if bp > cur + 1e-12 && bp < hi - 1e-12 {
            push_span(cur, bp, &mut seeds);
            cur = bp;
        }
    }
    push_span(cur, hi, &mut seeds);

    let cos_max = max_angle.cos();
    let mut out = Vec::with_capacity(seeds.len() * 2);
    out.push(lo);
    for w in seeds.windows(2) {
        refine(
            n,
            w[0],
            w[1],
            n.eval_d1(w[0]),
            n.eval_d1(w[1]),
            tol,
            cos_max,
            0,
            &mut out,
        );
    }
    if t0 > t1 {
        out.reverse();
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn refine(
    n: &NurbsCurve,
    a: f64,
    b: f64,
    (pa, da): (DVec3, DVec3),
    (pb, db): (DVec3, DVec3),
    tol: f64,
    cos_max: f64,
    depth: u32,
    out: &mut Vec<f64>,
) {
    let m = 0.5 * (a + b);
    let (pm, dm) = n.eval_d1(m);
    let dev = (pm - 0.5 * (pa + pb)).length();
    let ang_ok = match (da.try_normalize(), db.try_normalize()) {
        (Some(x), Some(y)) => x.dot(y) >= cos_max,
        _ => true,
    };
    if depth < 14 && (dev > tol || !ang_ok) && (b - a) > 1e-12 {
        refine(n, a, m, (pa, da), (pm, dm), tol, cos_max, depth + 1, out);
        refine(n, m, b, (pm, dm), (pb, db), tol, cos_max, depth + 1, out);
    } else {
        out.push(b);
    }
}

/// Points along `curve` from `p0` to `p1`. `forward` tells whether the
/// curve's parameter direction runs from `p0` to `p1`; `closed` means the
/// edge starts and ends on the same vertex and covers the whole curve.
/// The returned polyline starts exactly at `p0` and ends exactly at `p1`.
pub fn discretize(
    curve: &Curve,
    p0: DVec3,
    p1: DVec3,
    forward: bool,
    closed: bool,
    tol: f64,
    max_angle: f64,
) -> Vec<DVec3> {
    let mut params: Vec<f64> = match curve {
        Curve::Line { .. } => return vec![p0, p1],
        Curve::Circle { .. } | Curve::Ellipse { .. } => {
            let t0 = curve.param_of(p0);
            let mut t1 = curve.param_of(p1);
            if closed {
                t1 = if forward { t0 + TAU } else { t0 - TAU };
            } else if forward {
                while t1 <= t0 + 1e-12 {
                    t1 += TAU;
                }
                while t1 > t0 + TAU {
                    t1 -= TAU;
                }
            } else {
                while t1 >= t0 - 1e-12 {
                    t1 -= TAU;
                }
                while t1 < t0 - TAU {
                    t1 += TAU;
                }
            }
            curve.sample_params(t0, t1, tol, max_angle)
        }
        Curve::Nurbs(n) => {
            let (a, b) = n.domain();
            let curve_closed = curve.is_closed(tol.max(1e-9));
            if closed {
                if forward {
                    curve.sample_params(a, b, tol, max_angle)
                } else {
                    curve.sample_params(b, a, tol, max_angle)
                }
            } else {
                let t0 = curve.param_of(p0);
                let t1 = curve.param_of(p1);
                let wraps = curve_closed && ((forward && t1 < t0) || (!forward && t1 > t0));
                if wraps {
                    // Goes through the curve's seam.
                    let (mut first, second) = if forward {
                        (
                            curve.sample_params(t0, b, tol, max_angle),
                            curve.sample_params(a, t1, tol, max_angle),
                        )
                    } else {
                        (
                            curve.sample_params(t0, a, tol, max_angle),
                            curve.sample_params(b, t1, tol, max_angle),
                        )
                    };
                    first.pop();
                    first.extend(second);
                    first
                } else {
                    curve.sample_params(t0, t1, tol, max_angle)
                }
            }
        }
        Curve::Polyline(pts) => {
            if closed {
                let mut v = pts.clone();
                if !forward {
                    v.reverse();
                }
                if let Some(f) = v.first_mut() {
                    *f = p0;
                }
                if let Some(l) = v.last_mut() {
                    *l = p1;
                }
                return v;
            }
            let t0 = curve.param_of(p0);
            let t1 = curve.param_of(p1);
            curve.sample_params(t0, t1, tol, max_angle)
        }
    };
    if params.len() < 2 {
        params = vec![0.0, 0.0];
    }
    let mut out = Vec::with_capacity(params.len());
    out.push(p0);
    for &t in &params[1..params.len() - 1] {
        out.push(curve.eval(t));
    }
    out.push(p1);
    out
}

/// Wrap an angle into `[0, 2π)`.
#[inline]
pub fn wrap_angle(a: f64) -> f64 {
    let r = a.rem_euclid(TAU);
    if r >= TAU { 0.0 } else { r }
}

#[allow(dead_code)]
const _PI: f64 = PI;
