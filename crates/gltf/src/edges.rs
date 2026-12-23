//! Feature edges of a triangle mesh, standing in for the B-rep edges a mesh
//! file does not carry: open borders, and creases where the shading normal
//! jumps. A tessellated CAD export splits its vertices at every face
//! boundary, so this recovers the face edges where the faces meet at an
//! angle, and leaves out smooth (tangent) boundaries and texture seams.

use rayon::prelude::*;
use rustc_hash::FxHashMap;

/// Above this many triangles the edge sort runs in parallel.
const PAR_SORT: usize = 200_000;

/// Edges as a line list (pairs of points). `computed[v]` marks vertices
/// whose normal was derived from their triangle (a file without normals):
/// those need a sharper angle (`crease_flat`) to count as an edge than
/// authored normals do (`crease`). Both are cosines.
pub fn feature_edges(
    pos: &[[f32; 3]],
    nrm: &[[f32; 3]],
    idx: &[u32],
    computed: &[bool],
    crease: f32,
    crease_flat: f32,
) -> Vec<[f32; 3]> {
    if idx.len() < 3 {
        return Vec::new();
    }
    // Weld by exact position: exporters duplicate seam vertices verbatim.
    let key = |p: &[f32; 3]| p.map(|c| (c + 0.0).to_bits());
    let mut map: FxHashMap<[u32; 3], u32> = FxHashMap::default();
    map.reserve(pos.len() / 2);
    let weld: Vec<u32> = pos
        .iter()
        .map(|p| {
            let n = map.len() as u32;
            *map.entry(key(p)).or_insert(n)
        })
        .collect();
    drop(map);

    // Every triangle side as (welded key, original ends).
    let mut sides: Vec<(u64, u32, u32)> = Vec::with_capacity(idx.len());
    for t in idx.chunks_exact(3) {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (wa, wb) = (weld[a as usize], weld[b as usize]);
            if wa == wb {
                continue;
            }
            let k = ((wa.min(wb) as u64) << 32) | wa.max(wb) as u64;
            // Store the ends in welded order so the two uses line up.
            let (a, b) = if wa < wb { (a, b) } else { (b, a) };
            sides.push((k, a, b));
        }
    }
    if sides.len() > PAR_SORT * 3 {
        sides.par_sort_unstable_by_key(|s| s.0);
    } else {
        sides.sort_unstable_by_key(|s| s.0);
    }

    let n = |v: u32| nrm.get(v as usize).copied().unwrap_or([0.0; 3]);
    let flat = |v: u32| computed.get(v as usize).copied().unwrap_or(false);
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let mut out = Vec::new();
    let mut i = 0;
    while i < sides.len() {
        let mut j = i + 1;
        while j < sides.len() && sides[j].0 == sides[i].0 {
            j += 1;
        }
        let (_, a, b) = sides[i];
        let draw = match j - i {
            // An open border.
            1 => true,
            2 => {
                let (_, c, d) = sides[i + 1];
                if (a, b) == (c, d) {
                    // Shared vertices: smooth by construction.
                    false
                } else {
                    let lim = if flat(a) || flat(b) || flat(c) || flat(d) {
                        crease_flat
                    } else {
                        crease
                    };
                    dot(n(a), n(c)) < lim || dot(n(b), n(d)) < lim
                }
            }
            // Three or more faces on one edge.
            _ => true,
        };
        if draw {
            out.push(pos[a as usize]);
            out.push(pos[b as usize]);
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit cube as a CAD export writes it: four vertices per face.
    fn cube() -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u32>) {
        let mut pos = Vec::new();
        let mut nrm = Vec::new();
        let mut idx = Vec::new();
        for axis in 0..3 {
            for side in [0.0f32, 1.0] {
                let base = pos.len() as u32;
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                for (a, b) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                    let mut p = [0.0; 3];
                    p[axis] = side;
                    p[u] = a;
                    p[v] = b;
                    pos.push(p);
                    let mut n = [0.0; 3];
                    n[axis] = side * 2.0 - 1.0;
                    nrm.push(n);
                }
                idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
            }
        }
        (pos, nrm, idx)
    }

    #[test]
    fn cube_has_twelve_edges() {
        let (pos, nrm, idx) = cube();
        let e = feature_edges(&pos, &nrm, &idx, &[], 0.99, 0.87);
        // Face diagonals are interior to a face: not edges.
        assert_eq!(e.len() / 2, 12);
    }

    #[test]
    fn smooth_split_is_not_an_edge() {
        // Two triangles of one plane, split along the diagonal with equal
        // normals (a texture seam): only the four border sides remain.
        let pos = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let nrm = vec![[0.0, 0.0, 1.0]; 6];
        let e = feature_edges(&pos, &nrm, &[0, 1, 2, 3, 4, 5], &[], 0.99, 0.87);
        assert_eq!(e.len() / 2, 4);
    }
}
