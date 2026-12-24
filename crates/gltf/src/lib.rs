//! glTF 2.0 binary (`.glb`) reader: the node tree, meshes and material
//! colours, built straight into render meshes.
//!
//! - Each glTF mesh becomes one [`Mesh`]; its primitives merge into it,
//!   coloured per vertex from their materials (base colour factor and
//!   `COLOR_0`). Nodes that share a mesh share it here too, so the renderer
//!   instances it.
//! - Every attribute layout glTF allows is read: floats, normalized and
//!   plain integers (`KHR_mesh_quantization`), strided views and sparse
//!   accessors. Meshopt-compressed views (`EXT_meshopt_compression`,
//!   `KHR_meshopt_compression`) are decoded in parallel.
//! - glTF is Y-up in metres; the result is Z-up in millimetres, like the
//!   CAD formats. A file whose root says `"daisyZUp": true` in its extras is
//!   already Z-up, in millimetres unless its extras give `"units"`.
//! - Triangle meshes get feature edges (borders and creases) for the Edges
//!   toggle; line primitives become drawing lines. Textures, points, skins
//!   and morph targets are not drawn.

mod accessor;
pub mod json;
pub mod meshopt;

use accessor::Accessors;
use glam::{DMat4, DQuat, DVec3};
use json::Value;
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use stepper_kernel::edges::feature_edges;
use stepper_kernel::mesh::pack_rgba;
use stepper_kernel::{Mesh, TessOptions};

pub use stepper_kernel;

/// A node of the tree: a glTF node, or the file's root.
#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    /// (mesh, mesh space -> world millimetres, Z-up).
    pub instances: Vec<(u32, DMat4)>,
    /// Starts hidden (`KHR_node_visibility`).
    pub hidden: bool,
}

#[derive(Debug, Default)]
pub struct Asset {
    pub meshes: Vec<Mesh>,
    pub nodes: Vec<Node>,
    pub roots: Vec<u32>,
    pub warnings: Vec<String>,
    /// Mesh primitives read.
    pub primitives: usize,
    /// Container, JSON and buffer decompression.
    pub parse: Duration,
    /// Meshes, edges and the tree.
    pub build: Duration,
}

/// A binary glTF file (any version: 1.0 is detected to be refused clearly).
pub fn is_glb(buf: &[u8]) -> bool {
    buf.len() >= 12 && &buf[0..4] == b"glTF"
}

/// Authored normals this far apart (about 8°) make a crease edge.
const CREASE: f32 = 0.99;
/// Normals derived from flat triangles must differ by about 30°.
const CREASE_FLAT: f32 = 0.866;

/// Required extensions that change what has to be decoded, and that we
/// cannot decode.
const UNSUPPORTED: [(&str, &str); 1] = [(
    "KHR_draco_mesh_compression",
    "Draco-compressed meshes (KHR_draco_mesh_compression) are not supported",
)];

/// Extensions that are safe to read past: we draw no textures, lights or
/// material models beyond the base colour.
fn harmless(ext: &str) -> bool {
    ext.starts_with("KHR_materials_")
        || ext.starts_with("KHR_texture_")
        || ext.starts_with("EXT_texture_")
        || matches!(
            ext,
            "KHR_mesh_quantization"
                | "EXT_mesh_gpu_instancing"
                | "KHR_node_visibility"
                | "KHR_lights_punctual"
                | "KHR_xmp_json_ld"
                | "KHR_animation_pointer"
                | "EXT_meshopt_compression"
                | "KHR_meshopt_compression"
        )
}

/// Read a GLB file. `name` labels the root of the tree when the file does
/// not name it.
pub fn read(buf: &[u8], name: &str) -> Result<Asset, String> {
    let t = Instant::now();
    let (json_chunk, bin) = chunks(buf)?;
    let text = std::str::from_utf8(json_chunk).map_err(|_| "the glTF JSON is not valid UTF-8")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let doc = json::parse(text)?;

    let version = doc.get("asset").get("version").as_str().unwrap_or_default();
    if !version.starts_with("2.") {
        return Err(format!("glTF {version} is not supported (only glTF 2.0)"));
    }
    let mut warnings = Vec::new();
    for e in doc.get("extensionsRequired").as_array() {
        let e = e.as_str().unwrap_or_default();
        if let Some((_, msg)) = UNSUPPORTED.iter().find(|(n, _)| *n == e) {
            return Err((*msg).into());
        }
        if !harmless(&e) {
            warnings.push(format!(
                "the file requires {e}, which is not supported: it may not look right"
            ));
        }
    }

    let buffers = accessor::buffers(&doc, bin, &mut warnings);
    let views = accessor::views(&doc, &buffers);
    let parse = t.elapsed();

    let t = Instant::now();
    let acc = Accessors::new(&doc, &views);
    let materials: Vec<Material> = doc
        .get("materials")
        .as_array()
        .iter()
        .map(Material::read)
        .collect();
    let built: Vec<(Mesh, Vec<String>, usize)> = doc
        .get("meshes")
        .as_array()
        .par_iter()
        .map(|m| build_mesh(m, &acc, &materials))
        .collect();
    let mut problems: BTreeMap<String, usize> = BTreeMap::new();
    let mut primitives = 0;
    let mut meshes = Vec::with_capacity(built.len());
    for (mesh, errs, n) in built {
        primitives += n;
        for e in errs {
            *problems.entry(e).or_default() += 1;
        }
        meshes.push(mesh);
    }
    for (e, n) in problems {
        warnings.push(if n == 1 {
            format!("a primitive was skipped: {e}")
        } else {
            format!("{n} primitives were skipped: {e}")
        });
    }

    let mut asset = Asset {
        meshes,
        primitives,
        parse,
        ..Default::default()
    };
    tree(&doc, &acc, name, &mut asset, &mut warnings);
    let drawn = asset
        .nodes
        .iter()
        .flat_map(|n| &n.instances)
        .any(|(m, _)| !asset.meshes[*m as usize].is_empty());
    if !drawn {
        return Err(match warnings.first() {
            Some(w) => format!("nothing to draw ({w})"),
            None => "the file has no meshes to draw".into(),
        });
    }
    asset.warnings = warnings;
    asset.build = t.elapsed();
    Ok(asset)
}

/// The JSON chunk and the optional binary chunk.
fn chunks(buf: &[u8]) -> Result<(&[u8], Option<&[u8]>), String> {
    if !is_glb(buf) {
        return Err("not a binary glTF (GLB) file".into());
    }
    let u32_at =
        |i: usize| u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]) as usize;
    let version = u32_at(4);
    if version != 2 {
        return Err(format!(
            "binary glTF version {version} is not supported (only glTF 2.0)"
        ));
    }
    let total = u32_at(8).min(buf.len());
    let (mut json, mut bin) = (None, None);
    let mut at = 12;
    while at + 8 <= total {
        let len = u32_at(at);
        let kind = &buf[at + 4..at + 8];
        let start = at + 8;
        let end = start
            .checked_add(len)
            .filter(|&e| e <= total)
            .ok_or("the GLB file is cut short")?;
        match kind {
            b"JSON" if json.is_none() => json = Some(&buf[start..end]),
            b"BIN\0" if bin.is_none() => bin = Some(&buf[start..end]),
            _ => {}
        }
        at = (end + 3) & !3;
    }
    Ok((json.ok_or("the GLB file has no JSON chunk")?, bin))
}

// ---------------------------------------------------------------------------
// Materials and colour

#[derive(Clone, Copy, PartialEq)]
enum Alpha {
    Opaque,
    Mask(f32),
    Blend,
}

#[derive(Clone, Copy)]
struct Material {
    /// Linear RGBA.
    base: [f32; 4],
    alpha: Alpha,
}

impl Material {
    fn read(m: &Value) -> Material {
        let pbr = m.get("pbrMetallicRoughness");
        let legacy = m
            .get("extensions")
            .get("KHR_materials_pbrSpecularGlossiness");
        let factor = if !pbr.get("baseColorFactor").is_null() || legacy.is_null() {
            pbr.get("baseColorFactor")
        } else {
            legacy.get("diffuseFactor")
        };
        let base = factor
            .as_f64s::<4>()
            .map(|c| c.map(|x| x.clamp(0.0, 1.0) as f32))
            .unwrap_or([1.0; 4]);
        let alpha = match m.get("alphaMode").as_str().as_deref() {
            Some("BLEND") => Alpha::Blend,
            Some("MASK") => Alpha::Mask(m.get("alphaCutoff").as_f32().unwrap_or(0.5)),
            _ => Alpha::Opaque,
        };
        Material { base, alpha }
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// A linear glTF colour as the packed sRGB the renderer takes.
fn pack_linear(c: [f32; 4]) -> u32 {
    pack_rgba([
        linear_to_srgb(c[0]),
        linear_to_srgb(c[1]),
        linear_to_srgb(c[2]),
        c[3],
    ])
}

// ---------------------------------------------------------------------------
// Meshes

/// One glTF mesh: its primitives merged, with feature edges. Returns the
/// mesh, one message per skipped primitive, and the primitive count.
fn build_mesh(m: &Value, acc: &Accessors, materials: &[Material]) -> (Mesh, Vec<String>, usize) {
    let mut mesh = Mesh::default();
    let mut computed: Vec<bool> = Vec::new();
    let mut errors = Vec::new();
    let prims = m.get("primitives").as_array();
    for p in prims {
        if let Err(e) = add_primitive(&mut mesh, &mut computed, p, acc, materials) {
            errors.push(e);
        }
    }
    if !mesh.indices.is_empty() {
        let any_computed = computed.iter().any(|&c| c);
        mesh.lines = feature_edges(
            &mesh.positions,
            &mesh.normals,
            &mesh.indices,
            if any_computed { &computed } else { &[] },
            CREASE,
            CREASE_FLAT,
        );
    }
    (mesh, errors, prims.len())
}

fn add_primitive(
    mesh: &mut Mesh,
    computed: &mut Vec<bool>,
    p: &Value,
    acc: &Accessors,
    materials: &[Material],
) -> Result<(), String> {
    let attrs = p.get("attributes");
    let mode = p.get("mode").as_index().unwrap_or(4);
    if mode == 0 {
        return Err("points are not drawn".into());
    }
    if mode > 6 {
        return Err(format!("unknown primitive mode {mode}"));
    }
    let pos_acc = attrs
        .get("POSITION")
        .as_index()
        .ok_or("a primitive without positions")?;
    let pos = acc.floats::<3>(pos_acc)?;
    let n = pos.len();
    if pos.iter().flatten().any(|c| !c.is_finite()) {
        return Err("positions that are not finite numbers".into());
    }
    let order: Vec<u32> = match p.get("indices").as_index() {
        Some(i) => {
            let v = acc.indices(i)?;
            if v.iter().any(|&k| k as usize >= n) {
                return Err("indices past the end of the vertices".into());
            }
            v
        }
        None => (0..n as u32).collect(),
    };

    // Colour: material factor times COLOR_0, both linear.
    let material = p
        .get("material")
        .as_index()
        .and_then(|i| materials.get(i))
        .copied();
    let base = match material {
        Some(m) => m.base,
        None => [1.0; 4],
    };
    let alpha = material.map_or(Alpha::Opaque, |m| m.alpha);
    if let Alpha::Mask(cut) = alpha
        && base[3] < cut
    {
        // Cut away entirely: nothing to draw, nothing wrong.
        return Ok(());
    }
    let vertex_colors = match attrs.get("COLOR_0").as_index() {
        Some(i) => {
            let c = acc.floats_padded::<4>(i, [1.0; 4])?;
            (c.len() == n).then_some(c)
        }
        None => None,
    };
    let keep_alpha = alpha == Alpha::Blend;
    let colors: Vec<u32> = match (&vertex_colors, material) {
        (Some(vc), _) => vc
            .iter()
            .map(|c| {
                let a = if keep_alpha { base[3] * c[3] } else { 1.0 };
                pack_linear([base[0] * c[0], base[1] * c[1], base[2] * c[2], a])
            })
            .collect(),
        (None, Some(_)) => {
            let a = if keep_alpha { base[3] } else { 1.0 };
            vec![pack_linear([base[0], base[1], base[2], a]); n]
        }
        // No material and no vertex colours: the viewer's part colour.
        (None, None) => vec![pack_rgba(TessOptions::default().default_color); n],
    };

    if matches!(mode, 1..=3) {
        // Lines, line loops and line strips: drawing lines.
        let pairs: Vec<u32> = match mode {
            1 => order.chunks_exact(2).flatten().copied().collect(),
            _ => {
                let mut v = Vec::new();
                for w in order.windows(2) {
                    v.extend_from_slice(w);
                }
                if mode == 2 && order.len() > 2 {
                    v.extend_from_slice(&[order[order.len() - 1], order[0]]);
                }
                v
            }
        };
        mesh.wires.extend(pairs.iter().map(|&k| pos[k as usize]));
        mesh.wire_colors
            .extend(pairs.iter().map(|&k| colors[k as usize] | 0xff00_0000));
        return Ok(());
    }

    let tris: Vec<u32> = match mode {
        4 => order[..order.len() / 3 * 3].to_vec(),
        5 => {
            let mut v = Vec::with_capacity(order.len().saturating_sub(2) * 3);
            for i in 0..order.len().saturating_sub(2) {
                let (a, b, c) = (order[i], order[i + 1], order[i + 2]);
                v.extend_from_slice(&if i % 2 == 0 { [a, b, c] } else { [b, a, c] });
            }
            v
        }
        _ => {
            let mut v = Vec::with_capacity(order.len().saturating_sub(2) * 3);
            for i in 1..order.len().saturating_sub(1) {
                v.extend_from_slice(&[order[i], order[i + 1], order[0]]);
            }
            v
        }
    };
    if tris.is_empty() {
        return Ok(());
    }

    let normals = match attrs.get("NORMAL").as_index() {
        Some(i) => Some(acc.floats::<3>(i)?).filter(|v| v.len() == n),
        None => None,
    };
    let start = mesh.positions.len();
    if start + n > u32::MAX as usize / 2 {
        return Err("too many vertices".into());
    }
    match normals {
        Some(nrm) => {
            let base = start as u32;
            mesh.positions.extend_from_slice(&pos);
            mesh.normals.extend(nrm.iter().map(|v| normalize(*v)));
            mesh.colors.extend_from_slice(&colors);
            mesh.indices.extend(tris.iter().map(|&k| k + base));
            computed.resize(mesh.positions.len(), false);
        }
        None => {
            // Flat shading, as glTF asks for a mesh without normals: each
            // triangle gets its own corners.
            computed.resize(start, false);
            for t in tris.chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|k| pos[k as usize]);
                let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
                let f = normalize([
                    u[1] * v[2] - u[2] * v[1],
                    u[2] * v[0] - u[0] * v[2],
                    u[0] * v[1] - u[1] * v[0],
                ]);
                for &k in t {
                    mesh.indices.push(mesh.positions.len() as u32);
                    mesh.positions.push(pos[k as usize]);
                    mesh.normals.push(f);
                    mesh.colors.push(colors[k as usize]);
                    computed.push(true);
                }
            }
        }
    }
    Ok(())
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 0.0 && l.is_finite() {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0, 0.0, 1.0]
    }
}

// ---------------------------------------------------------------------------
// The node tree

/// A node's own transform: its matrix, or translation x rotation x scale.
fn local_transform(n: &Value) -> DMat4 {
    if let Some(m) = n.get("matrix").as_f64s::<16>() {
        return DMat4::from_cols_array(&m);
    }
    let t = n
        .get("translation")
        .as_f64s::<3>()
        .map(DVec3::from_array)
        .unwrap_or(DVec3::ZERO);
    let r = n
        .get("rotation")
        .as_f64s::<4>()
        .map(|q| DQuat::from_xyzw(q[0], q[1], q[2], q[3]))
        .filter(|q| q.length_squared() > 1e-12)
        .map(|q| q.normalize())
        .unwrap_or(DQuat::IDENTITY);
    let s = n
        .get("scale")
        .as_f64s::<3>()
        .map(DVec3::from_array)
        .unwrap_or(DVec3::ONE);
    DMat4::from_scale_rotation_translation(s, r, t)
}

/// Millimetres per file unit from an `extras.units` name.
fn unit_scale(name: &str) -> Option<f64> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => 1.0,
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => 10.0,
        "m" | "meter" | "meters" | "metre" | "metres" => 1000.0,
        "in" | "inch" | "inches" => 25.4,
        "ft" | "foot" | "feet" => 304.8,
        _ => return None,
    })
}

/// Files -> world: Y-up metres to Z-up millimetres, unless the file says
/// it is already Z-up (`daisyZUp`), or names its units.
fn world_transform(holders: &[&Value]) -> DMat4 {
    let extras = || holders.iter().map(|h| h.get("extras"));
    let z_up = extras().any(|e| e.get("daisyZUp").as_bool() == Some(true));
    let units = extras().find_map(|e| e.get("units").as_str().and_then(|u| unit_scale(&u)));
    let mm = units.unwrap_or(if z_up { 1.0 } else { 1000.0 });
    let scale = DMat4::from_scale(DVec3::splat(mm));
    if z_up {
        scale
    } else {
        // glTF +Y up becomes +Z; its front (+Z) faces -Y, the Front view.
        scale * DMat4::from_rotation_x(std::f64::consts::FRAC_PI_2)
    }
}

fn tree(
    doc: &Value,
    acc: &Accessors,
    file_name: &str,
    out: &mut Asset,
    warnings: &mut Vec<String>,
) {
    let nodes = doc.get("nodes").as_array();
    let scenes = doc.get("scenes").as_array();
    let scene = scenes
        .get(doc.get("scene").as_index().unwrap_or(0))
        .or(scenes.first());
    let roots: Vec<usize> = match scene {
        Some(s) => s
            .get("nodes")
            .as_array()
            .iter()
            .filter_map(|v| v.as_index())
            .filter(|&i| i < nodes.len())
            .collect(),
        None => {
            // No scene: show every node that is nobody's child.
            let mut child = vec![false; nodes.len()];
            for n in nodes {
                for c in n.get("children").as_array() {
                    if let Some(c) = c.as_index().filter(|&c| c < nodes.len()) {
                        child[c] = true;
                    }
                }
            }
            (0..nodes.len()).filter(|&i| !child[i]).collect()
        }
    };
    let mut holders: Vec<&Value> = vec![doc.get("asset")];
    holders.extend(scene);
    holders.extend(roots.iter().map(|&r| &nodes[r]));
    let world = world_transform(&holders);
    let meshes = doc.get("meshes").as_array();

    let node_name = |i: usize| -> String {
        let n = &nodes[i];
        if let Some(s) = n.get("name").as_str().filter(|s| !s.trim().is_empty()) {
            return s.into_owned();
        }
        let mesh_name = n
            .get("mesh")
            .as_index()
            .and_then(|m| meshes.get(m))
            .and_then(|m| m.get("name").as_str());
        match mesh_name.filter(|s| !s.trim().is_empty()) {
            Some(s) => s.into_owned(),
            None => format!("Node {i}"),
        }
    };

    // One root: the file's single top node (named after the file if it has
    // no name of its own), or a node for the file holding several.
    let mut stack: Vec<(usize, DMat4, Option<u32>)> = Vec::new();
    let single = roots.len() == 1;
    if !single {
        let name = scene
            .and_then(|s| s.get("name").as_str())
            .filter(|s| !s.trim().is_empty());
        out.nodes.push(Node {
            name: name.map_or_else(|| file_name.to_string(), |s| s.into_owned()),
            parent: None,
            children: vec![],
            instances: vec![],
            hidden: false,
        });
        out.roots.push(0);
    }
    for &r in roots.iter().rev() {
        stack.push((r, world, (!single).then_some(0)));
    }
    let mut seen = vec![false; nodes.len()];
    let mut repeated = 0;
    let mut bad_mesh = 0;
    while let Some((i, parent_m, parent)) = stack.pop() {
        if std::mem::replace(&mut seen[i], true) {
            repeated += 1;
            continue;
        }
        let n = &nodes[i];
        let m = parent_m * local_transform(n);
        let id = out.nodes.len() as u32;
        let name = if single
            && parent.is_none()
            && n.get("name").as_str().is_none_or(|s| s.trim().is_empty())
        {
            file_name.to_string()
        } else {
            node_name(i)
        };
        let hidden = n
            .get("extensions")
            .get("KHR_node_visibility")
            .get("visible")
            .as_bool()
            == Some(false);
        let mut instances = Vec::new();
        if let Some(mi) = n.get("mesh").as_index() {
            if mi < out.meshes.len() {
                if !out.meshes[mi].is_empty() {
                    match gpu_instances(n, acc) {
                        Some(list) => {
                            instances.extend(list.into_iter().map(|x| (mi as u32, m * x)))
                        }
                        None => instances.push((mi as u32, m)),
                    }
                }
            } else {
                bad_mesh += 1;
            }
        }
        out.nodes.push(Node {
            name,
            parent,
            children: vec![],
            instances,
            hidden,
        });
        match parent {
            Some(p) => out.nodes[p as usize].children.push(id),
            None => out.roots.push(id),
        }
        let children: Vec<usize> = n
            .get("children")
            .as_array()
            .iter()
            .filter_map(|c| c.as_index())
            .filter(|&c| c < nodes.len())
            .collect();
        for &c in children.iter().rev() {
            stack.push((c, m, Some(id)));
        }
    }
    if repeated > 0 {
        warnings.push(format!(
            "{repeated} node reference(s) repeat a node already placed; shown once"
        ));
    }
    if bad_mesh > 0 {
        warnings.push(format!(
            "{bad_mesh} node(s) refer to meshes that do not exist"
        ));
    }
}

/// `EXT_mesh_gpu_instancing`: one transform per instance, if the node has it.
fn gpu_instances(n: &Value, acc: &Accessors) -> Option<Vec<DMat4>> {
    let attrs = n
        .get("extensions")
        .get("EXT_mesh_gpu_instancing")
        .get("attributes");
    if attrs.is_null() {
        return None;
    }
    let read3 = |key: &str| {
        attrs
            .get(key)
            .as_index()
            .and_then(|i| acc.floats::<3>(i).ok())
    };
    let t = read3("TRANSLATION");
    let s = read3("SCALE");
    let r = attrs
        .get("ROTATION")
        .as_index()
        .and_then(|i| acc.floats::<4>(i).ok());
    let count = [
        t.as_ref().map(Vec::len),
        r.as_ref().map(Vec::len),
        s.as_ref().map(Vec::len),
    ]
    .into_iter()
    .flatten()
    .min()?;
    Some(
        (0..count)
            .map(|k| {
                let tv = t
                    .as_ref()
                    .map_or(DVec3::ZERO, |v| DVec3::from_array(v[k].map(f64::from)));
                let sv = s
                    .as_ref()
                    .map_or(DVec3::ONE, |v| DVec3::from_array(v[k].map(f64::from)));
                let rq = r
                    .as_ref()
                    .map(|v| DQuat::from_array(v[k].map(f64::from)))
                    .filter(|q| q.length_squared() > 1e-12)
                    .map_or(DQuat::IDENTITY, |q| q.normalize());
                DMat4::from_scale_rotation_translation(sv, rq, tv)
            })
            .collect(),
    )
}
