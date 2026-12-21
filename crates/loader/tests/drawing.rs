//! End-to-end load of the public test drawing (scripts/make_test_drawing.py),
//! as ASCII and as binary DXF.

use std::path::Path;
use stepper_kernel::TessOptions;
use stepper_loader::Scene;

fn load(name: &str) -> Scene {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    stepper_loader::load_path(&path, &TessOptions::default()).expect("load")
}

fn names<'a>(scene: &'a Scene, ids: &[u32]) -> Vec<&'a str> {
    ids.iter()
        .map(|&n| scene.nodes[n as usize].name.as_str())
        .collect()
}

fn triangles(scene: &Scene) -> usize {
    scene
        .instances
        .iter()
        .map(|i| scene.meshes[i.mesh as usize].triangle_count())
        .sum()
}

#[test]
fn drawing_layers_blocks_and_bounds() {
    let scene = load("drawing.dxf");
    assert_eq!(scene.stats.format, "DXF");
    assert!(scene.plan, "a flat drawing opens in plan view");
    assert!(scene.stats.warnings.is_empty(), "{:?}", scene.stats.warnings);

    // The tree: one node per layer, in table order; off and frozen layers
    // are there but start hidden.
    assert_eq!(names(&scene, &scene.roots), ["drawing"]);
    let root = &scene.nodes[scene.roots[0] as usize];
    assert_eq!(
        names(&scene, &root.children),
        ["Outline", "Holes", "Hatch", "Text", "Dims", "Fill", "Construction", "Frozen"]
    );
    let hidden: Vec<&str> = root
        .children
        .iter()
        .filter(|&&n| scene.nodes[n as usize].hidden)
        .map(|&n| scene.nodes[n as usize].name.as_str())
        .collect();
    assert_eq!(hidden, ["Construction", "Frozen"]);

    // Holes: four bolt symbols (each with its attribute text) and a 3 x 2
    // pin array, all instancing shared block meshes.
    let holes = &scene.nodes[root.children[1] as usize];
    assert_eq!(names(&scene, &holes.children), ["BOLT", "BOLT", "BOLT", "BOLT", "PIN"]);
    let bolt_mesh = |n: u32| scene.instances[scene.nodes[n as usize].instances[0] as usize].mesh;
    assert!(holes.children[..4].iter().all(|&n| bolt_mesh(n) == bolt_mesh(holes.children[0])));
    let pins = &scene.nodes[holes.children[4] as usize];
    assert_eq!(pins.instances.len(), 6);

    // Every layer has geometry; fills and text are triangles, linework lines.
    for &n in &root.children {
        let node = &scene.nodes[n as usize];
        assert!(!node.instances.is_empty() || !node.children.is_empty(), "{}", node.name);
    }
    let fill = &scene.meshes[scene.instances[scene.nodes[root.children[5] as usize].instances[0] as usize].mesh as usize];
    assert!(fill.triangle_count() > 0 && fill.flat_order.iter().all(|&o| o >= 0.0));
    let outline = &scene.meshes[scene.instances[scene.nodes[root.children[0] as usize].instances[0] as usize].mesh as usize];
    assert!(!outline.wires.is_empty() && outline.triangle_count() == 0);

    // Extents in mm: the plate is 120 x 80; the dimension line sits at 90,
    // the notes below the title reach under -30.
    let (lo, hi) = scene.bounds.expect("bounds");
    assert!((lo[0] + 0.1).abs() < 0.2 && (hi[0] - 120.1).abs() < 0.2, "{lo:?} {hi:?}");
    assert!(hi[1] > 90.0 && hi[1] < 91.0, "{hi:?}");
    assert!(lo[1] < -30.0 && lo[1] > -40.0, "{lo:?}");
    assert_eq!((lo[2], hi[2]), (0.0, 0.0));
}

#[test]
fn binary_dxf_matches_ascii() {
    let a = load("drawing.dxf");
    let b = load("drawing-binary.dxf");
    assert_eq!(a.meshes.len(), b.meshes.len());
    assert_eq!(a.instances.len(), b.instances.len());
    assert_eq!(triangles(&a), triangles(&b));
    let wires = |s: &Scene| s.meshes.iter().map(|m| m.wires.len()).sum::<usize>();
    assert_eq!(wires(&a), wires(&b));
    assert_eq!(a.bounds, b.bounds);
}
