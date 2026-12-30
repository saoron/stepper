//! End-to-end load of the test model (scripts/make_test_blend.py), as saved
//! by versions of Blender that store meshes and files differently.

use std::path::Path;
use stepper_kernel::{Mesh, TessOptions};
use stepper_loader::{Scene, load_path};

const FILES: [&str; 4] = ["assembly-34.blend", "assembly-40.blend", "assembly-43.blend", "assembly-53.blend"];

fn path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(name)
}

fn for_each(check: impl Fn(&Scene, &str)) {
    for f in FILES {
        let s = load_path(&path(f), &TessOptions::default()).unwrap_or_else(|e| panic!("{f}: {e}"));
        check(&s, f);
    }
}

fn node(s: &Scene, name: &str) -> usize {
    s.nodes.iter().position(|n| n.name == name).unwrap_or_else(|| panic!("no node {name}"))
}

fn children(s: &Scene, node: usize) -> Vec<&str> {
    s.nodes[node].children.iter().map(|&c| s.nodes[c as usize].name.as_str()).collect()
}

fn mesh<'a>(s: &'a Scene, name: &str) -> &'a Mesh {
    &s.meshes[s.instances[s.nodes[node(s, name)].instances[0] as usize].mesh as usize]
}

fn assert_bounds(s: &Scene, name: &str, want: [[f32; 3]; 2], file: &str) {
    let (lo, hi) = s.instance_bounds[s.nodes[node(s, name)].instances[0] as usize];
    for (g, w) in lo.iter().chain(&hi).zip(want.as_flattened()) {
        assert!((g - w).abs() < 1e-2, "{file}: {name} is at {lo:?} {hi:?}");
    }
}

fn close(got: u32, want: [f32; 4]) -> bool {
    let want = stepper_kernel::mesh::pack_linear(want).to_le_bytes();
    got.to_le_bytes().iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1)
}

#[test]
fn tree_and_hidden_parts() {
    for_each(|s, f| {
        assert_eq!(s.stats.format, "Blender");
        // Cameras, empty collections and other scenes are left out.
        assert_eq!(children(s, 0), ["Body", "Spare", "Studio"], "{f}");
        assert_eq!(children(s, node(s, "Trim")), ["Post", "Nut", "Arm"], "{f}");
        assert_eq!(children(s, node(s, "Arm")), ["Tip"], "{f}");
        assert_eq!(children(s, node(s, "Screw 2")), ["Head"], "{f}");
        let hidden: Vec<&str> = s.nodes.iter().filter(|n| n.hidden).map(|n| n.name.as_str()).collect();
        assert_eq!(hidden, ["Spare", "Studio", "Hidden"], "{f}");
        let w = &s.stats.warnings;
        assert_eq!(w.len(), 2, "{f}: {w:?}");
        assert!(w[0].contains("Other") && w[1].contains("Mirror (1)"), "{f}: {w:?}");
    });
}

#[test]
fn units_and_transforms() {
    for_each(|s, f| {
        // Centimetres.
        assert_bounds(s, "Plate", [[0., 0., 0.], [100., 100., 10.]], f);
        assert_bounds(s, "Arm", [[-10., -60., 0.], [10., -40., 20.]], f);
        assert_bounds(s, "Tip", [[-5., -35., 0.], [5., -25., 10.]], f);
        // The first screw's head, placed by its collection's offset.
        assert_bounds(s, "Head", [[45., -85., 0.], [55., -75., 5.]], f);
        let of = |n| s.instances[s.nodes[node(s, n)].instances[0] as usize].mesh;
        assert_eq!(of("Block A"), of("Block C"), "{f}");
        assert_ne!(of("Block A"), of("Block B"), "{f}");
    });
}

#[test]
fn materials() {
    for_each(|s, f| {
        let plate = mesh(s, "Plate");
        assert!(close(plate.colors[0], [0.8, 0.1, 0.05, 1.0]), "{f}");
        let blue = plate.colors.iter().filter(|&&c| close(c, [0.05, 0.1, 0.8, 1.0])).count();
        assert_eq!(blue, 6, "{f}");
        // The object's own material in place of its mesh's.
        assert!(close(mesh(s, "Block B").colors[0], [0.2, 0.6, 0.7, 0.25]), "{f}");
        // Blender 5 has no materials without nodes.
        if f != "assembly-53.blend" {
            assert!(close(mesh(s, "Post").colors[0], [0.1, 0.5, 0.1, 1.0]), "{f}");
        }
    });
}

#[test]
fn faces_normals_and_edges() {
    for_each(|s, f| {
        // Two L-shaped faces of four triangles, six sides of two.
        let plate = mesh(s, "Plate");
        assert_eq!(plate.triangle_count(), 20, "{f}");
        let area: f32 = plate
            .indices
            .chunks_exact(3)
            .map(|t| {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| glam::Vec3::from(plate.positions[i as usize]));
                (b - a).cross(c - a).length() / 2.0
            })
            .sum();
        assert!((area - 168.0).abs() < 1e-3, "{f}: {area}");
        assert_eq!(plate.lines.len() / 2, 18, "{f}");
        // Smooth around, sharp at the rims: two vertices per corner.
        for (name, n) in [("Post", 24), ("Nut", 8)] {
            let m = mesh(s, name);
            assert_eq!(m.positions.len(), 4 * n, "{f}: {name}");
            assert_eq!(m.lines.len() / 2, 2 * n, "{f}: {name}");
            for (p, v) in m.positions.iter().zip(&m.normals) {
                let radial = p[0] * v[0] + p[1] * v[1];
                assert!(v[2].abs() > 0.999 || radial > 0.999, "{f}: {name} {p:?} {v:?}");
            }
        }
    });
}

/// Coated glass, light cards and the camera (scripts/make_test_studio.py).
#[test]
fn studio() {
    let s = load_path(&path("studio.blend"), &TessOptions::default()).unwrap();
    let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-2);
    let coated: Vec<&str> = s
        .instances
        .iter()
        .filter(|i| s.coatings[i.mesh as usize].is_some())
        .map(|i| s.nodes[i.node as usize].name.as_str())
        .collect();
    assert_eq!(coated, ["Pane"]);
    let c = s.coatings.iter().flatten().next().unwrap();
    assert!(near(c.tint[0], [0.4, 0.2, 0.6]) && near(c.tint[7], [0.2, 0.5, 0.4]), "{c:?}");
    assert!(near(c.through, [0.3, 0.25, 0.4]), "{c:?}");

    // One unit is 100 mm. The third card is not seen by glossy rays.
    let length = |v: [f32; 3]| glam::Vec3::from(v).length();
    assert_eq!(s.cards.len(), 2, "{:?}", s.cards);
    let (round, square) = (&s.cards[0], &s.cards[1]);
    assert!(round.round && near(round.center, [0., 0., 200.]) && near(round.light, [2.; 3]));
    assert!((length(round.u) - 50.0).abs() < 0.2 && (length(round.v) - 50.0).abs() < 0.2);
    assert!(near(square.center, [300., 0., 100.]) && near(square.light, [2., 1., 0.5]));

    let cam = s.camera.unwrap();
    assert!(near(cam.eye, [0., -400., 0.]) && near(cam.forward, [0., 1., 0.]) && near(cam.up, [0., 0., 1.]));
    let fov = 2.0 * (18.0f32 / 50.0 * 1000.0 / 1600.0).atan();
    assert!((cam.fov_y.unwrap() - fov).abs() < 1e-4);
}
