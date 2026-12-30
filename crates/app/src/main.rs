//! Stepper — a fast STEP / Parasolid / DXF / glTF / STL / Blender viewer for macOS and Windows.
//!
//! Architecture: winit window + wgpu (Metal / DirectX 12) renderer + egui
//! overlay.
//! Frames are rendered only on demand (input, loading, UI animation), so an
//! idle window costs nothing. Files load on a background thread that also
//! builds the GPU buffers; the main thread only swaps them in.

// Release builds on Windows are GUI apps: no console window opens.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod brand;
mod camera;
mod default_app;
mod history;
mod icons;
#[cfg(target_os = "macos")]
mod macos;
mod mcp;
mod planes;
mod render;
mod resume;
mod section;
mod theme;
mod ui;
mod update;

use camera::{Camera, View};
use glam::{Vec2, Vec3};
use render::{FLAG_HIDDEN, FLAG_HOVER, FLAG_NO_GHOST, FLAG_SELECTED, Gpu, GpuModel, Renderer, Style};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use stepper_loader::Scene;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

pub enum UserEvent {
    Open(PathBuf),
    /// The OS launched us without documents: no reason to hold the first frame.
    LaunchedEmpty,
    /// A load finished; its outcome is waiting in `LOADS`.
    Loaded,
    /// The section view can fill its cut faces now.
    CapsReady,
    /// An "Install MCP" finished; see `mcp::install::take_done`.
    McpInstalled,
    /// `update::phase` changed.
    Update,
    #[cfg(target_os = "macos")]
    CheckForUpdates,
}

pub struct LoadOutcome {
    pub path: PathBuf,
    pub result: Result<(Scene, GpuModel), String>,
    pub elapsed: Duration,
}

/// What the UI shows about the current document.
pub struct Doc {
    pub path: PathBuf,
    pub scene: Scene,
    pub load_time: Duration,
    pub upload_ms: f64,
    pub triangles: u64,
    pub draw_calls: usize,
    pub gpu_bytes: u64,
}

/// Where each object goes at full explode, by object id (instance + 1; id
/// 0 stays put). Parts move away from the assembly centre (or along `axis`)
/// in proportion to their distance from it; the farthest moves 1.5 times
/// the assembly radius.
pub fn explode_dirs(instance_bounds: &[([f32; 3], [f32; 3])], axis: Option<Vec3>) -> Vec<Vec3> {
    let ib = instance_bounds;
    let centers: Vec<Vec3> = ib
        .iter()
        .map(|(a, b)| (Vec3::from_array(*a) + Vec3::from_array(*b)) * 0.5)
        .collect();
    let (lo, hi) = ib.iter().fold(
        (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
        |(lo, hi), (a, b)| (lo.min(Vec3::from_array(*a)), hi.max(Vec3::from_array(*b))),
    );
    let mut dirs = vec![Vec3::ZERO; ib.len() + 1];
    if lo.x <= hi.x {
        let mid = (lo + hi) * 0.5;
        let radius = (hi - lo).length() * 0.5;
        for (d, c) in dirs[1..].iter_mut().zip(&centers) {
            let v = *c - mid;
            *d = match axis {
                Some(ax) => ax * v.dot(ax),
                None => v,
            };
        }
        let far = dirs.iter().map(|d| d.length()).fold(0.0, f32::max);
        if far > 0.0 {
            let k = 1.5 * radius / far;
            for d in &mut dirs {
                *d *= k;
            }
        }
    }
    dirs
}

/// A camera move in progress (view changes and fits glide rather than jump).
#[derive(Clone, Copy)]
struct CamAnim {
    start: Instant,
    from: Camera,
    to: Camera,
}

const ANIM_SECS: f32 = 0.28;

struct Drag {
    button: MouseButton,
    start: Vec2,
    last: Vec2,
    moved: bool,
    pan: bool,
    zoom: bool,
    pivot: Vec3,
    /// Moving a section plane by its arrow.
    plane: Option<PlaneDrag>,
}

#[derive(Clone, Copy)]
struct PlaneDrag {
    axis: usize,
    /// Where the plane was.
    from: f32,
    /// Millimetres per pixel moved, along the arrow on the screen.
    per_px: Vec2,
}

pub struct AppState {
    window: Arc<Window>,
    gpu: Gpu,
    renderer: Renderer,
    egui_ctx: egui::Context,
    egui_state: egui_winit::State,
    pub cam: Camera,
    pub style: Style,
    pub doc: Option<Doc>,
    pub flags: Vec<u32>,
    flags_dirty: bool,
    /// Undo / redo of what is hidden (a bit per instance).
    visibility: history::History<Vec<u64>>,
    pub selected: Option<u32>,
    pub loading: Option<(PathBuf, Instant)>,
    pub error: Option<String>,
    pub hover_file: bool,
    pub ui: ui::UiState,
    drag: Option<Drag>,
    mouse: Vec2,
    modifiers: winit::keyboard::ModifiersState,
    last_click: Option<(Instant, Vec2)>,
    zoom_anchor: Option<(Instant, Vec3)>,
    anim: Option<CamAnim>,
    /// Per object id: offset at full explode (world units).
    explode_dirs: Vec<Vec3>,
    pub frame_ms: f32,
    last_frame: Instant,
    next_repaint: Option<Instant>,
    capture_frames: u32,
    frames_drawn: u32,
    first_model_frame: bool,
    bench_start: Option<Instant>,
    bench_cpu: Duration,
    pending_fit: bool,
    /// The camera as the last automatic fit left it.
    auto_fit: Option<Camera>,
    /// The open document is a flat drawing shown in plan view.
    plan_view: bool,
    ortho_before_plan: bool,
    /// Show hidden objects as ghosts (in 3D; a drawing's hidden layers
    /// stay gone).
    pub ghosts: bool,
    /// The section view before its settings were opened, to cancel to.
    section_before: section::Section,
    last_middle: Option<Instant>,
    /// At launch, hold the first frame briefly so a document delivered by the
    /// OS can start loading before the (blocking) first drawable acquire.
    startup_hold: Option<Instant>,
    pub update: update::Phase,
    /// The view to go back to once the document is in (after an update).
    resume: Option<resume::View>,
    /// To delete once that shows: the old version waits for it.
    resume_file: Option<PathBuf>,
    /// Go full screen once in front; earlier would bring the app there.
    fullscreen_later: bool,
}

struct App {
    resume: Option<(PathBuf, resume::Resume)>,
    state: Option<AppState>,
    pending: Vec<PathBuf>,
    launched_empty: bool,
    want_window: bool,
}

impl AppState {
    fn new(event_loop: &ActiveEventLoop, resume: Option<(PathBuf, resume::Resume)>) -> AppState {
        let attrs = Window::default_attributes()
            .with_title("Stepper")
            .with_theme(Some(winit::window::Theme::Light))
            .with_inner_size(winit::dpi::LogicalSize::new(1400.0, 900.0))
            .with_min_inner_size(winit::dpi::LogicalSize::new(480.0, 320.0));
        // Debug captures and benchmarks keep their size.
        let testing = ["STEPPER_CAPTURE", "STEPPER_BENCH"].iter().any(|v| std::env::var_os(v).is_some());
        let full = || Some(winit::window::Fullscreen::Borderless(None));
        let mut fullscreen_later = false;
        // After an update, where the old version's window is.
        let (resume_file, resume) = resume.unzip();
        let attrs = match &resume {
            Some(r) => {
                let mut attrs = attrs.with_active(!r.background).with_maximized(r.maximized);
                if let Some((p, s)) = r.window {
                    attrs = attrs.with_position(winit::dpi::PhysicalPosition::new(p[0], p[1]));
                    // Else this is the screen's size, no use once it is left.
                    if !r.maximized && !r.fullscreen {
                        attrs = attrs.with_inner_size(winit::dpi::PhysicalSize::new(s[0], s[1]));
                    }
                }
                fullscreen_later = r.fullscreen && r.background;
                if r.fullscreen && !r.background { attrs.with_fullscreen(full()) } else { attrs }
            }
            None if testing => attrs,
            // Fill the screen, as an ordinary window.
            None => attrs.with_maximized(true),
        };
        // Title bar and taskbar icons from the .exe's icon resource.
        #[cfg(windows)]
        let attrs = {
            use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
            let icon = || winit::window::Icon::from_resource(1, None).ok();
            attrs.with_window_icon(icon()).with_taskbar_icon(icon())
        };
        let trace = std::env::var_os("STEPPER_TRACE").is_some();
        let t = |what: &str| {
            if trace {
                eprintln!(
                    "{:>7.1} ms  {what}",
                    START
                        .get()
                        .map(|t| t.elapsed().as_secs_f64() * 1000.0)
                        .unwrap_or(0.0)
                );
            }
        };
        let window = Arc::new(event_loop.create_window(attrs).expect("window"));
        t("window created");
        #[cfg(target_os = "macos")]
        macos::add_update_item();
        let ui = ui::UiState { default_app: default_app::due(), ..Default::default() };
        if ui.default_app {
            default_app::asked();
        }
        let gpu = Gpu::new(window.clone());
        DEVICE.publish(gpu.device.clone());
        t("gpu device ready");
        let renderer = Renderer::new(&gpu);
        t("pipelines ready");
        let egui_ctx = egui::Context::default();
        ui::setup_style(&egui_ctx);
        t("egui ready");
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        let mut cam = Camera::default();
        let size = window.inner_size();
        cam.aspect = size.width.max(1) as f32 / size.height.max(1) as f32;
        AppState {
            window,
            gpu,
            renderer,
            egui_ctx,
            egui_state,
            cam,
            style: Style::default(),
            doc: None,
            flags: vec![0],
            flags_dirty: true,
            visibility: Default::default(),
            selected: None,
            loading: None,
            error: None,
            hover_file: false,
            ui,
            drag: None,
            mouse: Vec2::ZERO,
            modifiers: Default::default(),
            last_click: None,
            zoom_anchor: None,
            anim: None,
            explode_dirs: Vec::new(),
            frame_ms: 0.0,
            last_frame: Instant::now(),
            next_repaint: None,
            capture_frames: 0,
            frames_drawn: 0,
            first_model_frame: false,
            bench_start: None,
            bench_cpu: Duration::ZERO,
            pending_fit: false,
            auto_fit: None,
            plan_view: false,
            ortho_before_plan: false,
            ghosts: true,
            section_before: Default::default(),
            last_middle: None,
            startup_hold: None,
            update: update::phase(),
            resume: resume.and_then(|r| r.view),
            resume_file,
            fullscreen_later,
        }
    }

    fn open_update(&mut self) {
        self.ui.update = true;
        if !matches!(self.update, update::Phase::Available(_)) {
            update::check();
        }
        self.window.request_redraw();
    }

    pub fn open(&mut self, path: PathBuf) {
        start_load(path.clone());
        self.loading_started(path);
    }

    fn loading_started(&mut self, path: PathBuf) {
        self.error = None;
        self.loading = Some((path.clone(), Instant::now()));
        self.window.set_title(&format!(
            "Stepper — {}",
            path.file_name()
                .map(|f| f.to_string_lossy())
                .unwrap_or_default()
        ));
        self.window.request_redraw();
    }

    pub fn open_dialog(&mut self) {
        let file = rfd::FileDialog::new()
            .set_title("Open CAD file")
            .add_filter(
                "CAD (STEP, Parasolid, DXF, GLB, STL, Blender)",
                &[
                    "step", "stp", "STEP", "STP", "x_t", "X_T", "xmt_txt", "dxf", "DXF", "glb",
                    "GLB", "stl", "STL", "blend",
                ],
            )
            .add_filter("All files", &["*"])
            .pick_file();
        if let Some(f) = file {
            self.open(f);
        }
    }

    fn loaded(&mut self, out: LoadOutcome) {
        self.loading = None;
        match out.result {
            Ok((scene, model)) => {
                let n = model.id_count as usize;
                self.flags = vec![0; n];
                self.flags_dirty = true;
                self.visibility = Default::default();
                self.selected = None;
                self.ui.menu = None;
                self.anim = None;
                self.style.explode = 0.0;
                self.style.section = Default::default();
                self.ui.section_panel = false;
                self.ui.expanded.clear();
                self.ui.filter.clear();
                self.ui.scroll_to = None;
                if let Some(r) = scene.roots.first() {
                    self.ui.expanded.insert(*r);
                }
                let plan = scene.plan;
                let doc = Doc {
                    path: out.path,
                    load_time: out.elapsed,
                    upload_ms: model.upload_ms,
                    triangles: model.triangles,
                    draw_calls: model.draw_calls(),
                    gpu_bytes: model.gpu_bytes,
                    scene,
                };
                self.renderer.model = Some(model);
                let start_hidden: Vec<u32> = (0..doc.scene.nodes.len() as u32)
                    .filter(|&n| doc.scene.nodes[n as usize].hidden)
                    .collect();
                self.doc = Some(doc);
                // Layers the file switched off: listed, hidden, one click away.
                for n in start_hidden {
                    self.apply_hidden(n, true);
                }
                if self.doc.as_ref().is_some_and(|d| d.scene.no_ghosts) {
                    for f in self.flags.iter_mut().filter(|f| **f & FLAG_HIDDEN != 0) {
                        *f |= FLAG_NO_GHOST;
                    }
                }
                self.update_explode();
                // Flat drawings open like a sheet: from the top, no perspective.
                // A model after a drawing gets the user's projection back.
                if plan {
                    if !self.plan_view {
                        self.ortho_before_plan = self.cam.ortho;
                    }
                    self.cam.ortho = true;
                    self.cam.set_view(View::Top);
                } else {
                    if self.plan_view {
                        self.cam.ortho = self.ortho_before_plan;
                    }
                    // A file with a camera opens as that sees it.
                    self.cam.fov_y = Camera::FOV_Y;
                    match self.doc.as_ref().and_then(|d| d.scene.camera) {
                        Some(shot) => self.cam.set_shot(&shot, Vec3::ZERO),
                        None => self.cam.set_view(View::Iso),
                    }
                }
                self.plan_view = plan;
                self.sync_ghosts();
                (self.style.background_top, self.style.background_bottom) = if plan {
                    (brand::PAPER_TOP, brand::PAPER_BOTTOM)
                } else {
                    (brand::VIEW_TOP, brand::VIEW_BOTTOM)
                };
                // Fit after the next UI pass, once panel sizes are known.
                self.pending_fit = true;
                if let Some(v) = self.resume.take() {
                    self.restore(v);
                }
            }
            Err(e) => {
                let name = out
                    .path
                    .file_name()
                    .map(|f| f.to_string_lossy().to_string())
                    .unwrap_or_default();
                // Readers sometimes prefix the full path; the dialog names the file already.
                let msg = e
                    .strip_prefix(&format!("{}: ", out.path.display()))
                    .unwrap_or(&e)
                    .to_string();
                self.error = Some(format!("“{name}” — {msg}"));
                if self.doc.is_none() {
                    self.window.set_title("Stepper");
                }
            }
        }
        self.window.request_redraw();
    }

    /// What the window shows, for the new version to show again.
    fn snapshot(&self) -> resume::Resume {
        let size = self.window.inner_size();
        let hidden = |f: &u32| f & FLAG_HIDDEN != 0;
        let view = self.doc.as_ref().filter(|_| self.loading.is_none()).map(|_| resume::View {
            cam: self.anim.map_or(self.cam, |a| Camera { ortho: self.cam.ortho, ..a.to }),
            hidden: (0..).zip(self.flags.iter().skip(1)).filter(|(_, f)| hidden(f)).map(|(i, _)| i).collect(),
            selected: self.selected,
            explode: self.style.explode,
            explode_mode: ui::ExplodeMode::ALL.iter().position(|m| *m == self.ui.explode_mode).unwrap_or(0) as u32,
            section: self.style.section,
            edges: self.style.edges,
            ghosts: self.ghosts,
            tree: self.ui.show_tree,
        });
        resume::Resume {
            file: self
                .loading
                .as_ref()
                .map(|l| &l.0)
                .or(self.doc.as_ref().map(|d| &d.path))
                .map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone())),
            window: self
                .window
                .outer_position()
                .ok()
                .map(|p| ([p.x, p.y], [size.width, size.height])),
            maximized: self.window.is_maximized() && self.window.fullscreen().is_none(),
            fullscreen: self.window.fullscreen().is_some() || self.fullscreen_later,
            background: !self.window.has_focus(),
            view,
        }
    }

    /// Go back to a view of the document just loaded.
    fn restore(&mut self, v: resume::View) {
        self.pending_fit = false;
        self.cam = Camera { aspect: self.cam.aspect, ..v.cam };
        for f in self.flags.iter_mut().skip(1) {
            *f &= !FLAG_HIDDEN;
        }
        for i in v.hidden {
            if let Some(f) = self.flags.get_mut(i as usize + 1) {
                *f |= FLAG_HIDDEN;
            }
        }
        self.style.explode = v.explode;
        self.style.section = v.section;
        self.style.edges = v.edges;
        self.ghosts = v.ghosts;
        self.sync_ghosts();
        self.ui.explode_mode = ui::ExplodeMode::ALL.get(v.explode_mode as usize).copied().unwrap_or_default();
        self.update_explode();
        self.ui.show_tree = v.tree;
        self.ui.initialized = true;
        let nodes = self.doc.as_ref().map_or(0, |d| d.scene.nodes.len());
        self.select(v.selected.filter(|n| (*n as usize) < nodes));
    }

    fn update_changed(&mut self, event_loop: &ActiveEventLoop) {
        self.update = update::phase();
        match &self.update {
            update::Phase::HandedOver => event_loop.exit(),
            // Whoever started the update should hear that it failed.
            update::Phase::Failed(_) => self.ui.update = true,
            _ => {}
        }
        self.window.request_redraw();
    }

    /// Hand over to the version just installed.
    fn restart(&mut self, done: update::Installed) {
        let state = self.snapshot();
        let file = std::env::temp_dir().join(format!("stepper-resume-{}.json", std::process::id()));
        if let Err(e) = std::fs::write(&file, state.to_json()) {
            // Without it the new version would never report back.
            eprintln!("{}: {e}", file.display());
            self.error = Some("Stepper was updated. Quit and open it again to use the new version.".into());
            return;
        }
        update::restart(done, file, state.background);
        self.update = update::phase();
    }

    /// Bounds of what is shown: visible instances, at the current explode.
    fn visible_bounds(&self) -> Option<(Vec3, Vec3)> {
        let doc = self.doc.as_ref()?;
        let k = self.style.explode;
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for (i, (a, b)) in doc.scene.instance_bounds.iter().enumerate() {
            if self.flags.get(i + 1).is_some_and(|f| f & FLAG_HIDDEN != 0) {
                continue;
            }
            let off = self.explode_dirs.get(i + 1).copied().unwrap_or(Vec3::ZERO) * k;
            lo = lo.min(Vec3::from_array(*a) + off);
            hi = hi.max(Vec3::from_array(*b) + off);
        }
        if lo.x <= hi.x {
            Some((lo, hi))
        } else {
            doc.scene
                .bounds
                .map(|(a, b)| (Vec3::from_array(a), Vec3::from_array(b)))
        }
    }

    /// `cam`, moved so that what is shown fills the 3D view.
    fn fitted(&self, mut cam: Camera) -> Camera {
        if let Some((lo, hi)) = self.visible_bounds() {
            // Visible part of the window (not under panels), with a margin, in NDC.
            let (w, h) = (self.gpu.config.width as f32, self.gpu.config.height as f32);
            let ppp = self.egui_ctx.pixels_per_point();
            let rect = self.ui.central.unwrap_or(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w / ppp, h / ppp),
            ));
            let m = 0.06 * rect.width().min(rect.height());
            let rect = rect.shrink(m);
            let nx = |x: f32| 2.0 * x * ppp / w - 1.0;
            let ny = |y: f32| 1.0 - 2.0 * y * ppp / h;
            let area = [
                nx(rect.min.x),
                ny(rect.max.y),
                nx(rect.max.x),
                ny(rect.min.y),
            ];
            cam.fit(lo, hi, area);
            // Near/far planes must still cover everything, not just the
            // framed parts (they stay put when hidden parts come back).
            if let Some((a, b)) = self.doc.as_ref().and_then(|d| d.scene.bounds) {
                let full = (Vec3::from_array(b) - Vec3::from_array(a)).length() * 0.5;
                let spread = self
                    .explode_dirs
                    .iter()
                    .map(|d| d.length())
                    .fold(0.0, f32::max)
                    * self.style.explode;
                cam.scene_radius = cam.scene_radius.max(full + spread);
            }
        }
        cam
    }

    /// Fit at once (after loading).
    fn fit_now(&mut self) {
        self.anim = None;
        self.cam = self.fitted(self.cam);
        self.auto_fit = Some(self.cam);
        self.window.request_redraw();
    }

    pub fn fit(&mut self) {
        let to = self.fitted(self.cam);
        self.animate_to(to);
    }

    pub fn set_view(&mut self, v: View) {
        let mut c = self.cam;
        c.set_view(v);
        let to = self.fitted(c);
        self.animate_to(to);
    }

    /// Look from a world direction (view cube face, edge or corner).
    pub fn view_from(&mut self, dir: Vec3) {
        let mut c = self.cam;
        c.view_from(dir);
        let to = self.fitted(c);
        self.animate_to(to);
    }

    fn animate_to(&mut self, to: Camera) {
        self.anim = Some(CamAnim {
            start: Instant::now(),
            from: self.cam,
            to,
        });
        self.window.request_redraw();
    }

    /// Advance a camera animation; true while it is still running.
    fn step_anim(&mut self) -> bool {
        let Some(a) = self.anim else { return false };
        let t = (a.start.elapsed().as_secs_f32() / ANIM_SECS).min(1.0);
        let e = t * t * (3.0 - 2.0 * t);
        let (aspect, ortho) = (self.cam.aspect, self.cam.ortho);
        self.cam = Camera::lerp(&a.from, &a.to, e);
        self.cam.aspect = aspect;
        self.cam.ortho = ortho;
        if t >= 1.0 {
            self.anim = None;
        }
        self.anim.is_some()
    }

    /// Recompute where each part goes at full explode (see `explode_dirs`)
    /// and upload it.
    fn update_explode(&mut self) {
        let Some(doc) = &self.doc else { return };
        let dirs = explode_dirs(&doc.scene.instance_bounds, self.ui.explode_mode.axis());
        let gpu: Vec<[f32; 4]> = dirs.iter().map(|d| d.extend(0.0).to_array()).collect();
        self.renderer.set_offsets(&self.gpu, &gpu);
        self.explode_dirs = dirs;
        self.window.request_redraw();
    }

    /// Right-click: menu for the part under the cursor. If that part belongs
    /// to the selection, the menu acts on the whole selection.
    fn open_menu(&mut self, px: Vec2) {
        let hit = self.pick(px).map(|(id, _)| id);
        let node = hit.and_then(|id| {
            let leaf = self.doc.as_ref()?.scene.instances.get(id as usize - 1)?.node;
            let in_selection = self
                .flags
                .get(id as usize)
                .is_some_and(|f| f & FLAG_SELECTED != 0);
            Some(match self.selected {
                Some(sel) if in_selection => sel,
                _ => leaf,
            })
        });
        self.clear_hover();
        if let Some(n) = node {
            let mut v = Vec::new();
            self.node_instances(n, &mut v);
            for i in v {
                if let Some(f) = self.flags.get_mut(i as usize + 1) {
                    *f |= FLAG_HOVER;
                }
            }
        }
        let ppp = self.egui_ctx.pixels_per_point();
        self.ui.menu = Some(ui::ContextMenu {
            pos: egui::pos2(px.x / ppp, px.y / ppp),
            node,
        });
        self.window.request_redraw();
    }

    fn close_menu(&mut self) {
        if self.ui.menu.take().is_some() {
            self.clear_hover();
            self.window.request_redraw();
        }
    }

    fn clear_hover(&mut self) {
        for f in &mut self.flags {
            *f &= !FLAG_HOVER;
        }
        self.flags_dirty = true;
    }

    /// Hide everything except `node`.
    pub fn isolate(&mut self, node: u32) {
        self.change_visibility(|s| {
            for f in s.flags.iter_mut().skip(1) {
                *f |= FLAG_HIDDEN;
            }
            s.apply_hidden(node, false);
        });
    }

    /// What is hidden, a bit per instance.
    fn hidden_bits(&self) -> Vec<u64> {
        let n = self.flags.len().saturating_sub(1);
        let mut bits = vec![0u64; n.div_ceil(64)];
        for (i, f) in self.flags.iter().skip(1).enumerate() {
            if f & FLAG_HIDDEN != 0 {
                bits[i / 64] |= 1 << (i % 64);
            }
        }
        bits
    }

    fn set_hidden_bits(&mut self, bits: &[u64]) {
        for (i, f) in self.flags.iter_mut().skip(1).enumerate() {
            if bits.get(i / 64).is_some_and(|w| (w >> (i % 64)) & 1 != 0) {
                *f |= FLAG_HIDDEN;
            } else {
                *f &= !FLAG_HIDDEN;
            }
        }
        self.flags_dirty = true;
        self.window.request_redraw();
    }

    /// Run a visibility change as one undoable step.
    fn change_visibility(&mut self, change: impl FnOnce(&mut Self)) {
        let before = self.hidden_bits();
        change(self);
        let after = self.hidden_bits();
        self.visibility.record(before, &after);
        self.flags_dirty = true;
        self.window.request_redraw();
    }

    pub fn can_undo_visibility(&self) -> bool {
        self.visibility.can_undo()
    }

    pub fn can_redo_visibility(&self) -> bool {
        self.visibility.can_redo()
    }

    pub fn undo_visibility(&mut self) {
        if let Some(prev) = self.visibility.undo(self.hidden_bits()) {
            self.set_hidden_bits(&prev);
        }
    }

    pub fn redo_visibility(&mut self) {
        if let Some(next) = self.visibility.redo(self.hidden_bits()) {
            self.set_hidden_bits(&next);
        }
    }

    /// Instances under a scene node (recursively).
    pub fn node_instances(&self, node: u32, out: &mut Vec<u32>) {
        if let Some(doc) = &self.doc {
            doc.scene.node_instances(node, out);
        }
    }

    pub fn select(&mut self, node: Option<u32>) {
        for f in &mut self.flags {
            *f &= !FLAG_SELECTED;
        }
        self.selected = node;
        if let Some(n) = node {
            let mut v = Vec::new();
            self.node_instances(n, &mut v);
            for i in v {
                if let Some(f) = self.flags.get_mut(i as usize + 1) {
                    *f |= FLAG_SELECTED;
                }
            }
            // Reveal in tree.
            if let Some(doc) = &self.doc {
                let mut p = doc.scene.nodes[n as usize].parent;
                while let Some(x) = p {
                    self.ui.expanded.insert(x);
                    p = doc.scene.nodes[x as usize].parent;
                }
                self.ui.scroll_to = Some(n);
            }
        }
        self.flags_dirty = true;
        self.window.request_redraw();
    }

    pub fn set_hidden(&mut self, node: u32, hidden: bool) {
        self.change_visibility(|s| s.apply_hidden(node, hidden));
    }

    /// Hide or show `node` (not recorded for undo).
    fn apply_hidden(&mut self, node: u32, hidden: bool) {
        let mut v = Vec::new();
        self.node_instances(node, &mut v);
        for i in v {
            if let Some(f) = self.flags.get_mut(i as usize + 1) {
                if hidden {
                    *f |= FLAG_HIDDEN;
                } else {
                    *f &= !FLAG_HIDDEN;
                }
            }
        }
    }

    pub fn is_hidden(&self, node: u32) -> bool {
        let mut v = Vec::new();
        self.node_instances(node, &mut v);
        !v.is_empty()
            && v.iter().all(|&i| {
                self.flags
                    .get(i as usize + 1)
                    .is_some_and(|f| f & FLAG_HIDDEN != 0)
            })
    }

    pub fn show_all(&mut self) {
        self.change_visibility(|s| {
            for f in &mut s.flags {
                *f &= !FLAG_HIDDEN;
            }
        });
    }

    fn viewport(&self) -> Vec2 {
        Vec2::new(self.gpu.config.width as f32, self.gpu.config.height as f32)
    }

    fn ndc(&self, px: Vec2) -> Vec2 {
        let v = self.viewport();
        Vec2::new(2.0 * px.x / v.x - 1.0, 1.0 - 2.0 * px.y / v.y)
    }

    fn pick(&mut self, px: Vec2) -> Option<(u32, Vec3)> {
        let vp = self.viewport();
        self.renderer
            .pick(&self.gpu, &self.cam, &self.style, px, vp)
    }

    /// World point under the cursor, or on the target plane if nothing is there.
    fn anchor_at(&mut self, px: Vec2) -> Vec3 {
        if let Some((_, p)) = self.pick(px) {
            return p;
        }
        self.cam.point_on_target_plane(self.ndc(px))
    }

    fn zoom(&mut self, factor: f32) {
        let now = Instant::now();
        let anchor = match self.zoom_anchor {
            Some((t, p)) if now - t < Duration::from_millis(250) => p,
            _ => self.anchor_at(self.mouse),
        };
        self.zoom_anchor = Some((now, anchor));
        self.cam.zoom_at(factor, anchor);
        self.window.request_redraw();
    }

    pub fn toggle_ghosts(&mut self) {
        self.ghosts = !self.ghosts;
        self.sync_ghosts();
        self.window.request_redraw();
    }

    /// Open the section view, with a first cut, or close it. Closed, it keeps
    /// its planes for the next time.
    pub fn toggle_section(&mut self) {
        if self.doc.is_none() || self.plan_view {
            return;
        }
        self.section_before = self.style.section;
        let s = &mut self.style.section;
        s.on = !s.on;
        self.ui.section_panel = s.on;
        if s.on && !s.active() {
            // Across the axis the viewer looks along the most, X or Y first:
            // most things stand on Z.
            let f = self.cam.forward();
            let axis = if f.z.abs() > 0.9 {
                2
            } else if f.x.abs() > f.y.abs() + 1e-3 {
                0
            } else {
                1
            };
            self.section_axis(axis);
        }
        self.window.request_redraw();
    }

    /// Cut across an axis, through the middle at first, or stop doing so.
    fn section_axis(&mut self, axis: usize) {
        let mid = self.visible_bounds().map(|(lo, hi)| (lo + hi) * 0.5);
        let forward = self.cam.forward();
        let cut = &mut self.style.section.cuts[axis];
        if cut.on {
            cut.on = false;
        } else if let Some(mid) = mid {
            cut.at = mid[axis];
            self.style.section.cut_toward(axis, forward);
        }
        self.window.request_redraw();
    }

    /// Section `k` (0 to 2) goes across `axis` instead.
    fn section_plane(&mut self, k: usize, axis: usize) {
        let old = self.ui.section_order[k];
        if self.style.section.cuts[axis].on {
            return;
        }
        self.style.section.cuts[old].on = false;
        self.section_axis(axis);
        if let Some(j) = self.ui.section_order.iter().position(|a| *a == axis) {
            self.ui.section_order.swap(k, j);
        }
    }

    fn close_section(&mut self, keep: bool) {
        self.ui.section_panel = false;
        if !keep {
            self.style.section = self.section_before;
        }
        self.window.request_redraw();
    }

    fn edit_section(&mut self) {
        self.section_before = self.style.section;
        self.ui.section_panel = true;
        self.window.request_redraw();
    }

    /// The planes to draw now.
    fn shown_planes(&self) -> [Option<planes::Plane>; 3] {
        let s = &self.style.section;
        let bounds = self.visible_bounds().filter(|_| self.ui.section_panel && s.on);
        std::array::from_fn(|axis| {
            let c = s.cuts[axis];
            bounds.filter(|_| c.on).map(|b| planes::Plane::new(axis, c.at, c.flip, b))
        })
    }

    /// Where a point is in the window, in pixels.
    pub fn project(&self, p: Vec3) -> Option<Vec2> {
        let c = self.cam.view_proj() * p.extend(1.0);
        let v = self.viewport();
        (c.w > 1e-6).then(|| Vec2::new((c.x / c.w + 1.0) * 0.5 * v.x, (1.0 - c.y / c.w) * 0.5 * v.y))
    }

    /// The arrow that moves a section plane, from its middle toward the
    /// removed side: both ends in pixels.
    pub fn plane_handle(&self, axis: usize) -> Option<(Vec2, Vec2)> {
        let (c, tip) = self.handle_ends(axis)?;
        Some((self.project(c)?, self.project(tip)?))
    }

    fn handle_ends(&self, axis: usize) -> Option<(Vec3, Vec3)> {
        let p = self.style.planes[axis]?;
        let c = p.center();
        // As long on the screen whatever the zoom.
        let depth = if self.cam.ortho { self.cam.dist } else { (c - self.cam.eye()).dot(self.cam.forward()) };
        let points = 2.0 * depth.max(0.0) * (self.cam.fov_y * 0.5).tan() / self.viewport().y
            * self.egui_ctx.pixels_per_point();
        let n = Vec3::AXES[axis] * if p.flip { -1.0 } else { 1.0 };
        Some((c, c + n * 64.0 * points))
    }

    /// The section plane whose arrow is at a pixel.
    pub fn handle_at(&self, px: Vec2) -> Option<usize> {
        let near = 11.0 * self.egui_ctx.pixels_per_point();
        (0..3).find(|&axis| {
            self.plane_handle(axis).is_some_and(|(a, b)| {
                let d = b - a;
                let t = ((px - a).dot(d) / d.length_squared().max(1e-6)).clamp(0.0, 1.0);
                (a + d * t - px).length() < near
            })
        })
    }

    pub fn dragged_plane(&self) -> Option<usize> {
        Some(self.drag.as_ref()?.plane?.axis)
    }

    fn plane_drag(&self, axis: usize) -> Option<PlaneDrag> {
        let (c, tip) = self.handle_ends(axis)?;
        let (a, b) = (self.project(c)?, self.project(tip)?);
        let (d, mm) = (b - a, (tip - c)[axis]);
        // Seen end on, an arrow has no direction: up moves it away.
        let per_px = if d.length() > 12.0 {
            d * mm / d.length_squared()
        } else {
            Vec2::new(0.0, -mm.abs() / 64.0 * self.cam.forward()[axis].signum())
        };
        Some(PlaneDrag { axis, from: self.style.section.cuts[axis].at, per_px })
    }

    /// Where section planes can usefully go: across the whole model, as far
    /// as it is exploded.
    pub fn section_range(&self) -> Option<(Vec3, Vec3)> {
        let (lo, hi) = self.doc.as_ref()?.scene.bounds?;
        let (lo, hi) = (Vec3::from_array(lo), Vec3::from_array(hi));
        let spread = 0.75 * (hi - lo).length() * self.style.explode;
        Some((lo - spread, hi + spread))
    }

    fn sync_ghosts(&mut self) {
        self.style.ghosts = self.ghosts && !self.plan_view;
    }

    fn on_key(&mut self, key: &Key, event_loop: &ActiveEventLoop) {
        let cmd = self.modifiers.super_key() || self.modifiers.control_key();
        match key {
            Key::Character(c) => match c.as_str() {
                "z" | "Z" if cmd && self.modifiers.shift_key() => self.redo_visibility(),
                "z" | "Z" if cmd => self.undo_visibility(),
                "y" | "Y" if cmd => self.redo_visibility(),
                "o" | "O" if cmd => self.open_dialog(),
                "w" | "W" | "q" | "Q" if cmd => event_loop.exit(),
                "f" | "F" => self.fit(),
                "e" | "E" => {
                    self.style.edges = !self.style.edges;
                    self.window.request_redraw();
                }
                "p" | "P" => {
                    self.cam.ortho = !self.cam.ortho;
                    self.window.request_redraw();
                }
                "g" | "G" => self.toggle_ghosts(),
                "s" | "S" if !cmd => self.toggle_section(),
                "z" => self.zoom(1.25),
                "Z" => self.zoom(0.8),
                // Ctrl+7 in SolidWorks.
                "7" => self.set_view(View::Iso),
                "h" | "H" if self.modifiers.shift_key() => self.show_all(),
                "h" | "H" => {
                    if let Some(n) = self.selected {
                        self.set_hidden(n, true);
                        self.select(None);
                    }
                }
                s => {
                    if let Some((v, _, _)) = View::ALL.iter().find(|(_, _, k)| *k == s) {
                        self.set_view(*v);
                    }
                }
            },
            Key::Named(NamedKey::Escape) if self.ui.menu.is_some() => self.close_menu(),
            Key::Named(NamedKey::Escape) if self.ui.section_panel => self.close_section(false),
            Key::Named(NamedKey::Enter) if self.ui.section_panel => self.close_section(true),
            Key::Named(NamedKey::Escape) => self.select(None),
            Key::Named(
                k @ (NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::ArrowUp | NamedKey::ArrowDown),
            ) => {
                let d = match k {
                    NamedKey::ArrowLeft => Vec2::NEG_X,
                    NamedKey::ArrowRight => Vec2::X,
                    NamedKey::ArrowUp => Vec2::NEG_Y,
                    _ => Vec2::Y,
                };
                self.anim = None;
                let (vh, target) = (self.gpu.config.height as f32, self.cam.target);
                if cmd {
                    self.cam.pan(d * vh * 0.05, vh, target);
                } else {
                    // 15 degrees, or a quarter turn; `orbit` turns 216 over
                    // the window's height.
                    let angle = if self.modifiers.shift_key() { 90.0 } else { 15.0 };
                    self.cam.orbit(d * vh * angle / 216.0, vh, target);
                }
                self.window.request_redraw();
            }
            Key::Named(NamedKey::Space) => self.fit(),
            _ => {}
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, event: WindowEvent) {
        let egui_resp = self.egui_state.on_window_event(&self.window, &event);
        if egui_resp.repaint {
            self.window.request_redraw();
        }
        let ui_wants_pointer =
            self.egui_ctx.egui_wants_pointer_input() || self.egui_ctx.is_pointer_over_egui();
        let ui_wants_keys = self.egui_ctx.egui_wants_keyboard_input();
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Focused(true) if self.fullscreen_later => {
                self.fullscreen_later = false;
                self.window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
            }
            WindowEvent::Resized(s) => {
                self.gpu.resize(s.width, s.height);
                // Untouched since the fit on load: keep the model framed.
                if self.auto_fit == Some(self.cam) && self.anim.is_none() {
                    self.pending_fit = true;
                }
                self.cam.aspect = s.width.max(1) as f32 / s.height.max(1) as f32;
                self.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => self.window.request_redraw(),
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            WindowEvent::DroppedFile(p) => {
                self.hover_file = false;
                self.open(p);
            }
            WindowEvent::HoveredFile(_) => {
                self.hover_file = true;
                self.window.request_redraw();
            }
            WindowEvent::HoveredFileCancelled => {
                self.hover_file = false;
                self.window.request_redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed && !ui_wants_keys {
                    // With ⌘ or ⌃ held, match the plain key: ⌃Z arrives as a
                    // control character otherwise.
                    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                    let key = if self.modifiers.super_key() || self.modifiers.control_key() {
                        use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
                        event.key_without_modifiers()
                    } else {
                        event.logical_key.clone()
                    };
                    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
                    let key = event.logical_key.clone();
                    self.on_key(&key, event_loop);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = Vec2::new(position.x as f32, position.y as f32);
                let delta = p - self.mouse;
                self.mouse = p;
                if let Some(d) = &mut self.drag {
                    d.last = p;
                    if (p - d.start).length() > 3.0 {
                        d.moved = true;
                    }
                    let vh = self.gpu.config.height as f32;
                    if let Some(m) = d.plane {
                        let at = m.from + (p - d.start).dot(m.per_px);
                        let range = self.section_range();
                        let cut = &mut self.style.section.cuts[m.axis];
                        cut.at = range.map_or(at, |(lo, hi)| at.clamp(lo[m.axis], hi[m.axis]));
                    } else if d.zoom {
                        // Up is closer.
                        self.cam.zoom_at((delta.y * 0.006).exp(), d.pivot);
                    } else if d.pan {
                        // Panning is perpendicular to the view, so the grabbed
                        // point's depth (and thus the pan scale) stays constant.
                        self.cam.pan(delta, vh, d.pivot);
                    } else {
                        let pivot = d.pivot;
                        self.cam.orbit(delta, vh, pivot);
                    }
                    self.window.request_redraw();
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match state {
                ElementState::Pressed if !ui_wants_pointer => {
                    self.anim = None;
                    // A click outside an open menu only dismisses it.
                    if self.ui.menu.is_some() {
                        self.close_menu();
                        if button == MouseButton::Left && !self.modifiers.control_key() {
                            return;
                        }
                    }
                    let m = self.modifiers;
                    let plane = self
                        .handle_at(self.mouse)
                        .filter(|_| button == MouseButton::Left)
                        .and_then(|axis| self.plane_drag(axis));
                    // The middle button as in SolidWorks: turn, with Ctrl
                    // pan, with Shift zoom, and twice to fit.
                    let middle = button == MouseButton::Middle;
                    let zoom = middle && m.shift_key();
                    let pan = match button {
                        MouseButton::Left => m.shift_key() || m.super_key(),
                        MouseButton::Middle => m.control_key() || m.super_key(),
                        _ => true,
                    };
                    // Orbit pivot / pan grab point: whatever is under the cursor.
                    let pivot = self
                        .pick(self.mouse)
                        .map(|h| h.1)
                        .unwrap_or(self.cam.target);
                    self.drag = Some(Drag {
                        button,
                        start: self.mouse,
                        last: self.mouse,
                        moved: false,
                        pan,
                        zoom,
                        pivot,
                        plane,
                    });
                }
                ElementState::Released => {
                    if let Some(d) = self.drag.take()
                        && !d.moved
                        && d.plane.is_none()
                    {
                        // Right click, or control-click (the Mac convention).
                        let ctrl = self.modifiers.control_key();
                        match d.button {
                            MouseButton::Right => self.open_menu(d.last),
                            MouseButton::Left if ctrl => self.open_menu(d.last),
                            MouseButton::Left => self.click(d.last),
                            MouseButton::Middle => {
                                let now = Instant::now();
                                let twice = |t: Instant| now - t < Duration::from_millis(350);
                                if self.last_middle.take().is_some_and(twice) {
                                    self.fit();
                                } else {
                                    self.last_middle = Some(now);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            },
            WindowEvent::MouseWheel { delta, phase, .. } if !ui_wants_pointer => {
                self.anim = None;
                self.close_menu();
                match delta {
                    MouseScrollDelta::LineDelta(_, y) => self.zoom(0.88f32.powf(y)),
                    MouseScrollDelta::PixelDelta(p) => {
                        // Trackpad: two-finger drag orbits; with shift it pans; with cmd it zooms.
                        let d = Vec2::new(p.x as f32, p.y as f32);
                        if phase == TouchPhase::Started {
                            self.zoom_anchor = None;
                        }
                        let vh = self.gpu.config.height as f32;
                        if self.modifiers.super_key() || self.modifiers.control_key() {
                            self.zoom((1.0 - d.y * 0.004).clamp(0.5, 2.0));
                        } else if self.modifiers.shift_key() {
                            let grab = self.cam.target;
                            self.cam.pan(d, vh, grab);
                        } else {
                            let pivot = self.cam.target;
                            self.cam.orbit(d, vh, pivot);
                        }
                        self.window.request_redraw();
                    }
                }
            }
            WindowEvent::PinchGesture { delta, phase, .. } if !ui_wants_pointer => {
                self.anim = None;
                self.close_menu();
                if phase == TouchPhase::Started {
                    self.zoom_anchor = None;
                }
                self.zoom((1.0 - delta as f32).clamp(0.5, 2.0));
            }
            WindowEvent::RotationGesture { delta, .. } if !ui_wants_pointer => {
                self.anim = None;
                let pivot = self.cam.target;
                self.cam.roll(delta.to_radians(), pivot);
                self.window.request_redraw();
            }
            WindowEvent::DoubleTapGesture { .. } if !ui_wants_pointer => self.fit(),
            _ => {}
        }
    }

    fn click(&mut self, px: Vec2) {
        let now = Instant::now();
        if let Some((t, p)) = self.last_click {
            if now - t < Duration::from_millis(350) && (p - px).length() < 6.0 {
                self.last_click = None;
                self.fit();
                return;
            }
        }
        self.last_click = Some((now, px));
        let hit = self.pick(px);
        let node = hit.and_then(|(id, _)| {
            self.doc
                .as_ref()
                .and_then(|d| d.scene.instances.get(id as usize - 1))
                .map(|i| i.node)
        });
        if node.is_some() && node == self.selected {
            self.select(None);
        } else {
            self.select(node);
        }
    }

    /// Adopt finished loads. Called from the wake-up event and at the start
    /// of every frame: AppKit may run a redraw before it delivers user events
    /// (it does while the first window opens), and that frame should already
    /// show the model.
    fn take_loads(&mut self) {
        for o in take_loads() {
            trace("load adopted");
            self.startup_hold = None;
            self.loaded(o);
        }
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        self.take_loads();
        if let Some(until) = self.startup_hold {
            if Instant::now() < until && self.doc.is_none() {
                self.next_repaint = Some(until);
                return;
            }
            self.startup_hold = None;
        }
        if self.frames_drawn < 2 {
            trace(&format!("frame {} begin", self.frames_drawn));
        }
        // Not under the user's hands.
        if let update::Phase::Ready(done) = &self.update
            && self.drag.is_none()
        {
            self.restart(done.clone());
        }
        if self.step_anim() {
            self.window.request_redraw();
        }
        let now = Instant::now();
        self.frame_ms = (now - self.last_frame).as_secs_f32() * 1000.0;
        self.last_frame = now;
        self.style.planes = self.shown_planes();
        let raw = self.egui_state.take_egui_input(&self.window);
        let ctx = self.egui_ctx.clone();
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(raw, |ui| ui::draw(ui, self, &mut actions));
        self.egui_state
            .handle_platform_output(&self.window, out.platform_output);
        for a in actions {
            self.apply(a, event_loop);
        }
        self.style.planes = self.shown_planes();
        if std::mem::take(&mut self.pending_fit) {
            self.fit_now();
        }
        if self.flags_dirty {
            self.renderer.set_flags(&self.gpu, &self.flags);
            self.flags_dirty = false;
        }
        let prims = self.egui_ctx.tessellate(out.shapes, out.pixels_per_point);
        // Debug/CI aids:
        //   STEPPER_CAPTURE=out.png  render the loaded model, save a PNG, exit.
        //   STEPPER_BENCH=N          orbit for N frames without vsync, print fps, exit.
        // A document (or its error) is in, or nothing is coming.
        let ready = self.doc.is_some()
            || self.error.is_some()
            || (self.loading.is_none() && self.startup_hold.is_none());
        let capture = std::env::var_os("STEPPER_CAPTURE")
            .map(PathBuf::from)
            .filter(|_| ready);
        let bench: Option<u32> = std::env::var("STEPPER_BENCH")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|_| ready);
        if self.doc.is_some() && !self.first_model_frame {
            self.first_model_frame = true;
            eprintln!(
                "first model frame {:.0} ms after launch",
                START
                    .get()
                    .map(|t| t.elapsed().as_secs_f64() * 1000.0)
                    .unwrap_or(0.0)
            );
        }
        if capture.is_some() || bench.is_some() {
            self.capture_frames += 1;
        }
        // STEPPER_SECTION=y | x=12.5,-z=3 cuts the model open there.
        if self.capture_frames == 2
            && let Ok(v) = std::env::var("STEPPER_SECTION")
            && let Some((lo, hi)) = self.visible_bounds()
        {
            match section::Section::parse(&v, (lo + hi) * 0.5) {
                Some(s) => self.style.section = s,
                None => eprintln!("STEPPER_SECTION: cannot read {v:?}"),
            }
        }
        // STEPPER_CLICK=fx,fy (window fractions) simulates a click before the capture.
        if capture.is_some() && self.capture_frames == 2 {
            // STEPPER_CLICK_AT=x,y,z[,dx,dy] clicks where that world point (mm)
            // lands, offset by dx, dy physical pixels.
            let at = std::env::var("STEPPER_CLICK_AT").ok().and_then(|v| {
                let c: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if c.len() < 3 {
                    return None;
                }
                let ndc = self.cam.view_proj().project_point3(Vec3::new(c[0], c[1], c[2]));
                let vp = self.viewport();
                let px = Vec2::new((ndc.x + 1.0) * 0.5 * vp.x, (1.0 - ndc.y) * 0.5 * vp.y);
                let off = Vec2::new(c.get(3).copied().unwrap_or(0.0), c.get(4).copied().unwrap_or(0.0));
                Some((px + off) / vp)
            });
            if let Some((fx, fy)) = at.map(|p| (p.x, p.y)).or_else(|| {
                std::env::var("STEPPER_CLICK").ok().and_then(|v| {
                    let (a, b) = v.split_once(',')?;
                    Some((a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?))
                })
            }) {
                let px = Vec2::new(fx, fy) * self.viewport();
                self.click(px);
                eprintln!(
                    "click at {px:?} selected {:?}",
                    self.selected.and_then(|n| self
                        .doc
                        .as_ref()
                        .map(|d| d.scene.nodes[n as usize].name.clone()))
                );
            }
            // STEPPER_RCLICK=fx,fy opens the context menu there.
            if let Some((fx, fy)) = std::env::var("STEPPER_RCLICK").ok().and_then(|v| {
                let (a, b) = v.split_once(',')?;
                Some((a.trim().parse::<f32>().ok()?, b.trim().parse::<f32>().ok()?))
            }) {
                self.open_menu(Vec2::new(fx, fy) * self.viewport());
            }
            // STEPPER_VIEW=x,y,z looks from that direction (as a view cube click).
            if let Some(d) = std::env::var("STEPPER_VIEW").ok().and_then(|v| {
                let c: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                (c.len() == 3).then(|| Vec3::new(c[0], c[1], c[2]))
            }) {
                self.view_from(d);
            }
            // STEPPER_HIDE=name[,name…] hides the tree nodes with those names.
            if let Ok(v) = std::env::var("STEPPER_HIDE") {
                let names: Vec<&str> = v.split(',').map(str::trim).collect();
                let found: Vec<u32> = self.doc.as_ref().map_or(vec![], |d| {
                    (0..d.scene.nodes.len() as u32)
                        .filter(|&n| names.contains(&d.scene.nodes[n as usize].name.as_str()))
                        .collect()
                });
                for n in found {
                    self.set_hidden(n, true);
                }
            }
            // STEPPER_PANEL=mcp, update or default opens that window.
            if std::env::var("STEPPER_PANEL").is_ok_and(|v| v == "update") {
                self.ui.update = true;
            }
            if std::env::var("STEPPER_PANEL").is_ok_and(|v| v == "section") {
                self.edit_section();
            }
            if std::env::var("STEPPER_PANEL").is_ok_and(|v| v == "default") {
                self.ui.default_app = true;
            }
            if std::env::var("STEPPER_PANEL").is_ok_and(|v| v == "mcp") {
                self.ui.mcp = Some(ui::McpPanel::new());
            }
            // STEPPER_EXPLODE=amount[,x|y|z] explodes before the capture.
            if let Ok(v) = std::env::var("STEPPER_EXPLODE") {
                let mut it = v.split(',');
                self.style.explode = it.next().and_then(|a| a.trim().parse().ok()).unwrap_or(0.0);
                self.ui.explode_mode = match it.next().map(str::trim) {
                    Some("x") => ui::ExplodeMode::X,
                    Some("y") => ui::ExplodeMode::Y,
                    Some("z") => ui::ExplodeMode::Z,
                    _ => ui::ExplodeMode::Radial,
                };
                self.update_explode();
            }
        }
        // STEPPER_DRAG=y,dx,dy moves the section plane across Y by dragging its
        // arrow that many pixels.
        if capture.is_some() && self.capture_frames == 3
            && let Ok(v) = std::env::var("STEPPER_DRAG")
        {
            let mut it = v.split(',');
            let axis = it.next().and_then(|a| section::AXES.iter().position(|n| n.eq_ignore_ascii_case(a)));
            let d: Vec<f32> = it.filter_map(|x| x.parse().ok()).collect();
            if let (Some((a, b)), &[dx, dy]) = (axis.and_then(|i| self.plane_handle(i)), &d[..]) {
                let device_id = winit::event::DeviceId::dummy();
                let to = |p: Vec2| WindowEvent::CursorMoved {
                    device_id,
                    position: winit::dpi::PhysicalPosition::new(p.x as f64, p.y as f64),
                };
                let button = |state| WindowEvent::MouseInput { device_id, state, button: MouseButton::Left };
                let from = (a + b) * 0.5;
                for e in [to(from), button(ElementState::Pressed), to(from + Vec2::new(dx, dy)), button(ElementState::Released)] {
                    self.window_event(event_loop, e);
                }
                eprintln!("dragged to {:?}, selected {:?}", self.style.section.cuts.map(|c| c.at), self.selected);
            }
        }
        let shoot = capture
            .as_deref()
            .filter(|_| self.capture_frames >= 4 && self.anim.is_none());
        let t_frame = Instant::now();
        self.frames_drawn += 1;
        let drawn = self.renderer.render(
            &mut self.gpu,
            &self.cam,
            &self.style,
            &prims,
            &mut out.textures_delta,
            out.pixels_per_point,
            shoot,
        );
        if ready && drawn && let Some(f) = self.resume_file.take() {
            let _ = std::fs::remove_file(f);
            update::finish();
        }
        if let Some(n) = bench {
            let k = self.capture_frames;
            if k == 4 {
                self.bench_start = Some(Instant::now());
                self.bench_cpu = Duration::ZERO;
            } else if k > 4 {
                self.bench_cpu += t_frame.elapsed();
            }
            if k >= 4 + n {
                let wall = self.bench_start.map(|t| t.elapsed()).unwrap_or_default();
                let m = self.renderer.model.as_ref();
                eprintln!(
                    "bench: {n} frames {}x{} | {:.1} fps | {:.2} ms/frame wall | {:.2} ms/frame CPU submit | {} tris, {} draws",
                    self.gpu.config.width,
                    self.gpu.config.height,
                    n as f64 / wall.as_secs_f64(),
                    wall.as_secs_f64() * 1000.0 / n as f64,
                    self.bench_cpu.as_secs_f64() * 1000.0 / n as f64,
                    m.map(|m| m.triangles).unwrap_or(0),
                    m.map(|m| m.draw_calls()).unwrap_or(0)
                );
                let mut cam = self.cam.clone();
                let _ = self
                    .renderer
                    .bench_offscreen(&self.gpu, &mut cam, &self.style, 10);
                let gpu_t = self
                    .renderer
                    .bench_offscreen(&self.gpu, &mut cam, &self.style, n);
                eprintln!(
                    "bench: offscreen (no vsync) {:.1} fps | {:.2} ms/frame GPU-bound",
                    n as f64 / gpu_t.as_secs_f64(),
                    gpu_t.as_secs_f64() * 1000.0 / n as f64
                );
                event_loop.exit();
                return;
            }
            let vh = self.gpu.config.height as f32;
            let pivot = self.cam.target;
            self.cam.orbit(Vec2::new(6.0, 1.5), vh, pivot);
            self.window.request_redraw();
            return;
        }
        // No surface texture this frame (e.g. right after a resize): the
        // shot was not taken; try again on the next one.
        if shoot.is_some() && drawn {
            event_loop.exit();
            return;
        }
        if capture.is_some() {
            self.window.request_redraw();
        }
        // egui animations / spinners.
        let delay = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(Duration::MAX);
        self.next_repaint = None;
        if delay.is_zero() {
            self.window.request_redraw();
        } else if self.loading.is_some() {
            // Keep the progress line ticking without spinning the GPU.
            self.next_repaint = Some(Instant::now() + Duration::from_millis(100));
        } else if delay < Duration::from_secs(10) {
            self.next_repaint = Some(Instant::now() + delay);
        }
        let _ = event_loop;
    }

    fn install_mcp(&mut self, agent: mcp::install::Agent) {
        if let Some(p) = &mut self.ui.mcp {
            for r in p.agents.iter_mut().filter(|r| r.agent == agent) {
                r.busy = true;
                r.result = None;
            }
        }
        mcp::install::start(agent, || {
            let _ = PROXY.wait().send_event(UserEvent::McpInstalled);
        });
        self.window.request_redraw();
    }

    fn mcp_installed(&mut self) {
        for (agent, result) in mcp::install::take_done() {
            if let Some(p) = &mut self.ui.mcp {
                for r in p.agents.iter_mut().filter(|r| r.agent == agent) {
                    r.busy = false;
                    r.status = agent.status();
                    r.result = Some(result.clone());
                }
            }
        }
        self.window.request_redraw();
    }

    fn apply(&mut self, a: ui::Action, event_loop: &ActiveEventLoop) {
        match a {
            ui::Action::Open => self.open_dialog(),
            ui::Action::Fit => self.fit(),
            ui::Action::View(v) => self.set_view(v),
            ui::Action::ViewFrom(d) => self.view_from(d),
            ui::Action::Orbit(d) => {
                self.anim = None;
                let ppp = self.egui_ctx.pixels_per_point();
                let vh = self.gpu.config.height as f32;
                let pivot = self.cam.target;
                self.cam.orbit(Vec2::new(d.x, d.y) * ppp, vh, pivot);
                self.window.request_redraw();
            }
            ui::Action::Select(n) => self.select(n),
            ui::Action::Hide(n, h) => self.set_hidden(n, h),
            ui::Action::Isolate(n) => self.isolate(n),
            ui::Action::ShowAll => self.show_all(),
            ui::Action::ExplodeMode => self.update_explode(),
            ui::Action::Undo => self.undo_visibility(),
            ui::Action::Redo => self.redo_visibility(),
            ui::Action::ToggleGhosts => self.toggle_ghosts(),
            ui::Action::ToggleSection => self.toggle_section(),
            ui::Action::SectionAxis(i) => self.section_axis(i),
            ui::Action::SectionPlane(k, i) => self.section_plane(k, i),
            ui::Action::EditSection => self.edit_section(),
            ui::Action::CloseSection(keep) => self.close_section(keep),
            ui::Action::CloseMenu => self.close_menu(),
            ui::Action::OpenMcp => {
                self.ui.mcp = Some(ui::McpPanel::new());
                self.window.request_redraw();
            }
            ui::Action::OpenUpdate => {
                self.open_update();
            }
            ui::Action::ChooseDefault => {
                if let Err(e) = default_app::choose() {
                    self.error = Some(format!("Stepper was not made the default: {e}."));
                }
                self.window.request_redraw();
            }
            ui::Action::CheckUpdate => update::check(),
            ui::Action::InstallUpdate => {
                // The window explains what is in the way.
                self.ui.update = update::install_target().is_err();
                if !self.ui.update {
                    update::install();
                }
                self.window.request_redraw();
            }
            ui::Action::InstallMcp(agent) => self.install_mcp(agent),
            ui::Action::Quit => event_loop.exit(),
            ui::Action::Redraw => self.window.request_redraw(),
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {
        // The window is created in about_to_wait instead: AppKit dispatches a
        // queued "open document" Apple Event first, so the file starts parsing
        // while the window and GPU are being set up.
        trace("resumed");
        self.want_window = true;
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match (event, self.state.as_mut()) {
            (UserEvent::Open(p), Some(s)) => s.open(p),
            (UserEvent::Open(p), None) => {
                trace("open event (before window)");
                start_load(p.clone());
                self.pending.push(p);
            }
            (UserEvent::Loaded, Some(s)) => {
                trace("loaded event");
                s.take_loads();
            }
            (UserEvent::CapsReady, Some(s)) if s.style.section.active() => s.window.request_redraw(),
            (UserEvent::CapsReady, _) => {}
            (UserEvent::McpInstalled, Some(s)) => s.mcp_installed(),
            (UserEvent::McpInstalled, None) => {}
            (UserEvent::Update, Some(s)) => s.update_changed(el),
            (UserEvent::Update, None) => {}
            #[cfg(target_os = "macos")]
            (UserEvent::CheckForUpdates, Some(s)) => s.open_update(),
            #[cfg(target_os = "macos")]
            (UserEvent::CheckForUpdates, None) => {}
            (UserEvent::LaunchedEmpty, Some(s)) => {
                if s.startup_hold.take().is_some() {
                    s.window.request_redraw();
                }
            }
            (UserEvent::LaunchedEmpty, None) => self.launched_empty = true,
            // Picked up when the window is created.
            (UserEvent::Loaded, None) => {}
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let Some(s) = self.state.as_mut() {
            s.window_event(event_loop, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.want_window && self.state.is_none() {
            self.want_window = false;
            let mut s = AppState::new(event_loop, self.resume.take());
            if self.pending.is_empty() && cfg!(target_os = "macos") && !self.launched_empty {
                // No document yet: give a late one a moment before the first frame.
                s.startup_hold = Some(Instant::now() + Duration::from_millis(100));
            }
            // Loads already running (argv or Apple Event before the window existed).
            for p in self.pending.drain(..) {
                s.loading_started(p);
            }
            s.take_loads();
            self.state = Some(s);
        }
        let Some(s) = self.state.as_mut() else { return };
        match s.next_repaint {
            Some(t) if t <= Instant::now() => {
                s.next_repaint = None;
                s.window.request_redraw();
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            Some(t) => event_loop.set_control_flow(ControlFlow::WaitUntil(t)),
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// A value published once by the main thread and awaited by loader threads.
struct Slot<T>(std::sync::Mutex<Option<T>>, std::sync::Condvar);

impl<T: Clone> Slot<T> {
    const fn new() -> Self {
        Slot(std::sync::Mutex::new(None), std::sync::Condvar::new())
    }
    fn publish(&self, v: T) {
        *self.0.lock().unwrap() = Some(v);
        self.1.notify_all();
    }
    fn wait(&self) -> T {
        let mut g = self.0.lock().unwrap();
        loop {
            if let Some(v) = g.as_ref() {
                return v.clone();
            }
            g = self.1.wait(g).unwrap();
        }
    }
}

/// Files given at launch start loading before AppKit, the window and the GPU
/// exist; the loader only waits for the device (upload) and the event-loop
/// proxy (delivery).
static DEVICE: Slot<wgpu::Device> = Slot::new();
static PROXY: Slot<EventLoopProxy<UserEvent>> = Slot::new();

/// Finished loads, in completion order (see `AppState::take_loads`).
static LOADS: std::sync::Mutex<Vec<LoadOutcome>> = std::sync::Mutex::new(Vec::new());

fn take_loads() -> Vec<LoadOutcome> {
    std::mem::take(&mut *LOADS.lock().unwrap())
}

pub fn trace(what: &str) {
    if std::env::var_os("STEPPER_TRACE").is_some() {
        eprintln!(
            "{:>7.1} ms  {what}",
            START
                .get()
                .map(|t| t.elapsed().as_secs_f64() * 1000.0)
                .unwrap_or(0.0)
        );
    }
}

fn start_load(path: PathBuf) {
    std::thread::Builder::new()
        .name("loader".into())
        .spawn(move || {
            let t = Instant::now();
            let opts = stepper_loader::stepper_kernel::TessOptions::default();
            trace("load start");
            let result = stepper_loader::load_path(&path, &opts).map(|mut scene| {
                trace("scene ready");
                let device = DEVICE.wait();
                trace("device acquired");
                let model = GpuModel::build(&device, &scene);
                trace("gpu model built");
                // The CPU copies are no longer drawn from: get the section
                // view ready with them, then let them go.
                let caps = render::Caps::new(&device, &mut scene, &model);
                std::thread::spawn(move || {
                    let t = Instant::now();
                    caps.build();
                    trace(&format!("cut faces ready ({:.0} ms)", t.elapsed().as_secs_f64() * 1e3));
                    let _ = PROXY.wait().send_event(UserEvent::CapsReady);
                });
                (scene, model)
            });
            LOADS.lock().unwrap().push(LoadOutcome {
                path,
                result,
                elapsed: t.elapsed(),
            });
            let _ = PROXY.wait().send_event(UserEvent::Loaded);
        })
        .expect("spawn loader");
}

/// A release .exe is a GUI app without a console of its own; when it is
/// started from a terminal, print diagnostics there.
#[cfg(windows)]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: a plain Win32 call; it fails harmlessly without a parent console.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn main() {
    START.get_or_init(Instant::now);
    // `stepper --mcp`: serve AI agents over stdio, without a window. Before
    // anything touches the console: stdio is the client's pipes.
    if std::env::args_os().nth(1).is_some_and(|a| a == "--mcp") {
        std::process::exit(mcp::run());
    }
    #[cfg(windows)]
    attach_parent_console();
    // `stepper --resume file`: started by the version this one replaces.
    let resume = std::env::args_os().nth(1).filter(|a| a == "--resume").and_then(|_| {
        let file = PathBuf::from(std::env::args_os().nth(2)?);
        let state = resume::Resume::from_json(&std::fs::read_to_string(&file).ok()?);
        Some((file, state))
    });
    // Start reading immediately: parsing overlaps AppKit, window and GPU startup.
    let pending: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .filter(|a| !a.to_string_lossy().starts_with("-psn"))
        .map(PathBuf::from)
        .last()
        .into_iter()
        .collect();
    let pending = match &resume {
        Some((_, r)) => r.file.clone().into_iter().collect(),
        None => pending,
    };
    for p in &pending {
        start_load(p.clone());
    }
    trace("main");
    #[allow(unused_mut)]
    let mut builder = EventLoop::<UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    if resume.as_ref().is_some_and(|(_, r)| r.background) {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_activate_ignoring_other_apps(false);
    }
    let event_loop = builder
        .build()
        .expect("event loop");
    trace("event loop built");
    let proxy = event_loop.create_proxy();
    PROXY.publish(proxy.clone());
    #[cfg(target_os = "macos")]
    {
        let p = proxy.clone();
        macos::install_open_handler(move |e| {
            let _ = p.send_event(match e {
                macos::MacEvent::Open(path) => UserEvent::Open(path),
                macos::MacEvent::LaunchedEmpty => UserEvent::LaunchedEmpty,
                macos::MacEvent::CheckForUpdates => UserEvent::CheckForUpdates,
            });
        });
    }
    if cfg!(windows) {
        std::thread::spawn(default_app::repair);
    }
    let p = proxy.clone();
    update::start(move || {
        let _ = p.send_event(UserEvent::Update);
    });
    let mut app = App {
        resume,
        state: None,
        pending,
        launched_empty: false,
        want_window: false,
    };
    trace("run_app");
    event_loop.run_app(&mut app).expect("run");
}
