//! GPU side: model upload (baked + instanced batches), pipelines, frame
//! rendering with MSAA, and single-pixel id/depth picking.

use crate::camera::Camera;
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3};
use std::sync::Arc;
use stepper_loader::Scene;
use wgpu::util::DeviceExt;

pub const SAMPLES: u32 = 4;
pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

pub const FLAG_HIDDEN: u32 = 1;
pub const FLAG_SELECTED: u32 = 2;
pub const FLAG_HOVER: u32 = 4;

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
    _pad: [u32; 3],
}

impl InstanceRaw {
    fn new(m: &Mat4, id: u32) -> Self {
        let r = m.transpose();
        InstanceRaw {
            r0: r.x_axis.to_array(),
            r1: r.y_axis.to_array(),
            r2: r.z_axis.to_array(),
            id,
            _pad: [0; 3],
        }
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
        let mut uses = vec![0u32; scene.meshes.len()];
        for i in &scene.instances {
            uses[i.mesh as usize] += 1;
        }
        let mut verts: Vec<Vertex> = Vec::new();
        let mut opaque_idx: Vec<u32> = Vec::new();
        let mut trans_idx: Vec<u32> = Vec::new();
        let mut lines: Vec<LineVertex> = Vec::new();
        let mut wires: Vec<LineVertex> = Vec::new();
        let mut instances: Vec<InstanceRaw> = vec![InstanceRaw::new(&Mat4::IDENTITY, 0)];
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

        // 1. Baked batch: meshes used once, transformed to world space.
        let (bo0, bt0) = (opaque_idx.len() as u32, trans_idx.len() as u32);
        let bl0 = lines.len() as u32;
        let bw0 = wires.len() as u32;
        for (ii, inst) in scene.instances.iter().enumerate() {
            if uses[inst.mesh as usize] != 1 {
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
            if uses[inst.mesh as usize] > 1 {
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
            split(m, base, &mut opaque_idx, &mut trans_idx);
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
    /// The background is dark: light ghost outlines, a stronger rim.
    pub dark: bool,
    /// Explode amount, 0..1: scales the offsets given to `set_offsets`.
    pub explode: f32,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            edges: true,
            ghosts: true,
            background_top: crate::brand::VIEW_TOP,
            background_bottom: crate::brand::VIEW_BOTTOM,
            dark: true,
            explode: 0.0,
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

        let inst_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<InstanceRaw>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Uint32],
        };
        let mesh_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm16x4, 2 => Unorm8x4, 3 => Uint32],
        };
        let line_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<LineVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 2 => Unorm8x4, 3 => Uint32],
        };
        let ms = wgpu::MultisampleState {
            count: SAMPLES,
            ..Default::default()
        };
        let depth = |write: bool, cmp| {
            Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(write),
                depth_compare: Some(cmp),
                stencil: Default::default(),
                bias: Default::default(),
            })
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
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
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
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets,
                }),
                multiview_mask: None,
                cache: None,
            })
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
            size: 512,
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

    fn globals_for(&self, cam: &Camera, vp: Mat4, style: &Style) -> Globals {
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
            explode: [style.explode, if style.dark { 1.0 } else { 0.0 }, 0.0, 0.0],
        }
    }

    fn draw_model(&self, pass: &mut wgpu::RenderPass<'_>, style: &Style) {
        let Some(m) = &self.model else { return };
        pass.set_vertex_buffer(1, m.inst.slice(..));
        pass.set_pipeline(&self.mesh);
        pass.set_vertex_buffer(0, m.vbuf.slice(..));
        pass.set_index_buffer(m.ibuf.slice(..), wgpu::IndexFormat::Uint32);
        for d in &m.opaque {
            pass.draw_indexed(
                d.first_index..d.first_index + d.index_count,
                d.base_vertex,
                d.first_instance..d.first_instance + d.instance_count,
            );
        }
        if let Some(lb) = &m.lbuf {
            pass.set_pipeline(&self.line);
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
            pass.set_pipeline(&self.mesh_transparent);
            pass.set_vertex_buffer(0, m.vbuf.slice(..));
            for d in &m.transparent {
                pass.draw_indexed(
                    d.first_index..d.first_index + d.index_count,
                    d.base_vertex,
                    d.first_instance..d.first_instance + d.instance_count,
                );
            }
        }
        if style.ghosts && self.any_hidden {
            pass.set_pipeline(&self.ghost);
            pass.set_vertex_buffer(0, m.vbuf.slice(..));
            for d in m.opaque.iter().chain(&m.transparent) {
                pass.draw_indexed(
                    d.first_index..d.first_index + d.index_count,
                    d.base_vertex,
                    d.first_instance..d.first_instance + d.instance_count,
                );
            }
            if let Some(lb) = &m.lbuf {
                pass.set_pipeline(&self.ghost_line);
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
        let g = self.globals_for(cam, cam.view_proj(), style);
        gpu.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));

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
        let g = self.globals_for(cam, cam.view_proj(), style);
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
            let g = self.globals_for(cam, cam.view_proj(), style);
            gpu.queue
                .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
            let mut enc = gpu.device.create_command_encoder(&Default::default());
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
        let hit = self
            .pick_pass(gpu, cam, style, window(1.0), false)
            .or_else(|| {
                has_wires
                    .then(|| self.pick_pass(gpu, cam, style, window(PICK_LINE_PX), true))
                    .flatten()
            });
        let (id, depth) = hit?;
        Some((id, cam.unproject(ndc, depth)))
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
        let g = self.globals_for(cam, vp, style);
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
            pass.set_bind_group(0, &self.pick_bind, &[]);
            pass.set_vertex_buffer(1, m.inst.slice(..));
            if lines {
                let Some(lb) = &m.lbuf else { return None };
                pass.set_pipeline(&self.pick_line);
                pass.set_vertex_buffer(0, lb.slice(..));
                for d in &m.wires {
                    pass.draw(
                        d.first_vertex..d.first_vertex + d.vertex_count,
                        d.first_instance..d.first_instance + d.instance_count,
                    );
                }
            } else {
                pass.set_pipeline(&self.pick);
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
        let copy = |enc: &mut wgpu::CommandEncoder, tex: &wgpu::Texture, aspect, offset| {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.pick_read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(1),
                    },
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        };
        copy(&mut enc, &self.pick_color, wgpu::TextureAspect::All, 0);
        copy(
            &mut enc,
            &self.pick_depth,
            wgpu::TextureAspect::DepthOnly,
            256,
        );
        gpu.queue.submit([enc.finish()]);
        let slice = self.pick_read.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = gpu.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_millis(500)),
        });
        let (id, depth) = {
            let Ok(data) = slice.get_mapped_range() else {
                self.pick_read.unmap();
                return None;
            };
            let id = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let depth = f32::from_le_bytes(data[256..260].try_into().unwrap());
            (id, depth)
        };
        self.pick_read.unmap();
        if id == 0 || depth <= 0.0 {
            return None;
        }
        Some((id, depth))
    }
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
