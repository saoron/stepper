//! Blender (`.blend`) reader: the active scene's collections and mesh
//! objects, built straight into render meshes.
//!
//! - A .blend file is a dump of Blender's memory with a description of every
//!   struct in it, so files of any version since 2.8 are read by field name.
//!   Compressed files (zstd, gzip) are unpacked first.
//! - Objects that share a mesh and its materials share it here too, so the
//!   renderer instances it. Collection instances are placed.
//! - Shading follows Blender's smooth faces, sharp edges and Auto Smooth.
//! - The scene's unit scale gives millimetres; Blender is Z-up already.
//! - What is hidden in the file starts hidden, and so do objects set up only
//!   for rendering: those that some of the camera's rays pass by.
//! - A file holds the model before its modifiers. Only Smooth by Angle is
//!   followed; the rest are reported. Curves, text, textures, armatures and
//!   linked files are not drawn.

mod file;
mod material;
mod mesh;
mod poly;

use file::{File, Rec};
use glam::{DMat3, DMat4, DQuat, DVec3};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use stepper_kernel::mesh::pack_rgba;
use stepper_kernel::studio::{Card, Coating, Shot};
use stepper_kernel::{Mesh, TessOptions};

pub use file::is_blend;

/// A node of the tree: the file, a collection or an object.
#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    /// (mesh, mesh space -> world millimetres).
    pub instances: Vec<(u32, DMat4)>,
    /// Starts hidden, with all below it.
    pub hidden: bool,
}

#[derive(Debug, Default)]
pub struct Asset {
    pub meshes: Vec<Mesh>,
    /// Per mesh, its coating if it is coated glass.
    pub coatings: Vec<Option<Coating>>,
    /// Light cards that reflections show.
    pub cards: Vec<Card>,
    /// The scene's camera.
    pub camera: Option<Shot>,
    /// Parents come before their children; the first is the root.
    pub nodes: Vec<Node>,
    pub warnings: Vec<String>,
    /// Mesh objects placed.
    pub objects: usize,
    /// Decompression, file blocks and DNA.
    pub parse: Duration,
    /// Tree, meshes and edges.
    pub build: Duration,
}

/// Collection instances can nest and multiply; stop at this many nodes.
const MAX_NODES: usize = 1_000_000;
const MAX_NESTING: usize = 16;

// Object types.
const EMPTY: i32 = 0;
const MESH: i32 = 1;

/// Read a .blend file. `name` labels the root of the tree.
pub fn read(buf: &[u8], name: &str) -> Result<Asset, String> {
    let t = Instant::now();
    let file = File::open(buf)?;
    let parse = t.elapsed();

    let t = Instant::now();
    let global = file.global();
    let scene = global
        .and_then(|g| g.follow("curscene", "Scene"))
        .or(file.first_scene())
        .ok_or("the Blender file has no scene")?;
    let mut b = Builder {
        nodes: vec![Node {
            name: name.to_string(),
            parent: None,
            children: vec![],
            instances: vec![],
            hidden: false,
        }],
        jobs: Vec::new(),
        job_ids: FxHashMap::default(),
        worlds: FxHashMap::default(),
        colors: FxHashMap::default(),
        cards: Vec::new(),
        objects: 0,
        notes: BTreeMap::new(),
        modifiers: BTreeMap::new(),
        modified: 0,
    };
    let unit = scene.sub("unit");
    let scale = unit
        .filter(|u| u.flags("system") != 0)
        .and_then(|u| u.float("scale_length"))
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(1.0);
    // The scale is a float: 0.001 arrives as 0.0010000000475.
    let mm = (scale * 1000.0 * 1e6).round() / 1e6;
    let mm = DMat4::from_scale(DVec3::splat(if mm > 0.0 { mm } else { scale * 1000.0 }));
    b.scene(&scene, global.and_then(|g| g.follow("cur_view_layer", "ViewLayer")), mm);

    let built: Vec<Result<Mesh, String>> = b
        .jobs
        .par_iter()
        .map(|j| mesh::build(j.mesh, file.version, &j.colors, j.smooth_by))
        .collect();
    let mut warnings = Vec::new();
    if file.scenes.len() > 1 {
        let others: Vec<String> = file
            .scenes
            .iter()
            .filter(|&&a| a != scene.addr)
            .filter_map(|&a| Some(file.id(a, "Scene")?.id_name()))
            .collect();
        warnings.push(format!(
            "showing the scene \"{}\"; the file also has {}",
            scene.id_name(),
            some(&others)
        ));
    }
    let linked = file.linked();
    if !linked.is_empty() {
        warnings.push(format!("not drawn, as other files hold them: {}", some(&linked)));
    }
    let mut meshes = Vec::with_capacity(built.len());
    let mut bad: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (m, job) in built.into_iter().zip(&b.jobs) {
        meshes.push(m.unwrap_or_else(|e| {
            bad.entry(e).or_default().push(job.mesh.id_name());
            Mesh::default()
        }));
    }
    for (e, names) in bad {
        warnings.push(format!("{} mesh(es) could not be read ({e}): {}", names.len(), some(&names)));
    }
    if b.modified > 0 {
        let names: Vec<String> = b.modifiers.into_iter().map(|(n, k)| format!("{n} ({k})")).collect();
        warnings.push(format!(
            "{} object(s) are shown without their modifiers, which only Blender can apply: {}",
            b.modified,
            some(&names)
        ));
    }
    warnings.extend(b.notes.into_iter().map(|(n, k)| format!("{k} {n}")));

    let cards = b
        .cards
        .iter()
        .filter_map(|&(job, m, light)| card(&meshes[job as usize], m, light))
        .collect();
    let camera = scene.follow("camera", "Object").and_then(|c| shot(&scene, &c, mm * b.worlds.get(&c.addr).copied()?));
    let coatings = b.jobs.iter().map(|j| j.coating).collect();
    let nodes = finish(b.nodes, &meshes);
    if nodes.iter().all(|n| n.instances.is_empty()) {
        return Err(match warnings.first() {
            Some(w) => format!("nothing to draw ({w})"),
            None => "the scene has no meshes to draw".into(),
        });
    }
    Ok(Asset {
        meshes,
        coatings,
        cards,
        camera,
        nodes,
        warnings,
        objects: b.objects,
        parse,
        build: t.elapsed(),
    })
}

/// A few of `names`, for a message.
fn some(names: &[String]) -> String {
    let mut s = names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > 5 {
        s += &format!(" and {} more", names.len() - 5);
    }
    s
}

/// A mesh to build: a mesh datablock in the colours of an object's slots.
struct Job<'a> {
    mesh: Rec<'a>,
    colors: Vec<u32>,
    smooth_by: Option<f32>,
    coating: Option<Coating>,
}

/// A flat mesh as a light card.
fn card(m: &Mesh, to_world: DMat4, light: [f32; 3]) -> Option<Card> {
    let (lo, hi) = m.bounds()?;
    let [lo, hi] = [lo, hi].map(|p| glam::Vec3::from_array(p).as_dvec3());
    let half = (hi - lo) / 2.0;
    let thin = (0..3).min_by(|&a, &b| half[a].total_cmp(&half[b]))?;
    if half[thin] > half.max_element() * 0.02 {
        return None;
    }
    let side = |k: usize| to_world.transform_vector3(DVec3::AXES[k] * half[k]).as_vec3().to_array();
    // More corners than a rectangle, and none in the rectangle's own.
    let (a, b) = ((thin + 1) % 3, (thin + 2) % 3);
    let c = (lo + hi) / 2.0;
    let round = m.positions.iter().all(|p| {
        let p = (glam::Vec3::from_array(*p).as_dvec3() - c) / half.max(DVec3::splat(1e-9));
        p[a] * p[a] + p[b] * p[b] < 1.2
    });
    Some(Card { center: to_world.transform_point3(c).as_vec3().to_array(), u: side(a), v: side(b), round, light })
}

/// The view of camera object `c`.
fn shot(scene: &Rec, c: &Rec, world: DMat4) -> Option<Shot> {
    let d = c.follow("data", "Camera")?;
    let size = scene.sub("r").map(|r| [r.count("xsch"), r.count("ysch")].map(|x| x.max(1) as f64));
    let [w, h] = size.unwrap_or([16.0, 9.0]);
    // The sensor's width spans the longer side, unless it is set to one.
    let (sensor, side) = match d.flags("sensor_fit") {
        1 => (d.float("sensor_x"), w),
        2 => (d.float("sensor_y"), h),
        _ => (d.float("sensor_x"), w.max(h)),
    };
    let lens = d.float("lens").filter(|l| *l > 0.0)?;
    let fov = 2.0 * (sensor.unwrap_or(36.0) / 2.0 / lens * h / side).atan();
    let axis = |v: DVec3| world.transform_vector3(v).normalize_or_zero().as_vec3().to_array();
    Some(Shot {
        eye: world.w_axis.truncate().as_vec3().to_array(),
        forward: axis(-DVec3::Z),
        up: axis(DVec3::Y),
        fov_y: (d.flags("type") == 0).then_some(fov as f32),
    })
}

/// Objects to place under one node.
struct Group<'a> {
    node: u32,
    /// With whether each is hidden.
    objects: Vec<(Rec<'a>, bool)>,
}

struct Builder<'a> {
    /// `hidden` is each node's own until `finish`.
    nodes: Vec<Node>,
    jobs: Vec<Job<'a>>,
    job_ids: FxHashMap<(u64, Vec<u32>, Option<u32>, u64), u32>,
    /// Object -> Blender world.
    worlds: FxHashMap<u64, DMat4>,
    colors: FxHashMap<u64, u32>,
    /// Mesh, place and light of what may be a light card.
    cards: Vec<(u32, DMat4, [f32; 3])>,
    objects: usize,
    /// Things left out, counted.
    notes: BTreeMap<&'static str, usize>,
    modifiers: BTreeMap<String, usize>,
    modified: usize,
}

impl<'a> Builder<'a> {
    fn node(&mut self, name: String, parent: u32, hidden: bool) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(Node { name, parent: Some(parent), children: vec![], instances: vec![], hidden });
        self.nodes[parent as usize].children.push(id);
        id
    }

    fn scene(&mut self, scene: &Rec<'a>, layer: Option<Rec<'a>>, mm: DMat4) {
        let layers = scene.list("view_layers", "ViewLayer");
        let layer = layer
            .and_then(|l| layers.iter().find(|x| x.addr == l.addr))
            .or(layers.first());
        // Objects hidden with the eye in the outliner.
        let bases = match layer {
            Some(l) => l.list("object_bases", "Base"),
            None => scene.list("base", "Base"),
        };
        let eye: FxHashSet<u64> = bases
            .iter()
            .filter(|b| layer.is_some() && b.flags("flag") & 1 << 8 != 0)
            .filter_map(|b| b.ptr("object"))
            .collect();

        let mut groups = Vec::new();
        match scene.follow("master_collection", "Collection") {
            Some(master) => {
                let tree = layer.and_then(|l| l.list("layer_collections", "LayerCollection").first().copied());
                self.collection(&master, tree, 0, false, &mut groups, 0);
            }
            // Before 2.8 a scene is a list of objects.
            None => groups.push(Group {
                node: 0,
                objects: bases.iter().filter_map(|b| Some((b.follow("object", "Object")?, false))).collect(),
            }),
        }
        // An object can be in several collections: it goes in the first that
        // shows it.
        let mut home: FxHashMap<u64, (usize, bool)> = FxHashMap::default();
        for (g, group) in groups.iter_mut().enumerate() {
            for (o, hidden) in &mut group.objects {
                *hidden |= eye.contains(&o.addr) || for_render_only(o);
                let h = home.entry(o.addr).or_insert((g, *hidden));
                if h.1 && !*hidden {
                    *h = (g, false);
                }
            }
        }
        for (g, group) in groups.iter_mut().enumerate() {
            let mut seen = FxHashSet::default();
            group.objects.retain(|(o, _)| home[&o.addr].0 == g && seen.insert(o.addr));
            self.place(group, mm, 0);
        }
        if let Some(c) = scene.follow("camera", "Object") {
            self.world(&c, 0);
        }
    }

    /// Nodes for `c` and the collections in it. `layer` is its place in the
    /// view layer, which holds what is switched off there.
    fn collection(
        &mut self,
        c: &Rec<'a>,
        layer: Option<Rec<'a>>,
        node: u32,
        hidden: bool,
        groups: &mut Vec<Group<'a>>,
        depth: usize,
    ) {
        let flags = layer.map_or(0, |l| l.flags("flag"));
        let hidden = hidden || flags & 1 << 7 != 0 || c.flags("flag") & 1 != 0;
        let excluded = flags & 1 << 4 != 0;
        let objects = c.list("gobject", "CollectionObject");
        groups.push(Group {
            node,
            objects: objects
                .iter()
                .filter_map(|l| l.follow("ob", "Object"))
                .map(|o| (o, hidden || excluded))
                .collect(),
        });
        if depth > 64 || self.nodes.len() > MAX_NODES {
            return;
        }
        let sub = layer.map_or(vec![], |l| l.list("layer_collections", "LayerCollection"));
        for child in c.list("children", "CollectionChild") {
            let Some(cc) = child.follow("collection", "Collection") else { continue };
            let l = sub.iter().find(|l| l.ptr("collection") == Some(cc.addr)).copied();
            let n = self.node(cc.id_name(), node, false);
            self.collection(&cc, l, n, hidden, groups, depth + 1);
        }
    }

    /// Nodes for the objects of a group, children under their parents.
    fn place(&mut self, group: &Group<'a>, world: DMat4, nesting: usize) {
        let index: FxHashMap<u64, usize> =
            group.objects.iter().enumerate().map(|(i, (o, _))| (o.addr, i)).collect();
        let mut below: Vec<Vec<usize>> = vec![Vec::new(); group.objects.len()];
        let mut stack: Vec<(usize, u32)> = Vec::new();
        for (i, (o, _)) in group.objects.iter().enumerate() {
            match o.ptr("parent").and_then(|p| index.get(&p)) {
                Some(&p) => below[p].push(i),
                None => stack.push((i, group.node)),
            }
        }
        stack.reverse();
        while let Some((i, parent)) = stack.pop() {
            if self.nodes.len() > MAX_NODES {
                *self.notes.entry("time(s) the model grew too big and was cut short").or_default() += 1;
                return;
            }
            let (o, hidden) = group.objects[i];
            let id = self.node(o.id_name(), parent, hidden);
            self.object(&o, id, hidden, world, nesting);
            stack.extend(below[i].iter().rev().map(|&c| (c, id)));
        }
    }

    fn object(&mut self, o: &Rec<'a>, node: u32, hidden: bool, world: DMat4, nesting: usize) {
        let mut note = |n| *self.notes.entry(n).or_default() += 1;
        match o.flags("type") {
            MESH => {}
            EMPTY => {
                let instance = o.flags("transflag") & 1 << 8 != 0;
                if let Some(c) = o.follow("dup_group", "Collection").filter(|_| instance) {
                    if nesting >= MAX_NESTING {
                        return;
                    }
                    let offset = c.floats("dupli_ofs").map_or(DVec3::ZERO, DVec3::from_array);
                    let m = world * self.world(o, 0) * DMat4::from_translation(-offset);
                    let mut objects = Vec::new();
                    all_objects(&c, &mut objects, &mut FxHashSet::default(), 0);
                    let objects = objects.into_iter().map(|x| (x, hidden || for_render_only(&x))).collect();
                    self.place(&Group { node, objects }, m, nesting + 1);
                }
                return;
            }
            2..=5 => return note("curve, surface, text or metaball object(s) are not drawn"),
            26 | 27 | 29 => return note("hair, point cloud or volume object(s) are not drawn"),
            _ => return,
        }
        let Some(mesh) = o.follow("data", "Mesh") else { return };

        let mut smooth_by = None;
        let mut modified = false;
        for m in o.list("modifiers", "ModifierData") {
            // Switched off in the viewport.
            if m.flags("mode") & 1 == 0 {
                continue;
            }
            match smooth_by_angle(&m.actual()) {
                Some(a) => smooth_by = Some(a),
                None => {
                    modified = true;
                    *self.modifiers.entry(base_name(&m.text("name"))).or_default() += 1;
                }
            }
        }
        self.modified += modified as usize;

        // A slot's material is the object's own, or the mesh's.
        let mine = o.pointers("mat");
        let shared = mesh.pointers("mat");
        let own = o.bytes("matbits").unwrap_or_default();
        let slots = o.count("totcol").max(mesh.count("totcol")).clamp(1, 1 << 15);
        let materials: Vec<Option<Rec>> = (0..slots)
            .map(|i| {
                let (from, list) = if own.get(i).is_some_and(|&b| b != 0) { (o, &mine) } else { (&mesh, &shared) };
                list.get(i).filter(|&&a| a != 0).and_then(|&a| from.at_addr(a, "Material"))
            })
            .collect();
        let coated = materials.iter().flatten().find_map(|m| Some((m.addr, material::coating(m)?)));
        let colors: Vec<u32> = materials
            .iter()
            .map(|m| {
                match m {
                    Some(m) => *self.colors.entry(m.addr).or_insert_with(|| material::color(m)),
                    None => pack_rgba(TessOptions::default().default_color),
                }
            })
            .collect();
        let key = (mesh.addr, colors.clone(), smooth_by.map(f32::to_bits), coated.map_or(0, |c| c.0));
        let job = *self.job_ids.entry(key).or_insert_with(|| {
            self.jobs.push(Job { mesh, colors, smooth_by, coating: coated.map(|c| c.1) });
            self.jobs.len() as u32 - 1
        });
        let m = world * self.world(o, 0);
        // Seen in reflections: not switched off in the viewport or renders,
        // nor for glossy rays.
        const UNSEEN: i32 = 1 | 1 << 2 | 1 << 5;
        if o.flags("restrictflag") & UNSEEN == 0
            && let Some(light) = materials[0].as_ref().and_then(material::emission)
        {
            self.cards.push((job, m, light));
        }
        self.nodes[node as usize].instances.push((job, m));
        self.objects += 1;
    }

    /// Object -> Blender world, from its own transform and its parents'.
    fn world(&mut self, o: &Rec<'a>, depth: usize) -> DMat4 {
        if let Some(m) = self.worlds.get(&o.addr) {
            return *m;
        }
        // The matrix Blender last computed includes constraints. Files of
        // 4.1 and later do not store it.
        let constrained = o.sub("constraints").and_then(|l| l.ptr("first")).is_some_and(|p| p != 0);
        let stored = || matrix(o, "obmat").or_else(|| matrix(o, "object_to_world"));
        let m = match stored().filter(|m| constrained && m.determinant() != 0.0) {
            Some(m) => m,
            None => {
                if constrained {
                    *self.notes.entry("object(s) are placed without their constraints").or_default() += 1;
                }
                let own = local(o);
                match o.follow("parent", "Object").filter(|_| depth < 256) {
                    Some(p) => {
                        // Bones and vertices as parents: only their object.
                        if o.flags("partype") & 15 != 0 {
                            *self.notes.entry("object(s) are placed by their parent, not its bone or vertex").or_default() += 1;
                        }
                        self.world(&p, depth + 1) * matrix(o, "parentinv").unwrap_or(DMat4::IDENTITY) * own
                    }
                    None => own,
                }
            }
        };
        self.worlds.insert(o.addr, m);
        m
    }
}

/// Not part of the model as such: switched off in the viewport, drawn there
/// only as an outline (a cutter), or out of sight of some of a render's
/// rays (backdrops, light cards). A shadow alone switched off is common on
/// glass, and says nothing.
fn for_render_only(o: &Rec) -> bool {
    const VIEWPORT: i32 = 1;
    const CAMERA_DIFFUSE_GLOSSY_TRANSMISSION: i32 = 0b1111 << 3;
    let outline = matches!(o.int("dt"), Some(1 | 2));
    o.flags("restrictflag") & (VIEWPORT | CAMERA_DIFFUSE_GLOSSY_TRANSMISSION) != 0 || outline
}

fn all_objects<'a>(c: &Rec<'a>, out: &mut Vec<Rec<'a>>, seen: &mut FxHashSet<u64>, depth: usize) {
    for l in c.list("gobject", "CollectionObject") {
        out.extend(l.follow("ob", "Object").filter(|o| seen.insert(o.addr)));
    }
    if depth < 64 {
        for l in c.list("children", "CollectionChild") {
            if let Some(cc) = l.follow("collection", "Collection").filter(|c| seen.insert(c.addr)) {
                all_objects(&cc, out, seen, depth + 1);
            }
        }
    }
}

/// The angle of a Smooth by Angle modifier (4.1 on: Auto Smooth's heir).
fn smooth_by_angle(m: &Rec) -> Option<f32> {
    let group = m.follow("node_group", "ID")?;
    // "Auto Smooth" is what Blender turns the setting of older files into.
    if !matches!(base_name(&group.id_name()).as_str(), "Smooth by Angle" | "Auto Smooth") {
        return None;
    }
    let head = m.sub("modifier");
    let roots = [
        m.sub("settings").and_then(|s| s.follow("properties", "IDProperty")),
        head.and_then(|h| h.follow("system_properties", "IDProperty")),
    ];
    let angle = roots.iter().flatten().find_map(|r| find_angle(r, 0));
    Some(angle.unwrap_or(30f32.to_radians()))
}

/// The angle is the group's only input that is a decimal number.
fn find_angle(p: &Rec, depth: usize) -> Option<f32> {
    const FLOAT: i32 = 2;
    const GROUP: i32 = 6;
    let data = p.sub("data")?;
    match p.flags("type") {
        FLOAT => Some(f32::from_bits(data.flags("val") as u32)).filter(|a| a.is_finite()),
        GROUP if depth < 4 => data.list("group", "IDProperty").iter().find_map(|c| find_angle(c, depth + 1)),
        _ => None,
    }
}

/// "Mirror.001" -> "Mirror".
fn base_name(s: &str) -> String {
    match s.rsplit_once('.') {
        Some((a, n)) if n.len() == 3 && n.bytes().all(|c| c.is_ascii_digit()) => a.to_string(),
        _ => s.to_string(),
    }
}

fn matrix(o: &Rec, name: &str) -> Option<DMat4> {
    o.floats::<16>(name).map(|m| DMat4::from_cols_array(&m))
}

/// An object's own transform, with its delta transform.
fn local(o: &Rec) -> DMat4 {
    let v = |k, d| o.floats::<3>(k).map_or(DVec3::splat(d), DVec3::from_array);
    let rotation = |euler, quat, axis, angle| -> DMat3 {
        let q = match o.flags("rotmode") {
            0 => {
                let [w, x, y, z] = o.floats::<4>(quat).unwrap_or([1.0, 0.0, 0.0, 0.0]);
                DQuat::from_xyzw(x, y, z, w)
            }
            -1 => {
                let axis = v(axis, 0.0).try_normalize().unwrap_or(DVec3::Y);
                DQuat::from_axis_angle(axis, o.float(angle).unwrap_or(0.0))
            }
            order => {
                let r = v(euler, 0.0);
                let (x, y, z) = (DQuat::from_rotation_x(r.x), DQuat::from_rotation_y(r.y), DQuat::from_rotation_z(r.z));
                // Named in the order they are applied.
                match order {
                    2 => y * z * x,
                    3 => z * x * y,
                    4 => x * z * y,
                    5 => y * x * z,
                    6 => x * y * z,
                    _ => z * y * x,
                }
            }
        };
        if q.length_squared() > 1e-12 { DMat3::from_quat(q.normalize()) } else { DMat3::IDENTITY }
    };
    let turn = rotation("drot", "dquat", "drotAxis", "drotAngle") * rotation("rot", "quat", "rotAxis", "rotAngle");
    let scale = v("size", 1.0) * v("dscale", 1.0);
    DMat4::from_translation(v("loc", 0.0) + v("dloc", 0.0)) * DMat4::from_mat3(turn * DMat3::from_diagonal(scale))
}

/// Drop nodes with nothing to draw below them, and hide whole branches: a
/// hidden node hides what is below it, so a hidden object with visible
/// children moves into a node of its own.
fn finish(mut nodes: Vec<Node>, meshes: &[Mesh]) -> Vec<Node> {
    for n in &mut nodes {
        n.instances.retain(|(m, _)| !meshes[*m as usize].is_empty());
    }
    // Per node: something to draw, something visible, at or below it.
    let mut drawn = vec![false; nodes.len()];
    let mut shown = vec![false; nodes.len()];
    for i in (0..nodes.len()).rev() {
        let n = &nodes[i];
        let own = !n.instances.is_empty();
        drawn[i] |= own;
        shown[i] |= own && !n.hidden;
        if let Some(p) = n.parent {
            drawn[p as usize] |= drawn[i];
            shown[p as usize] |= shown[i];
        }
    }
    let mut out: Vec<Node> = Vec::with_capacity(nodes.len());
    let mut id = vec![0u32; nodes.len()];
    for (i, mut n) in nodes.into_iter().enumerate() {
        if !drawn[i] && i > 0 {
            continue;
        }
        let split = n.hidden && shown[i] && !n.instances.is_empty();
        let moved = if split { std::mem::take(&mut n.instances) } else { vec![] };
        n.children.clear();
        // Only the top of a hidden branch is marked.
        n.hidden = i > 0 && !shown[i] && n.parent.is_none_or(|p| p == 0 || shown[p as usize]);
        let k = out.len() as u32;
        id[i] = k;
        n.parent = n.parent.map(|p| id[p as usize]);
        if let Some(p) = n.parent {
            out[p as usize].children.push(k);
        }
        let name = n.name.clone();
        out.push(n);
        if split {
            out[k as usize].children.push(k + 1);
            out.push(Node { name, parent: Some(k), children: vec![], instances: moved, hidden: true });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    /// Damaged files give an error or part of the model, never a panic.
    #[test]
    fn damaged_files() {
        for version in [34, 40, 43, 53] {
            let path = format!("{}/../../testdata/assembly-{version}.blend", env!("CARGO_MANIFEST_DIR"));
            let packed = std::fs::read(path).unwrap();
            let plain = crate::file::unpack(&packed).unwrap();
            assert!(super::is_blend(&packed) && super::is_blend(&plain));
            let whole = super::read(&plain, "x").unwrap();
            assert_eq!(whole.objects, 14);
            for b in [&packed[..], &plain] {
                for k in 0..40 {
                    let _ = super::read(&b[..b.len() * k / 40], "x");
                }
            }
            // Pseudo-random bytes changed, a few to many.
            let mut seed = version as u64;
            for k in 0..150 {
                let mut b = plain.to_vec();
                for _ in 0..1 << (k % 12) {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    let i = (seed >> 24) as usize % b.len();
                    b[i] = (seed >> 16) as u8;
                }
                let _ = super::read(&b, "x");
            }
        }
    }
}
