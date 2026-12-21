//! `stepper-bench <files...>`: load each file headlessly and report timings
//! and tessellation health. Use `-v` to print the first face errors.

use std::path::PathBuf;
use stepper_loader::stepper_kernel::TessOptions;

fn main() {
    let mut verbose = false;
    let mut files: Vec<PathBuf> = Vec::new();
    for a in std::env::args().skip(1) {
        if a == "-v" {
            verbose = true;
        } else {
            files.push(a.into());
        }
    }
    if files.is_empty() {
        eprintln!("usage: stepper-bench [-v] <file.step|file.x_t>...");
        std::process::exit(2);
    }
    let opts = TessOptions::default();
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
            }
            Err(e) => println!("{:<48} ERROR {e}", f.display()),
        }
    }
}
