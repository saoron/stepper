//! HATCH: boundary paths, solid fills and pattern lines.

use crate::doc::{Boundary, Edge, Hatch, PatternLine};
use crate::reader::Pair;
use glam::DVec2;

struct Cur<'p, 'a> {
    p: &'p [Pair<'a>],
    i: usize,
}

impl<'p, 'a> Cur<'p, 'a> {
    fn code(&self) -> Option<i32> {
        self.p.get(self.i).map(|p| p.code)
    }
    fn take(&mut self, code: i32) -> Option<&'p Pair<'a>> {
        let p = self.p.get(self.i)?;
        (p.code == code).then(|| {
            self.i += 1;
            p
        })
    }
    fn f(&mut self, code: i32) -> f64 {
        self.take(code).map_or(0.0, |p| p.f())
    }
    fn n(&mut self, code: i32) -> i64 {
        self.take(code).map_or(0, |p| p.i())
    }
    fn xy(&mut self, x: i32) -> DVec2 {
        DVec2::new(self.f(x), self.f(x + 10))
    }
}

pub fn parse(pairs: &[Pair]) -> Hatch {
    let mut h = Hatch::default();
    let mut c = Cur { p: pairs, i: 0 };
    while let Some(code) = c.code() {
        match code {
            30 => h.elevation = c.f(30),
            70 => h.solid = c.n(70) & 1 != 0,
            91 => {
                let n = c.n(91).clamp(0, 100_000);
                for _ in 0..n {
                    // Skip to the next path's flags.
                    while c.code().is_some_and(|k| k != 92) {
                        c.i += 1;
                    }
                    if c.code().is_none() {
                        break;
                    }
                    h.paths.push(path(&mut c));
                }
            }
            78 => {
                let n = c.n(78).clamp(0, 1000);
                for _ in 0..n {
                    while c.code().is_some_and(|k| k != 53) {
                        c.i += 1;
                    }
                    if c.code().is_none() {
                        break;
                    }
                    let angle = c.f(53).to_radians();
                    let base = DVec2::new(c.f(43), c.f(44));
                    let offset = DVec2::new(c.f(45), c.f(46));
                    let mut l = PatternLine {
                        angle,
                        base,
                        offset,
                        dashes: Vec::new(),
                    };
                    let k = c.n(79).clamp(0, 1000);
                    for _ in 0..k {
                        if let Some(p) = c.take(49) {
                            l.dashes.push(p.f());
                        }
                    }
                    h.pattern.push(l);
                }
            }
            // Gradient fills read as solid.
            450 => {
                if c.n(450) != 0 {
                    h.solid = true;
                }
            }
            _ => c.i += 1,
        }
    }
    h
}

fn path(c: &mut Cur) -> Boundary {
    let flags = c.n(92);
    let b = if flags & 2 != 0 {
        let has_bulge = c.n(72) != 0;
        let _closed = c.n(73);
        let n = c.n(93).clamp(0, 10_000_000) as usize;
        let mut pts = Vec::with_capacity(n);
        for _ in 0..n {
            let p = c.xy(10);
            let b = if has_bulge { c.f(42) } else { 0.0 };
            pts.push((p, b));
        }
        Boundary::Poly(pts)
    } else {
        let n = c.n(93).clamp(0, 1_000_000);
        let mut edges = Vec::with_capacity(n as usize);
        for _ in 0..n {
            match c.n(72) {
                1 => edges.push(Edge::Line(c.xy(10), c.xy(11))),
                2 => {
                    let cen = c.xy(10);
                    let r = c.f(40);
                    let (a0, a1) = (c.f(50).to_radians(), c.f(51).to_radians());
                    let ccw = c.n(73) != 0;
                    edges.push(Edge::Arc {
                        c: cen,
                        r,
                        a0,
                        a1,
                        ccw,
                    });
                }
                3 => {
                    let cen = c.xy(10);
                    let major = c.xy(11);
                    let ratio = c.f(40);
                    let (a0, a1) = (c.f(50).to_radians(), c.f(51).to_radians());
                    let ccw = c.n(73) != 0;
                    edges.push(Edge::Ellipse {
                        c: cen,
                        major,
                        ratio,
                        a0,
                        a1,
                        ccw,
                    });
                }
                4 => {
                    let degree = c.n(94).max(1) as usize;
                    let _rational = c.n(73);
                    let _periodic = c.n(74);
                    let nk = c.n(95).clamp(0, 1_000_000) as usize;
                    let nc = c.n(96).clamp(0, 1_000_000) as usize;
                    let mut knots = Vec::with_capacity(nk);
                    for _ in 0..nk {
                        if let Some(p) = c.take(40) {
                            knots.push(p.f());
                        }
                    }
                    let mut ctrl = Vec::with_capacity(nc);
                    let mut weights = Vec::new();
                    for _ in 0..nc {
                        ctrl.push(c.xy(10));
                        if let Some(w) = c.take(42) {
                            weights.push(w.f());
                        }
                    }
                    let mut fit = Vec::new();
                    if c.code() == Some(97) {
                        let nf = c.n(97).clamp(0, 1_000_000);
                        for _ in 0..nf {
                            fit.push(c.xy(11));
                        }
                        c.take(12);
                        c.take(22);
                        c.take(13);
                        c.take(23);
                    }
                    edges.push(Edge::Spline {
                        degree,
                        knots,
                        ctrl,
                        weights,
                        fit,
                    });
                }
                _ => break,
            }
        }
        Boundary::Edges(edges)
    };
    // Source boundary object references.
    let ns = c.n(97).clamp(0, 10_000_000);
    for _ in 0..ns {
        c.take(330);
    }
    b
}

/// Line segments of one pattern family inside the even-odd region of
/// `loops`. `None` when the pattern is too dense to draw line by line.
pub fn pattern_segments(
    loops: &[Vec<DVec2>],
    l: &PatternLine,
    budget: usize,
) -> Option<Vec<(DVec2, DVec2)>> {
    let d = DVec2::new(l.angle.cos(), l.angle.sin());
    let nrm = d.perp();
    let spacing = l.offset.dot(nrm);
    if spacing.abs() < 1e-12 {
        return Some(Vec::new());
    }
    let shift = l.offset.dot(d);
    let (mut nmin, mut nmax) = (f64::MAX, f64::MIN);
    for p in loops.iter().flatten() {
        let v = (*p - l.base).dot(nrm);
        nmin = nmin.min(v);
        nmax = nmax.max(v);
    }
    if nmin > nmax {
        return Some(Vec::new());
    }
    let (k0, k1) = {
        let a = (nmin / spacing).ceil();
        let b = (nmax / spacing).floor();
        (a.min(b) as i64, a.max(b) as i64)
    };
    if (k1 - k0) as usize > budget {
        return None;
    }
    let period: f64 = l.dashes.iter().map(|x| x.abs()).sum();
    let mut out = Vec::new();
    let mut ts: Vec<f64> = Vec::new();
    for k in k0..=k1 {
        let o = l.base + l.offset * k as f64;
        let level = (o - l.base).dot(nrm);
        ts.clear();
        for lp in loops {
            let n = lp.len();
            for i in 0..n {
                let (a, b) = (lp[i], lp[(i + 1) % n]);
                let (da, db) = (
                    (a - l.base).dot(nrm) - level,
                    (b - l.base).dot(nrm) - level,
                );
                if (da > 0.0) != (db > 0.0) {
                    let p = a + (b - a) * (da / (da - db));
                    ts.push((p - o).dot(d));
                }
            }
        }
        ts.sort_by(|a, b| a.total_cmp(b));
        for &[t0, t1] in ts.as_chunks::<2>().0 {
            if period <= 1e-12 || l.dashes.is_empty() {
                out.push((o + d * t0, o + d * t1));
                continue;
            }
            // Dash phase starts at the line origin; successive lines shift.
            let phase0 = shift * k as f64;
            let rel = t0 - phase0;
            let mut t = phase0 + (rel / period).floor() * period;
            let dots = period * 0.02;
            'dash: loop {
                for &len in &l.dashes {
                    let (a, b) = (t, t + len.abs());
                    t = b;
                    if a >= t1 {
                        break 'dash;
                    }
                    if len < 0.0 {
                        continue;
                    }
                    let (a, b) = if len == 0.0 { (a, a + dots) } else { (a, b) };
                    let (a, b) = (a.max(t0), b.min(t1));
                    if b > a {
                        out.push((o + d * a, o + d * b));
                    }
                    if out.len() > budget * 64 {
                        return None;
                    }
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hatch_lines_clip_to_square() {
        let sq = vec![vec![
            DVec2::new(0.0, 0.0),
            DVec2::new(10.0, 0.0),
            DVec2::new(10.0, 10.0),
            DVec2::new(0.0, 10.0),
        ]];
        let l = PatternLine {
            angle: 0.0,
            base: DVec2::ZERO,
            offset: DVec2::new(0.0, 1.0),
            dashes: vec![],
        };
        let segs = pattern_segments(&sq, &l, 1000).unwrap();
        // y = 1..9 strictly inside; y = 0 and 10 lie on the boundary.
        assert!(segs.len() >= 9 && segs.len() <= 11, "{}", segs.len());
        for (a, b) in &segs {
            assert!((b.x - a.x - 10.0).abs() < 1e-9);
        }
        let dashed = PatternLine {
            dashes: vec![1.0, -1.0],
            ..l
        };
        let segs = pattern_segments(&sq, &dashed, 1000).unwrap();
        let total: f64 = segs.iter().map(|(a, b)| (*b - *a).length()).sum();
        assert!((total / 10.0 - 5.0).abs() < 1.1, "{total}");
    }
}
