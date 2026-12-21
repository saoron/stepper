//! Filling 2D regions bounded by closed loops (hatches, solids, glyphs):
//! constrained Delaunay triangulation, then even-odd classification. Convex
//! loops that do not overlap one another (pads, the common case in board
//! drawings) skip it and are fanned: round pads have every vertex on one
//! circle, which sends each Delaunay predicate into exact arithmetic.

use glam::DVec2;
use rustc_hash::FxHashMap;
use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};

struct V {
    pos: Point2<f64>,
}

impl HasPosition for V {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.pos
    }
}

/// Triangles covering the even-odd interior of `loops` (each implicitly
/// closed). Returns the vertices and index triples.
pub fn fill(loops: &[Vec<DVec2>]) -> (Vec<DVec2>, Vec<[u32; 3]>) {
    let mut pts: Vec<DVec2> = Vec::new();
    let mut ids: FxHashMap<(u64, u64), usize> = FxHashMap::default();
    let mut edges: Vec<[usize; 2]> = Vec::new();
    let mut clean: Vec<Vec<DVec2>> = Vec::new();
    for l in loops {
        let mut ring: Vec<usize> = Vec::with_capacity(l.len());
        for p in l {
            if !p.is_finite() {
                continue;
            }
            let key = (p.x.to_bits(), p.y.to_bits());
            let i = *ids.entry(key).or_insert_with(|| {
                pts.push(*p);
                pts.len() - 1
            });
            if ring.last() != Some(&i) {
                ring.push(i);
            }
        }
        while ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        if ring.len() < 3 {
            continue;
        }
        for k in 0..ring.len() {
            let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
            if a != b {
                edges.push([a, b]);
            }
        }
        clean.push(ring.iter().map(|&i| pts[i]).collect());
    }
    if clean.is_empty() {
        return (Vec::new(), Vec::new());
    }
    if let Some(fast) = fan_all(&clean) {
        return fast;
    }

    let verts: Vec<V> = pts
        .iter()
        .map(|p| V {
            pos: Point2::new(p.x, p.y),
        })
        .collect();
    let mut conflicts = 0usize;
    let Ok(cdt) = ConstrainedDelaunayTriangulation::<V>::try_bulk_load_cdt(verts, edges, |_| {
        conflicts += 1
    }) else {
        return (Vec::new(), Vec::new());
    };

    // Parity flood fill: crossing a boundary edge flips inside / outside.
    let mut state = vec![u8::MAX; cdt.num_all_faces()];
    let mut stack = Vec::new();
    for e in cdt.convex_hull() {
        for f in [e.face(), e.rev().face()] {
            if let Some(inner) = f.as_inner() {
                stack.push((inner.fix(), e.is_constraint_edge() as u8));
            }
        }
    }
    while let Some((fix, par)) = stack.pop() {
        if state[fix.index()] != u8::MAX {
            continue;
        }
        state[fix.index()] = par;
        for e in cdt.face(fix).adjacent_edges() {
            if let Some(nb) = e.rev().face().as_inner()
                && state[nb.fix().index()] == u8::MAX
            {
                stack.push((nb.fix(), par ^ e.is_constraint_edge() as u8));
            }
        }
    }

    // Crossing boundaries break the parity walk; test those by ray casting
    // (bounded, so a pathological hatch cannot stall a load).
    let n_edges: usize = clean.iter().map(|l| l.len()).sum();
    let use_pip = conflicts > 0 && cdt.num_inner_faces() * n_edges < 50_000_000;

    let mut out_pts: Vec<DVec2> = Vec::new();
    let mut remap: FxHashMap<usize, u32> = FxHashMap::default();
    let mut tris = Vec::new();
    for fh in cdt.inner_faces() {
        let inside = if use_pip {
            let c = fh.center();
            inside_even_odd(&clean, DVec2::new(c.x, c.y))
        } else {
            state[fh.fix().index()] == 1
        };
        if !inside {
            continue;
        }
        let mut t = [0u32; 3];
        for (k, vh) in fh.vertices().iter().enumerate() {
            let i = vh.fix().index();
            t[k] = *remap.entry(i).or_insert_with(|| {
                let p = vh.position();
                out_pts.push(DVec2::new(p.x, p.y));
                out_pts.len() as u32 - 1
            });
        }
        tris.push(t);
    }
    (out_pts, tris)
}

/// Fans for loops that are each strictly convex and whose bounding boxes do
/// not touch, so the even-odd interior is just each polygon. `None` if any
/// loop fails, or two might overlap.
fn fan_all(loops: &[Vec<DVec2>]) -> Option<(Vec<DVec2>, Vec<[u32; 3]>)> {
    if !loops.iter().all(|l| convex(l)) {
        return None;
    }
    if loops.len() > 1 {
        let mut boxes: Vec<(DVec2, DVec2)> = loops
            .iter()
            .map(|l| {
                l.iter()
                    .fold((l[0], l[0]), |(lo, hi), &p| (lo.min(p), hi.max(p)))
            })
            .collect();
        boxes.sort_unstable_by(|a, b| a.0.x.total_cmp(&b.0.x));
        // Sweep in x: only boxes that start before this one ends can meet it.
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                if b.0.x > a.1.x {
                    break;
                }
                if b.0.y <= a.1.y && a.0.y <= b.1.y {
                    return None;
                }
            }
        }
    }
    let n: usize = loops.iter().map(|l| l.len()).sum();
    let mut pts = Vec::with_capacity(n);
    let mut tris = Vec::with_capacity(n);
    for l in loops {
        let base = pts.len() as u32;
        pts.extend_from_slice(l);
        for k in 1..l.len() as u32 - 1 {
            tris.push([base, base + k, base + k + 1]);
        }
    }
    Some((pts, tris))
}

/// A simple, convex polygon: every corner turns the same way (collinear
/// corners allowed), with nonzero area, and its edges turn once around (a
/// star polygon also turns one way, but sweeps x back and forth more than
/// twice).
fn convex(l: &[DVec2]) -> bool {
    let n = l.len();
    if n < 3 {
        return false;
    }
    let (mut pos, mut neg) = (false, false);
    let mut flips = 0;
    let mut last_dx = 0.0f64;
    let mut area2 = 0.0;
    for i in 0..n {
        let (a, b, c) = (l[i], l[(i + 1) % n], l[(i + 2) % n]);
        let t = (b - a).perp_dot(c - b);
        pos |= t > 0.0;
        neg |= t < 0.0;
        if pos && neg {
            return false;
        }
        let dx = b.x - a.x;
        if dx != 0.0 {
            if last_dx != 0.0 && (dx > 0.0) != (last_dx > 0.0) {
                flips += 1;
            }
            last_dx = dx;
        }
        area2 += a.perp_dot(b);
    }
    // The wrap-around from the last to the first x direction.
    let first_dx = l.windows(2).map(|w| w[1].x - w[0].x).find(|&d| d != 0.0);
    if let Some(f) = first_dx
        && (f > 0.0) != (last_dx > 0.0)
    {
        flips += 1;
    }
    flips <= 2 && area2.is_finite() && area2 != 0.0
}

pub fn inside_even_odd(loops: &[Vec<DVec2>], p: DVec2) -> bool {
    let mut inside = false;
    for l in loops {
        let n = l.len();
        for k in 0..n {
            let (a, b) = (l[k], l[(k + 1) % n]);
            if (a.y > p.y) != (b.y > p.y) {
                let x = a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x);
                if x > p.x {
                    inside = !inside;
                }
            }
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(pts: &[DVec2], tris: &[[u32; 3]]) -> f64 {
        tris.iter()
            .map(|t| {
                let (a, b, c) = (pts[t[0] as usize], pts[t[1] as usize], pts[t[2] as usize]);
                ((b - a).perp_dot(c - a) / 2.0).abs()
            })
            .sum()
    }

    fn square(x: f64, y: f64, s: f64) -> Vec<DVec2> {
        vec![
            DVec2::new(x, y),
            DVec2::new(x + s, y),
            DVec2::new(x + s, y + s),
            DVec2::new(x, y + s),
        ]
    }

    #[test]
    fn square_with_hole_and_island() {
        let loops = [square(0.0, 0.0, 10.0), square(2.0, 2.0, 6.0), square(4.0, 4.0, 2.0)];
        let (pts, tris) = fill(&loops);
        assert!((area(&pts, &tris) - (100.0 - 36.0 + 4.0)).abs() < 1e-9);
    }

    #[test]
    fn convex_loops_fan_and_stars_do_not() {
        let circle = |cx: f64, r: f64| -> Vec<DVec2> {
            (0..48)
                .map(|k| {
                    let a = k as f64 / 48.0 * std::f64::consts::TAU;
                    DVec2::new(cx + r * a.cos(), r * a.sin())
                })
                .collect()
        };
        assert!(convex(&circle(0.0, 1.0)));
        assert!(convex(&square(0.0, 0.0, 1.0)));
        // Two separate pads fan; a pad inside a pad (a ring) does not.
        assert!(fan_all(&[circle(0.0, 1.0), circle(3.0, 1.0)]).is_some());
        assert!(fan_all(&[circle(0.0, 2.0), circle(0.0, 1.0)]).is_none());
        let (pts, tris) = fill(&[circle(0.0, 2.0), circle(0.0, 1.0)]);
        let ring = 48.0 / 2.0 * (4.0 - 1.0) * (std::f64::consts::TAU / 48.0).sin();
        assert!((area(&pts, &tris) - ring).abs() < 1e-9);
        // A pentagram turns one way at every corner but is not convex.
        let star: Vec<DVec2> = (0..5)
            .map(|k| {
                let a = (k * 2) as f64 / 5.0 * std::f64::consts::TAU;
                DVec2::new(a.cos(), a.sin())
            })
            .collect();
        assert!(!convex(&star));
    }

    #[test]
    fn duplicate_closing_point_and_self_crossing() {
        let mut sq = square(0.0, 0.0, 4.0);
        sq.push(sq[0]);
        let (pts, tris) = fill(&[sq]);
        assert!((area(&pts, &tris) - 16.0).abs() < 1e-9);
        // A bow tie: two triangles of area 4 each.
        let bow = vec![
            DVec2::new(0.0, 0.0),
            DVec2::new(4.0, 4.0),
            DVec2::new(4.0, 0.0),
            DVec2::new(0.0, 4.0),
        ];
        let (pts, tris) = fill(&[bow]);
        assert!((area(&pts, &tris) - 8.0).abs() < 1e-6, "{}", area(&pts, &tris));
    }
}
