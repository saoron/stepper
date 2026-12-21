//! End-to-end load of the public test assembly (scripts/make_test_model.py).

use std::path::Path;
use stepper_kernel::TessOptions;

#[test]
fn stairs_assembly() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/stairs.step");
    let scene = stepper_loader::load_path(&path, &TessOptions::default()).expect("load");

    assert_eq!(scene.stats.parts, 3);
    assert_eq!(scene.instances.len(), 12);
    let triangles: usize = scene
        .instances
        .iter()
        .map(|i| scene.meshes[i.mesh as usize].indices.len() / 3)
        .sum();
    assert_eq!(triangles, 144);

    // Tree: the assembly, with the plate, the stairs (ten blocks) and the cube.
    let names = |ids: &[u32]| -> Vec<&str> {
        ids.iter()
            .map(|&n| scene.nodes[n as usize].name.as_str())
            .collect()
    };
    assert_eq!(names(&scene.roots), ["Stepper test assembly"]);
    let top = &scene.nodes[scene.roots[0] as usize];
    assert_eq!(names(&top.children), ["Base plate", "Stairs", "Cube"]);
    let stairs = &scene.nodes[top.children[1] as usize];
    assert_eq!(stairs.children.len(), 10);

    // Placements: the plate at the origin, and the tallest column of the
    // stairs four 12 mm blocks on the 6 mm plate: 140 x 80 x 54 in all.
    let (lo, hi) = scene.bounds.expect("bounds");
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
    assert!(close(lo, [0.0, 0.0, 0.0]), "min {lo:?}");
    assert!(close(hi, [140.0, 80.0, 54.0]), "max {hi:?}");

    // Colours reach the vertices: the cube is the brand sky blue.
    let cube = scene
        .instances
        .iter()
        .find(|i| scene.nodes[i.node as usize].name == "Cube")
        .expect("cube instance");
    let rgba = scene.meshes[cube.mesh as usize].colors[0].to_le_bytes();
    assert_eq!(&rgba[..3], &[0, 153, 246]);
}
