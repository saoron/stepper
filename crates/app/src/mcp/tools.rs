//! The MCP tools: `inspect` lists a file's tree and sizes, `render` draws
//! views of it offscreen, `pick` names the part at a pixel of a render.
//!
//! Every call names its file. Loaded files stay cached (the few most
//! recently used), and are reloaded when they change on disk; the GPU is
//! set up on the first render and kept.

use super::json::{J, base64, obj, one_line};
use crate::camera::{Camera, View};
use crate::section::{AXES, Section};
use crate::render::{Caps, FLAG_HIDDEN, FLAG_NO_GHOST, FLAG_SELECTED, Gpu, GpuModel, Renderer, Style, encode_png};
use glam::{Vec2, Vec3};
use std::fmt::Write;
use std::path::PathBuf;
use std::time::{Instant, SystemTime};
use stepper_gltf::json::Value;
use stepper_loader::Scene;

/// Files kept loaded.
const CACHE: usize = 3;
const MAX_VIEWS: usize = 8;
const MAX_SIDE: u32 = 4096;

/// The tool list, as `tools/list` returns it. Kept readable here; sent as
/// one line.
const TOOLS: &str = r#"[
{
"name": "inspect",
"title": "Inspect a CAD file",
"description": "Load a STEP (.step, .stp), Parasolid (.x_t), DXF (.dxf), binary glTF (.glb), STL (.stl) or Blender (.blend) file and describe it: format, counts, overall size, warnings, and the assembly tree with each node's id, name, instance count and bounding box. Units are millimetres, Z up. Files stay loaded, so repeat calls are instant; a file changed on disk is reloaded. For a big tree, list one branch with node and depth, or search names with filter. Node ids and names are the selectors render and pick take.",
"inputSchema": {
"type": "object",
"properties": {
"file": {"type": "string", "description": "Path of the file: absolute, or relative to the server's working directory."},
"filter": {"type": "string", "description": "List only the nodes whose name contains this (case-insensitive), each with its path. With * or ? it is a wildcard pattern for the whole name instead, e.g. \"J8*\"."},
"node": {"type": "integer", "minimum": 0, "description": "List the subtree under this node id (default: from the roots)."},
"depth": {"type": "integer", "minimum": 0, "description": "Levels to list below the start (default 2)."},
"limit": {"type": "integer", "minimum": 1, "description": "Most nodes to list (default 200)."}
},
"required": ["file"],
"additionalProperties": false
},
"annotations": {"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false}
},
{
"name": "render",
"title": "Render views of a CAD file",
"description": "Render a CAD file (STEP, Parasolid, DXF, GLB, STL or Blender) to PNG images the way Stepper's viewer draws it: shaded, with edges, millimetres, Z up, an X/Y/Z triad in the lower-left corner. Each view is fitted to what is shown, or to frame. Hidden parts stay as faint see-through ghosts unless ghosts is false; parts the file itself hides start hidden. Selectors (show_only, show, hide, highlight, frame) are node ids from inspect, or names: case-insensitive, the whole name, with * and ? as wildcards. Ask for several views at once with views. The text result gives each image's view direction and screen axes, and lists selectors that matched nothing. Use pick afterwards to name what is at a pixel.",
"inputSchema": {
"type": "object",
"properties": {
"file": {"type": "string", "description": "Path of the file: absolute, or relative to the server's working directory."},
"view": {"description": "iso, front, back, left, right, top or bottom, camera for the view of a Blender file's own camera (not refitted), or a direction [x, y, z] from the model toward the camera, e.g. [1, -1, 1]. Default iso (top for a flat drawing).", "anyOf": [{"type": "string", "enum": ["iso", "front", "back", "left", "right", "top", "bottom", "camera"]}, {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3}]},
"views": {"type": "array", "minItems": 1, "maxItems": 8, "description": "Several views, one image each, e.g. [\"front\", \"top\", \"right\", \"iso\"]; items as in view. Replaces view.", "items": {"anyOf": [{"type": "string", "enum": ["iso", "front", "back", "left", "right", "top", "bottom", "camera"]}, {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3}]}},
"projection": {"type": "string", "enum": ["perspective", "ortho"], "description": "Default perspective (ortho for a flat drawing)."},
"width": {"type": "integer", "minimum": 64, "maximum": 4096, "description": "Image width in pixels (default 1024)."},
"height": {"type": "integer", "minimum": 64, "maximum": 4096, "description": "Image height in pixels (default 768)."},
"show_only": {"type": "array", "items": {"type": ["integer", "string"]}, "description": "Hide everything except these."},
"show": {"type": "array", "items": {"type": ["integer", "string"]}, "description": "Unhide these, e.g. parts the file hides; \"*\" for everything."},
"hide": {"type": "array", "items": {"type": ["integer", "string"]}, "description": "Hide these."},
"highlight": {"type": "array", "items": {"type": ["integer", "string"]}, "description": "Tint these in the selection colour."},
"frame": {"type": "array", "items": {"type": ["integer", "string"]}, "description": "Fit the view to these instead of to everything shown."},
"explode": {"type": "number", "minimum": 0, "maximum": 1, "description": "Move parts apart, away from the centre: 0 (default) to 1."},
"section": {"type": "string", "description": "Cut the model open to see inside, with the cut faces filled and hatched. A plane is an axis and a position in mm: \"y=12.5\" removes everything above y = 12.5, \"-y=12.5\" everything below it, and \"y\" cuts through the middle of what is framed. Two or three planes, as in \"x,-y\", remove only the corner they share. A cut shows from the side it removes: with view iso use x, -y or z."},
"ghosts": {"type": "boolean", "description": "Draw hidden parts as see-through ghosts (default true). False leaves them out."},
"edges": {"type": "boolean", "description": "Draw edges and outlines (default true)."},
"axes": {"type": "boolean", "description": "Draw the X/Y/Z triad (default true)."},
"save_to": {"type": "string", "description": "Also write the image to this .png path, replacing any file there. With several views the view's name is added: out-front.png."}
},
"required": ["file"],
"additionalProperties": false
},
"annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
},
{
"name": "pick",
"title": "Identify parts in a render",
"description": "Name the parts at pixel positions of an image from the last render call on this file, with that image's view, size and visibility (ghosts are not hit). For each point: the part's node id, name and path, the 3D point hit (mm) and the part's bounding box. Pixels count from the image's top-left corner.",
"inputSchema": {
"type": "object",
"properties": {
"file": {"type": "string", "description": "The file of the last render."},
"points": {"type": "array", "minItems": 1, "maxItems": 64, "items": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2}, "description": "Pixel positions [x, y]."},
"image": {"type": "integer", "minimum": 1, "description": "Which image of that render call, 1 for the first (default 1)."}
},
"required": ["file", "points"],
"additionalProperties": false
},
"annotations": {"readOnlyHint": true, "idempotentHint": true, "openWorldHint": false}
}
]"#;

pub fn list() -> String {
    one_line(TOOLS)
}

pub enum Content {
    Text(String),
    Png(Vec<u8>),
}

impl Content {
    pub fn json(self) -> J {
        match self {
            Content::Text(t) => obj([("type", "text".into()), ("text", t.into())]),
            Content::Png(png) => obj([
                ("type", "image".into()),
                ("data", base64(&png).into()),
                ("mimeType", "image/png".into()),
            ]),
        }
    }
}

type Bounds = (Vec3, Vec3);

/// A loaded file.
struct Model {
    path: PathBuf,
    /// Size and modification time when loaded: a change means reload.
    stamp: (u64, Option<SystemTime>),
    name: String,
    scene: Scene,
    load_ms: f64,
    triangles: u64,
    /// Per node: instances under it, and their world bounds.
    node_count: Vec<u32>,
    node_bounds: Vec<Option<Bounds>>,
    /// Built on the first render (the scene's meshes are then dropped).
    gpu: Option<GpuModel>,
    /// Preparing the model's cut faces, until a section needs them.
    caps: Option<std::thread::JoinHandle<()>>,
    /// The images of the last render call, for pick.
    shots: Vec<Shot>,
    used: u64,
}

/// How an image was made, to pick in it later.
struct Shot {
    cam: Camera,
    style: Style,
    flags: Vec<u32>,
    dirs: Vec<Vec3>,
    size: (u32, u32),
    label: String,
}

pub struct Tools {
    models: Vec<Model>,
    tick: u64,
    gpu: Option<(Gpu, Renderer)>,
    egui: egui::Context,
}

impl Tools {
    pub fn new() -> Tools {
        Tools {
            models: Vec::new(),
            tick: 0,
            gpu: None,
            egui: egui::Context::default(),
        }
    }

    /// Drop the GPU and everything on it; the next render starts afresh.
    pub fn reset_gpu(&mut self) {
        self.gpu = None;
        // A fresh renderer has none of the textures this context sent.
        self.egui = egui::Context::default();
        // Models whose meshes were dropped after upload must be reloaded.
        self.models.retain(|m| m.gpu.is_none() && !m.scene.meshes.is_empty());
    }

    /// Run a tool; `None` if there is no tool of that name.
    pub fn call(&mut self, name: &str, args: &Value) -> Option<Result<Vec<Content>, String>> {
        let known = known_args(name)?;
        let args = Args { v: args };
        let unknown: Vec<&str> = match args.v {
            Value::Obj(m) => m
                .iter()
                .map(|(k, _)| *k)
                .filter(|k| !known.contains(k) && *k != "path")
                .collect(),
            _ => Vec::new(),
        };
        let mut r = match name {
            "inspect" => self.inspect(&args),
            "render" => self.render(&args),
            _ => self.pick(&args),
        };
        if let (Ok(content), false) = (&mut r, unknown.is_empty()) {
            content.push(Content::Text(format!(
                "Ignored unknown argument(s): {}",
                unknown.join(", ")
            )));
        }
        Some(r)
    }

    /// The cached model for `file`, loading it if needed; true if it was
    /// already loaded.
    fn model(&mut self, file: &str) -> Result<(usize, bool), String> {
        let path = resolve_path(file);
        let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.is_dir() {
            return Err(format!("{} is a folder, not a file", path.display()));
        }
        let key = std::fs::canonicalize(&path).unwrap_or(path.clone());
        let stamp = (meta.len(), meta.modified().ok());
        self.tick += 1;
        if let Some(i) = self.models.iter().position(|m| m.path == key) {
            if self.models[i].stamp == stamp {
                self.models[i].used = self.tick;
                return Ok((i, true));
            }
            self.models.remove(i);
        }
        let t = Instant::now();
        let opts = stepper_loader::stepper_kernel::TessOptions::default();
        let scene = stepper_loader::load_path(&path, &opts)?;
        let load_ms = t.elapsed().as_secs_f64() * 1000.0;
        let triangles = scene
            .instances
            .iter()
            .map(|i| scene.meshes[i.mesh as usize].triangle_count() as u64)
            .sum();
        let (node_count, node_bounds) = aggregate(&scene);
        if self.models.len() >= CACHE {
            let oldest = (0..self.models.len())
                .min_by_key(|&i| self.models[i].used)
                .unwrap();
            self.models.remove(oldest);
        }
        let name = path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.to_string());
        self.models.push(Model {
            path: key,
            stamp,
            name,
            scene,
            load_ms,
            triangles,
            node_count,
            node_bounds,
            gpu: None,
            caps: None,
            shots: Vec::new(),
            used: self.tick,
        });
        Ok((self.models.len() - 1, false))
    }

    // ---------------------------------------------------------------- inspect

    fn inspect(&mut self, a: &Args) -> Result<Vec<Content>, String> {
        let file = a.file()?;
        let (i, cached) = self.model(&file)?;
        let m = &self.models[i];
        let mut out = String::new();
        header(m, cached, &mut out);
        let limit = a.uint("limit")?.unwrap_or(200).max(1) as usize;
        if let Some(filter) = a.str("filter")? {
            list_matches(m, &filter, limit, &mut out);
        } else {
            let depth = a.uint("depth")?.unwrap_or(2) as usize;
            let start = match a.uint("node")? {
                Some(n) if (n as usize) < m.scene.nodes.len() => vec![n],
                Some(n) => {
                    return Err(format!(
                        "No node {n}: {} has nodes 0 to {}",
                        m.name,
                        m.scene.nodes.len().saturating_sub(1)
                    ));
                }
                None => m.scene.roots.clone(),
            };
            list_tree(m, &start, depth, limit, &mut out);
        }
        Ok(vec![Content::Text(out)])
    }

    // ----------------------------------------------------------------- render

    fn render(&mut self, a: &Args) -> Result<Vec<Content>, String> {
        let file = a.file()?;
        let width = a.uint("width")?.unwrap_or(1024);
        let height = a.uint("height")?.unwrap_or(768);
        for (k, v) in [("width", width), ("height", height)] {
            if !(64..=MAX_SIDE).contains(&v) {
                return Err(format!("{k} must be 64 to {MAX_SIDE} pixels"));
            }
        }
        let save_to = a.str("save_to")?.map(|s| resolve_path(&s));
        if let Some(p) = &save_to {
            let png = p
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("png"));
            if !png {
                return Err(format!("save_to must name a .png file, not {}", p.display()));
            }
        }
        let (i, _) = self.model(&file)?;
        let plan = self.models[i].scene.plan;
        let views = a.views(plan)?;
        let ortho = match a.str("projection")?.as_deref() {
            None => plan,
            Some("ortho" | "orthographic" | "parallel") => true,
            Some("perspective") => false,
            Some(p) => return Err(format!("projection must be perspective or ortho, not {p:?}")),
        };
        let explode = a.num("explode")?.unwrap_or(0.0).clamp(0.0, 1.0) as f32;
        let ghosts = a.bool("ghosts")?.unwrap_or(true);
        let mut style = Style {
            edges: a.bool("edges")?.unwrap_or(true),
            ghosts: ghosts && !plan,
            background_top: if plan { crate::brand::PAPER_TOP } else { crate::brand::BG_TOP },
            background_bottom: if plan {
                crate::brand::PAPER_BOTTOM
            } else {
                crate::brand::BG_BOTTOM
            },
            explode,
            section: Section::default(),
            planes: [None; 3],
        };
        let axes = a.bool("axes")?.unwrap_or(true);

        let m = &self.models[i];
        let vis = Visibility::new(&m.scene, a)?;
        let dirs = if explode > 0.0 {
            crate::explode_dirs(&m.scene.instance_bounds, None)
        } else {
            Vec::new()
        };
        let offset = |inst: usize| dirs.get(inst + 1).copied().unwrap_or(Vec3::ZERO) * explode;
        // What to fit: the frame selection, else what is shown, else all.
        let fit_instances: Vec<u32> = match &vis.frame {
            Some(nodes) => {
                let mut v = Vec::new();
                for &n in nodes {
                    m.scene.node_instances(n, &mut v);
                }
                v
            }
            None => (0..m.scene.instances.len() as u32)
                .filter(|&i| vis.flags[i as usize + 1] & FLAG_HIDDEN == 0)
                .collect(),
        };
        let mut fit: Option<Bounds> = None;
        for &inst in &fit_instances {
            let (lo, hi) = m.scene.instance_bounds[inst as usize];
            let o = offset(inst as usize);
            fit = union(fit, Some((Vec3::from(lo) + o, Vec3::from(hi) + o)));
        }
        let fit = fit.or(m.scene.bounds.map(|(a, b)| (Vec3::from(a), Vec3::from(b))));
        let Some((lo, hi)) = fit else {
            return Err(format!("{} has nothing to draw", m.name));
        };
        if let Some(text) = a.str("section")? {
            if plan {
                return Err("section needs a 3D model; this is a flat drawing".into());
            }
            style.section = Section::parse(&text, (lo + hi) * 0.5)
                .ok_or_else(|| format!("section must be planes such as \"y\", \"-x=12.5\" or \"x,-y\", not {text:?}"))?;
        }
        // Near and far planes must hold everything, framed or not.
        let full = m
            .scene
            .bounds
            .map(|(a, b)| (Vec3::from(b) - Vec3::from(a)).length() * 0.5)
            .unwrap_or(0.0);
        let spread = dirs.iter().map(|d| d.length()).fold(0.0, f32::max) * explode;

        // GPU: set up once; this model's buffers built on its first render.
        if self.gpu.is_none() {
            let gpu = Gpu::headless(width, height)?;
            let renderer = Renderer::new(&gpu);
            self.gpu = Some((gpu, renderer));
        }
        let (gpu, renderer) = self.gpu.as_mut().unwrap();
        let m = &mut self.models[i];
        if m.gpu.is_none() {
            let model = GpuModel::build(&gpu.device, &m.scene);
            let caps = Caps::new(&gpu.device, &mut m.scene, &model);
            m.gpu = Some(model);
            m.caps = Some(std::thread::spawn(move || caps.build()));
        }
        // Cut faces are filled from what that thread works out.
        if style.section.active()
            && let Some(caps) = m.caps.take()
        {
            let _ = caps.join();
        }
        let file_view = m.scene.camera;
        gpu.resize(width, height);
        renderer.model = m.gpu.take();
        renderer.set_flags(gpu, &vis.flags);
        if !dirs.is_empty() {
            let o: Vec<[f32; 4]> = dirs.iter().map(|d| d.extend(0.0).to_array()).collect();
            renderer.set_offsets(gpu, &o);
        }
        let mut images = Vec::new();
        let mut shots = Vec::new();
        let t = Instant::now();
        let mut failed = None;
        for (label, dir) in &views {
            let mut cam = Camera {
                aspect: width as f32 / height as f32,
                ortho,
                ..Camera::default()
            };
            match dir {
                ViewDir::Named(v) => cam.set_view(*v),
                ViewDir::From(d) => cam.view_from(*d),
                ViewDir::File => {
                    let Some(shot) = &file_view else {
                        failed = Some("the file has no camera: use another view");
                        break;
                    };
                    cam.set_shot(shot, (lo + hi) * 0.5);
                }
            }
            // Fill the image with a margin, as the viewer does.
            let margin = 0.06 * width.min(height) as f32;
            let (mx, my) = (2.0 * margin / width as f32, 2.0 * margin / height as f32);
            if !matches!(dir, ViewDir::File) {
                cam.fit(lo, hi, [-1.0 + mx, -1.0 + my, 1.0 - mx, 1.0 - my]);
            }
            cam.scene_radius = cam.scene_radius.max(full + spread);
            let mut overlay = axes.then(|| triad(&self.egui, width, height, &cam));
            let rgba = renderer.snapshot(
                gpu,
                &cam,
                &style,
                overlay
                    .as_mut()
                    .map(|(p, d, ppp)| (&p[..], d, *ppp)),
            );
            let Some(rgba) = rgba else {
                failed = Some("the GPU did not return the image");
                break;
            };
            images.push(encode_png(width, height, &rgba));
            shots.push(Shot {
                cam,
                style,
                flags: vis.flags.clone(),
                dirs: dirs.clone(),
                size: (width, height),
                label: label.clone(),
            });
        }
        let render_ms = t.elapsed().as_secs_f64() * 1000.0;
        m.gpu = renderer.model.take();
        if let Some(f) = failed {
            return Err(f.to_string());
        }
        m.shots = shots;

        let mut saved = Vec::new();
        if let Some(p) = &save_to {
            for (k, png) in images.iter().enumerate() {
                let path = if images.len() == 1 {
                    p.clone()
                } else {
                    let stem = p.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
                    // "iso view" -> iso, "view from (1, 1, 1)" -> from_1_1_1.
                    let label = &m.shots[k].label;
                    let label = label.strip_suffix(" view").unwrap_or(label);
                    let label = label.strip_prefix("view ").unwrap_or(label);
                    let tag = label
                        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
                        .filter(|w| !w.is_empty())
                        .collect::<Vec<_>>()
                        .join("_");
                    p.with_file_name(format!("{stem}-{tag}.png"))
                };
                std::fs::write(&path, png).map_err(|e| format!("{}: {e}", path.display()))?;
                saved.push(path);
            }
        }

        let m = &self.models[i];
        let mut text = String::new();
        let _ = writeln!(
            text,
            "{}: {} image{} of {}×{} px, {}, rendered in {:.0} ms.",
            m.name,
            images.len(),
            if images.len() == 1 { "" } else { "s" },
            width,
            height,
            if ortho { "orthographic" } else { "perspective" },
            render_ms
        );
        for (k, s) in m.shots.iter().enumerate() {
            let _ = writeln!(
                text,
                "Image {}: {}; screen right is {}, up is {}, looking along {}.",
                k + 1,
                s.label,
                axis_name(s.cam.right()),
                axis_name(s.cam.up()),
                axis_name(s.cam.forward())
            );
        }
        if style.section.active() {
            let planes: Vec<String> = (0..3)
                .filter(|&i| style.section.cuts[i].on)
                .map(|i| {
                    let c = style.section.cuts[i];
                    format!("{} {} {} mm", AXES[i], if c.flip { "<" } else { ">" }, num(c.at))
                })
                .collect();
            let _ = writeln!(text, "Cut away: {}.", planes.join(" and "));
        }
        vis.describe(m, &mut text);
        if vis.frame.is_some() {
            let _ = writeln!(text, "Framed on: {}.", vis.names(m, vis.frame.as_deref().unwrap()));
        }
        if !style.ghosts && vis.hidden > 0 && !plan {
            let _ = writeln!(text, "Hidden parts are left out (ghosts off).");
        }
        for p in &saved {
            let _ = writeln!(text, "Saved {}", p.display());
        }
        let mut content = vec![Content::Text(text.trim_end().to_string())];
        content.extend(images.into_iter().map(Content::Png));
        Ok(content)
    }

    // ------------------------------------------------------------------- pick

    fn pick(&mut self, a: &Args) -> Result<Vec<Content>, String> {
        let file = a.file()?;
        let points = a.points()?;
        let image = a.uint("image")?.unwrap_or(1).max(1) as usize;
        let (i, _) = self.model(&file)?;
        let m = &self.models[i];
        if m.shots.is_empty() || m.gpu.is_none() {
            return Err(format!(
                "Render {} first: pick names what is at pixels of its last render.",
                m.name
            ));
        }
        if image > m.shots.len() {
            return Err(format!(
                "The last render of {} made {} image(s); there is no image {image}.",
                m.name,
                m.shots.len()
            ));
        }
        let Some((gpu, renderer)) = self.gpu.as_mut() else {
            return Err("The GPU was reset: render again first.".into());
        };
        let m = &mut self.models[i];
        renderer.model = m.gpu.take();
        let shot = &m.shots[image - 1];
        renderer.set_flags(gpu, &shot.flags);
        if !shot.dirs.is_empty() {
            let o: Vec<[f32; 4]> = shot.dirs.iter().map(|d| d.extend(0.0).to_array()).collect();
            renderer.set_offsets(gpu, &o);
        }
        let (w, h) = shot.size;
        let mut hits = Vec::new();
        for &(x, y) in &points {
            let inside = (0.0..w as f32).contains(&x) && (0.0..h as f32).contains(&y);
            let hit = inside
                .then(|| {
                    renderer.pick(gpu, &shot.cam, &shot.style, Vec2::new(x, y), Vec2::new(w as f32, h as f32))
                })
                .flatten();
            hits.push((x, y, inside, hit));
        }
        m.gpu = renderer.model.take();
        let m = &self.models[i];
        let shot = &m.shots[image - 1];
        let mut text = format!(
            "{}, image {} of the last render ({}, {}×{} px):\n",
            m.name, image, shot.label, w, h
        );
        for (x, y, inside, hit) in hits {
            let _ = write!(text, "({}, {}): ", num(x), num(y));
            match hit {
                _ if !inside => text.push_str("outside the image\n"),
                None => text.push_str("nothing there (background)\n"),
                Some((id, p)) => {
                    let inst = id as usize - 1;
                    let node = m.scene.instances[inst].node;
                    let _ = write!(text, "#{node} {}", node_name(&m.scene, node));
                    let path = node_path(&m.scene, node);
                    if !path.is_empty() {
                        let _ = write!(text, " (in {path})");
                    }
                    let _ = write!(text, "; hit at ({}, {}, {}) mm", num(p.x), num(p.y), num(p.z));
                    if let Some(b) = m.node_bounds[node as usize] {
                        let _ = write!(text, "; part {}", bounds(b));
                    }
                    text.push('\n');
                }
            }
        }
        Ok(vec![Content::Text(text.trim_end().to_string())])
    }
}

// ------------------------------------------------------------------ arguments

/// The arguments each tool reads, as its schema lists them.
fn known_args(tool: &str) -> Option<&'static [&'static str]> {
    Some(match tool {
        "inspect" => &["file", "filter", "node", "depth", "limit"],
        "render" => &[
            "file", "view", "views", "projection", "width", "height", "show_only", "show", "hide",
            "highlight", "frame", "explode", "section", "ghosts", "edges", "axes", "save_to",
        ],
        "pick" => &["file", "points", "image"],
        _ => return None,
    })
}

struct Args<'v, 'a> {
    v: &'v Value<'a>,
}

impl Args<'_, '_> {
    fn get(&self, k: &str) -> Option<&Value<'_>> {
        let v = self.v.get(k);
        (!v.is_null()).then_some(v)
    }

    fn file(&self) -> Result<String, String> {
        // `path` is what agents often guess; accept it too.
        let v = self.get("file").or_else(|| self.get("path"));
        match v.and_then(|v| v.as_str()) {
            Some(s) if !s.trim().is_empty() => Ok(s.into_owned()),
            _ => Err("file is required: the path of a STEP, Parasolid, DXF, GLB, STL or Blender file".into()),
        }
    }

    fn str(&self, k: &str) -> Result<Option<String>, String> {
        match self.get(k) {
            None => Ok(None),
            Some(v) => v
                .as_str()
                .map(|s| Some(s.into_owned()))
                .ok_or_else(|| format!("{k} must be a string")),
        }
    }

    fn bool(&self, k: &str) -> Result<Option<bool>, String> {
        match self.get(k) {
            None => Ok(None),
            Some(v) => v
                .as_bool()
                .map(Some)
                .ok_or_else(|| format!("{k} must be true or false")),
        }
    }

    fn num(&self, k: &str) -> Result<Option<f64>, String> {
        match self.get(k) {
            None => Ok(None),
            Some(v) => v
                .as_f64()
                .filter(|x| x.is_finite())
                .map(Some)
                .ok_or_else(|| format!("{k} must be a number")),
        }
    }

    fn uint(&self, k: &str) -> Result<Option<u32>, String> {
        match self.get(k) {
            None => Ok(None),
            Some(v) => v
                .as_index()
                .and_then(|x| u32::try_from(x).ok())
                .map(Some)
                .ok_or_else(|| format!("{k} must be a whole number, 0 or more")),
        }
    }

    /// `views`, or `view`, or the default.
    fn views(&self, plan: bool) -> Result<Vec<(String, ViewDir)>, String> {
        let items: Vec<&Value> = match (self.get("views"), self.get("view")) {
            (Some(Value::Arr(v)), _) => v.iter().collect(),
            (Some(_), _) => return Err("views must be a list of views".into()),
            (None, Some(v)) => vec![v],
            (None, None) => {
                let v = if plan { View::Top } else { View::Iso };
                return Ok(vec![(format!("{} view", view_label(v)), ViewDir::Named(v))]);
            }
        };
        if items.is_empty() || items.len() > MAX_VIEWS {
            return Err(format!("views takes 1 to {MAX_VIEWS} views"));
        }
        items.into_iter().map(parse_view).collect()
    }

    fn points(&self) -> Result<Vec<(f32, f32)>, String> {
        let bad = || "points must be a list of [x, y] pixel positions".to_string();
        let Some(Value::Arr(items)) = self.get("points") else {
            return Err(bad());
        };
        if items.is_empty() || items.len() > 64 {
            return Err("points takes 1 to 64 positions".into());
        }
        items
            .iter()
            .map(|p| {
                p.as_f64s::<2>()
                    .map(|[x, y]| (x as f32, y as f32))
                    .ok_or_else(bad)
            })
            .collect()
    }
}

enum ViewDir {
    /// The file's own camera.
    File,
    Named(View),
    From(Vec3),
}

fn view_label(v: View) -> &'static str {
    match v {
        View::Iso => "iso",
        View::Front => "front",
        View::Back => "back",
        View::Left => "left",
        View::Right => "right",
        View::Top => "top",
        View::Bottom => "bottom",
    }
}

fn parse_view(v: &Value) -> Result<(String, ViewDir), String> {
    if let Some(s) = v.as_str() {
        if s.trim().eq_ignore_ascii_case("camera") {
            return Ok(("camera view".into(), ViewDir::File));
        }
        let view = match s.trim().to_ascii_lowercase().as_str() {
            "iso" | "isometric" => View::Iso,
            "front" => View::Front,
            "back" | "rear" => View::Back,
            "left" => View::Left,
            "right" => View::Right,
            "top" | "plan" => View::Top,
            "bottom" => View::Bottom,
            _ => {
                return Err(format!(
                    "Unknown view {s:?}: use iso, front, back, left, right, top, bottom, camera or [x, y, z]"
                ));
            }
        };
        return Ok((format!("{} view", view_label(view)), ViewDir::Named(view)));
    }
    match v.as_f64s::<3>() {
        Some(d) if d.iter().any(|x| *x != 0.0) && d.iter().all(|x| x.is_finite()) => {
            let d = Vec3::new(d[0] as f32, d[1] as f32, d[2] as f32);
            let label = format!("view from ({}, {}, {})", num(d.x), num(d.y), num(d.z));
            Ok((label, ViewDir::From(d)))
        }
        _ => Err("A view is a name (iso, front, ...) or a non-zero direction [x, y, z]".into()),
    }
}

// ----------------------------------------------------------------- selection

/// The flags of one render: what is hidden and highlighted, and what each
/// selector matched.
struct Visibility {
    flags: Vec<u32>,
    hidden: usize,
    file_hidden: Vec<u32>,
    highlighted: Vec<u32>,
    frame: Option<Vec<u32>>,
    missing: Vec<String>,
}

impl Visibility {
    fn new(scene: &Scene, a: &Args) -> Result<Visibility, String> {
        let mut missing = Vec::new();
        let mut sel = |k: &str| -> Result<Option<Vec<u32>>, String> {
            match a.get(k) {
                None => Ok(None),
                Some(v) => Ok(Some(select(scene, k, v, &mut missing)?)),
            }
        };
        let show_only = sel("show_only")?;
        let show = sel("show")?;
        let hide = sel("hide")?;
        let highlight = sel("highlight")?.unwrap_or_default();
        // A frame that matched nothing fits what is shown, as without one.
        let frame = sel("frame")?.filter(|f| !f.is_empty());
        let mut flags = vec![0u32; scene.instances.len() + 1];
        let set = |flags: &mut [u32], nodes: &[u32], bit: u32, on: bool| {
            let mut v = Vec::new();
            for &n in nodes {
                scene.node_instances(n, &mut v);
            }
            for i in v {
                let f = &mut flags[i as usize + 1];
                if on {
                    *f |= bit;
                } else {
                    *f &= !bit;
                }
            }
        };
        let file_hidden: Vec<u32> = (0..scene.nodes.len() as u32)
            .filter(|&n| scene.nodes[n as usize].hidden)
            .collect();
        set(&mut flags, &file_hidden, FLAG_HIDDEN, true);
        if scene.no_ghosts {
            set(&mut flags, &file_hidden, FLAG_NO_GHOST, true);
        }
        if let Some(only) = &show_only {
            for f in &mut flags[1..] {
                *f |= FLAG_HIDDEN;
            }
            set(&mut flags, only, FLAG_HIDDEN, false);
        }
        if let Some(s) = &show {
            set(&mut flags, s, FLAG_HIDDEN, false);
        }
        if let Some(h) = &hide {
            set(&mut flags, h, FLAG_HIDDEN, true);
        }
        set(&mut flags, &highlight, FLAG_SELECTED, true);
        let hidden = flags[1..].iter().filter(|f| *f & FLAG_HIDDEN != 0).count();
        Ok(Visibility {
            flags,
            hidden,
            file_hidden,
            highlighted: highlight,
            frame,
            missing,
        })
    }

    /// Names of `nodes`, a few of them.
    fn names(&self, m: &Model, nodes: &[u32]) -> String {
        let mut s: Vec<String> = nodes
            .iter()
            .take(8)
            .map(|&n| format!("{} (#{n})", node_name(&m.scene, n)))
            .collect();
        if nodes.len() > 8 {
            s.push(format!("and {} more", nodes.len() - 8));
        }
        s.join(", ")
    }

    fn describe(&self, m: &Model, out: &mut String) {
        let total = m.scene.instances.len();
        let _ = writeln!(
            out,
            "Shown: {} of {} instances{}.",
            thousands((total - self.hidden) as u64),
            thousands(total as u64),
            if self.hidden > 0 {
                format!("; {} hidden", thousands(self.hidden as u64))
            } else {
                String::new()
            }
        );
        let still: Vec<u32> = self
            .file_hidden
            .iter()
            .copied()
            .filter(|&n| {
                let mut v = Vec::new();
                m.scene.node_instances(n, &mut v);
                v.iter().any(|&i| self.flags[i as usize + 1] & FLAG_HIDDEN != 0)
            })
            .collect();
        if !still.is_empty() {
            let _ = writeln!(
                out,
                "Hidden by the file (show them with show): {}.",
                self.names(m, &still)
            );
        }
        if !self.highlighted.is_empty() {
            let _ = writeln!(out, "Highlighted: {}.", self.names(m, &self.highlighted));
        }
        if !self.missing.is_empty() {
            let _ = writeln!(
                out,
                "Matched nothing: {}. Names match whole and ignore case; use * for part of a name, or inspect with filter to search.",
                self.missing.join(", ")
            );
        }
    }
}

/// Nodes chosen by a selector list: ids, or names (whole, any case, with *
/// and ? wildcards). Unmatched selectors are noted in `missing`.
fn select(scene: &Scene, key: &str, v: &Value, missing: &mut Vec<String>) -> Result<Vec<u32>, String> {
    let items: Vec<&Value> = match v {
        Value::Arr(a) => a.iter().collect(),
        other => vec![other],
    };
    let mut out = Vec::new();
    for it in items {
        if let Some(s) = it.as_str() {
            let pat = s.trim().to_lowercase();
            let before = out.len();
            for (n, node) in scene.nodes.iter().enumerate() {
                if name_matches(&pat, &node.name.to_lowercase()) {
                    out.push(n as u32);
                }
            }
            if out.len() == before {
                missing.push(format!("{s:?}"));
            }
        } else if let Some(n) = it.as_index() {
            if n < scene.nodes.len() {
                out.push(n as u32);
            } else {
                missing.push(format!("#{n}"));
            }
        } else {
            return Err(format!("{key} takes node ids and names"));
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

/// `pat` and `name` already lowercased. Without wildcards the whole name
/// must match.
fn name_matches(pat: &str, name: &str) -> bool {
    if pat.contains(['*', '?']) {
        glob(pat, name)
    } else {
        pat == name
    }
}

/// Wildcard match of the whole text: * any run of characters, ? one.
fn glob(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

// ----------------------------------------------------------------- listings

/// Per node, the instances under it and their bounds (children before
/// parents, so each is summed once).
fn aggregate(scene: &Scene) -> (Vec<u32>, Vec<Option<Bounds>>) {
    let n = scene.nodes.len();
    let mut order = Vec::with_capacity(n);
    let mut stack: Vec<u32> = scene.roots.iter().rev().copied().collect();
    while let Some(x) = stack.pop() {
        order.push(x);
        stack.extend(scene.nodes[x as usize].children.iter().rev());
    }
    let mut count = vec![0u32; n];
    let mut bounds: Vec<Option<Bounds>> = vec![None; n];
    for &x in order.iter().rev() {
        let node = &scene.nodes[x as usize];
        let mut c = node.instances.len() as u32;
        let mut b = None;
        for &i in &node.instances {
            let (lo, hi) = scene.instance_bounds[i as usize];
            b = union(b, Some((Vec3::from(lo), Vec3::from(hi))));
        }
        for &ch in &node.children {
            c += count[ch as usize];
            b = union(b, bounds[ch as usize]);
        }
        count[x as usize] = c;
        bounds[x as usize] = b;
    }
    (count, bounds)
}

fn union(a: Option<Bounds>, b: Option<Bounds>) -> Option<Bounds> {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => Some((a0.min(b0), a1.max(b1))),
        (x, None) | (None, x) => x,
    }
}

fn header(m: &Model, cached: bool, out: &mut String) {
    let s = &m.scene;
    let st = &s.stats;
    let kind = if s.plan { " drawing" } else { "" };
    let _ = writeln!(
        out,
        "{}: {}{kind}, {}, {}.",
        m.name,
        st.format,
        file_size(st.bytes),
        if cached {
            format!("already loaded ({:.0} ms to load)", m.load_ms)
        } else {
            format!("loaded in {:.0} ms", m.load_ms)
        }
    );
    let _ = writeln!(
        out,
        "{} nodes, {} parts, {} instances, {} triangles.",
        thousands(s.nodes.len() as u64),
        thousands(st.parts as u64),
        thousands(s.instances.len() as u64),
        thousands(m.triangles)
    );
    if let Some((lo, hi)) = s.bounds {
        let (lo, hi) = (Vec3::from(lo), Vec3::from(hi));
        let d = hi - lo;
        let _ = writeln!(
            out,
            "Size {} × {} × {} mm: {} (millimetres, Z up).",
            num(d.x),
            num(d.y),
            num(d.z),
            bounds((lo, hi))
        );
    }
    let hidden: Vec<String> = (0..s.nodes.len())
        .filter(|&n| s.nodes[n].hidden)
        .map(|n| format!("{} (#{n})", node_name(s, n as u32)))
        .collect();
    if !hidden.is_empty() {
        let _ = writeln!(out, "Hidden in the file: {}.", list_some(&hidden, 10));
    }
    if !st.warnings.is_empty() {
        let _ = writeln!(out, "Warnings ({}):", st.warnings.len());
        for w in st.warnings.iter().take(10) {
            let _ = writeln!(out, "  - {w}");
        }
        if st.warnings.len() > 10 {
            let _ = writeln!(out, "  - and {} more", st.warnings.len() - 10);
        }
    }
}

/// One node's line: id, name, instance count, bounds.
fn node_line(m: &Model, n: u32, indent: usize, out: &mut String) {
    let node = &m.scene.nodes[n as usize];
    let _ = write!(out, "{:indent$}#{n} {}", "", node_name(&m.scene, n), indent = indent * 2);
    let c = m.node_count[n as usize];
    if c != 1 {
        let _ = write!(out, " ×{c}");
    }
    match m.node_bounds[n as usize] {
        Some(b) => {
            let _ = write!(out, "  {}", bounds(b));
        }
        None => out.push_str("  (empty)"),
    }
    if node.hidden {
        out.push_str("  [hidden]");
    }
}

fn list_tree(m: &Model, start: &[u32], depth: usize, limit: usize, out: &mut String) {
    let _ = writeln!(
        out,
        "\nTree: #id name, ×instances when not 1, bounds in mm:"
    );
    let mut listed = 0usize;
    let mut skipped = 0usize;
    let mut stack: Vec<(u32, usize)> = start.iter().rev().map(|&n| (n, 0)).collect();
    while let Some((n, d)) = stack.pop() {
        if listed >= limit {
            skipped += 1 + subtree_size(&m.scene, n, d, depth);
            continue;
        }
        node_line(m, n, d, out);
        listed += 1;
        let kids = &m.scene.nodes[n as usize].children;
        if d < depth {
            stack.extend(kids.iter().rev().map(|&c| (c, d + 1)));
        } else if !kids.is_empty() {
            let below = subtree_size(&m.scene, n, 0, usize::MAX) - 1;
            let _ = write!(out, "  (+{} below)", thousands(below as u64));
        }
        out.push('\n');
    }
    if skipped > 0 {
        let _ = writeln!(
            out,
            "… {} more within depth {depth} not listed (limit {limit}): list a branch with node, or search with filter.",
            thousands(skipped as u64)
        );
    }
}

/// Nodes in the subtree of `n` that a listing to `depth` would show, `n`
/// being at level `d`.
fn subtree_size(scene: &Scene, n: u32, d: usize, depth: usize) -> usize {
    let mut count = 0;
    let mut stack = vec![(n, d)];
    while let Some((x, dx)) = stack.pop() {
        count += 1;
        if dx < depth {
            stack.extend(scene.nodes[x as usize].children.iter().map(|&c| (c, dx + 1)));
        }
    }
    count
}

fn list_matches(m: &Model, filter: &str, limit: usize, out: &mut String) {
    let pat = filter.trim().to_lowercase();
    let wild = pat.contains(['*', '?']);
    let hits: Vec<u32> = (0..m.scene.nodes.len() as u32)
        .filter(|&n| {
            let name = m.scene.nodes[n as usize].name.to_lowercase();
            if wild { glob(&pat, &name) } else { name.contains(&pat) }
        })
        .collect();
    let _ = writeln!(
        out,
        "\n{} node{} matching {filter:?}:",
        thousands(hits.len() as u64),
        if hits.len() == 1 { "" } else { "s" }
    );
    for &n in hits.iter().take(limit) {
        node_line(m, n, 0, out);
        let path = node_path(&m.scene, n);
        if !path.is_empty() {
            let _ = write!(out, "  in {path}");
        }
        out.push('\n');
    }
    if hits.len() > limit {
        let _ = writeln!(out, "… {} more (limit {limit}).", hits.len() - limit);
    }
}

fn node_name(scene: &Scene, n: u32) -> String {
    let name = scene.nodes[n as usize].name.trim();
    if name.is_empty() {
        "(unnamed)".into()
    } else {
        name.replace(['\n', '\r'], " ")
    }
}

/// Names of a node's ancestors, root first.
fn node_path(scene: &Scene, n: u32) -> String {
    let mut names = Vec::new();
    let mut p = scene.nodes[n as usize].parent;
    while let Some(x) = p {
        names.push(node_name(scene, x));
        p = scene.nodes[x as usize].parent;
    }
    names.reverse();
    names.join(" / ")
}

fn bounds((lo, hi): Bounds) -> String {
    format!(
        "x {}..{} y {}..{} z {}..{}",
        num(lo.x),
        num(hi.x),
        num(lo.y),
        num(hi.y),
        num(lo.z),
        num(hi.z)
    )
}

/// A length in mm, to 0.01 mm, without trailing zeros.
fn num(v: f32) -> String {
    let s = format!("{:.2}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// A unit direction as an axis name when it is one (+X, -Z), else rounded.
fn axis_name(d: Vec3) -> String {
    for (axis, name) in [(Vec3::X, "X"), (Vec3::Y, "Y"), (Vec3::Z, "Z")] {
        let c = d.dot(axis);
        if c.abs() > 0.999 {
            return format!("{}{name}", if c > 0.0 { "+" } else { "-" });
        }
    }
    format!("({:.2}, {:.2}, {:.2})", d.x, d.y, d.z)
}

fn thousands(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn file_size(bytes: usize) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    } else if b >= 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{bytes} bytes")
    }
}

fn list_some(items: &[String], n: usize) -> String {
    let mut s = items.iter().take(n).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > n {
        let _ = write!(s, ", and {} more", items.len() - n);
    }
    s
}

/// `~` and relative paths made absolute.
fn resolve_path(file: &str) -> PathBuf {
    let file = file.trim();
    let home = || {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
    };
    let p = match file.strip_prefix("~/").or_else(|| file.strip_prefix("~\\")) {
        Some(rest) => home().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(file)),
        None => PathBuf::from(file),
    };
    if p.is_relative() {
        std::env::current_dir()
            .map(|d| d.join(&p))
            .unwrap_or(p)
    } else {
        p
    }
}

/// The orientation triad as egui shapes over a `w`×`h` image.
fn triad(
    ctx: &egui::Context,
    w: u32,
    h: u32,
    cam: &Camera,
) -> (Vec<egui::ClippedPrimitive>, egui::TexturesDelta, f32) {
    // Scale with the image, as a high-DPI window would.
    let ppp = (w.min(h) as f32 / 768.0).max(1.0);
    let rect = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(w as f32 / ppp, h as f32 / ppp),
    );
    let mut raw = egui::RawInput {
        screen_rect: Some(rect),
        ..Default::default()
    };
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(ppp);
    let out = ctx.run_pass(raw, |ctx| {
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("stepper-mcp-triad"),
        ));
        crate::ui::triad(&painter, rect, cam);
    });
    let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
    (prims, out.textures_delta, out.pixels_per_point)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_list_is_valid_json_and_matches_the_code() {
        let text = list();
        assert!(!text.contains('\n'));
        let v = stepper_gltf::json::parse(&text).unwrap();
        assert_eq!(v.as_array().len(), 3);
        for t in v.as_array() {
            let name = t.get("name").as_str().unwrap();
            assert!(t.get("description").as_str().is_some_and(|d| d.len() > 40));
            let schema = t.get("inputSchema");
            assert_eq!(schema.get("type").as_str().unwrap(), "object");
            let Value::Obj(props) = schema.get("properties") else {
                panic!("{name}: no properties")
            };
            let listed: Vec<&str> = props.iter().map(|(k, _)| *k).collect();
            assert_eq!(listed, known_args(&name).unwrap(), "{name}");
            for r in schema.get("required").as_array() {
                assert!(listed.contains(&&*r.as_str().unwrap()), "{name}");
            }
        }
    }

    #[test]
    fn wildcards() {
        assert!(glob("j8*", "j8200"));
        assert!(glob("*screw*", "m3 screw 10"));
        assert!(glob("r?", "r1"));
        assert!(!glob("r?", "r10"));
        assert!(glob("*", ""));
        assert!(glob("a*b*c", "axxbyyc"));
        assert!(!glob("a*b*c", "axxbyy"));
        assert!(name_matches("r1", "r1"));
        assert!(!name_matches("r1", "r10"));
    }

    #[test]
    fn numbers() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(-0.001), "0");
        assert_eq!(num(12.345), "12.35");
        assert_eq!(num(-50.0), "-50");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(12), "12");
        assert_eq!(axis_name(Vec3::NEG_Y), "-Y");
        assert_eq!(axis_name(Vec3::new(0.6, 0.8, 0.0)), "(0.60, 0.80, 0.00)");
    }
}
