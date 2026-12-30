//! One mesh datablock as a render mesh.
//!
//! Blender has kept meshes in three ways: arrays of structs (`MVert`,
//! `MEdge`, `MPoly`, `MLoop`; up to 3.x and 4.0), named layers
//! (`CustomData`), and named attributes (`AttributeStorage`, 5.0 on).

use crate::file::{Rec, text};
use crate::poly;
use glam::Vec3;
use rustc_hash::FxHashMap;
use stepper_kernel::Mesh;
use stepper_kernel::edges::feature_edges;

/// Normals of different vertices this far apart (about 8°) make an edge.
const CREASE: f32 = 0.99;
/// Flat-shaded faces must differ by about 30°.
const CREASE_FLAT: f32 = 0.866;

// Layer types of the arrays of structs.
const MVERT: i32 = 0;
const MEDGE: i32 = 3;
const MPOLY: i32 = 25;
const MLOOP: i32 = 26;

/// Element counts, and the named arrays.
struct Raw<'a> {
    mesh: Rec<'a>,
    /// Bytes, and whether they are one value for all elements.
    named: FxHashMap<String, (&'a [u8], bool)>,
    structs: FxHashMap<i32, &'a [u8]>,
}

impl<'a> Raw<'a> {
    fn read(mesh: Rec<'a>) -> Raw<'a> {
        let mut r = Raw { mesh, named: FxHashMap::default(), structs: FxHashMap::default() };
        for set in ["vdata", "edata", "pdata", "ldata"] {
            let Some(d) = mesh.sub(set) else { continue };
            for l in d.array("layers", "CustomDataLayer", d.count("totlayer")) {
                let Some(b) = l.bytes("data") else { continue };
                r.structs.entry(l.flags("type")).or_insert(b);
                r.named.entry(l.text("name")).or_insert((b, false));
            }
        }
        for (ty, field) in [(MVERT, "mvert"), (MEDGE, "medge"), (MPOLY, "mpoly"), (MLOOP, "mloop")] {
            if let Some(b) = mesh.bytes(field) {
                r.structs.entry(ty).or_insert(b);
            }
        }
        if let Some(s) = mesh.sub("attribute_storage") {
            for a in s.array("dna_attributes", "Attribute", s.count("dna_attributes_num")) {
                let single = a.flags("storage_type") == 1;
                let st = if single { "AttributeSingle" } else { "AttributeArray" };
                let Some(d) = a.follow("data", st) else { continue };
                if let (Some(name), Some(b)) = (a.bytes("name"), d.bytes("data")) {
                    r.named.insert(text(name), (b, single || d.flags("is_single") != 0));
                }
            }
        }
        r
    }

    /// `n` elements of `W` bytes each, or `None` if absent or too short.
    fn attr<const W: usize, T>(&self, name: &str, n: usize, get: fn([u8; W]) -> T) -> Option<Vec<T>> {
        let &(b, single) = self.named.get(name)?;
        let mut it = b.chunks_exact(W).map(|c| get(c.try_into().unwrap()));
        if single {
            let first: [u8; W] = b.get(..W)?.try_into().ok()?;
            return Some((0..n).map(|_| get(first)).collect());
        }
        let v: Vec<T> = it.by_ref().take(n).collect();
        (v.len() == n).then_some(v)
    }

    /// The first `W` bytes of each of `n` old structs of `size` bytes.
    fn old<const W: usize, T>(&self, ty: i32, st: &str, n: usize, get: fn([u8; W]) -> T) -> Option<Vec<T>> {
        let b = self.structs.get(&ty)?;
        let size = self.mesh.struct_size(st).filter(|&s| s >= W)?;
        let v: Vec<T> = b.chunks_exact(size).take(n).map(|c| get(c[..W].try_into().unwrap())).collect();
        (v.len() == n).then_some(v)
    }
}

fn u32s<const W: usize, const N: usize>(b: [u8; W]) -> [u32; N] {
    std::array::from_fn(|i| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap()))
}

fn vec3(b: [u8; 12]) -> Vec3 {
    Vec3::from_array(u32s::<12, 3>(b).map(f32::from_bits))
}

/// `colors`: one per material slot. `smooth_by`: the angle of a Smooth by
/// Angle modifier. A mesh without faces comes back empty.
pub fn build(mesh: Rec, version: u32, colors: &[u32], smooth_by: Option<f32>) -> Result<Mesh, String> {
    let [verts, edges, faces, corners] = ["totvert", "totedge", "totpoly", "totloop"].map(|k| mesh.count(k));
    if faces == 0 || corners == 0 {
        if mesh.count("totface") > 0 {
            return Err("made by Blender 2.62 or older".into());
        }
        return Ok(Mesh::default());
    }
    // Every element takes up some of the file: counts past that are damage.
    if [verts, edges, faces, corners].iter().any(|&n| n > mesh.file_size()) {
        return Err("damaged".into());
    }
    let raw = Raw::read(mesh);
    let pos = raw
        .attr("position", verts, vec3)
        .or_else(|| raw.old(MVERT, "MVert", verts, vec3))
        .ok_or("no vertex positions")?;
    // MPoly: loopstart, totloop, mat_nr (short), flag (char).
    let old_faces = raw.old(MPOLY, "MPoly", faces, u32s::<12, 3>);
    let ranges: Vec<(usize, usize)> = match mesh.bytes("poly_offset_indices").filter(|b| b.len() / 4 > faces) {
        Some(b) => {
            let at = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap()) as usize;
            (0..faces).map(|i| (at(i), at(i + 1))).collect()
        }
        None => {
            let p = old_faces.as_ref().ok_or("no faces")?;
            p.iter().map(|p| (p[0] as usize, (p[0] as usize).saturating_add(p[1] as usize))).collect()
        }
    };
    let old_corners = || raw.old(MLOOP, "MLoop", corners, u32s::<8, 2>);
    let int = |b| u32s::<4, 1>(b)[0];
    let (corner_vert, corner_edge) = match (
        raw.attr(".corner_vert", corners, int),
        raw.attr(".corner_edge", corners, int),
    ) {
        (Some(v), Some(e)) => (v, e),
        _ => old_corners().ok_or("no face corners")?.iter().map(|c| (c[0], c[1])).unzip(),
    };
    if ranges.iter().any(|r| r.0 > r.1 || r.1 > corners)
        || corner_vert.iter().any(|&v| v as usize >= verts)
        || corner_edge.iter().any(|&e| e as usize >= edges)
        || pos.iter().any(|p| !p.is_finite())
    {
        return Err("damaged".into());
    }

    let bool_ = |b: [u8; 1]| b[0] != 0;
    let flat: Vec<bool> = raw
        .attr("sharp_face", faces, bool_)
        .or_else(|| {
            // Bit 0 of the flag is "smooth". Files with offsets are newer
            // than the flag.
            let p = old_faces.as_ref().filter(|_| mesh.ptr("poly_offset_indices").is_none())?;
            Some(p.iter().map(|p| p[2] >> 16 & 1 == 0).collect())
        })
        .unwrap_or_else(|| vec![false; faces]);
    let slot: Vec<u32> = raw
        .attr("material_index", faces, int)
        .or_else(|| Some(old_faces.as_ref()?.iter().map(|p| p[2] & 0xffff).collect()))
        .unwrap_or_else(|| vec![0; faces]);
    // Before 4.1 sharp edges, and the angle that makes them, only counted
    // with the mesh's own Auto Smooth on.
    let auto = version < 401 && mesh.flags("flag") & 1 << 5 != 0;
    let marked = (version >= 401 || auto).then(|| {
        raw.attr("sharp_edge", edges, bool_).or_else(|| {
            // MEdge: v1, v2, crease and bevel weight (char), flag (short).
            let e = raw.old(MEDGE, "MEdge", edges, u32s::<12, 3>)?;
            Some(e.iter().map(|e| e[2] >> 16 & 1 << 9 != 0).collect())
        })
    });
    let marked: Option<Vec<bool>> = marked.flatten();
    let angle = if auto { mesh.float("smoothresh").map(|a| a as f32) } else { smooth_by };
    let min_cos = angle.filter(|&a| a < 3.14).map(f32::cos);

    let ring = |f: usize| ranges[f].0..ranges[f].1;
    let mut points = Vec::new();
    let mut face_normal = Vec::with_capacity(faces);
    for f in 0..faces {
        points.clear();
        points.extend(corner_vert[ring(f)].iter().map(|&v| pos[v as usize]));
        face_normal.push(if points.len() < 3 { Vec3::ZERO } else { poly::normal(&points).normalize_or_zero() });
    }

    // Corners of one vertex share a normal where the edge between their
    // faces is smooth: join them (union-find).
    let mut root: Vec<u32> = (0..corners as u32).collect();
    fn find(root: &mut [u32], mut i: u32) -> u32 {
        while root[i as usize] != i {
            root[i as usize] = root[root[i as usize] as usize];
            i = root[i as usize];
        }
        i
    }
    const NONE: u32 = u32::MAX;
    // Per edge its first two uses, as (corner, next corner, face).
    let mut uses = vec![([(NONE, 0u32, 0u32); 2], 0u32); edges];
    for f in (0..faces).filter(|&f| !flat[f]) {
        for c in ring(f) {
            let next = if c + 1 == ranges[f].1 { ranges[f].0 } else { c + 1 };
            let (u, n) = &mut uses[corner_edge[c] as usize];
            if let Some(u) = u.get_mut(*n as usize) {
                *u = (c as u32, next as u32, f as u32);
            }
            *n += 1;
        }
    }
    for (e, ([a, b], n)) in uses.iter().enumerate() {
        if *n != 2 || marked.as_ref().is_some_and(|m| m[e]) {
            continue;
        }
        if min_cos.is_some_and(|m| face_normal[a.2 as usize].dot(face_normal[b.2 as usize]) < m) {
            continue;
        }
        // Faces wound against each other have no smooth edge between them.
        for (x, y) in [(a.0, b.1), (a.1, b.0)] {
            if corner_vert[x as usize] == corner_vert[y as usize] {
                let (x, y) = (find(&mut root, x), find(&mut root, y));
                root[x as usize] = y;
            }
        }
    }
    drop(uses);

    // A normal per group: its faces' normals, weighted by their angles.
    let mut sums = vec![Vec3::ZERO; corners];
    for f in (0..faces).filter(|&f| !flat[f]) {
        let r = ring(f);
        let at = |c: usize| pos[corner_vert[c] as usize];
        for c in r.clone() {
            let prev = if c == r.start { r.end - 1 } else { c - 1 };
            let next = if c + 1 == r.end { r.start } else { c + 1 };
            let (u, v) = ((at(prev) - at(c)).normalize_or_zero(), (at(next) - at(c)).normalize_or_zero());
            let g = find(&mut root, c as u32);
            sums[g as usize] += face_normal[f] * u.dot(v).clamp(-1.0, 1.0).acos();
        }
    }

    let mut out = Mesh::default();
    let mut computed = Vec::new();
    // The vertex each group has become, per colour where a group has several.
    let mut vertex = vec![(NONE, 0u32); corners];
    let mut more: FxHashMap<(u32, u32), u32> = FxHashMap::default();
    let mut ids: Vec<u32> = Vec::new();
    for f in 0..faces {
        let r = ring(f);
        if r.len() < 3 {
            continue;
        }
        let color = colors[(slot[f] as usize).min(colors.len() - 1)];
        points.clear();
        ids.clear();
        for c in r {
            let p = pos[corner_vert[c] as usize];
            let g = if flat[f] { c as u32 } else { find(&mut root, c as u32) };
            let mut add = || {
                let n = if flat[f] { face_normal[f] } else { sums[g as usize].try_normalize().unwrap_or(face_normal[f]) };
                out.positions.push(p.to_array());
                out.normals.push(if n == Vec3::ZERO { [0.0, 0.0, 1.0] } else { n.to_array() });
                out.colors.push(color);
                computed.push(flat[f]);
                out.positions.len() as u32 - 1
            };
            let known = &mut vertex[g as usize];
            let id = if known.0 == NONE {
                *known = (add(), color);
                known.0
            } else if known.1 == color {
                known.0
            } else {
                *more.entry((g, color)).or_insert_with(add)
            };
            points.push(p);
            ids.push(id);
        }
        poly::triangulate(&points, face_normal[f], |t| out.indices.extend(t.map(|k| ids[k])));
    }
    let computed = if computed.contains(&true) { &computed[..] } else { &[] };
    out.lines = feature_edges(&out.positions, &out.normals, &out.indices, computed, CREASE, CREASE_FLAT);
    Ok(out)
}
