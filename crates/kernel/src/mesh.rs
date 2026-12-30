//! Render-ready triangle meshes produced by tessellation.

use crate::brep::Rgba;
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// Per-vertex RGBA8 (`0xAABBGGRR` little-endian byte order r,g,b,a).
    pub colors: Vec<u32>,
    pub indices: Vec<u32>,
    /// Per-vertex marker for flat, unlit fills (drawing hatches, solids,
    /// text): the entity's draw order in 0..=1, later on top. Negative means
    /// a lit surface. Empty: every vertex is lit.
    pub flat_order: Vec<f32>,
    /// B-rep edges as a line list (pairs of points). Drawn in the edge
    /// colour, and only while edges are switched on.
    pub lines: Vec<[f32; 3]>,
    /// Line geometry that is content in its own right (drawing linework):
    /// a line list, always drawn, coloured per vertex like `colors`.
    pub wires: Vec<[f32; 3]>,
    pub wire_colors: Vec<u32>,
}

/// The solid body a vertex belongs to (see `Mesh::solids`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Solid {
    /// 1 where the triangles close up and wind outward, -1 where they wind
    /// inward, 0 on open surfaces.
    pub sign: i8,
    /// The body's main colour, as in `Mesh::colors`.
    pub color: u32,
}

impl Mesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn append(&mut self, other: &Mesh) {
        let base = self.positions.len() as u32;
        self.positions.extend_from_slice(&other.positions);
        self.normals.extend_from_slice(&other.normals);
        self.colors.extend_from_slice(&other.colors);
        if !other.flat_order.is_empty() || !self.flat_order.is_empty() {
            self.flat_order.resize(base as usize, -1.0);
            if other.flat_order.is_empty() {
                self.flat_order.resize(self.positions.len(), -1.0);
            } else {
                self.flat_order.extend_from_slice(&other.flat_order);
            }
        }
        self.indices.extend(other.indices.iter().map(|i| i + base));
        self.lines.extend_from_slice(&other.lines);
        self.wires.extend_from_slice(&other.wires);
        self.wire_colors.extend_from_slice(&other.wire_colors);
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty() && self.lines.is_empty() && self.wires.is_empty()
    }

    /// Per vertex, the solid body its triangles bound, for filling cuts.
    ///
    /// A mesh often holds several bodies, and a face may be wound against
    /// its neighbours. Only when the mesh does not pass as a whole is it
    /// taken apart, so one open body leaves the others solid. Hollows wind
    /// against the body around them, so bodies are judged by most of the mesh.
    pub fn solids(&self) -> Vec<Solid> {
        let tris = || self.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]);
        let whole = self.closed_volume(tris());
        let sign_of = |v: f64| if v > 0.0 { 1 } else if v < 0.0 { -1 } else { 0 };
        let one_color = self.colors.windows(2).all(|c| c[0] == c[1]);
        if (whole != 0.0 && one_color) || self.indices.is_empty() {
            let color = self.colors.first().copied().unwrap_or(0);
            return vec![Solid { sign: sign_of(whole), color }; self.positions.len()];
        }
        let (body, turned) = self.bodies();
        let mut bodies: Vec<Vec<[u32; 3]>> = Vec::new();
        bodies.resize(body.iter().max().map_or(0, |b| *b as usize + 1), Vec::new());
        for [a, b, c] in tris() {
            let t = if turned[a as usize] { [a, c, b] } else { [a, b, c] };
            bodies[body[a as usize] as usize].push(t);
        }
        // Each body in the colour most of its surface has.
        let colors: Vec<u32> = bodies
            .iter()
            .map(|tris| {
                let mut areas: Vec<(u32, f64)> = Vec::new();
                for t in tris {
                    let color = self.colors.get(t[0] as usize).copied().unwrap_or(0);
                    let area = self.area2(*t);
                    match areas.iter_mut().find(|a| a.0 == color) {
                        Some(a) => a.1 += area,
                        None => areas.push((color, area)),
                    }
                }
                areas.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |a| a.0)
            })
            .collect();
        let volumes: Vec<f64> = if whole != 0.0 {
            Vec::new()
        } else {
            bodies.iter().map(|t| self.closed_volume(t.iter().copied())).collect()
        };
        let sign = if volumes.iter().sum::<f64>() < 0.0 { -1 } else { 1 };
        body.iter()
            .zip(&turned)
            .map(|(&b, &turned)| Solid {
                sign: match volumes.get(b as usize) {
                    None => sign_of(whole),
                    Some(0.0) => 0,
                    Some(_) if turned => -sign,
                    Some(_) => sign,
                },
                color: colors[b as usize],
            })
            .collect()
    }

    /// Twice the area of a triangle.
    fn area2(&self, t: [u32; 3]) -> f64 {
        let [a, b, c] = t.map(|i| glam::Vec3::from_array(self.positions[i as usize]).as_dvec3());
        (b - a).cross(c - a).length()
    }

    /// Per vertex, which connected body it is in, and whether its face winds
    /// against most of that body. Faces do not share vertices, so they are
    /// joined where their borders run through the same points.
    fn bodies(&self) -> (Vec<u32>, Vec<bool>) {
        /// Union-find that also tracks whether a member is turned over
        /// relative to its root.
        struct Sets(Vec<(u32, bool)>);
        impl Sets {
            fn root(&mut self, i: u32) -> (u32, bool) {
                let (mut r, mut turned) = (i, false);
                while self.0[r as usize].0 != r {
                    turned ^= self.0[r as usize].1;
                    r = self.0[r as usize].0;
                }
                // Point the whole path at the root.
                let (mut at, mut t) = (i, turned);
                while at != r {
                    let (up, flip) = std::mem::replace(&mut self.0[at as usize], (r, t));
                    at = up;
                    t ^= flip;
                }
                (r, turned)
            }
            fn join(&mut self, a: u32, b: u32, turned: bool) {
                let ((ra, ta), (rb, tb)) = (self.root(a), self.root(b));
                if ra != rb {
                    self.0[rb as usize] = (ra, ta ^ tb ^ turned);
                }
            }
        }
        let n = self.positions.len() as u32;
        let mut sets = Sets((0..n).map(|i| (i, false)).collect());
        for t in self.indices.chunks_exact(3) {
            sets.join(t[0], t[1], false);
            sets.join(t[0], t[2], false);
        }
        let face: Vec<u32> = (0..n).map(|i| sets.root(i).0).collect();
        // Vertices by place (+ 0.0 makes -0 and 0 the same).
        let mut first = HashMap::with_capacity(n as usize);
        let place: Vec<u32> = (0..n)
            .zip(&self.positions)
            .map(|(i, p)| *first.entry(p.map(|x| (x + 0.0).to_bits())).or_insert(i))
            .collect();
        // Every triangle side: its two places, whether it runs from the
        // higher to the lower one, and a vertex of its face.
        let mut sides: Vec<(u32, u32, bool, u32)> = Vec::with_capacity(self.indices.len());
        let mut area = vec![0.0f64; n as usize];
        for t in self.indices.chunks_exact(3) {
            for k in 0..3 {
                let (a, b) = (place[t[k] as usize], place[t[(k + 1) % 3] as usize]);
                if a != b {
                    sides.push((a.min(b), a.max(b), a > b, face[t[0] as usize]));
                }
            }
            area[face[t[0] as usize] as usize] += self.area2([t[0], t[1], t[2]]);
        }
        sides.sort_unstable();
        // Two faces along one line run opposite ways if they agree. Long
        // borders decide first; slivers and seams may say anything.
        let mut borders: HashMap<(u32, u32), f64> = HashMap::new();
        for pair in sides.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            let &[a, b] = pair else { continue };
            if a.3 != b.3 {
                let at = |i: u32| glam::Vec3::from_array(self.positions[i as usize]);
                let len = (at(a.1) - at(a.0)).length() as f64;
                *borders.entry((a.3.min(b.3), a.3.max(b.3))).or_default() +=
                    if a.2 == b.2 { -len } else { len };
            }
        }
        let mut borders: Vec<_> = borders.into_iter().collect();
        borders.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()).then(a.0.cmp(&b.0)));
        for ((a, b), len) in borders {
            sets.join(a, b, len < 0.0);
        }
        for i in 0..n {
            sets.join(place[i as usize], i, false);
        }
        // Most of each body counts as the right way round.
        let mut lean = vec![0.0f64; n as usize];
        for i in 0..n {
            let (r, turned) = sets.root(i);
            lean[r as usize] += if turned { -area[i as usize] } else { area[i as usize] };
        }
        let mut number = HashMap::new();
        (0..n)
            .map(|i| {
                let (r, turned) = sets.root(i);
                let next = number.len() as u32;
                (*number.entry(r).or_insert(next), turned ^ (lean[r as usize] < 0.0))
            })
            .unzip()
    }

    /// Six times the volume the triangles enclose, below 0 if they wind
    /// inward, and exactly 0 if they do not close up.
    ///
    /// By the divergence theorem a closed surface has ∮n dA = 0 and
    /// ∮x⊗n dA = V·I, which takes one pass and no edge matching. An open
    /// sheet, or a tube without ends, breaks one or the other.
    fn closed_volume(&self, tris: impl Iterator<Item = [u32; 3]> + Clone) -> f64 {
        // Measured from the middle of these triangles, to keep precision.
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in tris.clone().flatten() {
            for k in 0..3 {
                lo[k] = lo[k].min(self.positions[v as usize][k]);
                hi[k] = hi[k].max(self.positions[v as usize][k]);
            }
        }
        let mid: [f64; 3] = std::array::from_fn(|k| (lo[k] as f64 + hi[k] as f64) * 0.5);
        let at = |i: u32| -> [f64; 3] {
            let p = self.positions[i as usize];
            std::array::from_fn(|k| p[k] as f64 - mid[k])
        };
        // Twice the area vector, its total length, and six times the moment.
        let (mut sum, mut total, mut m) = ([0.0f64; 3], 0.0f64, [[0.0f64; 3]; 3]);
        // Total |moment|, the scale rounding and small gaps are judged by.
        let mut reach = 0.0f64;
        for t in tris {
            let (a, b, c) = (at(t[0]), at(t[1]), at(t[2]));
            let u: [f64; 3] = std::array::from_fn(|k| b[k] - a[k]);
            let v: [f64; 3] = std::array::from_fn(|k| c[k] - a[k]);
            let n = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            total += (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            for i in 0..3 {
                sum[i] += n[i];
                let x = a[i] + b[i] + c[i];
                for j in 0..3 {
                    m[i][j] += x * n[j];
                    if i == j {
                        reach += (x * n[j]).abs();
                    }
                }
            }
        }
        // Small faces may be missing from an imported body; an open sheet or
        // tube is off by far more than this.
        const AREA: f64 = 0.01;
        const MOMENT: f64 = 0.06;
        let volume = (m[0][0] + m[1][1] + m[2][2]) / 3.0;
        // A sheet has (nearly) no volume for its area; so has rounding noise.
        if total <= 0.0 || volume.abs() <= reach * 1e-4 {
            return 0.0;
        }
        let closed = sum.iter().all(|s| s.abs() <= total * AREA)
            && (0..3).all(|i| {
                (0..3).all(|j| {
                    let want = if i == j { volume } else { 0.0 };
                    (m[i][j] - want).abs() <= volume.abs() * MOMENT
                })
            });
        // Three corners summed, twice the area, thirds of the trace: 6 V.
        if closed { volume } else { 0.0 }
    }

    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        for p in self.positions.iter().chain(&self.lines).chain(&self.wires) {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        (lo[0] <= hi[0]).then_some((lo, hi))
    }
}

pub fn pack_rgba(c: Rgba) -> u32 {
    let b = |x: f32| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    b(c[0]) | (b(c[1]) << 8) | (b(c[2]) << 16) | (b(c[3]) << 24)
}

/// A linear colour (glTF, Blender) as the packed sRGB of `Mesh::colors`.
pub fn pack_linear(c: Rgba) -> u32 {
    let srgb = |c: f32| {
        if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    pack_rgba([srgb(c[0]), srgb(c[1]), srgb(c[2]), c[3]])
}

#[cfg(test)]
mod tests {
    use super::{Mesh, Solid};

    /// A box from the origin, faces in the order -x, +x, -y, +y, -z, +z.
    fn cuboid(size: [f32; 3]) -> Mesh {
        let corner = |i: u32| std::array::from_fn(|k| if i >> k & 1 == 1 { size[k] } else { 0.0 });
        let quads = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
        Mesh {
            positions: (0..8).map(corner).collect(),
            indices: quads.iter().flat_map(|q| [q[0], q[1], q[2], q[0], q[2], q[3]]).collect(),
            ..Mesh::default()
        }
    }

    impl Mesh {
        fn solid_signs(&self) -> Vec<i8> {
            self.solids().iter().map(|s| s.sign).collect()
        }

        /// The sign all vertices share.
        fn solid_sign(&self) -> i8 {
            let s = self.solid_signs();
            assert!(s.windows(2).all(|w| w[0] == w[1]));
            s.first().copied().unwrap_or(0)
        }
    }

    #[test]
    fn an_open_body_leaves_the_others_solid() {
        let mut open = cuboid([5.0; 3]);
        open.indices.truncate(30);
        open.positions.iter_mut().for_each(|p| p[0] += 100.0);
        // A box with a hollow, which winds the other way.
        let mut m = cuboid([10.0; 3]);
        let mut hollow = cuboid([4.0; 3]);
        hollow.indices.chunks_exact_mut(3).for_each(|t| t.swap(1, 2));
        hollow.positions.iter_mut().for_each(|p| p.iter_mut().for_each(|x| *x += 3.0));
        m.append(&hollow);
        assert_eq!(m.solid_sign(), 1);
        m.append(&open);
        let s = m.solid_signs();
        assert!(s[..16].iter().all(|&s| s == 1) && s[16..].iter().all(|&s| s == 0));
    }

    #[test]
    fn each_body_has_one_color() {
        // Two boxes, the second with one red face.
        let mut m = cuboid([10.0; 3]);
        let mut b = cuboid([5.0; 3]);
        b.positions = b.indices.iter().map(|&i| b.positions[i as usize]).collect();
        b.positions.iter_mut().for_each(|p| p[0] += 50.0);
        b.indices = (0..36).collect();
        b.colors = (0..36).map(|i| if i < 6 { 0xff0000ff } else { 0xff00ff00 }).collect();
        m.colors = vec![0xffffffff; 8];
        m.append(&b);
        let s = m.solids();
        assert!(s[..8].iter().all(|s| *s == Solid { sign: 1, color: 0xffffffff }));
        assert!(s[8..].iter().all(|s| *s == Solid { sign: 1, color: 0xff00ff00 }));
    }

    #[test]
    fn a_face_wound_backwards_is_found() {
        // Faces with vertices of their own, as the tessellator makes them.
        let c = cuboid([10.0, 20.0, 30.0]);
        let mut m = Mesh {
            positions: c.indices.iter().map(|&i| c.positions[i as usize]).collect(),
            ..Mesh::default()
        };
        // Two triangles of a face share vertices.
        m.indices = (0..6).flat_map(|f| [0, 1, 2, 0, 2, 5].map(|k| f * 6 + k)).collect();
        assert_eq!(m.solid_sign(), 1);
        m.indices[6..12].chunks_exact_mut(3).for_each(|t| t.swap(1, 2));
        let s = m.solid_signs();
        for (i, s) in s.iter().enumerate() {
            // (Vertices 3 and 4 of a face are unused.)
            if ![3, 4].contains(&(i % 6)) {
                assert_eq!(*s, if (6..12).contains(&i) { -1 } else { 1 }, "vertex {i}");
            }
        }
    }

    #[test]
    fn solids_are_told_from_open_surfaces() {
        for size in [[10.0, 20.0, 30.0], [500.0, 300.0, 0.035]] {
            let b = cuboid(size);
            assert_eq!(b.solid_sign(), 1);
            let mut inside_out = b.clone();
            inside_out.indices.chunks_exact_mut(3).for_each(|t| t.swap(1, 2));
            assert_eq!(inside_out.solid_sign(), -1);
            // A single face, a box without its lid, and a tube: the tube's
            // areas cancel, so only the moment gives it away.
            let mut m = b.clone();
            m.indices.truncate(6);
            assert_eq!(m.solid_sign(), 0);
            m = b.clone();
            m.indices.truncate(30);
            assert_eq!(m.solid_sign(), 0);
            m = b.clone();
            m.indices.truncate(24);
            assert_eq!(m.solid_sign(), 0);
        }
        assert_eq!(Mesh::default().solid_sign(), 0);
    }
}
