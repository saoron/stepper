//! The section view's planes, shown in the model while it is being set up:
//! see-through sheets with a border, a little larger than the model.

use crate::camera::Camera;
use glam::Vec3;

/// By axis: the planes across X, Y and Z, named after the view that faces
/// them.
pub const NAMES: [&str; 3] = ["Right Plane", "Front Plane", "Top Plane"];
/// The axes in the order the planes are listed.
pub const ORDER: [usize; 3] = [1, 2, 0];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub axis: usize,
    pub at: f32,
    /// The box it spans, across its axis.
    pub lo: Vec3,
    pub hi: Vec3,
    /// The low side is removed.
    pub flip: bool,
}

/// Position, then colour (linear, straight alpha).
pub type Vertex = [f32; 7];
/// Three planes, each a fill and four border strips.
pub const MAX_VERTICES: usize = 3 * 30;

impl Plane {
    /// A plane through a model with these bounds.
    pub fn new(axis: usize, at: f32, flip: bool, (lo, hi): (Vec3, Vec3)) -> Plane {
        let margin = 0.06 * (hi - lo).length();
        Plane { axis, at, lo: lo - margin, hi: hi + margin, flip }
    }

    /// The corners in order, `out` further out.
    pub fn corners(&self, out: f32) -> [Vec3; 4] {
        let (u, v) = ((self.axis + 1) % 3, (self.axis + 2) % 3);
        let corner = |a: f32, b: f32| {
            let mut p = Vec3::ZERO;
            p[self.axis] = self.at;
            p[u] = a;
            p[v] = b;
            p
        };
        let (lo, hi) = (self.lo - out, self.hi + out);
        [corner(lo[u], lo[v]), corner(hi[u], lo[v]), corner(hi[u], hi[v]), corner(lo[u], hi[v])]
    }

    pub fn center(&self) -> Vec3 {
        let mut c = (self.lo + self.hi) * 0.5;
        c[self.axis] = self.at;
        c
    }
}

/// Triangles for the planes, far ones first. `pixel` is the size of a pixel at
/// distance 1, or anywhere when `cam` is orthographic.
pub fn vertices(planes: &[Option<Plane>], cam: &Camera, pixel: f32) -> Vec<Vertex> {
    let f = cam.forward();
    let mut order: Vec<&Plane> = planes.iter().flatten().collect();
    order.sort_by(|a, b| b.center().dot(f).total_cmp(&a.center().dot(f)));
    let mut out = Vec::with_capacity(order.len() * 30);
    for p in order {
        let mut p = *p;
        // Just inside what is kept, so cut faces hide it.
        let hair = 2e-4 * (p.hi - p.lo).length();
        p.at += if p.flip { hair } else { -hair };
        let (fill, edge) = (0.11, 0.95);
        let color = |a: f32| [0.03, 0.22, 0.85, a];
        let mut quad = |q: [Vec3; 4], c: [f32; 4]| {
            for i in [0, 1, 2, 0, 2, 3] {
                let v = q[i];
                out.push([v.x, v.y, v.z, c[0], c[1], c[2], c[3]]);
            }
        };
        let inner = p.corners(0.0);
        quad(inner, color(fill));
        let depth = if cam.ortho { 1.0 } else { (p.center() - cam.eye()).dot(f).max(cam.dist * 0.05) };
        let outer = p.corners(2.5 * pixel * depth);
        for i in 0..4 {
            let j = (i + 1) % 4;
            quad([inner[i], inner[j], outer[j], outer[i]], color(edge));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planes_lie_across_their_axis() {
        let b = (Vec3::new(-1.0, -2.0, -3.0), Vec3::new(1.0, 2.0, 3.0));
        let all: Vec<_> = (0..3).map(|i| Some(Plane::new(i, 0.5, false, b))).collect();
        for p in all.iter().flatten() {
            assert!(p.corners(1.0).iter().all(|c| c[p.axis] == 0.5));
            assert_eq!(p.center()[p.axis], 0.5);
        }
        let v = vertices(&all, &Camera::default(), 1e-3);
        assert_eq!(v.len(), MAX_VERTICES);
    }
}
