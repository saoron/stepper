//! Writing drawing primitives into a mesh: linework (wires), flat fills,
//! lit faces and edges, all through one transform.

use glam::{DMat3, DMat4, DVec2, DVec3};
use std::f64::consts::TAU;
use stepper_kernel::Mesh;

/// The arbitrary-axis algorithm: OCS basis for an extrusion direction.
pub fn ocs(n: DVec3) -> DMat3 {
    let n = n.normalize_or(DVec3::Z);
    let ax = if n.x.abs() < 1.0 / 64.0 && n.y.abs() < 1.0 / 64.0 {
        DVec3::Y.cross(n)
    } else {
        DVec3::Z.cross(n)
    }
    .normalize();
    DMat3::from_cols(ax, n.cross(ax).normalize(), n)
}

pub fn ocs4(n: DVec3) -> DMat4 {
    if n == DVec3::Z {
        DMat4::IDENTITY
    } else {
        DMat4::from_mat3(ocs(n))
    }
}

pub struct Painter<'m> {
    pub mesh: &'m mut Mesh,
    /// Entity space -> mesh space.
    pub xf: DMat4,
    /// Packed RGBA8.
    pub color: u32,
    /// Draw order of fills, 0..=1.
    pub order: f32,
    /// Chord tolerance in mesh units (0: relative to the radius only).
    pub tol: f64,
    /// Largest scale of `xf`, for converting the tolerance.
    scale: f64,
}

impl<'m> Painter<'m> {
    pub fn new(mesh: &'m mut Mesh, xf: DMat4, color: u32, order: f32, tol: f64) -> Painter<'m> {
        let m = DMat3::from_mat4(xf);
        let scale = m
            .x_axis
            .length()
            .max(m.y_axis.length())
            .max(m.z_axis.length())
            .max(1e-300);
        Painter {
            mesh,
            xf,
            color,
            order,
            tol,
            scale,
        }
    }

    fn p(&self, p: DVec3) -> [f32; 3] {
        self.xf.transform_point3(p).as_vec3().to_array()
    }

    /// Segments for an arc of radius `r` (entity units) sweeping `sweep` radians.
    pub fn segments(&self, r: f64, sweep: f64) -> usize {
        let r_mesh = r.abs() * self.scale;
        let sweep = sweep.abs().min(TAU);
        if r_mesh <= 0.0 || !r_mesh.is_finite() {
            return 1;
        }
        let tol = (r_mesh * 2e-3).max(self.tol).min(r_mesh * 0.3);
        let step = 2.0 * (1.0 - tol / r_mesh).clamp(-1.0, 1.0).acos();
        let min = (sweep / TAU * 8.0).ceil().max(1.0);
        ((sweep / step.max(1e-6)).ceil()).clamp(min, 2048.0) as usize
    }

    pub fn seg(&mut self, a: DVec3, b: DVec3) {
        let (pa, pb) = (self.p(a), self.p(b));
        self.mesh.wires.push(pa);
        self.mesh.wires.push(pb);
        self.mesh.wire_colors.push(self.color);
        self.mesh.wire_colors.push(self.color);
    }

    pub fn polyline(&mut self, pts: &[DVec3], closed: bool) {
        let n = pts.len();
        if n < 2 {
            return;
        }
        self.mesh.wires.reserve(2 * n);
        self.mesh.wire_colors.reserve(2 * n);
        for w in pts.windows(2) {
            self.seg(w[0], w[1]);
        }
        if closed && n > 2 && pts[0] != pts[n - 1] {
            self.seg(pts[n - 1], pts[0]);
        }
    }

    /// B-rep style edge (drawn with the Edges toggle, in the edge colour).
    pub fn edge(&mut self, a: DVec3, b: DVec3) {
        let (pa, pb) = (self.p(a), self.p(b));
        self.mesh.lines.push(pa);
        self.mesh.lines.push(pb);
    }

    fn sync_order(&mut self) {
        let n = self.mesh.positions.len();
        if self.mesh.flat_order.len() < n {
            self.mesh.flat_order.resize(n, -1.0);
        }
    }

    /// Flat, unlit triangles from 2D points mapped through `plane`
    /// (2D -> entity space).
    pub fn fill2d(&mut self, pts: &[DVec2], tris: &[[u32; 3]], plane: &DMat4) {
        if tris.is_empty() {
            return;
        }
        self.sync_order();
        let m = self.xf * *plane;
        let base = self.mesh.positions.len() as u32;
        for p in pts {
            self.mesh
                .positions
                .push(m.transform_point3(p.extend(0.0)).as_vec3().to_array());
            self.mesh.normals.push([0.0; 3]);
            self.mesh.colors.push(self.color);
            self.mesh.flat_order.push(self.order);
        }
        self.mesh
            .indices
            .extend(tris.iter().flat_map(|t| t.map(|i| i + base)));
    }

    /// Flat triangle in entity space.
    pub fn flat_tri(&mut self, a: DVec3, b: DVec3, c: DVec3) {
        let base = self.flat_verts([a, b, c]);
        self.mesh.indices.extend([base, base + 1, base + 2]);
    }

    /// Flat quad (a, b, c, d in order around it), sharing its corners.
    pub fn flat_quad(&mut self, a: DVec3, b: DVec3, c: DVec3, d: DVec3) {
        let base = self.flat_verts([a, b, c, d]);
        self.mesh
            .indices
            .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn flat_verts<const N: usize>(&mut self, pts: [DVec3; N]) -> u32 {
        self.sync_order();
        let base = self.mesh.positions.len() as u32;
        let m = &mut self.mesh;
        m.positions.extend(pts.map(|p| self.xf.transform_point3(p).as_vec3().to_array()));
        m.normals.extend([[0.0; 3]; N]);
        m.colors.extend([self.color; N]);
        m.flat_order.extend([self.order; N]);
        base
    }

    /// A lit planar polygon (fan), faceted.
    pub fn face(&mut self, pts: &[DVec3]) {
        if pts.len() < 3 {
            return;
        }
        let w: Vec<DVec3> = pts.iter().map(|p| self.xf.transform_point3(*p)).collect();
        // Newell normal: robust for non-planar and concave quads.
        let mut n = DVec3::ZERO;
        for i in 0..w.len() {
            let (a, b) = (w[i], w[(i + 1) % w.len()]);
            n += DVec3::new(
                (a.y - b.y) * (a.z + b.z),
                (a.z - b.z) * (a.x + b.x),
                (a.x - b.x) * (a.y + b.y),
            );
        }
        let Some(n) = n.try_normalize() else { return };
        let had_order = !self.mesh.flat_order.is_empty();
        let base = self.mesh.positions.len() as u32;
        for p in &w {
            self.mesh.positions.push(p.as_vec3().to_array());
            self.mesh.normals.push(n.as_vec3().to_array());
            self.mesh.colors.push(self.color);
        }
        if had_order {
            self.mesh.flat_order.resize(self.mesh.positions.len(), -1.0);
        }
        for k in 1..w.len() as u32 - 1 {
            self.mesh.indices.extend([base, base + k, base + k + 1]);
        }
    }
}

/// Points along a circular arc in its plane (2D), `a0` + `sweep` radians.
pub fn arc2d(pt: &Painter, c: DVec2, r: f64, a0: f64, sweep: f64) -> Vec<DVec2> {
    let n = pt.segments(r, sweep);
    (0..=n)
        .map(|i| {
            let a = a0 + sweep * i as f64 / n as f64;
            c + r * DVec2::new(a.cos(), a.sin())
        })
        .collect()
}

/// Counter-clockwise sweep from `a0` to `a1` (radians), in (0, 2π].
pub fn ccw_sweep(a0: f64, a1: f64) -> f64 {
    let mut s = (a1 - a0) % TAU;
    if s <= 1e-12 {
        s += TAU;
    }
    s
}

/// The arc a polyline bulge describes between `p0` and `p1`:
/// (centre, radius, start angle, signed sweep).
pub fn bulge_arc(p0: DVec2, p1: DVec2, bulge: f64) -> Option<(DVec2, f64, f64, f64)> {
    if bulge.abs() < 1e-9 {
        return None;
    }
    let chord = p1 - p0;
    let d = chord.length();
    if d < 1e-300 {
        return None;
    }
    let theta = 4.0 * bulge.atan();
    let r = d / (2.0 * (theta * 0.5).sin().abs());
    let h = 0.5 * d / (theta * 0.5).tan();
    let c = (p0 + p1) * 0.5 + DVec2::new(-chord.y, chord.x) / d * h;
    let a0 = (p0 - c).y.atan2((p0 - c).x);
    Some((c, r, a0, theta))
}

/// A bulged polyline as points (2D), arcs expanded.
pub fn bulge_points(pt: &Painter, v: &[(DVec2, f64)], closed: bool) -> Vec<DVec2> {
    let n = v.len();
    let mut out = Vec::with_capacity(n * 2);
    let segs = if closed { n } else { n.saturating_sub(1) };
    for i in 0..n {
        out.push(v[i].0);
        if i < segs {
            let (p0, b) = v[i];
            let p1 = v[(i + 1) % n].0;
            if let Some((c, r, a0, sw)) = bulge_arc(p0, p1, b) {
                let arc = arc2d(pt, c, r, a0, sw);
                out.extend_from_slice(&arc[1..arc.len() - 1]);
            }
        }
    }
    if closed && n > 0 {
        out.push(v[0].0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_axis() {
        let m = ocs(DVec3::Z);
        assert!((m.x_axis - DVec3::X).length() < 1e-12);
        assert!((m.y_axis - DVec3::Y).length() < 1e-12);
        // Mirrored extrusion: x flips.
        let m = ocs(-DVec3::Z);
        assert!((m.x_axis + DVec3::X).length() < 1e-12);
        assert!((m.y_axis - DVec3::Y).length() < 1e-12);
    }

    #[test]
    fn bulge_semicircle() {
        let (c, r, a0, sw) = bulge_arc(DVec2::ZERO, DVec2::new(2.0, 0.0), 1.0).unwrap();
        assert!((c - DVec2::new(1.0, 0.0)).length() < 1e-12);
        assert!((r - 1.0).abs() < 1e-12);
        assert!((a0.cos() + 1.0).abs() < 1e-12 && a0.sin().abs() < 1e-12);
        assert!((sw - std::f64::consts::PI).abs() < 1e-12);
    }
}
