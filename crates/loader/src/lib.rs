//! Load a CAD or mesh file into a render-ready scene: read -> parse ->
//! tessellate (B-rep formats) -> flatten.

use rayon::prelude::*;
use std::path::Path;
use std::time::{Duration, Instant};
use stepper_kernel::glam::{DMat4, DVec3, Mat4};
use stepper_kernel::{Mesh, Model, TessOptions, TessStats, tessellate};

pub use stepper_kernel;
use stepper_kernel::studio::{Card, Coating, Shot};

#[derive(Clone, Debug)]
pub struct Instance {
    pub mesh: u32,
    /// Mesh space -> world (millimetres).
    pub transform: Mat4,
    pub node: u32,
}

#[derive(Clone, Debug)]
pub struct SceneNode {
    pub name: String,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    /// Instances owned directly by this node.
    pub instances: Vec<u32>,
    /// Starts hidden (e.g. a drawing layer that is switched off).
    pub hidden: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LoadStats {
    pub format: &'static str,
    pub bytes: usize,
    pub read: Duration,
    pub parse: Duration,
    pub build: Duration,
    pub tessellate: Duration,
    pub total: Duration,
    pub entities: usize,
    pub parts: usize,
    pub instances: usize,
    pub tess: TessStats,
    pub warnings: Vec<String>,
}

#[derive(Default)]
pub struct Scene {
    pub meshes: Vec<Mesh>,
    pub instances: Vec<Instance>,
    pub nodes: Vec<SceneNode>,
    pub roots: Vec<u32>,
    /// World-space bounds (mm).
    pub bounds: Option<([f32; 3], [f32; 3])>,
    /// World-space bounds of each instance's mesh (mm), parallel to
    /// `instances`. An instance without triangles gets its origin.
    pub instance_bounds: Vec<([f32; 3], [f32; 3])>,
    /// A flat drawing: best seen from the top, in parallel projection.
    pub plan: bool,
    /// What the file hides leaves no ghost: in a Blender scene that is
    /// mostly backdrops, lights and leftovers, not covers taken off.
    pub no_ghosts: bool,
    /// Per mesh, its coating if the file describes one. May be empty.
    pub coatings: Vec<Option<Coating>>,
    /// Light cards of the file, for reflections in coated glass.
    pub cards: Vec<Card>,
    /// The file's own view.
    pub camera: Option<Shot>,
    pub stats: LoadStats,
}

impl Scene {
    /// Instances under `node`, recursively, appended to `out`.
    pub fn node_instances(&self, node: u32, out: &mut Vec<u32>) {
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            let sn = &self.nodes[n as usize];
            out.extend_from_slice(&sn.instances);
            stack.extend_from_slice(&sn.children);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Step,
    Parasolid,
    Dxf,
    Gltf,
    Stl,
    Blend,
}

pub fn detect(buf: &[u8], path: Option<&Path>) -> Option<Format> {
    if stepper_step::is_step(buf) {
        return Some(Format::Step);
    }
    if stepper_xt::is_xt(buf) {
        return Some(Format::Parasolid);
    }
    if stepper_dxf::is_dxf(buf) {
        return Some(Format::Dxf);
    }
    if stepper_gltf::is_glb(buf) {
        return Some(Format::Gltf);
    }
    if stepper_stl::is_stl(buf) {
        return Some(Format::Stl);
    }
    if stepper_blend::is_blend(buf) {
        return Some(Format::Blend);
    }
    let ext = path?.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "step" | "stp" | "p21" => Some(Format::Step),
        "x_t" | "xmt_txt" => Some(Format::Parasolid),
        "dxf" => Some(Format::Dxf),
        "glb" => Some(Format::Gltf),
        "stl" => Some(Format::Stl),
        "blend" => Some(Format::Blend),
        _ => None,
    }
}

pub fn load_path(path: &Path, opts: &TessOptions) -> Result<Scene, String> {
    let t0 = Instant::now();
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // SAFETY: read-only mapping; the file is not modified while we hold it.
    let map =
        unsafe { memmap2::Mmap::map(&file) }.map_err(|e| format!("{}: {e}", path.display()))?;
    let read = t0.elapsed();
    let mut scene = load_bytes(&map, Some(path), opts)?;
    scene.stats.read = read;
    scene.stats.total = t0.elapsed();
    Ok(scene)
}

pub fn load_bytes(buf: &[u8], path: Option<&Path>, opts: &TessOptions) -> Result<Scene, String> {
    let t0 = Instant::now();
    let fmt = detect(buf, path)
        .ok_or("unrecognized file format (expected STEP, Parasolid X_T, DXF, GLB, STL or Blender)")?;
    let mut stats = LoadStats {
        bytes: buf.len(),
        ..Default::default()
    };
    // Names the tree's root for formats that do not name it themselves.
    let stem = || {
        path.and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
    };
    let model = match fmt {
        Format::Step => {
            stats.format = "STEP";
            let (m, t) = stepper_step::read(buf).map_err(|e| e.to_string())?;
            stats.parse = t.parse;
            stats.build = t.build;
            stats.entities = t.entities;
            m
        }
        Format::Parasolid => {
            stats.format = "Parasolid";
            let t = Instant::now();
            let m = stepper_xt::read(buf)?;
            stats.parse = t.elapsed();
            m
        }
        Format::Dxf => {
            stats.format = "DXF";
            let name = stem().unwrap_or_else(|| "Drawing".into());
            let d = stepper_dxf::read(buf, &name)?;
            let mut scene = drawing_scene(d, &mut stats);
            stats.total = t0.elapsed();
            scene.stats = stats;
            return Ok(scene);
        }
        Format::Gltf => {
            stats.format = "glTF";
            let name = stem().unwrap_or_else(|| "Model".into());
            let a = stepper_gltf::read(buf, &name)?;
            let mut scene = gltf_scene(a, &mut stats);
            stats.total = t0.elapsed();
            scene.stats = stats;
            return Ok(scene);
        }
        Format::Stl => {
            stats.format = "STL";
            let name = stem().unwrap_or_else(|| "Model".into());
            let s = stepper_stl::read(buf)?;
            let mut scene = stl_scene(s, name, &mut stats);
            stats.total = t0.elapsed();
            scene.stats = stats;
            return Ok(scene);
        }
        Format::Blend => {
            stats.format = "Blender";
            let name = stem().unwrap_or_else(|| "Model".into());
            let a = stepper_blend::read(buf, &name)?;
            let mut scene = blend_scene(a, &mut stats);
            stats.total = t0.elapsed();
            scene.stats = stats;
            return Ok(scene);
        }
    };
    let mut scene = build_scene(model, opts, &mut stats);
    stats.total = t0.elapsed();
    scene.stats = stats;
    Ok(scene)
}

fn build_scene(model: Model, opts: &TessOptions, stats: &mut LoadStats) -> Scene {
    stats.warnings.extend(model.warnings.iter().cloned());
    let unit = DMat4::from_scale(DVec3::splat(model.unit_to_mm));

    // Flatten the tree first (cheap) so tolerances can use world size.
    let mut scene = Scene::default();
    let mut inst_raw: Vec<(u32, DMat4, u32)> = Vec::new();
    fn walk(
        model: &Model,
        n: u32,
        parent_m: DMat4,
        parent: Option<u32>,
        scene: &mut Scene,
        inst: &mut Vec<(u32, DMat4, u32)>,
    ) -> u32 {
        let node = &model.nodes[n as usize];
        let m = parent_m * node.transform;
        let id = scene.nodes.len() as u32;
        scene.nodes.push(SceneNode {
            name: node.name.clone(),
            parent,
            children: vec![],
            instances: vec![],
            hidden: false,
        });
        for &p in &node.parts {
            scene.nodes[id as usize].instances.push(inst.len() as u32);
            inst.push((p, m, id));
        }
        for &c in &node.children {
            let k = walk(model, c, m, Some(id), scene, inst);
            scene.nodes[id as usize].children.push(k);
        }
        id
    }
    for &r in &model.roots {
        let id = walk(&model, r, unit, None, &mut scene, &mut inst_raw);
        scene.roots.push(id);
    }

    // World bounds from B-rep vertices.
    let part_bounds: Vec<Option<(DVec3, DVec3)>> =
        model.parts.par_iter().map(|p| p.brep.bounds()).collect();
    let mut lo = DVec3::splat(f64::MAX);
    let mut hi = DVec3::splat(f64::MIN);
    for (p, m, _) in &inst_raw {
        if let Some((a, b)) = part_bounds[*p as usize] {
            for k in 0..8 {
                let c = DVec3::new(
                    if k & 1 == 0 { a.x } else { b.x },
                    if k & 2 == 0 { a.y } else { b.y },
                    if k & 4 == 0 { a.z } else { b.z },
                );
                let w = m.transform_point3(c);
                lo = lo.min(w);
                hi = hi.max(w);
            }
        }
    }
    let world_diag = if lo.x <= hi.x {
        (hi - lo).length()
    } else {
        1.0
    };

    // Tessellate unique parts in parallel, in model units.
    let t = Instant::now();
    let mut topts = *opts;
    if topts.chord_tol.is_none() {
        topts.chord_tol = Some(world_diag * 5e-4 / model.unit_to_mm.max(1e-12));
    }
    let results: Vec<(Mesh, TessStats)> = model
        .parts
        .par_iter()
        .map(|p| tessellate(&p.brep, p.color, &topts))
        .collect();
    stats.tessellate = t.elapsed();
    for (m, s) in results {
        stats.tess.merge(&s);
        scene.meshes.push(m);
    }
    stats.tess.triangles = 0;
    scene.instances = inst_raw
        .into_iter()
        .map(|(p, m, node)| {
            stats.tess.triangles += scene.meshes[p as usize].triangle_count();
            Instance {
                mesh: p,
                transform: m.as_mat4(),
                node,
            }
        })
        .collect();
    stats.parts = scene.meshes.len();
    stats.instances = scene.instances.len();
    if lo.x <= hi.x {
        scene.bounds = Some((lo.as_vec3().to_array(), hi.as_vec3().to_array()));
    }
    scene.instance_bounds = instance_bounds(&scene);
    scene
}

/// A tree node of a format that builds its meshes directly (no B-rep).
struct Placed {
    name: String,
    parent: Option<u32>,
    children: Vec<u32>,
    /// (mesh, mesh space -> file units).
    instances: Vec<(u32, DMat4)>,
    hidden: bool,
}

/// A DXF drawing as a scene: its tree as is, transforms scaled to mm.
fn drawing_scene(d: stepper_dxf::Drawing, stats: &mut LoadStats) -> Scene {
    stats.parse = d.parse;
    stats.build = d.build;
    stats.entities = d.entities;
    stats.warnings.extend(d.warnings);
    let nodes = d
        .nodes
        .into_iter()
        .map(|n| Placed {
            name: n.name,
            parent: n.parent,
            children: n.children,
            instances: n.instances,
            hidden: n.hidden,
        })
        .collect();
    let mut scene = placed_scene(d.meshes, d.roots, nodes, d.unit_to_mm, stats);
    if let Some((lo, hi)) = scene.bounds {
        let xy = (hi[0] - lo[0]).max(hi[1] - lo[1]);
        scene.plan = hi[2] - lo[2] <= xy * 1e-6;
    }
    scene
}

/// A glTF model as a scene; its transforms are already in Z-up mm.
fn gltf_scene(a: stepper_gltf::Asset, stats: &mut LoadStats) -> Scene {
    stats.parse = a.parse;
    stats.build = a.build;
    stats.entities = a.primitives;
    stats.warnings.extend(a.warnings);
    let nodes = a
        .nodes
        .into_iter()
        .map(|n| Placed {
            name: n.name,
            parent: n.parent,
            children: n.children,
            instances: n.instances,
            hidden: n.hidden,
        })
        .collect();
    placed_scene(a.meshes, a.roots, nodes, 1.0, stats)
}

/// A Blender scene; its transforms are already in mm.
fn blend_scene(a: stepper_blend::Asset, stats: &mut LoadStats) -> Scene {
    stats.parse = a.parse;
    stats.build = a.build;
    stats.entities = a.objects;
    stats.warnings.extend(a.warnings);
    let nodes = a
        .nodes
        .into_iter()
        .map(|n| Placed {
            name: n.name,
            parent: n.parent,
            children: n.children,
            instances: n.instances,
            hidden: n.hidden,
        })
        .collect();
    let mut scene = placed_scene(a.meshes, vec![0], nodes, 1.0, stats);
    scene.no_ghosts = true;
    scene.coatings = a.coatings;
    scene.cards = a.cards;
    scene.camera = a.camera;
    scene
}

/// An STL file as a scene, its units taken as mm. A single solid is one node
/// named after the file (solid names are mostly the exporter's); several get
/// a node each, under one for the file.
fn stl_scene(s: stepper_stl::Stl, name: String, stats: &mut LoadStats) -> Scene {
    stats.parse = s.parse;
    stats.build = s.build;
    stats.entities = s.triangles;
    stats.warnings.extend(s.warnings);
    let count = s.solids.len() as u32;
    let single = count == 1;
    let mut nodes = vec![Placed {
        name,
        parent: None,
        children: if single { vec![] } else { (1..=count).collect() },
        instances: if single { vec![(0, DMat4::IDENTITY)] } else { vec![] },
        hidden: false,
    }];
    let mut meshes = Vec::with_capacity(s.solids.len());
    for (i, solid) in s.solids.into_iter().enumerate() {
        meshes.push(solid.mesh);
        if !single {
            nodes.push(Placed {
                name: if solid.name.is_empty() {
                    format!("Solid {}", i + 1)
                } else {
                    solid.name
                },
                parent: Some(0),
                children: vec![],
                instances: vec![(i as u32, DMat4::IDENTITY)],
                hidden: false,
            });
        }
    }
    placed_scene(meshes, vec![0], nodes, 1.0, stats)
}

fn placed_scene(
    meshes: Vec<Mesh>,
    roots: Vec<u32>,
    nodes: Vec<Placed>,
    unit_to_mm: f64,
    stats: &mut LoadStats,
) -> Scene {
    let unit = DMat4::from_scale(DVec3::splat(unit_to_mm));
    let mut scene = Scene {
        meshes,
        roots,
        ..Default::default()
    };
    for (ni, n) in nodes.into_iter().enumerate() {
        let mut instances = Vec::with_capacity(n.instances.len());
        for (mesh, m) in n.instances {
            instances.push(scene.instances.len() as u32);
            scene.instances.push(Instance {
                mesh,
                transform: (unit * m).as_mat4(),
                node: ni as u32,
            });
        }
        scene.nodes.push(SceneNode {
            name: n.name,
            parent: n.parent,
            children: n.children,
            instances,
            hidden: n.hidden,
        });
    }
    scene.instance_bounds = instance_bounds(&scene);
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for (a, b) in &scene.instance_bounds {
        for k in 0..3 {
            lo[k] = lo[k].min(a[k]);
            hi[k] = hi[k].max(b[k]);
        }
    }
    if lo[0] <= hi[0] {
        scene.bounds = Some((lo, hi));
    }
    stats.tess.triangles = scene
        .instances
        .iter()
        .map(|i| scene.meshes[i.mesh as usize].triangle_count())
        .sum();
    stats.parts = scene.meshes.len();
    stats.instances = scene.instances.len();
    scene
}

/// World AABB of every instance, from its mesh's local AABB.
fn instance_bounds(scene: &Scene) -> Vec<([f32; 3], [f32; 3])> {
    use stepper_kernel::glam::Vec3;
    let local: Vec<Option<(Vec3, Vec3)>> = scene
        .meshes
        .par_iter()
        .map(|m| {
            m.bounds()
                .map(|(a, b)| (Vec3::from_array(a), Vec3::from_array(b)))
        })
        .collect();
    scene
        .instances
        .iter()
        .map(|inst| {
            let Some((a, b)) = local[inst.mesh as usize] else {
                let o = inst.transform.w_axis.truncate().to_array();
                return (o, o);
            };
            let mut lo = Vec3::splat(f32::MAX);
            let mut hi = Vec3::splat(f32::MIN);
            for k in 0..8 {
                let c = Vec3::new(
                    if k & 1 == 0 { a.x } else { b.x },
                    if k & 2 == 0 { a.y } else { b.y },
                    if k & 4 == 0 { a.z } else { b.z },
                );
                let w = inst.transform.transform_point3(c);
                lo = lo.min(w);
                hi = hi.max(w);
            }
            (lo.to_array(), hi.to_array())
        })
        .collect()
}
