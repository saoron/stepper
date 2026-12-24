//! End-to-end load of the public test model (scripts/make_test_stl.py), as
//! ASCII and as binary STL.

use std::path::Path;
use stepper_kernel::TessOptions;
use stepper_loader::{Format, Scene, detect};

fn load(name: &str) -> Scene {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    let bytes = std::fs::read(&path).unwrap();
    // Told by its content, whatever the file is called.
    assert_eq!(detect(&bytes, None), Some(Format::Stl));
    let s = stepper_loader::load_path(&path, &TessOptions::default()).expect("load");
    assert_eq!(s.stats.format, "STL");
    assert!(s.stats.warnings.is_empty(), "{:?}", s.stats.warnings);
    assert_eq!(s.stats.tess.triangles, 12 + 4 * 32);
    assert_eq!(s.bounds, Some(([0.0; 3], [40.0, 20.0, 25.0])));
    assert!(!s.plan);
    s
}

#[test]
fn ascii_solids_become_nodes() {
    let s = load("solids.stl");
    let names: Vec<&str> = s.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["solids", "Block", "Pin"]);
    assert_eq!(s.roots, [0]);
    assert_eq!(s.nodes[0].children, [1, 2]);
    assert_eq!(s.instance_bounds[1], ([15.0, 5.0, 10.0], [25.0, 15.0, 25.0]));
    // The block's 12 edges; the pin's two rims, without lines down its side.
    assert_eq!(s.meshes[0].lines.len() / 2, 12);
    assert_eq!(s.meshes[1].lines.len() / 2, 64);
}

#[test]
fn binary_is_one_coloured_part() {
    let s = load("solids-binary.stl");
    assert_eq!(s.nodes.len(), 1);
    assert_eq!(s.nodes[0].name, "solids-binary");
    let colors = &s.meshes[0].colors;
    assert_eq!(colors[0].to_le_bytes(), [0, 0, 255, 255]);
    assert_eq!(colors[12 * 3].to_le_bytes(), [255, 0, 0, 255]);
}
