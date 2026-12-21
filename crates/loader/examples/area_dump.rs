//! Per-part mesh area and signed volume, for A/B checks of tessellator
//! changes: holes and overlaps change the area, flipped triangles the volume.
//! `cargo run --release -p stepper-loader --example area_dump -- file.step`
use rayon::prelude::*;
use stepper_kernel::{tessellate, TessOptions};

fn main() {
    let path = std::env::args().nth(1).expect("file");
    let buf = std::fs::read(&path).unwrap();
    let Ok((model, _)) = stepper_step::read(&buf) else {
        return;
    };
    let mut lo = glam::DVec3::splat(f64::MAX);
    let mut hi = glam::DVec3::splat(f64::MIN);
    for p in &model.parts {
        if let Some((a, b)) = p.brep.bounds() {
            lo = lo.min(a);
            hi = hi.max(b);
        }
    }
    let mut opts = TessOptions::default();
    opts.chord_tol = Some((hi - lo).length() * 5e-4 / model.unit_to_mm.max(1e-12));
    let rows: Vec<(f64, f64, usize, usize)> = model
        .parts
        .par_iter()
        .map(|p| {
            let (m, st) = tessellate(&p.brep, p.color, &opts);
            let (mut area, mut vol) = (0.0f64, 0.0f64);
            for t in m.indices.chunks_exact(3) {
                let v = |i: u32| glam::DVec3::from(m.positions[i as usize].map(|x| x as f64));
                let (a, b, c) = (v(t[0]), v(t[1]), v(t[2]));
                area += 0.5 * (b - a).cross(c - a).length();
                vol += a.dot(b.cross(c)) / 6.0;
            }
            (area, vol, m.triangle_count(), st.failed_faces)
        })
        .collect();
    for (i, (a, v, t, f)) in rows.iter().enumerate() {
        println!("{i}\t{a:.6e}\t{v:.6e}\t{t}\t{f}");
    }
}
