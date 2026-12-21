//! Render-ready triangle meshes produced by tessellation.

use crate::brep::Rgba;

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
