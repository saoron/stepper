//! End-to-end load of the public test model (scripts/make_test_glb.py), as
//! plain GLB and compressed with meshopt (EXT codec version 0, KHR version 1).

use std::path::Path;
use stepper_kernel::{Mesh, TessOptions};
use stepper_loader::Scene;

fn load(name: &str) -> Scene {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    stepper_loader::load_path(&path, &TessOptions::default()).expect("load")
}

fn node(scene: &Scene, name: &str) -> u32 {
    scene
        .nodes
        .iter()
        .position(|n| n.name == name)
        .unwrap_or_else(|| panic!("no node {name}")) as u32
}

fn names(scene: &Scene, ids: &[u32]) -> Vec<String> {
    ids.iter()
        .map(|&n| scene.nodes[n as usize].name.clone())
        .collect()
}

/// The mesh the node's first instance draws.
fn mesh<'a>(scene: &'a Scene, name: &str) -> &'a Mesh {
    let n = &scene.nodes[node(scene, name) as usize];
    let i = n.instances[0];
    &scene.meshes[scene.instances[i as usize].mesh as usize]
}

fn rgba(c: u32) -> [u8; 4] {
    c.to_le_bytes()
}

fn srgb(linear: f32) -> u8 {
    let s = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5) as u8
}

fn close(a: u8, b: u8) -> bool {
    a.abs_diff(b) <= 1
}

fn triangles(scene: &Scene) -> usize {
    scene
        .instances
        .iter()
        .map(|i| scene.meshes[i.mesh as usize].triangle_count())
        .sum()
}

#[test]
fn assembly_tree_materials_and_geometry() {
    let s = load("assembly.glb");
    assert_eq!(s.stats.format, "glTF");

    // Two scene roots under one named after the file.
    assert_eq!(names(&s, &s.roots), ["assembly"]);
    let root = &s.nodes[s.roots[0] as usize];
    assert_eq!(names(&s, &root.children), ["Base plate", "Outline"]);
    let plate = &s.nodes[node(&s, "Base plate") as usize];
    assert_eq!(
        names(&s, &plate.children),
        [
            "Bolts",
            "Block A",
            "Block B",
            "Knob",
            "Cover",
            "Indicator",
            "Dial",
            "Wedge",
            "Clearance envelope"
        ]
    );

    // KHR_node_visibility.
    assert!(s.nodes[node(&s, "Clearance envelope") as usize].hidden);
    assert!(!s.nodes[node(&s, "Knob") as usize].hidden);

    // EXT_mesh_gpu_instancing, and one mesh used by two nodes.
    assert_eq!(s.nodes[node(&s, "Bolts") as usize].instances.len(), 4);
    let mesh_of = |n: &str| {
        let i = s.nodes[node(&s, n) as usize].instances[0];
        s.instances[i as usize].mesh
    };
    assert_eq!(mesh_of("Block A"), mesh_of("Block B"));
    assert_eq!(s.instances.len(), 14);
    assert_eq!(triangles(&s), 1148);

    // Metres, Y-up -> millimetres, Z-up.
    let (lo, hi) = s.bounds.expect("bounds");
    for (got, want) in lo.iter().chain(&hi).zip([-50.0, -30.0, 0.0, 50.0, 30.0, 30.0]) {
        assert!((got - want).abs() < 1e-3, "bounds {lo:?} {hi:?}");
    }

    // Materials: linear factors arrive as sRGB; only BLEND keeps alpha.
    let c = rgba(mesh(&s, "Base plate").colors[0]);
    assert!(close(c[0], srgb(0.42)) && close(c[1], srgb(0.45)) && close(c[2], srgb(0.5)));
    assert_eq!(c[3], 255);
    assert_eq!(rgba(mesh(&s, "Cover").colors[0])[3], 89);
    assert_eq!(rgba(mesh(&s, "Knob").colors[0])[3], 255);
    // The cover's second primitive is cut away by MASK.
    assert_eq!(mesh(&s, "Cover").triangle_count(), 12);
    // No material, no COLOR_0: the part colour.
    assert_eq!(
        rgba(mesh(&s, "Clearance envelope").colors[0]),
        [179, 184, 194, 255]
    );
    // COLOR_0 (linear) on a quantized strip: red at one end, green at the other.
    let ind = mesh(&s, "Indicator");
    assert_eq!(ind.triangle_count(), 20);
    let first = rgba(ind.colors[0]);
    let last = rgba(*ind.colors.last().unwrap());
    assert!(first[0] == 255 && first[1] == 0, "{first:?}");
    assert!(last[0] == 0 && last[1] == 255, "{last:?}");

    // Without normals: flat, each triangle with its own corners.
    let bolt = mesh(&s, "Bolts");
    assert_eq!(bolt.triangle_count(), 20);
    assert_eq!(bolt.positions.len(), 60);
    // The sparse accessor lowered two corners.
    let wedge = mesh(&s, "Wedge");
    assert!(
        wedge
            .positions
            .iter()
            .any(|p| (p[1] + 0.002).abs() < 1e-6 && (p[2] + 0.006).abs() < 1e-6)
    );
    // Fan.
    assert_eq!(mesh(&s, "Dial").triangle_count(), 16);

    // Feature edges: a box has twelve; a smooth sphere none.
    assert_eq!(mesh(&s, "Base plate").lines.len(), 24);
    assert!(mesh(&s, "Knob").lines.is_empty());

    // A line loop is drawn as wires; points are reported, not drawn.
    let outline = mesh(&s, "Outline");
    assert_eq!(outline.wires.len(), 8);
    assert_eq!(outline.triangle_count(), 0);
    assert_eq!(s.stats.warnings.len(), 1, "{:?}", s.stats.warnings);
    assert!(s.stats.warnings[0].contains("points are not drawn"));
}

/// Each instance's triangles in world space, as centroids: the triangle
/// codec may start a triangle at another corner.
fn centroids(s: &Scene) -> Vec<(String, Vec<[f32; 3]>)> {
    s.instances
        .iter()
        .map(|inst| {
            let m = &s.meshes[inst.mesh as usize];
            let v: Vec<[f32; 3]> = m
                .indices
                .chunks_exact(3)
                .map(|t| {
                    let c = t.iter().fold(glam::Vec3::ZERO, |a, &k| {
                        a + glam::Vec3::from(m.positions[k as usize])
                    }) / 3.0;
                    inst.transform.transform_point3(c).to_array()
                })
                .collect();
            (s.nodes[inst.node as usize].name.clone(), v)
        })
        .collect()
}

#[test]
fn meshopt_matches_plain() {
    let plain = load("assembly.glb");
    for file in ["assembly-meshopt.glb", "assembly-meshopt-v1.glb"] {
        let s = load(file);
        assert!(s.stats.warnings.len() == 1, "{file}: {:?}", s.stats.warnings);
        assert_eq!(s.nodes.len(), plain.nodes.len(), "{file}");
        for (a, b) in s.nodes.iter().zip(&plain.nodes).skip(1) {
            assert_eq!(a.name, b.name, "{file}");
            assert_eq!(a.instances.len(), b.instances.len(), "{file}: {}", a.name);
            assert_eq!(a.hidden, b.hidden, "{file}: {}", a.name);
        }
        assert_eq!(triangles(&s), triangles(&plain), "{file}");

        // Positions survive within the filters' quantization (12-bit
        // quaternions turn the bolts a little); well under 0.1 mm.
        for ((name, got), (_, want)) in centroids(&s).iter().zip(&centroids(&plain)) {
            assert_eq!(got.len(), want.len(), "{file}: {name}");
            let far = |a: &[[f32; 3]], b: &[[f32; 3]]| {
                a.iter()
                    .map(|g| {
                        b.iter()
                            .map(|w| (0..3).map(|k| (g[k] - w[k]).abs()).fold(0.0, f32::max))
                            .fold(f32::MAX, f32::min)
                    })
                    .fold(0.0, f32::max)
            };
            let d = far(got, want).max(far(want, got));
            assert!(d < 0.05, "{file}: {name} is {d} mm off");
        }

        // Octahedral normals: unit length, near the originals.
        let (m, p) = (mesh(&s, "Knob"), mesh(&plain, "Knob"));
        for (a, b) in m.normals.iter().zip(&p.normals) {
            let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            assert!(dot > 0.99, "{file}: normal {a:?} vs {b:?}");
        }
        // Colours: the colour filter (v1) stores Co and Cg a bit short, so
        // a channel may move by one linear step (a few in sRGB).
        let (a, b) = (&mesh(&s, "Indicator").colors, &mesh(&plain, "Indicator").colors);
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            let (x, y) = (rgba(*x), rgba(*y));
            assert!((0..4).all(|k| x[k].abs_diff(y[k]) <= 3), "{file}: {x:?} vs {y:?}");
        }
        assert_eq!(mesh(&s, "Cover").colors, mesh(&plain, "Cover").colors);
    }
}
