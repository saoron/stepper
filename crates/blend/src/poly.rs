//! Triangles of one polygon, which may be concave.

use glam::{Vec2, Vec3};

/// The polygon's normal (Newell's method), as long as twice its area.
pub fn normal(p: &[Vec3]) -> Vec3 {
    let o = p[0];
    let mut n = Vec3::ZERO;
    for i in 1..p.len() - 1 {
        n += (p[i] - o).cross(p[i + 1] - o);
    }
    n
}

/// Calls `out` with the corners of each triangle.
pub fn triangulate(p: &[Vec3], n: Vec3, mut out: impl FnMut([usize; 3])) {
    if p.len() == 3 {
        return out([0, 1, 2]);
    }
    // Flatten along the normal, keeping the winding.
    let u = n.any_orthogonal_vector().normalize_or_zero();
    let v = n.normalize_or_zero().cross(u);
    let q: Vec<Vec2> = p.iter().map(|&a| a - p[0]).map(|a| Vec2::new(a.dot(u), a.dot(v))).collect();
    let turn = |a: usize, b: usize, c: usize| (q[b] - q[a]).perp_dot(q[c] - q[a]);
    let k = q.len();
    let convex = (0..k).all(|i| turn(i, (i + 1) % k, (i + 2) % k) >= 0.0)
        && (1..k - 1).all(|i| turn(0, i, i + 1) >= 0.0);
    if convex {
        return (1..k - 1).for_each(|i| out([0, i, i + 1]));
    }
    // Ear clipping: cut off corners that no other corner lies in.
    let mut ring: Vec<usize> = (0..k).collect();
    let mut i = 0;
    let mut tried = 0;
    while ring.len() > 3 {
        let m = ring.len();
        let (a, b, c) = (ring[(i + m - 1) % m], ring[i % m], ring[(i + 1) % m]);
        let ear = turn(a, b, c) > 0.0
            && ring.iter().all(|&d| {
                let same = [a, b, c].iter().any(|&e| q[e] == q[d]);
                same || turn(a, b, d) < 0.0 || turn(b, c, d) < 0.0 || turn(c, a, d) < 0.0
            });
        // A polygon that crosses itself runs out of ears: cut anyway.
        if ear || tried > m {
            out([a, b, c]);
            ring.remove(i % m);
            i = (i % m + m - 2) % (m - 1);
            tried = 0;
        } else {
            i = (i + 1) % m;
            tried += 1;
        }
    }
    out([ring[0], ring[1], ring[2]]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(p: &[Vec3]) -> (f32, f32, usize) {
        let n = normal(p);
        let (mut sum, mut count) = (0.0, 0);
        triangulate(p, n, |[a, b, c]| {
            let t = (p[b] - p[a]).cross(p[c] - p[a]);
            assert!(t.dot(n) >= 0.0, "a triangle is turned over");
            sum += t.length();
            count += 1;
        });
        (n.length(), sum, count)
    }

    #[test]
    fn concave_polygons_are_covered_once() {
        let l = [(0., 0.), (4., 0.), (4., 1.), (1., 1.), (1., 4.), (0., 4.)];
        let star: Vec<(f32, f32)> = (0..10)
            .map(|i| (i as f32 * 0.628_318_5, if i % 2 == 0 { 3.0 } else { 1.0 }))
            .map(|(a, r)| (r * a.cos(), r * a.sin()))
            .collect();
        let arrow = [(0., 0.), (2., 1.), (0., 2.), (1., 1.)];
        for ring in [&l[..], &star, &arrow] {
            for start in 0..ring.len() {
                // Tilted, wound either way, from any corner.
                let mut p: Vec<Vec3> = ring.iter().map(|&(x, y)| Vec3::new(x, y, x * 0.5 - y)).collect();
                p.rotate_left(start);
                for _ in 0..2 {
                    let (want, got, count) = area(&p);
                    assert!((want - got).abs() < 1e-3 * want, "{want} {got}");
                    assert_eq!(count, p.len() - 2);
                    p.reverse();
                }
            }
        }
    }

    #[test]
    fn a_crossed_polygon_still_ends() {
        let p = [(0., 0.), (2., 2.), (2., 0.), (0., 2.), (1., 5.)].map(|(x, y)| Vec3::new(x, y, 0.0));
        let mut count = 0;
        triangulate(&p, normal(&p), |_| count += 1);
        assert_eq!(count, 3);
    }
}
