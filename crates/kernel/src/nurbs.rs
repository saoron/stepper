//! Non-uniform rational B-spline curves and surfaces.
//!
//! Control points are stored homogeneously (`xyz * w, w`) so rational and
//! polynomial splines share one evaluation path. Basis functions follow
//! Piegl & Tiller (The NURBS Book, A2.1/A2.2) and stay on the stack.

use glam::{DVec3, DVec4};

/// Highest degree we evaluate. STEP allows more, real files stay well below.
pub const MAX_DEGREE: usize = 25;
const MAXN: usize = MAX_DEGREE + 1;
/// Scratch size for the degrees real files use (up to 7). Evaluation is
/// monomorphised for it so the basis arrays stay tiny: zero-filling
/// `MAXN`-sized arrays cost more than the arithmetic for a cubic.
const SMALL: usize = 8;

/// Find the knot span index `i` with `knots[i] <= t < knots[i+1]`,
/// clamped to the valid range `[p, n-1]` where `n` is the control count.
#[inline]
fn find_span(knots: &[f64], p: usize, n: usize, t: f64) -> usize {
    if t >= knots[n] {
        // Last non-degenerate span.
        let mut i = n - 1;
        while i > p && knots[i] >= knots[i + 1] {
            i -= 1;
        }
        return i;
    }
    if t <= knots[p] {
        let mut i = p;
        while i < n - 1 && knots[i + 1] <= knots[i] {
            i += 1;
        }
        return i;
    }
    // Binary search in [p, n).
    let (mut lo, mut hi) = (p, n);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if t < knots[mid] {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    lo
}

/// Basis values `n[0..=p]` and first derivatives `d[0..=p]` on span `i`.
#[inline]
fn basis_d1<const N: usize>(
    knots: &[f64],
    i: usize,
    p: usize,
    t: f64,
    n: &mut [f64; N],
    d: &mut [f64; N],
) {
    let mut left = [0.0f64; N];
    let mut right = [0.0f64; N];
    let mut lower = [0.0f64; N]; // degree p-1 values
    n[0] = 1.0;
    for j in 1..=p {
        if j == p {
            lower[..p].copy_from_slice(&n[..p]);
        }
        left[j] = t - knots[i + 1 - j];
        right[j] = knots[i + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            let den = right[r + 1] + left[j - r];
            let temp = if den != 0.0 { n[r] / den } else { 0.0 };
            n[r] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        n[j] = saved;
    }
    if p == 0 {
        d[0] = 0.0;
        return;
    }
    // N'_{i-p+k,p} = p * ( N_{i-p+k,p-1}/(U[i+k]-U[i-p+k]) - N_{i-p+k+1,p-1}/(U[i+k+1]-U[i-p+k+1]) )
    // with lower[j] = N_{i-p+1+j, p-1}.
    let pf = p as f64;
    for k in 0..=p {
        let mut v = 0.0;
        if k >= 1 {
            let den = knots[i + k] - knots[i + k - p];
            if den != 0.0 {
                v += lower[k - 1] / den;
            }
        }
        if k < p {
            let den = knots[i + k + 1] - knots[i + k + 1 - p];
            if den != 0.0 {
                v -= lower[k] / den;
            }
        }
        d[k] = pf * v;
    }
}

#[inline]
fn basis<const N: usize>(knots: &[f64], i: usize, p: usize, t: f64, n: &mut [f64; N]) {
    let mut left = [0.0f64; N];
    let mut right = [0.0f64; N];
    n[0] = 1.0;
    for j in 1..=p {
        left[j] = t - knots[i + 1 - j];
        right[j] = knots[i + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            let den = right[r + 1] + left[j - r];
            let temp = if den != 0.0 { n[r] / den } else { 0.0 };
            n[r] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        n[j] = saved;
    }
}

/// Expand (knot, multiplicity) pairs into a full knot vector.
pub fn expand_knots(knots: &[f64], mults: &[u32]) -> Vec<f64> {
    let mut out = Vec::with_capacity(mults.iter().map(|&m| m as usize).sum());
    for (k, &m) in knots.iter().zip(mults) {
        for _ in 0..m {
            out.push(*k);
        }
    }
    out
}

/// Repair a knot vector whose length does not match `ncp + p + 1`, which
/// happens with sloppy exporters. Returns `None` if hopeless.
fn fix_knots(mut knots: Vec<f64>, p: usize, ncp: usize) -> Option<Vec<f64>> {
    let want = ncp + p + 1;
    if knots.len() == want {
        return Some(knots);
    }
    if knots.len() + 2 == want && !knots.is_empty() {
        // Common: end knots given with multiplicity p instead of p+1.
        let (a, b) = (knots[0], *knots.last().unwrap());
        knots.insert(0, a);
        knots.push(b);
        return Some(knots);
    }
    if knots.len() > want {
        let extra = knots.len() - want;
        if extra % 2 == 0 {
            let h = extra / 2;
            return Some(knots[h..knots.len() - h].to_vec());
        }
    }
    None
}

#[derive(Clone, Debug)]
pub struct NurbsCurve {
    pub degree: usize,
    pub knots: Vec<f64>,
    /// Homogeneous control points: (x*w, y*w, z*w, w).
    pub ctrl: Vec<DVec4>,
}

impl NurbsCurve {
    /// Build from Cartesian control points, optional weights and a full knot vector.
    pub fn new(
        degree: usize,
        pts: &[DVec3],
        weights: Option<&[f64]>,
        knots: Vec<f64>,
    ) -> Option<Self> {
        if degree == 0 || degree > MAX_DEGREE || pts.len() < degree + 1 {
            return None;
        }
        let knots = fix_knots(knots, degree, pts.len())?;
        let ctrl = pts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let w = weights.and_then(|w| w.get(i).copied()).unwrap_or(1.0);
                DVec4::new(p.x * w, p.y * w, p.z * w, w)
            })
            .collect();
        Some(Self {
            degree,
            knots,
            ctrl,
        })
    }

    #[inline]
    pub fn domain(&self) -> (f64, f64) {
        (self.knots[self.degree], self.knots[self.ctrl.len()])
    }

    pub fn eval(&self, t: f64) -> DVec3 {
        if self.degree < SMALL {
            self.eval_n::<SMALL>(t)
        } else {
            self.eval_n::<MAXN>(t)
        }
    }

    /// Point and first derivative.
    pub fn eval_d1(&self, t: f64) -> (DVec3, DVec3) {
        if self.degree < SMALL {
            self.eval_d1_n::<SMALL>(t)
        } else {
            self.eval_d1_n::<MAXN>(t)
        }
    }

    #[inline(always)]
    fn eval_n<const N: usize>(&self, t: f64) -> DVec3 {
        let p = self.degree;
        let n = self.ctrl.len();
        let span = find_span(&self.knots, p, n, t);
        let mut b = [0.0; N];
        basis(&self.knots, span, p, t, &mut b);
        let mut acc = DVec4::ZERO;
        for k in 0..=p {
            acc += self.ctrl[span - p + k] * b[k];
        }
        acc.truncate() / acc.w
    }

    #[inline(always)]
    fn eval_d1_n<const N: usize>(&self, t: f64) -> (DVec3, DVec3) {
        let p = self.degree;
        let n = self.ctrl.len();
        let span = find_span(&self.knots, p, n, t);
        let mut b = [0.0; N];
        let mut db = [0.0; N];
        basis_d1(&self.knots, span, p, t, &mut b, &mut db);
        let mut a = DVec4::ZERO;
        let mut da = DVec4::ZERO;
        for k in 0..=p {
            let c = self.ctrl[span - p + k];
            a += c * b[k];
            da += c * db[k];
        }
        let pt = a.truncate() / a.w;
        let d = (da.truncate() - pt * da.w) / a.w;
        (pt, d)
    }

    /// Distinct interior knot values within the domain (span boundaries).
    pub fn breakpoints(&self) -> Vec<f64> {
        let (a, b) = self.domain();
        let mut out = vec![a];
        for &k in &self.knots[self.degree..=self.ctrl.len()] {
            if k > *out.last().unwrap() + 1e-12 && k < b {
                out.push(k);
            }
        }
        out.push(b);
        out
    }
}

#[derive(Clone, Debug)]
pub struct NurbsSurface {
    pub degree_u: usize,
    pub degree_v: usize,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    pub nu: usize,
    pub nv: usize,
    /// Row-major homogeneous control net: `ctrl[i * nv + j]`, `i` along u.
    pub ctrl: Vec<DVec4>,
}

impl NurbsSurface {
    pub fn new(
        degree_u: usize,
        degree_v: usize,
        nu: usize,
        nv: usize,
        pts: &[DVec3],
        weights: Option<&[f64]>,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
    ) -> Option<Self> {
        if degree_u == 0 || degree_v == 0 || degree_u > MAX_DEGREE || degree_v > MAX_DEGREE {
            return None;
        }
        if nu < degree_u + 1 || nv < degree_v + 1 || pts.len() != nu * nv {
            return None;
        }
        let knots_u = fix_knots(knots_u, degree_u, nu)?;
        let knots_v = fix_knots(knots_v, degree_v, nv)?;
        let ctrl = pts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let w = weights.and_then(|w| w.get(i).copied()).unwrap_or(1.0);
                DVec4::new(p.x * w, p.y * w, p.z * w, w)
            })
            .collect();
        Some(Self {
            degree_u,
            degree_v,
            knots_u,
            knots_v,
            nu,
            nv,
            ctrl,
        })
    }

    #[inline]
    pub fn domain(&self) -> ((f64, f64), (f64, f64)) {
        (
            (self.knots_u[self.degree_u], self.knots_u[self.nu]),
            (self.knots_v[self.degree_v], self.knots_v[self.nv]),
        )
    }

    pub fn eval(&self, u: f64, v: f64) -> DVec3 {
        if self.degree_u < SMALL && self.degree_v < SMALL {
            self.eval_n::<SMALL>(u, v)
        } else {
            self.eval_n::<MAXN>(u, v)
        }
    }

    /// Point and first partial derivatives.
    pub fn eval_d1(&self, u: f64, v: f64) -> (DVec3, DVec3, DVec3) {
        if self.degree_u < SMALL && self.degree_v < SMALL {
            self.eval_d1_n::<SMALL>(u, v)
        } else {
            self.eval_d1_n::<MAXN>(u, v)
        }
    }

    #[inline(always)]
    fn eval_n<const N: usize>(&self, u: f64, v: f64) -> DVec3 {
        let (pu, pv) = (self.degree_u, self.degree_v);
        let su = find_span(&self.knots_u, pu, self.nu, u);
        let sv = find_span(&self.knots_v, pv, self.nv, v);
        let mut bu = [0.0; N];
        let mut bv = [0.0; N];
        basis(&self.knots_u, su, pu, u, &mut bu);
        basis(&self.knots_v, sv, pv, v, &mut bv);
        let mut acc = DVec4::ZERO;
        for a in 0..=pu {
            let row = (su - pu + a) * self.nv + (sv - pv);
            let mut r = DVec4::ZERO;
            for b in 0..=pv {
                r += self.ctrl[row + b] * bv[b];
            }
            acc += r * bu[a];
        }
        acc.truncate() / acc.w
    }

    #[inline(always)]
    fn eval_d1_n<const N: usize>(&self, u: f64, v: f64) -> (DVec3, DVec3, DVec3) {
        let (pu, pv) = (self.degree_u, self.degree_v);
        let su = find_span(&self.knots_u, pu, self.nu, u);
        let sv = find_span(&self.knots_v, pv, self.nv, v);
        let mut bu = [0.0; N];
        let mut dbu = [0.0; N];
        let mut bv = [0.0; N];
        let mut dbv = [0.0; N];
        basis_d1(&self.knots_u, su, pu, u, &mut bu, &mut dbu);
        basis_d1(&self.knots_v, sv, pv, v, &mut bv, &mut dbv);
        let mut a = DVec4::ZERO;
        let mut au = DVec4::ZERO;
        let mut av = DVec4::ZERO;
        for i in 0..=pu {
            let row = (su - pu + i) * self.nv + (sv - pv);
            let mut r = DVec4::ZERO;
            let mut rd = DVec4::ZERO;
            for j in 0..=pv {
                let c = self.ctrl[row + j];
                r += c * bv[j];
                rd += c * dbv[j];
            }
            a += r * bu[i];
            au += r * dbu[i];
            av += rd * bu[i];
        }
        let p = a.truncate() / a.w;
        let du = (au.truncate() - p * au.w) / a.w;
        let dv = (av.truncate() - p * av.w) / a.w;
        (p, du, dv)
    }

    /// Distinct knot values of the u (or v) domain.
    pub fn breakpoints(&self, dir_u: bool) -> Vec<f64> {
        let (knots, p, n) = if dir_u {
            (&self.knots_u, self.degree_u, self.nu)
        } else {
            (&self.knots_v, self.degree_v, self.nv)
        };
        let (a, b) = (knots[p], knots[n]);
        let mut out = vec![a];
        for &k in &knots[p..=n] {
            if k > *out.last().unwrap() + 1e-12 && k < b {
                out.push(k);
            }
        }
        out.push(b);
        out
    }

    /// Cartesian control point.
    #[inline]
    pub fn cp(&self, i: usize, j: usize) -> DVec3 {
        let c = self.ctrl[i * self.nv + j];
        c.truncate() / c.w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_circle_rational() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let c = NurbsCurve::new(
            2,
            &[
                DVec3::new(1.0, 0.0, 0.0),
                DVec3::new(1.0, 1.0, 0.0),
                DVec3::new(0.0, 1.0, 0.0),
            ],
            Some(&[1.0, w, 1.0]),
            vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        )
        .unwrap();
        for i in 0..=10 {
            let t = i as f64 / 10.0;
            let p = c.eval(t);
            assert!((p.length() - 1.0).abs() < 1e-12);
            let (p2, d) = c.eval_d1(t);
            assert!((p - p2).length() < 1e-12);
            // Tangent perpendicular to radius.
            assert!(p.dot(d).abs() < 1e-9);
        }
    }

    #[test]
    fn derivative_matches_finite_difference() {
        let s = NurbsSurface::new(
            2,
            3,
            3,
            4,
            &(0..12)
                .map(|k| DVec3::new((k / 4) as f64, (k % 4) as f64, ((k * 7) % 5) as f64 * 0.3))
                .collect::<Vec<_>>(),
            Some(&[1.0, 0.8, 1.2, 1.0, 0.9, 1.0, 1.1, 1.0, 1.0, 0.7, 1.0, 1.3]),
            vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            vec![0.0, 0.0, 0.0, 0.0, 2.0, 2.0, 2.0, 2.0],
        )
        .unwrap();
        let (u, v, h) = (0.37, 1.21, 1e-6);
        let (_, du, dv) = s.eval_d1(u, v);
        let fu = (s.eval(u + h, v) - s.eval(u - h, v)) / (2.0 * h);
        let fv = (s.eval(u, v + h) - s.eval(u, v - h)) / (2.0 * h);
        assert!((du - fu).length() < 1e-6, "{du} vs {fu}");
        assert!((dv - fv).length() < 1e-6, "{dv} vs {fv}");
    }
}
