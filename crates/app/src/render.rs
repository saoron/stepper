//! GPU side: model upload (baked + instanced batches), pipelines, frame
//! rendering with MSAA, and single-pixel id/depth picking.

use crate::camera::Camera;
use crate::planes::{self, Plane};
use crate::section::{self, Section};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3};
use rayon::prelude::*;
use std::sync::{Arc, OnceLock};
use stepper_loader::Scene;
use stepper_loader::stepper_kernel::mesh::{Mesh, Solid};
use stepper_loader::stepper_kernel::studio::{Card, Coating};
use wgpu::util::DeviceExt;

pub const SAMPLES: u32 = 4;
pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Sums over the solids cut at each pixel (see the shaders).
const COUNT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

pub const FLAG_HIDDEN: u32 = 1;
pub const FLAG_SELECTED: u32 = 2;
pub const FLAG_HOVER: u32 = 4;
/// Leaves no ghost when hidden.
pub const FLAG_NO_GHOST: u32 = 8;

/// Lines count as hit within a square this many pixels wide.
const PICK_LINE_PX: f32 = 9.0;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 3],
    nrm: [i16; 4],
    color: u32,
    id: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LineVertex {
    pos: [f32; 3],
    /// RGBA8; alpha 0 marks a B-rep edge (edge colour, Edges toggle).
    color: u32,
    id: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct InstanceRaw {
    r0: [f32; 4],
    r1: [f32; 4],
    r2: [f32; 4],
    id: u32,
    /// Coated glass: one more than its place in `Globals::coats`. 0: an
    /// ordinary part.
    coat: u32,
}

impl InstanceRaw {
    fn new(m: &Mat4, id: u32, coat: u32) -> Self {
        let r = m.transpose();
        InstanceRaw {
            r0: r.x_axis.to_array(),
            r1: r.y_axis.to_array(),
            r2: r.z_axis.to_array(),
            id,
            coat,
        }
    }
}

/// Whether a part's name says it is germanium, as in "Ge window": an
/// infrared window or lens, drawn as coated glass. CAD files
/// carry only a flat colour for it. "GE" is left alone: that is a company.
fn names_germanium(name: &str) -> bool {
    name.split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "Ge" || w.eq_ignore_ascii_case("germanium"))
}

fn is_optic(scene: &Scene, instance: usize) -> bool {
    let i = &scene.instances[instance];
    if scene.coatings.get(i.mesh as usize).is_some_and(|c| c.is_some()) {
        return true;
    }
    let node = i.node as usize;
    scene.nodes.get(node).is_some_and(|n| names_germanium(&n.name))
}

/// Which meshes are drawn as GPU instances: those used more than once, and
/// coated optics, whose coating is per-instance data. The others are baked.
fn shared_meshes(scene: &Scene) -> Vec<bool> {
    let mut uses = vec![0u32; scene.meshes.len()];
    for (ii, i) in scene.instances.iter().enumerate() {
        uses[i.mesh as usize] += if is_optic(scene, ii) { 2 } else { 1 };
    }
    uses.iter().map(|n| *n > 1).collect()
}

const MAX_COATS: usize = 6;
const MAX_CARDS: usize = 16;

/// `Coating` for the shader: eight tints, then what passes through.
type CoatRaw = [[f32; 4]; 9];

fn coat_raw(c: &Coating) -> CoatRaw {
    let mut out = [[0.0; 4]; 9];
    for (o, c) in out.iter_mut().zip(c.tint.iter().chain([&c.through])) {
        o[..3].copy_from_slice(c);
    }
    out
}

/// What coated glass mirrors: the file's light cards, or a set of our own.
struct Studio {
    cards: Vec<Card>,
    coats: [CoatRaw; MAX_COATS],
    /// The cards stand as they do for a viewer whose right is this way. They
    /// turn about `pivot` with the viewer, as if the model were on a
    /// turntable: glass then catches the light from every side.
    right: Vec3,
    pivot: Vec3,
}

impl Studio {
    /// Also gives each instance's place in the coats, plus one.
    fn new(scene: &Scene) -> (Studio, Vec<u32>) {
        let mut coats: Vec<Coating> = Vec::new();
        let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
        let mut places = vec![0; scene.instances.len()];
        for (ii, place) in places.iter_mut().enumerate() {
            if !is_optic(scene, ii) {
                continue;
            }
            let mesh = scene.instances[ii].mesh as usize;
            let coat = scene.coatings.get(mesh).copied().flatten().unwrap_or_else(|| {
                let c = scene.meshes[mesh].colors.first().copied().unwrap_or(0).to_le_bytes();
                Coating::from_color([c[0], c[1], c[2]].map(|x| srgb_to_linear(x as f32 / 255.0)))
            });
            let at = coats.iter().position(|c| *c == coat).unwrap_or_else(|| {
                coats.push(coat);
                coats.len() - 1
            });
            *place = at.min(MAX_COATS - 1) as u32 + 1;
            if let Some((a, b)) = scene.instance_bounds.get(ii) {
                lo = lo.min(Vec3::from_array(*a));
                hi = hi.max(Vec3::from_array(*b));
            }
        }
        let mut raw = [[[0.0; 4]; 9]; MAX_COATS];
        for (r, c) in raw.iter_mut().zip(&coats) {
            *r = coat_raw(c);
        }
        let (pivot, radius) = if lo.x <= hi.x { ((lo + hi) * 0.5, (hi - lo).length() * 0.5) } else { (Vec3::ZERO, 1.0) };
        let (cards, right) = if scene.cards.is_empty() {
            (Self::cards(pivot, radius), Vec3::X)
        } else {
            let right = scene.camera.map(|c| Vec3::from_array(c.forward).cross(Vec3::from_array(c.up)));
            (scene.cards.clone(), right.unwrap_or(Vec3::new(1.0, 1.0, 0.0)))
        };
        (Studio { cards, coats: raw, right, pivot }, places)
    }

    /// Round softboxes for a viewer in front: all round at about the height
    /// of the model, with dark gaps, and overhead for glass that tilts up.
    fn cards(center: Vec3, radius: f32) -> Vec<Card> {
        // Degrees to the viewer's right and up; size.
        [
            (-52.0f32, 4.0f32, 0.85),
            (47.0, 4.0, 0.80),
            (-10.0, -16.0, 0.55),
            (-108.0, 8.0, 0.75),
            (102.0, 8.0, 0.75),
            (155.0, 72.0, 0.95),
            (-120.0, 42.0, 0.60),
            (150.0, 24.0, 0.60),
        ]
            .map(|(side, up, size)| {
                let (s, u) = (side.to_radians(), up.to_radians());
                let d = Vec3::new(s.sin() * u.cos(), -s.cos() * u.cos(), u.sin());
                let a = d.any_orthonormal_vector();
                let light = if up > 20.0 { [1.42, 1.98, 2.16] } else { [1.85; 3] };
                Card {
                    center: (center + d * radius * 2.6).to_array(),
                    u: (a * radius * size).to_array(),
                    v: (d.cross(a) * radius * size).to_array(),
                    round: true,
                    light,
                }
            })
            .to_vec()
    }

    /// The cards as `right` is the viewer's right, for the shader.
    fn cards_for(&self, right: Vec3) -> [[[f32; 4]; 4]; MAX_CARDS] {
        let (a, b) = (self.right, right);
        let turn = (a.x * b.y - a.y * b.x).atan2(a.x * b.x + a.y * b.y);
        let q = glam::Quat::from_rotation_z(if turn.is_finite() { turn } else { 0.0 });
        let mut out = [[[0.0; 4]; 4]; MAX_CARDS];
        for (o, c) in out.iter_mut().zip(&self.cards) {
            let at = self.pivot + q * (Vec3::from_array(c.center) - self.pivot);
            // Scaled so that a point's dot products with them are +-1 at the sides.
            let axis = |v: [f32; 3]| q * Vec3::from_array(v) / Vec3::from_array(v).length_squared().max(1e-12);
            let l = c.light;
            *o = [
                at.extend(if c.round { 1.0 } else { 2.0 }).to_array(),
                axis(c.u).extend(0.0).to_array(),
                axis(c.v).extend(0.0).to_array(),
                [l[0], l[1], l[2], 0.0],
            ];
        }
        out
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    cam_pos: [f32; 4],
    cam_fwd: [f32; 4],
    cam_up: [f32; 4],
    light_dir: [f32; 4],
    params: [f32; 4],
    sel_color: [f32; 4],
    bg_top: [f32; 4],
    bg_bottom: [f32; 4],
    /// x: explode amount (scales the per-object offsets).
    explode: [f32; 4],
    cut: [[f32; 4]; 3],
    lens: [f32; 4],
    /// Centre (w: 0 none, 1 round, 2 rectangular), sides, light.
    cards: [[[f32; 4]; 4]; MAX_CARDS],
    coats: [CoatRaw; MAX_COATS],
}

#[derive(Clone, Debug)]
struct Draw {
    first_index: u32,
    index_count: u32,
    base_vertex: i32,
    first_instance: u32,
    instance_count: u32,
}

#[derive(Clone, Debug)]
struct LineDraw {
    first_vertex: u32,
    vertex_count: u32,
    first_instance: u32,
    instance_count: u32,
}

/// Everything needed to draw one loaded scene. Built off the main thread.
pub struct GpuModel {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    lbuf: Option<wgpu::Buffer>,
    inst: wgpu::Buffer,
    studio: Studio,
    /// Per vertex, for cut faces (see `Caps`); filled in after loading.
    caps: Arc<OnceLock<wgpu::Buffer>>,
    opaque: Vec<Draw>,
    transparent: Vec<Draw>,
    lines: Vec<LineDraw>,
    /// Drawing linework: always drawn, and pickable.
    wires: Vec<LineDraw>,
    /// Number of object ids (instances + 1, id 0 = none).
    pub id_count: u32,
    pub triangles: u64,
    pub upload_ms: f64,
    pub gpu_bytes: u64,
}

impl GpuModel {
    pub fn build(device: &wgpu::Device, scene: &Scene) -> GpuModel {
        let t0 = std::time::Instant::now();
        let shared = shared_meshes(scene);
        let (studio, coats) = Studio::new(scene);
        let mut verts: Vec<Vertex> = Vec::new();
        let mut opaque_idx: Vec<u32> = Vec::new();
        let mut trans_idx: Vec<u32> = Vec::new();
        let mut lines: Vec<LineVertex> = Vec::new();
        let mut wires: Vec<LineVertex> = Vec::new();
        let mut instances: Vec<InstanceRaw> = vec![InstanceRaw::new(&Mat4::IDENTITY, 0, 0)];
        let mut opaque = Vec::new();
        let mut transparent = Vec::new();
        let mut line_draws = Vec::new();
        let mut wire_draws = Vec::new();

        let q = |x: f32| (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        let pack_n = |n: [f32; 3]| -> [i16; 4] { [q(n[0]), q(n[1]), q(n[2]), 0] };
        // Flat fills: zero normal, draw order in w (the shader biases depth by it).
        let order = |m: &stepper_loader::stepper_kernel::Mesh, i: usize| -> Option<i16> {
            let o = *m.flat_order.get(i)?;
            (o >= 0.0).then(|| q(o))
        };
        fn wire_verts<'a>(
            m: &'a stepper_loader::stepper_kernel::Mesh,
            xf: Option<&'a Mat4>,
            id: u32,
        ) -> impl Iterator<Item = LineVertex> + 'a {
            m.wires
                .iter()
                .zip(&m.wire_colors)
                .map(move |(p, c)| LineVertex {
                    pos: match xf {
                        Some(xf) => xf.transform_point3(Vec3::from_array(*p)).to_array(),
                        None => *p,
                    },
                    color: *c | 0xff00_0000,
                    id,
                })
        }
        let split = |m: &stepper_loader::stepper_kernel::Mesh,
                     base: u32,
                     o: &mut Vec<u32>,
                     t: &mut Vec<u32>| {
            for tri in m.indices.chunks_exact(3) {
                let a = m
                    .colors
                    .get(tri[0] as usize)
                    .map(|c| c >> 24)
                    .unwrap_or(255);
                let dst = if a < 250 { &mut *t } else { &mut *o };
                dst.extend(tri.iter().map(|i| i + base));
            }
        };

        // 1. Baked batch: meshes not shared, transformed to world space.
        let (bo0, bt0) = (opaque_idx.len() as u32, trans_idx.len() as u32);
        let bl0 = lines.len() as u32;
        let bw0 = wires.len() as u32;
        for (ii, inst) in scene.instances.iter().enumerate() {
            if shared[inst.mesh as usize] {
                continue;
            }
            let m = &scene.meshes[inst.mesh as usize];
            let id = ii as u32 + 1;
            let xf = inst.transform;
            let nm = glam::Mat3::from_mat4(xf);
            let base = verts.len() as u32;
            verts.extend(
                m.positions
                    .iter()
                    .zip(&m.normals)
                    .zip(&m.colors)
                    .enumerate()
                    .map(|(i, ((p, n), c))| Vertex {
                        pos: xf.transform_point3(Vec3::from_array(*p)).to_array(),
                        nrm: match order(m, i) {
                            Some(o) => [0, 0, 0, o],
                            None => pack_n(
                                (nm * Vec3::from_array(*n)).normalize_or_zero().to_array(),
                            ),
                        },
                        color: *c,
                        id,
                    }),
            );
            split(m, base, &mut opaque_idx, &mut trans_idx);
            lines.extend(m.lines.iter().map(|p| LineVertex {
                pos: xf.transform_point3(Vec3::from_array(*p)).to_array(),
                color: 0,
                id,
            }));
            wires.extend(wire_verts(m, Some(&xf), id));
        }
        let push_draw = |list: &mut Vec<Draw>, first: u32, end: u32, inst0: u32, n: u32| {
            if end > first {
                list.push(Draw {
                    first_index: first,
                    index_count: end - first,
                    base_vertex: 0,
                    first_instance: inst0,
                    instance_count: n,
                });
            }
        };
        push_draw(&mut opaque, bo0, opaque_idx.len() as u32, 0, 1);
        push_draw(&mut transparent, bt0, trans_idx.len() as u32, 0, 1);
        if lines.len() as u32 > bl0 {
            line_draws.push(LineDraw {
                first_vertex: bl0,
                vertex_count: lines.len() as u32 - bl0,
                first_instance: 0,
                instance_count: 1,
            });
        }
        if wires.len() as u32 > bw0 {
            wire_draws.push(LineDraw {
                first_vertex: bw0,
                vertex_count: wires.len() as u32 - bw0,
                first_instance: 0,
                instance_count: 1,
            });
        }

        // 2. Instanced meshes: stored once in local space.
        let mut by_mesh: Vec<Vec<usize>> = vec![Vec::new(); scene.meshes.len()];
        for (ii, inst) in scene.instances.iter().enumerate() {
            if shared[inst.mesh as usize] {
                by_mesh[inst.mesh as usize].push(ii);
            }
        }
        for (mi, insts) in by_mesh.iter().enumerate() {
            if insts.is_empty() {
                continue;
            }
            let m = &scene.meshes[mi];
            let inst0 = instances.len() as u32;
            for &ii in insts {
                instances.push(InstanceRaw::new(
                    &scene.instances[ii].transform,
                    ii as u32 + 1,
                    coats[ii],
                ));
            }
            let n = insts.len() as u32;
            let base = verts.len() as u32;
            verts.extend(
                m.positions
                    .iter()
                    .zip(&m.normals)
                    .zip(&m.colors)
                    .enumerate()
                    .map(|(i, ((p, n), c))| Vertex {
                        pos: *p,
                        nrm: match order(m, i) {
                            Some(o) => [0, 0, 0, o],
                            None => pack_n(*n),
                        },
                        color: *c,
                        id: 0,
                    }),
            );
            let (o0, t0) = (opaque_idx.len() as u32, trans_idx.len() as u32);
            if insts.iter().all(|&ii| coats[ii] != 0) {
                // Coated glass: parts behind it show through.
                trans_idx.extend(m.indices.iter().map(|i| i + base));
            } else {
                split(m, base, &mut opaque_idx, &mut trans_idx);
            }
            push_draw(&mut opaque, o0, opaque_idx.len() as u32, inst0, n);
            push_draw(&mut transparent, t0, trans_idx.len() as u32, inst0, n);
            if !m.lines.is_empty() {
                let l0 = lines.len() as u32;
                lines.extend(m.lines.iter().map(|p| LineVertex {
                    pos: *p,
                    color: 0,
                    id: 0,
                }));
                line_draws.push(LineDraw {
                    first_vertex: l0,
                    vertex_count: m.lines.len() as u32,
                    first_instance: inst0,
                    instance_count: n,
                });
            }
            if !m.wires.is_empty() {
                let w0 = wires.len() as u32;
                wires.extend(wire_verts(m, None, 0));
                wire_draws.push(LineDraw {
                    first_vertex: w0,
                    vertex_count: m.wires.len() as u32,
                    first_instance: inst0,
                    instance_count: n,
                });
            }
        }
        // Wires follow the edges in one line buffer.
        let off = lines.len() as u32;
        for d in &mut wire_draws {
            d.first_vertex += off;
        }
        lines.extend_from_slice(&wires);

        // Transparent indices follow the opaque ones in one buffer.
        let off = opaque_idx.len() as u32;
        for d in &mut transparent {
            d.first_index += off;
        }
        let triangles = scene
            .instances
            .iter()
            .map(|i| scene.meshes[i.mesh as usize].triangle_count() as u64)
            .sum();
        opaque_idx.extend_from_slice(&trans_idx);
        if verts.is_empty() {
            verts.push(Vertex::zeroed());
        }
        if opaque_idx.is_empty() {
            opaque_idx.extend_from_slice(&[0, 0, 0]);
        }
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vertices"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("indices"),
            contents: bytemuck::cast_slice(&opaque_idx),
            usage: wgpu::BufferUsages::INDEX,
        });
        let lbuf = (!lines.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("lines"),
                contents: bytemuck::cast_slice(&lines),
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
        let inst = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("instances"),
            contents: bytemuck::cast_slice(&instances),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let gpu_bytes = (verts.len() * size_of::<Vertex>()
            + opaque_idx.len() * 4
            + lines.len() * size_of::<LineVertex>()
            + instances.len() * size_of::<InstanceRaw>()) as u64;
        GpuModel {
            vbuf,
            ibuf,
            lbuf,
            inst,
            studio,
            caps: Default::default(),
            opaque,
            transparent,
            lines: line_draws,
            wires: wire_draws,
            id_count: scene.instances.len() as u32 + 1,
            triangles,
            upload_ms: t0.elapsed().as_secs_f64() * 1000.0,
            gpu_bytes,
        }
    }

    pub fn draw_calls(&self) -> usize {
        self.opaque.len() + self.transparent.len() + self.lines.len() + self.wires.len()
    }
}

/// Works out what fills the cut faces of a section view: which vertices bound
/// solids, and in what colour. That takes too long to hold up a file being
/// opened, so it runs afterwards, on the CPU meshes the GPU no longer needs.
pub struct Caps {
    meshes: Vec<Mesh>,
    /// Per instance: its mesh, and whether it is mirrored.
    instances: Vec<(u32, bool)>,
    /// Per mesh, as `GpuModel::build` had it.
    shared: Vec<bool>,
    device: wgpu::Device,
    out: Arc<OnceLock<wgpu::Buffer>>,
}

impl Caps {
    /// Takes the meshes out of `scene`, which `model` was built from.
    pub fn new(device: &wgpu::Device, scene: &mut Scene, model: &GpuModel) -> Caps {
        Caps {
            shared: shared_meshes(scene),
            meshes: std::mem::take(&mut scene.meshes),
            instances: scene
                .instances
                .iter()
                .map(|i| (i.mesh, i.transform.determinant() < 0.0))
                .collect(),
            device: device.clone(),
            out: model.caps.clone(),
        }
    }

    pub fn build(self) {
        let solids: Vec<Vec<Solid>> = self.meshes.par_iter().map(|m| m.solids()).collect();
        // Colour, and in alpha the winding: 0 open, 1 inward, 2 outward.
        let pack = |s: &Solid, turned: bool| {
            let sign = if turned { -s.sign } else { s.sign };
            s.color & 0xff_ffff | [1, 0, 2][(sign + 1) as usize] << 24
        };
        // In the order `GpuModel::build` lays vertices out: unshared meshes,
        // by instance (in world space, where a mirrored one winds the other
        // way), then the shared ones.
        let mut v: Vec<u32> = Vec::new();
        for &(m, mirrored) in self.instances.iter().filter(|i| !self.shared[i.0 as usize]) {
            v.extend(solids[m as usize].iter().map(|s| pack(s, mirrored)));
        }
        for (s, _) in solids.iter().zip(&self.shared).filter(|(_, s)| **s) {
            v.extend(s.iter().map(|s| pack(s, false)));
        }
        if v.is_empty() {
            v.push(0);
        }
        let _ = self.out.set(self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("caps"),
            contents: bytemuck::cast_slice(&v),
            usage: wgpu::BufferUsages::VERTEX,
        }));
    }
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// The window's swapchain; none when rendering offscreen only (MCP).
    pub surface: Option<wgpu::Surface<'static>>,
    /// Size and colour format of what is drawn (the swapchain's, or the
    /// offscreen image's).
    pub config: wgpu::SurfaceConfiguration,
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
}

impl Gpu {
    pub fn new(window: Arc<winit::window::Window>) -> Gpu {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::METAL | wgpu::Backends::VULKAN | wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance
            .create_surface(window.clone())
            .expect("create surface");
        let (adapter, device, queue) =
            Self::device(&instance, Some(&surface)).unwrap_or_else(|e| panic!("{e}"));
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: if std::env::var_os("STEPPER_CAPTURE").is_some()
                && caps.usages.contains(wgpu::TextureUsages::COPY_SRC)
            {
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
            } else {
                wgpu::TextureUsages::RENDER_ATTACHMENT
            },
            format,
            color_space: Default::default(),
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: if std::env::var_os("STEPPER_BENCH").is_some() {
                wgpu::PresentMode::AutoNoVsync
            } else {
                wgpu::PresentMode::Fifo
            },
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(&device, &config);
        let (msaa, depth) = Self::targets(&device, &config);
        Gpu {
            device,
            queue,
            surface: Some(surface),
            config,
            msaa,
            depth,
        }
    }

    /// A device without a window, for rendering images offscreen.
    pub fn headless(width: u32, height: u32) -> Result<Gpu, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::METAL | wgpu::Backends::VULKAN | wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let (_, device, queue) = Self::device(&instance, None)?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            color_space: Default::default(),
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
        };
        let (msaa, depth) = Self::targets(&device, &config);
        Ok(Gpu {
            device,
            queue,
            surface: None,
            config,
            msaa,
            depth,
        })
    }

    fn device(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), String> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("no GPU adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("stepper"),
            required_limits: wgpu::Limits {
                max_buffer_size: adapter.limits().max_buffer_size,
                ..wgpu::Limits::default()
            },
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        }))
        .map_err(|e| format!("no GPU device: {e}"))?;
        Ok((adapter, device, queue))
    }

    fn targets(
        device: &wgpu::Device,
        config: &wgpu::SurfaceConfiguration,
    ) -> (wgpu::TextureView, wgpu::TextureView) {
        let size = wgpu::Extent3d {
            width: config.width,
            height: config.height,
            depth_or_array_layers: 1,
        };
        let mk = |format, label| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size,
                    mip_level_count: 1,
                    sample_count: SAMPLES,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        (mk(config.format, "msaa"), mk(DEPTH, "depth"))
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 || (w == self.config.width && h == self.config.height) {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        if let Some(s) = &self.surface {
            s.configure(&self.device, &self.config);
        }
        let (m, d) = Self::targets(&self.device, &self.config);
        self.msaa = m;
        self.depth = d;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub edges: bool,
    /// Draw hidden objects as faint see-through ghosts.
    pub ghosts: bool,
    pub background_top: [f32; 3],
    pub background_bottom: [f32; 3],
    /// Explode amount, 0..1: scales the offsets given to `set_offsets`.
    pub explode: f32,
    pub section: Section,
    /// The section view's planes to show, by axis (window only).
    pub planes: [Option<Plane>; 3],
}

impl Default for Style {
    fn default() -> Self {
        Style {
            edges: true,
            ghosts: true,
            background_top: crate::brand::VIEW_TOP,
            background_bottom: crate::brand::VIEW_BOTTOM,
            explode: 0.0,
            section: Section::default(),
            planes: [None; 3],
        }
    }
}

pub struct Renderer {
    globals: wgpu::Buffer,
    pick_globals: wgpu::Buffer,
    flags: wgpu::Buffer,
    flags_cap: u64,
    offsets: wgpu::Buffer,
    offsets_cap: u64,
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    /// The section view's pipelines, made when it is first used.
    cut: Option<CutPipelines>,
    bgl: wgpu::BindGroupLayout,
    bind: wgpu::BindGroup,
    pick_bind: wgpu::BindGroup,
    mesh: wgpu::RenderPipeline,
    mesh_transparent: wgpu::RenderPipeline,
    line: wgpu::RenderPipeline,
    ghost: wgpu::RenderPipeline,
    ghost_line: wgpu::RenderPipeline,
    /// Some object is hidden: the ghost pass has something to draw.
    any_hidden: bool,
    bg: wgpu::RenderPipeline,
    plane: wgpu::RenderPipeline,
    plane_buf: wgpu::Buffer,
    plane_vertices: u32,
    pick: wgpu::RenderPipeline,
    pick_line: wgpu::RenderPipeline,
    pick_color: wgpu::Texture,
    pick_depth: wgpu::Texture,
    pick_read: wgpu::Buffer,
    pub model: Option<GpuModel>,
    pub egui: egui_wgpu::Renderer,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Vertex buffers: mesh vertices, line vertices, and instances.
fn vertex_layouts() -> [wgpu::VertexBufferLayout<'static>; 3] {
    const MESH: [wgpu::VertexAttribute; 4] =
        wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm16x4, 2 => Unorm8x4, 3 => Uint32];
    const LINE: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0 => Float32x3, 2 => Unorm8x4, 3 => Uint32];
    // Location 8 is the cut faces' (see `CutPipelines`).
    const INST: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
        4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Uint32, 9 => Uint32
    ];
    [
        wgpu::VertexBufferLayout {
            array_stride: size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &MESH,
        },
        wgpu::VertexBufferLayout {
            array_stride: size_of::<LineVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &LINE,
        },
        wgpu::VertexBufferLayout {
            array_stride: size_of::<InstanceRaw>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &INST,
        },
    ]
}

fn depth(write: bool, cmp: wgpu::CompareFunction) -> Option<wgpu::DepthStencilState> {
    Some(wgpu::DepthStencilState {
        format: DEPTH,
        depth_write_enabled: Some(write),
        depth_compare: Some(cmp),
        stencil: Default::default(),
        bias: Default::default(),
    })
}

#[allow(clippy::too_many_arguments)]
fn make_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    label: &str,
    vs: &str,
    fs: &str,
    buffers: &[Option<wgpu::VertexBufferLayout>],
    topology: wgpu::PrimitiveTopology,
    depth_stencil: Option<wgpu::DepthStencilState>,
    targets: &[Option<wgpu::ColorTargetState>],
    multisample: wgpu::MultisampleState,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vs),
            compilation_options: Default::default(),
            buffers,
        },
        primitive: wgpu::PrimitiveState {
            topology,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil,
        multisample,
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fs),
            compilation_options: Default::default(),
            targets,
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// What the section view draws with: the usual passes with the removed side
/// dropped, the pass that counts the solids cut at each pixel, and the caps.
struct CutPipelines {
    mesh: wgpu::RenderPipeline,
    mesh_transparent: wgpu::RenderPipeline,
    line: wgpu::RenderPipeline,
    ghost: wgpu::RenderPipeline,
    ghost_line: wgpu::RenderPipeline,
    pick: wgpu::RenderPipeline,
    pick_line: wgpu::RenderPipeline,
    count: wgpu::RenderPipeline,
    cap: wgpu::RenderPipeline,
    counts_bgl: wgpu::BindGroupLayout,
    /// The window-sized counts, and the 1x1 ones for picking.
    counts: Option<Counts>,
    pick_counts: Counts,
}

struct Counts {
    size: (u32, u32),
    color: wgpu::Texture,
    id: wgpu::Texture,
    bind: wgpu::BindGroup,
}

impl Counts {
    fn new(device: &wgpu::Device, bgl: &wgpu::BindGroupLayout, size: (u32, u32)) -> Counts {
        let tex = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: COUNT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let (color, id) = (tex("cut colour"), tex("cut id"));
        let view = |t: &wgpu::Texture| t.create_view(&Default::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cut counts"),
            layout: bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view(&color)),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view(&id)),
                },
            ],
        });
        Counts { size, color, id, bind }
    }
}

impl CutPipelines {
    fn new(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        layout: &wgpu::PipelineLayout,
        bgl: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
    ) -> CutPipelines {
        use wgpu::CompareFunction::{Greater, GreaterEqual};
        let [mesh_v, line_v, inst_v] = vertex_layouts();
        const CAP: [wgpu::VertexAttribute; 1] = wgpu::vertex_attr_array![8 => Uint32];
        let caps = wgpu::VertexBufferLayout {
            array_stride: 4,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &CAP,
        };
        let counted = [Some(mesh_v.clone()), Some(inst_v.clone()), Some(caps)];
        let (meshes, lines) = ([Some(mesh_v), Some(inst_v.clone())], [Some(line_v), Some(inst_v)]);
        let ms = wgpu::MultisampleState {
            count: SAMPLES,
            ..Default::default()
        };
        let target = |format, blend| {
            Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        let opaque = [target(format, None)];
        let blend = [target(format, Some(wgpu::BlendState::ALPHA_BLENDING))];
        let ids = [target(wgpu::TextureFormat::R32Uint, None)];
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let sum = target(COUNT, Some(wgpu::BlendState { color: add, alpha: add }));
        let sums = [sum.clone(), sum];
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let counts_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cut counts"),
            entries: &[texture(0), texture(1)],
        });
        let cap_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("cap"),
            bind_group_layouts: &[Some(bgl), Some(&counts_bgl)],
            immediate_size: 0,
        });
        let tri = wgpu::PrimitiveTopology::TriangleList;
        let list = wgpu::PrimitiveTopology::LineList;
        let make = |label: &str, vs: &str, fs: &str, buffers: &[_], topology, depth, targets: &[_], ms| {
            make_pipeline(device, shader, layout, label, vs, fs, buffers, topology, depth, targets, ms)
        };
        let one = wgpu::MultisampleState::default();
        CutPipelines {
            mesh: make("cut mesh", "vs_mesh", "fs_mesh_cut", &meshes, tri, depth(true, Greater), &opaque, ms),
            mesh_transparent: make("cut mesh-transparent", "vs_mesh", "fs_mesh_cut", &meshes, tri, depth(false, Greater), &blend, ms),
            line: make("cut lines", "vs_line", "fs_line_cut", &lines, list, depth(false, GreaterEqual), &opaque, ms),
            ghost: make("cut ghost", "vs_ghost", "fs_ghost_cut", &meshes, tri, depth(false, Greater), &blend, ms),
            ghost_line: make("cut ghost-lines", "vs_ghost_line", "fs_ghost_line_cut", &lines, list, depth(false, GreaterEqual), &blend, ms),
            pick: make("cut pick", "vs_pick", "fs_pick_cut", &meshes, tri, depth(true, Greater), &ids, one),
            pick_line: make("cut pick-lines", "vs_pick_line", "fs_pick_cut", &lines, list, depth(true, Greater), &ids, one),
            count: make("cut count", "vs_count", "fs_count", &counted, tri, None, &sums, one),
            cap: make_pipeline(device, shader, &cap_layout, "cap", "vs_bg", "fs_cap", &[], tri, depth(true, Greater), &blend, ms),
            pick_counts: Counts::new(device, &counts_bgl, (1, 1)),
            counts: None,
            counts_bgl,
        }
    }
}

/// A half float's value (the sums picking reads back).
fn half(b: [u8; 2]) -> f32 {
    let h = u16::from_le_bytes(b);
    let (e, m) = ((h >> 10 & 31) as i32, (h & 1023) as f32);
    let v = match e {
        0 => m * 2f32.powi(-24),
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    };
    if h >> 15 == 1 { -v } else { v }
}

/// Bytes between the two pixels of a pick readback.
const READ_ROW: u64 = 256;

impl Renderer {
    pub fn new(gpu: &Gpu) -> Renderer {
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("stepper"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders.wgsl").into()),
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let pick_globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pick globals"),
            size: size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let flags_cap = 1024u64;
        let flags = Self::storage_buffer(device, "flags", flags_cap * 4);
        let offsets_cap = 1024u64;
        let offsets = Self::storage_buffer(device, "offsets", offsets_cap * 16);
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let (bind, pick_bind) =
            Self::bind_groups(device, &bgl, &globals, &pick_globals, &flags, &offsets);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });

        let [mesh_layout, line_layout, inst_layout] = vertex_layouts();
        let ms = wgpu::MultisampleState {
            count: SAMPLES,
            ..Default::default()
        };
        let color = |blend: Option<wgpu::BlendState>| {
            [Some(wgpu::ColorTargetState {
                format: gpu.config.format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })]
        };
        let opaque_targets = color(None);
        let blend_targets = color(Some(wgpu::BlendState::ALPHA_BLENDING));

        let pipeline = |label: &str,
                        vs: &str,
                        fs: &str,
                        buffers: &[Option<wgpu::VertexBufferLayout>],
                        topology,
                        depth_stencil,
                        targets: &[Option<wgpu::ColorTargetState>],
                        multisample| {
            make_pipeline(
                device, &shader, &layout, label, vs, fs, buffers, topology, depth_stencil, targets,
                multisample,
            )
        };
        let tri = wgpu::PrimitiveTopology::TriangleList;
        let mesh = pipeline(
            "mesh",
            "vs_mesh",
            "fs_mesh",
            &[Some(mesh_layout.clone()), Some(inst_layout.clone())],
            tri,
            depth(true, wgpu::CompareFunction::Greater),
            &opaque_targets,
            ms,
        );
        let mesh_transparent = pipeline(
            "mesh-transparent",
            "vs_mesh",
            "fs_mesh",
            &[Some(mesh_layout.clone()), Some(inst_layout.clone())],
            tri,
            depth(false, wgpu::CompareFunction::Greater),
            &blend_targets,
            ms,
        );
        let line = pipeline(
            "lines",
            "vs_line",
            "fs_line",
            &[Some(line_layout.clone()), Some(inst_layout.clone())],
            wgpu::PrimitiveTopology::LineList,
            depth(false, wgpu::CompareFunction::GreaterEqual),
            &opaque_targets,
            ms,
        );
        // Ghosts blend over everything visible and never write depth, so
        // visible parts still hide them and they never hide each other.
        let ghost = pipeline(
            "ghost",
            "vs_ghost",
            "fs_ghost",
            &[Some(mesh_layout.clone()), Some(inst_layout.clone())],
            tri,
            depth(false, wgpu::CompareFunction::Greater),
            &blend_targets,
            ms,
        );
        let ghost_line = pipeline(
            "ghost-lines",
            "vs_ghost_line",
            "fs_ghost_line",
            &[Some(line_layout.clone()), Some(inst_layout.clone())],
            wgpu::PrimitiveTopology::LineList,
            depth(false, wgpu::CompareFunction::GreaterEqual),
            &blend_targets,
            ms,
        );
        let bg = pipeline(
            "background",
            "vs_bg",
            "fs_bg",
            &[],
            tri,
            depth(false, wgpu::CompareFunction::Always),
            &opaque_targets,
            ms,
        );
        let pick_targets = [Some(wgpu::ColorTargetState {
            format: wgpu::TextureFormat::R32Uint,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })];
        let pick = pipeline(
            "pick",
            "vs_pick",
            "fs_pick",
            &[Some(mesh_layout), Some(inst_layout.clone())],
            tri,
            depth(true, wgpu::CompareFunction::Greater),
            &pick_targets,
            Default::default(),
        );
        let pick_line = pipeline(
            "pick-lines",
            "vs_pick_line",
            "fs_pick",
            &[Some(line_layout), Some(inst_layout)],
            wgpu::PrimitiveTopology::LineList,
            depth(true, wgpu::CompareFunction::Greater),
            &pick_targets,
            Default::default(),
        );

        const PLANE: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
        let plane = pipeline(
            "planes",
            "vs_plane",
            "fs_plane",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<planes::Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &PLANE,
            })],
            tri,
            depth(false, wgpu::CompareFunction::GreaterEqual),
            &blend_targets,
            wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
        );
        let plane_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("planes"),
            size: (planes::MAX_VERTICES * size_of::<planes::Vertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let one = wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let pick_tex = |format, label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: one,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let pick_color = pick_tex(wgpu::TextureFormat::R32Uint, "pick id");
        let pick_depth = pick_tex(DEPTH, "pick depth");
        let pick_read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pick readback"),
            size: 2 * READ_ROW,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let egui = egui_wgpu::Renderer::new(
            device,
            gpu.config.format,
            egui_wgpu::RendererOptions {
                msaa_samples: SAMPLES,
                depth_stencil_format: Some(DEPTH),
                dithering: true,
                predictable_texture_filtering: false,
            },
        );
        Renderer {
            globals,
            pick_globals,
            flags,
            flags_cap,
            offsets,
            offsets_cap,
            shader,
            layout,
            plane,
            plane_buf,
            plane_vertices: 0,
            cut: None,
            bgl,
            bind,
            pick_bind,
            mesh,
            mesh_transparent,
            line,
            ghost,
            ghost_line,
            any_hidden: false,
            bg,
            pick,
            pick_line,
            pick_color,
            pick_depth,
            pick_read,
            model: None,
            egui,
        }
    }

    fn storage_buffer(device: &wgpu::Device, label: &str, bytes: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn bind_groups(
        device: &wgpu::Device,
        bgl: &wgpu::BindGroupLayout,
        g: &wgpu::Buffer,
        pg: &wgpu::Buffer,
        flags: &wgpu::Buffer,
        offsets: &wgpu::Buffer,
    ) -> (wgpu::BindGroup, wgpu::BindGroup) {
        let mk = |u: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: u.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: flags.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: offsets.as_entire_binding(),
                    },
                ],
            })
        };
        (mk(g), mk(pg))
    }

    fn rebind(&mut self, gpu: &Gpu) {
        let (b, p) = Self::bind_groups(
            &gpu.device,
            &self.bgl,
            &self.globals,
            &self.pick_globals,
            &self.flags,
            &self.offsets,
        );
        self.bind = b;
        self.pick_bind = p;
    }

    /// Upload per-object flags (hidden / selected / hover).
    pub fn set_flags(&mut self, gpu: &Gpu, flags: &[u32]) {
        self.any_hidden = flags.iter().any(|f| f & FLAG_HIDDEN != 0);
        let n = flags.len().max(1) as u64;
        if n > self.flags_cap {
            self.flags_cap = n.next_power_of_two();
            self.flags = Self::storage_buffer(&gpu.device, "flags", self.flags_cap * 4);
            self.rebind(gpu);
        }
        if !flags.is_empty() {
            gpu.queue
                .write_buffer(&self.flags, 0, bytemuck::cast_slice(flags));
        }
    }

    /// Upload per-object explode offsets (world units at `Style::explode` = 1).
    pub fn set_offsets(&mut self, gpu: &Gpu, offsets: &[[f32; 4]]) {
        let n = offsets.len().max(1) as u64;
        if n > self.offsets_cap {
            self.offsets_cap = n.next_power_of_two();
            self.offsets = Self::storage_buffer(&gpu.device, "offsets", self.offsets_cap * 16);
            self.rebind(gpu);
        }
        if !offsets.is_empty() {
            gpu.queue
                .write_buffer(&self.offsets, 0, bytemuck::cast_slice(offsets));
        }
    }

    fn globals_for(&self, cam: &Camera, vp: Mat4, style: &Style, viewport_h: f32) -> Globals {
        let fwd = cam.forward();
        let up = cam.up();
        let right = cam.right();
        // Headlight slightly above-left of the viewer.
        let light = (-fwd * 1.0 + up * 0.45 - right * 0.25).normalize();
        let lin = |c: [f32; 3]| {
            [
                srgb_to_linear(c[0]),
                srgb_to_linear(c[1]),
                srgb_to_linear(c[2]),
                1.0,
            ]
        };
        Globals {
            view_proj: vp.to_cols_array_2d(),
            cam_pos: cam.eye().extend(1.0).to_array(),
            cam_fwd: fwd.extend(0.0).to_array(),
            cam_up: up.extend(0.0).to_array(),
            light_dir: light.extend(0.0).to_array(),
            params: [
                if cam.ortho { 1.0 } else { 0.0 },
                if cam.ortho { 1.0 } else { 1.0005 },
                0.06,
                0.55,
            ],
            sel_color: lin(crate::brand::rgb(crate::brand::SKY)),
            bg_top: lin(style.background_top),
            bg_bottom: lin(style.background_bottom),
            explode: [style.explode, 0.0, 0.0, 0.0],
            cut: style.section.planes(cut_eps(cam)),
            lens: {
                let ty = (cam.fov_y * 0.5).tan();
                let half = if cam.ortho { ty * cam.dist } else { ty };
                let pixel = 2.0 * half / viewport_h.max(1.0);
                // Hatch lines about 16 pixels apart at the target, in steps
                // of two so they stay put on the part while zooming.
                let at_target = if cam.ortho { pixel } else { pixel * cam.dist };
                let spacing = (at_target * 22.0).max(1e-9).log2().round().exp2();
                [half * cam.aspect, half, spacing, pixel]
            },
            cards: self.model.as_ref().map_or([[[0.0; 4]; 4]; MAX_CARDS], |m| m.studio.cards_for(right)),
            coats: self.model.as_ref().map_or([[[0.0; 4]; 9]; MAX_COATS], |m| m.studio.coats),
        }
    }

    /// Get the section view ready (its pipelines, and targets of the size
    /// drawn), and count the solids cut at each pixel.
    fn count_pass(&mut self, enc: &mut wgpu::CommandEncoder, gpu: &Gpu, style: &Style) {
        if !style.section.active() || self.model.is_none() {
            return;
        }
        self.ready_cut(gpu);
        let cut = self.cut.as_mut().unwrap();
        let size = (gpu.config.width, gpu.config.height);
        if cut.counts.as_ref().is_none_or(|c| c.size != size) {
            cut.counts = Some(Counts::new(&gpu.device, &cut.counts_bgl, size));
        }
        self.draw_counts(enc, self.cut.as_ref().unwrap().counts.as_ref().unwrap(), &self.bind);
    }

    fn ready_cut(&mut self, gpu: &Gpu) {
        if self.cut.is_none() {
            self.cut = Some(CutPipelines::new(
                &gpu.device,
                &self.shader,
                &self.layout,
                &self.bgl,
                gpu.config.format,
            ));
        }
    }

    fn draw_counts(&self, enc: &mut wgpu::CommandEncoder, to: &Counts, bind: &wgpu::BindGroup) {
        let (Some(m), Some(cut)) = (&self.model, &self.cut) else { return };
        // Not worked out yet: clear only, and cuts show no faces for now.
        let caps = m.caps.get();
        let views = [&to.color, &to.id].map(|t| t.create_view(&Default::default()));
        let targets = [0, 1].map(|i| {
            Some(wgpu::RenderPassColorAttachment {
                view: &views[i],
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        });
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("cut count"),
            color_attachments: &targets,
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let Some(caps) = caps else { return };
        pass.set_vertex_buffer(2, caps.slice(..));
        pass.set_pipeline(&cut.count);
        pass.set_bind_group(0, bind, &[]);
        pass.set_vertex_buffer(0, m.vbuf.slice(..));
        pass.set_vertex_buffer(1, m.inst.slice(..));
        pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
        for d in m.opaque.iter().chain(&m.transparent) {
            pass.draw_indexed(
                d.first_index..d.first_index + d.index_count,
                d.base_vertex,
                d.first_instance..d.first_instance + d.instance_count,
            );
        }
    }

    fn draw_model(&self, pass: &mut wgpu::RenderPass<'_>, style: &Style) {
        let Some(m) = &self.model else { return };
        // Cut open, or the plain pipelines.
        let cut = self.cut.as_ref().filter(|_| style.section.active());
        let (mesh, mesh_transparent, line, ghost, ghost_line) = match cut {
            Some(c) => (&c.mesh, &c.mesh_transparent, &c.line, &c.ghost, &c.ghost_line),
            None => (&self.mesh, &self.mesh_transparent, &self.line, &self.ghost, &self.ghost_line),
        };
        pass.set_vertex_buffer(1, m.inst.slice(..));
        pass.set_pipeline(mesh);
        pass.set_vertex_buffer(0, m.vbuf.slice(..));
        pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
        for d in &m.opaque {
            pass.draw_indexed(
                d.first_index..d.first_index + d.index_count,
                d.base_vertex,
                d.first_instance..d.first_instance + d.instance_count,
            );
        }
        // Caps before the lines, which they hide like any face does.
        if let Some(c) = cut
            && let Some(counts) = &c.counts
        {
            pass.set_pipeline(&c.cap);
            pass.set_bind_group(1, &counts.bind, &[]);
            pass.draw(0..3, 0..1);
        }
        if let Some(lb) = &m.lbuf {
            pass.set_pipeline(line);
            pass.set_vertex_buffer(0, lb.slice(..));
            let edges = if style.edges { &m.lines[..] } else { &[] };
            for d in edges.iter().chain(&m.wires) {
                pass.draw(
                    d.first_vertex..d.first_vertex + d.vertex_count,
                    d.first_instance..d.first_instance + d.instance_count,
                );
            }
        }
        if !m.transparent.is_empty() {
            pass.set_pipeline(mesh_transparent);
            pass.set_vertex_buffer(0, m.vbuf.slice(..));
            for d in &m.transparent {
                pass.draw_indexed(
                    d.first_index..d.first_index + d.index_count,
                    d.base_vertex,
                    d.first_instance..d.first_instance + d.instance_count,
                );
            }
        }
        if self.plane_vertices > 0 {
            pass.set_pipeline(&self.plane);
            pass.set_vertex_buffer(0, self.plane_buf.slice(..));
            pass.draw(0..self.plane_vertices, 0..1);
        }
        if style.ghosts && self.any_hidden {
            pass.set_pipeline(ghost);
            pass.set_vertex_buffer(0, m.vbuf.slice(..));
            for d in m.opaque.iter().chain(&m.transparent) {
                pass.draw_indexed(
                    d.first_index..d.first_index + d.index_count,
                    d.base_vertex,
                    d.first_instance..d.first_instance + d.instance_count,
                );
            }
            if let Some(lb) = &m.lbuf {
                pass.set_pipeline(ghost_line);
                pass.set_vertex_buffer(0, lb.slice(..));
                let edges = if style.edges { &m.lines[..] } else { &[] };
                for d in edges.iter().chain(&m.wires) {
                    pass.draw(
                        d.first_vertex..d.first_vertex + d.vertex_count,
                        d.first_instance..d.first_instance + d.instance_count,
                    );
                }
            }
        }
    }

    /// Render one frame: background, model, edges, then the egui overlay.
    pub fn render(
        &mut self,
        gpu: &mut Gpu,
        cam: &Camera,
        style: &Style,
        egui_prims: &[egui::ClippedPrimitive],
        egui_delta: &mut egui::TexturesDelta,
        pixels_per_point: f32,
        capture: Option<&std::path::Path>,
    ) -> bool {
        // Texture updates must never be dropped (the font atlas arrives once),
        // so apply them even when no frame can be acquired.
        self.apply_textures(gpu, egui_delta);
        let free = std::mem::take(&mut egui_delta.free);
        let drawn = self.draw_frame(gpu, cam, style, egui_prims, pixels_per_point, capture);
        for id in &free {
            self.egui.free_texture(id);
        }
        drawn
    }

    /// Upload egui's texture changes, and mark them handled (egui checks,
    /// in debug builds, that none is dropped unseen).
    fn apply_textures(&mut self, gpu: &Gpu, delta: &mut egui::TexturesDelta) {
        for (id, deltas) in &delta.set {
            for d in deltas {
                self.egui.update_texture(&gpu.device, &gpu.queue, *id, d);
            }
        }
        delta.set.clear();
    }

    fn draw_frame(
        &mut self,
        gpu: &mut Gpu,
        cam: &Camera,
        style: &Style,
        egui_prims: &[egui::ClippedPrimitive],
        pixels_per_point: f32,
        capture: Option<&std::path::Path>,
    ) -> bool {
        let Some(surface) = &gpu.surface else {
            return false;
        };
        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f)
            | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                surface.configure(&gpu.device, &gpu.config);
                return false;
            }
            _ => return false,
        };
        let view = frame.texture.create_view(&Default::default());
        let g = self.globals_for(cam, cam.view_proj(), style, gpu.config.height as f32);
        gpu.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
        let v = planes::vertices(&style.planes, cam, g.lens[3]);
        gpu.queue.write_buffer(&self.plane_buf, 0, bytemuck::cast_slice(&v));
        self.plane_vertices = v.len() as u32;

        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [gpu.config.width, gpu.config.height],
            pixels_per_point,
        };
        let mut enc = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        let cmds = self
            .egui
            .update_buffers(&gpu.device, &gpu.queue, &mut enc, egui_prims, &screen);
        self.count_pass(&mut enc, gpu, style);
        {
            let mut pass = main_pass(&mut enc, gpu, &view).forget_lifetime();
            pass.set_bind_group(0, &self.bind, &[]);
            pass.set_pipeline(&self.bg);
            pass.draw(0..3, 0..1);
            self.draw_model(&mut pass, style);
            self.egui.render(&mut pass, egui_prims, &screen);
        }
        let readback = capture.map(|_| Readback::record(&mut enc, gpu, &frame.texture));
        gpu.queue
            .submit(cmds.into_iter().chain(std::iter::once(enc.finish())));
        if let (Some(rb), Some(path)) = (readback, capture)
            && let Some(rgba) = rb.finish(gpu)
        {
            let (w, h) = (gpu.config.width, gpu.config.height);
            if let Err(e) = std::fs::write(path, encode_png(w, h, &rgba)) {
                eprintln!("capture failed: {e}");
            }
        }
        gpu.queue.present(frame);
        true
    }

    /// Render one frame offscreen at the device's configured size and read
    /// it back as RGBA rows: background, model, edges, then `overlay` (egui
    /// shapes, e.g. the axis triad). For images made without a window.
    pub fn snapshot(
        &mut self,
        gpu: &Gpu,
        cam: &Camera,
        style: &Style,
        overlay: Option<(&[egui::ClippedPrimitive], &mut egui::TexturesDelta, f32)>,
    ) -> Option<Vec<u8>> {
        let (prims, mut delta, ppp) = match overlay {
            Some((p, d, ppp)) => (p, Some(d), ppp),
            None => (&[][..], None, 1.0),
        };
        if let Some(delta) = &mut delta {
            self.apply_textures(gpu, delta);
        }
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("snapshot"),
            size: wgpu::Extent3d {
                width: gpu.config.width,
                height: gpu.config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: gpu.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let g = self.globals_for(cam, cam.view_proj(), style, gpu.config.height as f32);
        gpu.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [gpu.config.width, gpu.config.height],
            pixels_per_point: ppp,
        };
        let cmds = self
            .egui
            .update_buffers(&gpu.device, &gpu.queue, &mut enc, prims, &screen);
        self.count_pass(&mut enc, gpu, style);
        {
            let mut pass = main_pass(&mut enc, gpu, &view).forget_lifetime();
            pass.set_bind_group(0, &self.bind, &[]);
            pass.set_pipeline(&self.bg);
            pass.draw(0..3, 0..1);
            self.draw_model(&mut pass, style);
            self.egui.render(&mut pass, prims, &screen);
        }
        let rb = Readback::record(&mut enc, gpu, &target);
        gpu.queue
            .submit(cmds.into_iter().chain(std::iter::once(enc.finish())));
        let rgba = rb.finish(gpu);
        if let Some(delta) = &mut delta {
            for id in &delta.free {
                self.egui.free_texture(id);
            }
            delta.clear();
        }
        rgba
    }

    /// GPU throughput test: render `n` frames offscreen (same size and MSAA,
    /// no swapchain, so no vsync) while orbiting. Returns the time until the
    /// GPU has finished all of them.
    pub fn bench_offscreen(
        &mut self,
        gpu: &Gpu,
        cam: &mut Camera,
        style: &Style,
        n: u32,
    ) -> std::time::Duration {
        let size = wgpu::Extent3d {
            width: gpu.config.width,
            height: gpu.config.height,
            depth_or_array_layers: 1,
        };
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("bench"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: gpu.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let t = std::time::Instant::now();
        for _ in 0..n {
            let pivot = cam.target;
            cam.orbit(Vec2::new(6.0, 1.5), gpu.config.height as f32, pivot);
            let g = self.globals_for(cam, cam.view_proj(), style, gpu.config.height as f32);
            gpu.queue
                .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            self.count_pass(&mut enc, gpu, style);
            {
                let mut pass = main_pass(&mut enc, gpu, &view);
                pass.set_bind_group(0, &self.bind, &[]);
                pass.set_pipeline(&self.bg);
                pass.draw(0..3, 0..1);
                self.draw_model(&mut pass, style);
            }
            gpu.queue.submit([enc.finish()]);
        }
        let _ = gpu.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(60)),
        });
        t.elapsed()
    }

    /// Object id and world position under a physical pixel, if any. Faces
    /// are hit exactly; drawing lines within a few pixels count too.
    pub fn pick(
        &mut self,
        gpu: &Gpu,
        cam: &Camera,
        style: &Style,
        px: Vec2,
        viewport: Vec2,
    ) -> Option<(u32, Vec3)> {
        let m = self.model.as_ref()?;
        let has_wires = !m.wires.is_empty();
        let ndc = Vec2::new(
            2.0 * (px.x + 0.5) / viewport.x - 1.0,
            1.0 - 2.0 * (px.y + 0.5) / viewport.y,
        );
        // Map a `span`-pixel square around the cursor onto the 1x1 target.
        let window = |span: f32| {
            Mat4::from_scale(Vec3::new(viewport.x / span, viewport.y / span, 1.0))
                * Mat4::from_translation(Vec3::new(-ndc.x, -ndc.y, 0.0))
                * cam.view_proj()
        };
        let cap = self.pick_cap(gpu, cam, style, window(1.0), ndc);
        let hit = self
            .pick_pass(gpu, cam, style, window(1.0), false)
            .or_else(|| {
                has_wires
                    .then(|| self.pick_pass(gpu, cam, style, window(PICK_LINE_PX), true))
                    .flatten()
            });
        let hit = hit.map(|(id, depth)| (id, cam.unproject(ndc, depth)));
        match (cap, hit) {
            // A cut face, unless something stands in front of it. Where
            // solids overlap its id is unclear: take what is just behind.
            (Some((id, p)), hit) => {
                let far = |q: Vec3| (q - p).dot(cam.forward()) > -cut_eps(cam);
                match hit {
                    Some(h) if !far(h.1) => Some(h),
                    _ => id.or(hit.map(|h| h.0)).map(|id| (id, p)),
                }
            }
            (None, hit) => hit,
        }
    }

    /// The cut face under a pixel: the point on it, and the part cut there
    /// (none if several overlap).
    fn pick_cap(
        &mut self,
        gpu: &Gpu,
        cam: &Camera,
        style: &Style,
        vp: Mat4,
        ndc: Vec2,
    ) -> Option<(Option<u32>, Vec3)> {
        if !style.section.active() {
            return None;
        }
        let (o, d) = cam.ray(ndc);
        let from = if cam.ortho { f32::NEG_INFINITY } else { 0.0 };
        let t = section::exit(&style.section.planes(cut_eps(cam)), o, d, from)?;
        self.ready_cut(gpu);
        let g = self.globals_for(cam, vp, style, 1.0);
        gpu.queue
            .write_buffer(&self.pick_globals, 0, bytemuck::bytes_of(&g));
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        let to = &self.cut.as_ref()?.pick_counts;
        self.draw_counts(&mut enc, to, &self.pick_bind);
        let all = wgpu::TextureAspect::All;
        let (color, id) = self.read_pixels(gpu, enc, (&to.color, all), (&to.id, all))?;
        let n = half([color[6], color[7]]).round();
        if n < 1.0 {
            return None;
        }
        let digit = |k: usize| half([id[2 * k], id[2 * k + 1]]).round() as u32;
        let id = (n == 1.0).then(|| digit(0) | digit(1) << 7 | digit(2) << 14);
        let known = |id: &u32| (1..self.model.as_ref().map_or(0, |m| m.id_count)).contains(id);
        Some((id.filter(known), o + d * t))
    }

    fn pick_pass(
        &mut self,
        gpu: &Gpu,
        cam: &Camera,
        style: &Style,
        vp: Mat4,
        lines: bool,
    ) -> Option<(u32, f32)> {
        let m = self.model.as_ref()?;
        let g = self.globals_for(cam, vp, style, 1.0);
        gpu.queue
            .write_buffer(&self.pick_globals, 0, bytemuck::bytes_of(&g));
        let cv = self.pick_color.create_view(&Default::default());
        let dv = self.pick_depth.create_view(&Default::default());
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pick"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &cv,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &dv,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let cut = self.cut.as_ref().filter(|_| style.section.active());
            pass.set_bind_group(0, &self.pick_bind, &[]);
            pass.set_vertex_buffer(1, m.inst.slice(..));
            if lines {
                let Some(lb) = &m.lbuf else { return None };
                pass.set_pipeline(cut.map_or(&self.pick_line, |c| &c.pick_line));
                pass.set_vertex_buffer(0, lb.slice(..));
                for d in &m.wires {
                    pass.draw(
                        d.first_vertex..d.first_vertex + d.vertex_count,
                        d.first_instance..d.first_instance + d.instance_count,
                    );
                }
            } else {
                pass.set_pipeline(cut.map_or(&self.pick, |c| &c.pick));
                pass.set_vertex_buffer(0, m.vbuf.slice(..));
                pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                for d in m.opaque.iter().chain(&m.transparent) {
                    pass.draw_indexed(
                        d.first_index..d.first_index + d.index_count,
                        d.base_vertex,
                        d.first_instance..d.first_instance + d.instance_count,
                    );
                }
            }
        }
        let (id, depth) = self.read_pixels(
            gpu,
            enc,
            (&self.pick_color, wgpu::TextureAspect::All),
            (&self.pick_depth, wgpu::TextureAspect::DepthOnly),
        )?;
        let id = u32::from_le_bytes(id[..4].try_into().unwrap());
        let depth = f32::from_le_bytes(depth[..4].try_into().unwrap());
        if id == 0 || depth <= 0.0 {
            return None;
        }
        Some((id, depth))
    }

    /// Submit `enc` and read back the one pixel of two 1x1 textures.
    fn read_pixels(
        &self,
        gpu: &Gpu,
        mut enc: wgpu::CommandEncoder,
        a: (&wgpu::Texture, wgpu::TextureAspect),
        b: (&wgpu::Texture, wgpu::TextureAspect),
    ) -> Option<([u8; 8], [u8; 8])> {
        for ((texture, aspect), offset) in [(a, 0), (b, READ_ROW)] {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.pick_read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(READ_ROW as u32),
                        rows_per_image: Some(1),
                    },
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        gpu.queue.submit([enc.finish()]);
        let slice = self.pick_read.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = gpu.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_millis(500)),
        });
        let out = slice.get_mapped_range().ok().map(|data| {
            let at = |o: usize| data[o..o + 8].try_into().unwrap();
            (at(0), at(READ_ROW as usize))
        });
        self.pick_read.unmap();
        out
    }
}

/// How far the section planes sit off their nominal position (see
/// `Section::planes`): far below anything visible.
fn cut_eps(cam: &Camera) -> f32 {
    cam.scene_radius * 2e-5
}

fn main_pass<'e>(
    enc: &'e mut wgpu::CommandEncoder,
    gpu: &Gpu,
    resolve: &wgpu::TextureView,
) -> wgpu::RenderPass<'e> {
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("main"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &gpu.msaa,
            depth_slice: None,
            resolve_target: Some(resolve),
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Discard,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &gpu.depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(0.0),
                store: wgpu::StoreOp::Discard,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// A copy of a whole colour texture into a mappable buffer, recorded in an
/// encoder and read once that work is submitted.
struct Readback {
    buf: wgpu::Buffer,
    w: u32,
    h: u32,
    bpr: u32,
    bgra: bool,
}

impl Readback {
    fn record(enc: &mut wgpu::CommandEncoder, gpu: &Gpu, tex: &wgpu::Texture) -> Readback {
        let (w, h) = (gpu.config.width, gpu.config.height);
        let bpr = (w * 4).div_ceil(256) * 256;
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (bpr * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let bgra = matches!(
            gpu.config.format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        Readback {
            buf,
            w,
            h,
            bpr,
            bgra,
        }
    }

    /// Wait for the copy and return opaque RGBA rows.
    fn finish(self, gpu: &Gpu) -> Option<Vec<u8>> {
        let slice = self.buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = gpu.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(30)),
        });
        let data = slice.get_mapped_range().ok()?;
        let (w, h, bpr) = (self.w, self.h, self.bpr);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h {
            let r = &data[(row * bpr) as usize..(row * bpr + w * 4) as usize];
            for px in r.chunks_exact(4) {
                if self.bgra {
                    rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                } else {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
        }
        Some(rgba)
    }
}

pub fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().expect("PNG header to memory");
    wr.write_image_data(rgba).expect("PNG data to memory");
    wr.finish().expect("PNG end to memory");
    out
}

#[cfg(test)]
mod tests {
    use super::half;

    #[test]
    fn germanium_is_told_by_name() {
        for n in ["Front Ge disc", "Ge_window", "germanium lens", "GERMANIUM"] {
            assert!(super::names_germanium(n), "{n}");
        }
        for n in ["Window edge seal", "Gear", "GE motor", "Hinge", ""] {
            assert!(!super::names_germanium(n), "{n}");
        }
    }

    #[test]
    fn half_floats() {
        for (bits, v) in [(0x0000u16, 0.0), (0x3c00, 1.0), (0xbc00, -1.0), (0x57f0, 127.0), (0x6800, 2048.0)] {
            assert_eq!(half(bits.to_le_bytes()), v);
        }
    }
}
