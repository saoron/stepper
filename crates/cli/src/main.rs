//! `stepper-bench <files...>`: load each file headlessly and report timings
//! and tessellation health. Use `-v` to print the first face errors and
//! `--instances` to list every placed part with its world bounds.
//! `--repeat N` loads each file N times and prints min / median per phase
//! (useful for stable numbers and for attaching a sampling profiler).

use std::path::PathBuf;
use stepper_loader::stepper_kernel::TessOptions;

fn main() {
    let mut verbose = false;
    let mut dump = false;
    let mut repeat = 0usize;
    let mut files: Vec<PathBuf> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--repeat" {
            repeat = args.next().and_then(|n| n.parse().ok()).unwrap_or(10);
        } else if a == "-v" {
            verbose = true;
        } else if a == "--instances" {
            dump = true;
        } else {
            files.push(a.into());
        }
    }
    if files.is_empty() {
        eprintln!("usage: stepper-bench [-v] [--instances] <file.step|file.x_t|file.dxf|file.glb|file.stl|file.blend>...");
        std::process::exit(2);
    }
    let opts = TessOptions::default();
    if repeat > 0 {
        for f in &files {
            let mut rows: Vec<[f64; 5]> = Vec::new();
            for _ in 0..repeat {
                let t = std::time::Instant::now();
                let scene = match stepper_loader::load_path(f, &opts) {
                    Ok(s) => s,
                    Err(e) => {
                        println!("{} ERROR {e}", f.display());
                        break;
                    }
                };
                let s = &scene.stats;
                let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
                // Includes dropping the scene, as the app does (off-thread there).
                drop(scene.meshes);
                rows.push([ms(s.parse), ms(s.build), ms(s.tessellate), ms(s.total), t.elapsed().as_secs_f64() * 1000.0]);
            }
            if rows.is_empty() {
                continue;
            }
            let stat = |i: usize| {
                let mut v: Vec<f64> = rows.iter().map(|r| r[i]).collect();
                v.sort_by(f64::total_cmp);
                (v[0], v[v.len() / 2])
            };
            let names = ["parse", "build", "tess", "total", "wall"];
            let parts: Vec<String> = (0..5)
                .map(|i| {
                    let (mn, md) = stat(i);
                    format!("{} {:.1}/{:.1}", names[i], mn, md)
                })
                .collect();
            println!("{} x{repeat} (min/median ms): {}", f.file_name().unwrap().to_string_lossy(), parts.join("  "));
        }
        return;
    }
    for f in &files {
        match stepper_loader::load_path(f, &opts) {
            Ok(scene) => {
                let s = &scene.stats;
                let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
                println!(
                    "{:<48} {:>7.1}MB {:>9} | parse {:>7.1} build {:>6.1} tess {:>7.1} total {:>7.1} ms | parts {:>5} inst {:>6} faces {:>7} failed {:>5} ({:.2}%) tris {:>9}",
                    f.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .chars()
                        .take(48)
                        .collect::<String>(),
                    s.bytes as f64 / 1e6,
                    s.format,
                    ms(s.parse),
                    ms(s.build),
                    ms(s.tessellate),
                    ms(s.total),
                    s.parts,
                    s.instances,
                    s.tess.faces,
                    s.tess.failed_faces,
                    100.0 * s.tess.failed_faces as f64 / s.tess.faces.max(1) as f64,
                    s.tess.triangles
                );
                if verbose {
                    for e in &s.tess.first_errors {
                        println!("    face error: {e}");
                    }
                    for w in &s.warnings {
                        println!("    warning: {w}");
                    }
                    if let Some((lo, hi)) = scene.bounds {
                        println!("    bounds mm: {lo:?} .. {hi:?}");
                    }
                }
                if dump {
                    for (i, inst) in scene.instances.iter().enumerate() {
                        let Some((lo, hi)) = scene.meshes[inst.mesh as usize].bounds() else {
                            continue;
                        };
                        let (mut a, mut b) =
                            (glam::Vec3::splat(f32::MAX), glam::Vec3::splat(f32::MIN));
                        for c in 0..8 {
                            let p = glam::Vec3::new(
                                if c & 1 == 0 { lo[0] } else { hi[0] },
                                if c & 2 == 0 { lo[1] } else { hi[1] },
                                if c & 4 == 0 { lo[2] } else { hi[2] },
                            );
                            let w = inst.transform.transform_point3(p);
                            a = a.min(w);
                            b = b.max(w);
                        }
                        let mut path = Vec::new();
                        let mut n = Some(inst.node);
                        while let Some(x) = n {
                            path.push(scene.nodes[x as usize].name.as_str());
                            n = scene.nodes[x as usize].parent;
                        }
                        path.reverse();
                        println!(
                            "    inst {i:>5} mesh {:>5} [{:9.2} {:9.2} {:9.2}] .. [{:9.2} {:9.2} {:9.2}] {}",
                            inst.mesh,
                            a.x,
                            a.y,
                            a.z,
                            b.x,
                            b.y,
                            b.z,
                            path.join(" / ")
                        );
                    }
                }
            }
            Err(e) => println!("{:<48} ERROR {e}", f.display()),
        }
    }
}
