//! Per-face mesh area of one part (A/B checks): `face_dump file.step PART`
use stepper_kernel::{tessellate, Surface, TessOptions};

fn main() {
    let mut a = std::env::args().skip(1);
    let path = a.next().expect("file");
    let pi: usize = a.next().and_then(|s| s.parse().ok()).expect("part");
    let k: f64 = a.next().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let buf = std::fs::read(&path).unwrap();
    let (model, _) = stepper_step::read(&buf).unwrap();
    let mut lo = glam::DVec3::splat(f64::MAX);
    let mut hi = glam::DVec3::splat(f64::MIN);
    for p in &model.parts {
        if let Some((a, b)) = p.brep.bounds() {
            lo = lo.min(a);
            hi = hi.max(b);
        }
    }
    let mut opts = TessOptions::default();
    opts.chord_tol = Some(k * (hi - lo).length() * 5e-4 / model.unit_to_mm.max(1e-12));
    let p = &model.parts[pi];
    // Boundary polylines exactly as the tessellator discretizes them.
    let diag = p.brep.bounds().map(|(lo, hi)| (hi - lo).length()).unwrap_or(1.0).max(1e-9);
    let tol = opts.chord_tol.unwrap().min(diag * opts.rel_tol * 4.0).max(diag * 1e-6);
    let edge_pts: Vec<Vec<glam::DVec3>> = p
        .brep
        .edges
        .iter()
        .map(|e| {
            let (p0, p1) = (p.brep.vertices[e.v0 as usize], p.brep.vertices[e.v1 as usize]);
            match e.curve {
                Some(c) => {
                    let closed = e.v0 == e.v1 || p0.distance(p1) <= diag * 1e-12;
                    stepper_kernel::curve::discretize(&p.brep.curves[c as usize], p0, p1, e.same_sense, closed, tol, opts.angle_tol)
                }
                None => vec![p0, p1],
            }
        })
        .collect();
    for (fi, f) in p.brep.faces.iter().enumerate() {
        let mut vb = glam::DVec3::ZERO;
        for l in &f.loops {
            let mut poly: Vec<glam::DVec3> = Vec::new();
            for &(e, fwd) in &l.edges {
                let mut q = edge_pts[e as usize].clone();
                if !fwd {
                    q.reverse();
                }
                poly.extend(q);
            }
            for i in 0..poly.len() {
                vb += 0.5 * poly[i].cross(poly[(i + 1) % poly.len()]);
            }
        }
        let mut b = p.brep.clone();
        b.faces = vec![f.clone()];
        b.triangles.clear();
        b.wires.clear();
        let (m, st) = tessellate(&b, None, &opts);
        let mut area = 0.0f64;
        let mut va = glam::DVec3::ZERO;
        for t in m.indices.chunks_exact(3) {
            let v = |i: u32| glam::DVec3::from(m.positions[i as usize].map(|x| x as f64));
            let c = 0.5 * (v(t[1]) - v(t[0])).cross(v(t[2]) - v(t[0]));
            area += c.length();
            va += c;
        }
        let kind = match &p.brep.surfaces[f.surface as usize] {
            Surface::Plane(_) => "plane",
            Surface::Cylinder { .. } => "cyl",
            Surface::Cone { .. } => "cone",
            Surface::Sphere { .. } => "sphere",
            Surface::Torus { .. } => "torus",
            Surface::Nurbs(_) => "nurbs",
            Surface::Revolution(_) => "rev",
            Surface::Extrusion(_) => "extr",
            Surface::Offset(_) => "offset",
        };
        let nb: usize = f.loops.iter().map(|l| l.edges.len()).sum();
        println!("{fi}\t{kind}\t{}\t{nb}\t{area:.6e}\t{}\t{}\t{:.6e}\t{:.6e}\t{:.6e}\t{:.6e}\t{:.6e}\t{:.6e}", f.loops.len(), m.triangle_count(), st.failed_faces, va.x, va.y, va.z, vb.x, vb.y, vb.z);
    }
}
