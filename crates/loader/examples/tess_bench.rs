//! Tessellation micro benchmark: parse once, tessellate many times.
//! `cargo run --release -p stepper-loader --example tess_bench -- file.step [N]`
use rayon::prelude::*;
use std::time::Instant;
use stepper_kernel::{tessellate, TessOptions};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("file");
    let n: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);
    let buf = std::fs::read(&path).unwrap();
    let (model, _) = stepper_step::read(&buf).unwrap();
    // Same tolerance rule as the loader (approximate world diagonal from part bounds).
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

    // Optional: hammer a single part (for profiling): third argument = part index.
    if let Some(pi) = args.next().and_then(|s| s.parse::<usize>().ok()) {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
        let p = &model.parts[pi];
        let t = Instant::now();
        pool.install(|| {
            for _ in 0..n {
                let _ = tessellate(&p.brep, p.color, &opts);
            }
        });
        println!("part {pi}: {:.2} ms each", t.elapsed().as_secs_f64() * 1e3 / n as f64);
        return;
    }
    let mut wall = Vec::new();
    for _ in 0..n {
        let t = Instant::now();
        let r: Vec<_> = model.parts.par_iter().map(|p| tessellate(&p.brep, p.color, &opts)).collect();
        wall.push(t.elapsed().as_secs_f64() * 1e3);
        drop(r);
    }
    wall.sort_by(f64::total_cmp);

    // Total CPU work and heaviest parts, single-threaded.
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let mut per: Vec<(f64, usize, usize, usize)> = pool.install(|| {
        model
            .parts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let t = Instant::now();
                let (m, _) = tessellate(&p.brep, p.color, &opts);
                (t.elapsed().as_secs_f64() * 1e3, i, p.brep.faces.len(), m.triangle_count())
            })
            .collect()
    });
    let total: f64 = per.iter().map(|x| x.0).sum();
    per.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("parallel wall min/median {:.1}/{:.1} ms; single-thread total {:.1} ms over {} parts", wall[0], wall[wall.len() / 2], total, per.len());
    for (ms, i, faces, tris) in per.iter().take(12) {
        println!("  {:7.2} ms  part {:4} {:<40} faces {:6} tris {:7}", ms, i, model.parts[*i].name.chars().take(40).collect::<String>(), faces, tris);
    }
}
