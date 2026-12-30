//! egui overlay: toolbar, assembly tree, status bar, empty/loading/drop states.
//! Kept deliberately light: the tree is virtualized, so even assemblies with
//! tens of thousands of nodes cost only the visible rows per frame.

use crate::mcp::install::{Agent, Status};
use crate::AppState;
use crate::{brand, theme};
use crate::camera::View;
use crate::icons::{self, Icon};
use crate::update::Phase;
use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2, vec2};
use glam::Vec3;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

pub enum Action {
    Open,
    Fit,
    View(View),
    /// Look at the model from this world direction (view cube).
    ViewFrom(Vec3),
    /// Orbit by a drag in points (view cube).
    Orbit(Vec2),
    Select(Option<u32>),
    Hide(u32, bool),
    /// Hide everything except this node.
    Isolate(u32),
    ShowAll,
    /// Undo the last hide / isolate / show.
    Undo,
    Redo,
    /// Hidden objects as ghosts, or not at all.
    ToggleGhosts,
    ExplodeMode,
    ToggleSection,
    /// Cut across this axis, or stop doing so.
    SectionAxis(usize),
    /// Section `.0` goes across axis `.1` instead.
    SectionPlane(usize, usize),
    /// Set the section view up again.
    EditSection,
    /// Done with the section view's settings: keep them, or go back.
    CloseSection(bool),
    CloseMenu,
    /// Open the "Install MCP" window.
    OpenMcp,
    InstallMcp(Agent),
    /// Open the "Software update" window, checking if nothing is known yet.
    OpenUpdate,
    CheckUpdate,
    /// Open Windows Settings to make Stepper the default app.
    ChooseDefault,
    InstallUpdate,
    #[allow(dead_code)]
    Quit,
    Redraw,
}

/// How the explode slider moves parts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExplodeMode {
    /// Away from the assembly centre.
    #[default]
    Radial,
    X,
    Y,
    Z,
}

impl ExplodeMode {
    pub const ALL: [ExplodeMode; 4] = [
        ExplodeMode::Radial,
        ExplodeMode::X,
        ExplodeMode::Y,
        ExplodeMode::Z,
    ];

    fn name(self) -> &'static str {
        match self {
            ExplodeMode::Radial => "Explode in all directions",
            ExplodeMode::X => "Explode along X",
            ExplodeMode::Y => "Explode along Y",
            ExplodeMode::Z => "Explode along Z",
        }
    }

    fn short(self) -> &'static str {
        match self {
            ExplodeMode::Radial => "All",
            ExplodeMode::X => "X",
            ExplodeMode::Y => "Y",
            ExplodeMode::Z => "Z",
        }
    }

    pub fn axis(self) -> Option<Vec3> {
        match self {
            ExplodeMode::Radial => None,
            ExplodeMode::X => Some(Vec3::X),
            ExplodeMode::Y => Some(Vec3::Y),
            ExplodeMode::Z => Some(Vec3::Z),
        }
    }
}

/// Right-click menu over the 3D view.
pub struct ContextMenu {
    /// Where it opens, in points.
    pub pos: egui::Pos2,
    /// The part (or selected assembly) under the cursor, if any.
    pub node: Option<u32>,
}

#[derive(Default)]
pub struct UiState {
    pub expanded: HashSet<u32>,
    pub show_tree: bool,
    pub scroll_to: Option<u32>,
    pub filter: String,
    /// Area left for the 3D view after panels, in points.
    pub central: Option<egui::Rect>,
    pub menu: Option<ContextMenu>,
    pub explode_mode: ExplodeMode,
    pub images: brand::Images,
    pub mcp: Option<McpPanel>,
    /// The "Software update" window is open.
    pub update: bool,
    /// The offer to become the default app is showing (Windows, once).
    pub default_app: bool,
    /// The section view's settings are open, in the tree's place.
    pub section_panel: bool,
    /// The axis each of Section 1, 2 and 3 cuts across.
    pub section_order: [usize; 3],
    pub initialized: bool,
}

/// The "Install MCP" window: the agents found, and how each install went.
pub struct McpPanel {
    pub agents: Vec<AgentRow>,
    copied: Option<Result<(), String>>,
}

pub struct AgentRow {
    pub agent: Agent,
    pub status: Status,
    pub busy: bool,
    /// The last install made from this window.
    pub result: Option<Result<(), String>>,
}

impl McpPanel {
    pub fn new() -> McpPanel {
        McpPanel {
            agents: Agent::ALL
                .iter()
                .map(|&agent| AgentRow {
                    agent,
                    status: agent.status(),
                    busy: false,
                    result: None,
                })
                .collect(),
            copied: None,
        }
    }
}

/// Font family for the view cube labels (condensed bold when available).
const CUBE_FONT: &str = "cube";
static HAVE_CUBE_FONT: AtomicBool = AtomicBool::new(false);

/// Add a system font to `family`, ahead of the bundled ones. False if the
/// file is missing.
#[cfg(any(target_os = "macos", windows))]
fn add_system_font(
    ctx: &egui::Context,
    name: &str,
    path: &std::path::Path,
    family: egui::FontFamily,
    tweak: egui::FontTweak,
) -> bool {
    use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    ctx.add_font(FontInsert {
        name: name.into(),
        data: egui::FontData::from_owned(bytes).tweak(tweak),
        families: vec![InsertFontFamily {
            family,
            priority: FontPriority::Highest,
        }],
    });
    true
}

/// Native look: the system UI font, and a condensed bold for the view cube.
/// The bundled egui fonts stay as fallbacks for symbols.
fn load_system_fonts(ctx: &egui::Context) {
    #[cfg(target_os = "macos")]
    {
        use std::path::Path;
        add_system_font(
            ctx,
            "SF",
            Path::new("/System/Library/Fonts/SFNS.ttf"),
            egui::FontFamily::Proportional,
            Default::default(),
        );
        if add_system_font(
            ctx,
            "SF Semibold",
            Path::new("/System/Library/Fonts/SFNS.ttf"),
            egui::FontFamily::Name(theme::HEADING_FONT.into()),
            egui::FontTweak {
                coords: egui::epaint::text::VariationCoords::new([("wght", 640.0)]),
                ..Default::default()
            },
        ) {
            theme::HAVE_HEADING_FONT.store(true, Ordering::Relaxed);
        }
        if add_system_font(
            ctx,
            "DIN Condensed Bold",
            Path::new("/System/Library/Fonts/Supplemental/DIN Condensed Bold.ttf"),
            egui::FontFamily::Name(CUBE_FONT.into()),
            Default::default(),
        ) {
            HAVE_CUBE_FONT.store(true, Ordering::Relaxed);
        }
    }
    #[cfg(windows)]
    {
        let dir = std::path::PathBuf::from(
            std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()),
        )
        .join("Fonts");
        add_system_font(
            ctx,
            "Segoe UI",
            &dir.join("segoeui.ttf"),
            egui::FontFamily::Proportional,
            Default::default(),
        );
        if add_system_font(
            ctx,
            "Segoe UI Semibold",
            &dir.join("seguisb.ttf"),
            egui::FontFamily::Name(theme::HEADING_FONT.into()),
            Default::default(),
        ) {
            theme::HAVE_HEADING_FONT.store(true, Ordering::Relaxed);
        }
        // Bahnschrift is Windows' DIN; set bold and condensed it matches
        // the macOS cube labels.
        let din = egui::FontTweak {
            coords: egui::epaint::text::VariationCoords::new([("wght", 700.0), ("wdth", 75.0)]),
            ..Default::default()
        };
        let cube = egui::FontFamily::Name(CUBE_FONT.into());
        if add_system_font(ctx, "Bahnschrift", &dir.join("bahnschrift.ttf"), cube.clone(), din)
            || add_system_font(
                ctx,
                "Segoe UI Bold",
                &dir.join("segoeuib.ttf"),
                cube,
                Default::default(),
            )
        {
            HAVE_CUBE_FONT.store(true, Ordering::Relaxed);
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = ctx;
}

/// A shortcut, written the Mac way ("⌘O", "⇧H"), in this platform's notation.
pub fn keys(text: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(target_os = "macos") {
        text.into()
    } else {
        text.replace("⇧⌘Z", "Ctrl+Y")
            .replace("⇧⌘", "Ctrl+Shift+")
            .replace('⌘', "Ctrl+")
            .replace('⇧', "Shift+")
            .into()
    }
}

pub fn setup_style(ctx: &egui::Context) {
    load_system_fonts(ctx);
    ctx.set_theme(egui::Theme::Light);
    ctx.set_visuals(theme::visuals());
    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(6.0, 4.0);
    style.spacing.button_padding = Vec2::new(12.0, 5.0);
    style.spacing.slider_rail_height = 4.0;
    style.spacing.menu_margin = egui::Margin::same(8);
    ctx.set_global_style(style);
}

fn fmt_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 10_000 {
        format!("{:.0}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

fn ms(d: std::time::Duration) -> String {
    let v = d.as_secs_f64() * 1000.0;
    if v >= 1000.0 {
        format!("{:.2} s", v / 1000.0)
    } else {
        format!("{v:.0} ms")
    }
}

pub fn draw(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    if !app.ui.initialized {
        app.ui.show_tree = true;
        app.ui.initialized = true;
    }
    toolbar(ui, app, actions);
    if app.doc.is_some() || app.loading.is_some() {
        status_bar(ui, app);
    }
    if app.ui.section_panel && app.style.section.on && app.doc.is_some() {
        section_panel(ui, app, actions);
    } else if app.ui.show_tree && app.doc.is_some() {
        tree_panel(ui, app, actions);
    }
    app.ui.central = Some(ui.available_rect_before_wrap());
    overlay(ui, app, actions);
}

fn toolbar(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    let g = theme::GAP;
    let outer = egui::Margin { left: g, right: g, top: g, bottom: 0 };
    let inner = egui::Margin::symmetric(12, 7);
    theme::card(ui, egui::Panel::top("toolbar"), outer, inner, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let gap = |ui: &mut egui::Ui| {
                    ui.add_space(6.0);
                    ui.add(egui::Separator::default().vertical().shrink(6.0));
                    ui.add_space(6.0);
                };
                if let Some(mark) = app.ui.images.mark(ui.ctx()) {
                    // As tall as the buttons, so it is centred like them.
                    let (r, _) = ui.allocate_exact_size(vec2(mark.size.x, 34.0), egui::Sense::hover());
                    egui::Image::new(mark).paint_at(ui, egui::Rect::from_center_size(r.center(), mark.size));
                    ui.add_space(8.0);
                }
                if icons::button(ui, Icon::Open, false, false, &keys("Open a STEP or Parasolid file  ⌘O"))
                    .clicked()
                {
                    actions.push(Action::Open);
                }
                let settings = icons::button(ui, Icon::Settings, false, true, "Settings");
                egui::Popup::menu(&settings).show(|ui| {
                    if ui.button("Install MCP for AI agents…").clicked() {
                        actions.push(Action::OpenMcp);
                        ui.close();
                    }
                });
                if icons::button(ui, Icon::Update, false, false, "Check for updates").clicked() {
                    actions.push(Action::OpenUpdate);
                }
                let has = app.doc.is_some();
                ui.add_enabled_ui(has, |ui| {
                    gap(ui);
                    if icons::button(ui, Icon::Fit, false, false, "Zoom to Fit  F").clicked() {
                        actions.push(Action::Fit);
                    }
                    ui.add_enabled_ui(!app.plan_view, |ui| {
                        let tip = "Section View  S";
                        if icons::button(ui, Icon::Section, app.style.section.on, false, tip).clicked() {
                            actions.push(Action::ToggleSection);
                        }
                    });
                    let views = icons::button(ui, Icon::Views, false, true, "View Orientation");
                    egui::Popup::menu(&views).show(|ui| {
                        for (v, name, key) in View::ALL {
                            if ui.add(egui::Button::new(name).shortcut_text(key)).clicked() {
                                actions.push(Action::View(v));
                                ui.close();
                            }
                        }
                    });
                    gap(ui);
                    if icons::button(ui, Icon::Edges, app.style.edges, false, "Shaded With Edges  E").clicked() {
                        app.style.edges = !app.style.edges;
                        actions.push(Action::Redraw);
                    }
                    let tip = if app.cam.ortho {
                        "Orthographic (click for perspective)  P"
                    } else {
                        "Perspective (click for orthographic)  P"
                    };
                    if icons::button(ui, Icon::Perspective, !app.cam.ortho, false, tip).clicked() {
                        app.cam.ortho = !app.cam.ortho;
                        actions.push(Action::Redraw);
                    }
                    if icons::button(ui, Icon::Tree, app.ui.show_tree, false, "Assembly tree (FeatureManager)")
                        .clicked()
                    {
                        app.ui.show_tree = !app.ui.show_tree;
                    }
                    gap(ui);
                    let any_hidden = app.flags.iter().any(|f| f & crate::render::FLAG_HIDDEN != 0);
                    ui.add_enabled_ui(any_hidden, |ui| {
                        if icons::button(ui, Icon::Eye, false, false, &keys("Show all  ⇧H")).clicked() {
                            actions.push(Action::ShowAll);
                        }
                    });
                    ui.add_enabled_ui(app.can_undo_visibility(), |ui| {
                        if icons::button(ui, Icon::Undo, false, false, &keys("Undo hide  ⌘Z")).clicked() {
                            actions.push(Action::Undo);
                        }
                    });
                    ui.add_enabled_ui(app.can_redo_visibility(), |ui| {
                        if icons::button(ui, Icon::Redo, false, false, &keys("Redo  ⇧⌘Z")).clicked() {
                            actions.push(Action::Redo);
                        }
                    });
                    ui.add_enabled_ui(!app.plan_view, |ui| {
                        let tip = "Hidden parts as see-through outlines  G";
                        if icons::button(ui, Icon::Ghost, app.ghosts, false, tip).clicked() {
                            actions.push(Action::ToggleGhosts);
                        }
                    });
                    gap(ui);
                    let (r, _) = ui.allocate_exact_size(vec2(24.0, 28.0), egui::Sense::hover());
                    let ink = if ui.is_enabled() {
                        icons::INK
                    } else {
                        theme::DISABLED
                    };
                    icons::paint(
                        ui.painter(),
                        Icon::Explode,
                        egui::Rect::from_center_size(r.center(), Vec2::splat(16.0)),
                        ink,
                    );
                    ui.add_space(4.0);
                    ui.spacing_mut().slider_width = 110.0;
                    if ui
                        .add(
                            egui::Slider::new(&mut app.style.explode, 0.0..=1.0)
                                .show_value(false)
                                .trailing_fill(true),
                        )
                        .on_hover_text("Explode: pull the parts apart")
                        .changed()
                    {
                        actions.push(Action::Redraw);
                    }
                    ui.add_space(8.0);
                    let options: Vec<(ExplodeMode, &str, &str)> = ExplodeMode::ALL
                        .iter()
                        .map(|&m| (m, m.short(), m.name()))
                        .collect();
                    if icons::segmented(ui, &mut app.ui.explode_mode, &options) {
                        actions.push(Action::ExplodeMode);
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    update_button(ui, app, actions);
                    if let Some(doc) = &app.doc {
                        let name = doc
                            .path
                            .file_name()
                            .map(|f| f.to_string_lossy().to_string())
                            .unwrap_or_default();
                        ui.add(
                            egui::Label::new(theme::heading(name, 13.5))
                                .truncate(),
                        );
                    }
                });
            });
        });
}

/// In the toolbar: an update to install, or how installing it is going.
fn update_button(ui: &mut egui::Ui, app: &AppState, actions: &mut Vec<Action>) {
    let note = |ui: &mut egui::Ui, text: String| {
        ui.add_space(6.0);
        ui.label(RichText::new(text).size(12.5).color(theme::MUTED));
        ui.add(egui::Spinner::new().size(14.0));
        ui.add_space(10.0);
    };
    match &app.update {
        Phase::Available(r) => {
            let text = format!("Update to {}", r.version);
            let b = theme::primary(&text, 12.5)
                .corner_radius(CornerRadius::same(13));
            let tip = "Downloads in the background, then restarts Stepper where you left off";
            if ui.add(b).on_hover_text(tip).clicked() {
                actions.push(Action::InstallUpdate);
            }
            ui.add_space(10.0);
        }
        Phase::Downloading(r, done) => note(ui, format!("Downloading {} · {done}%", r.version)),
        Phase::Installing(r) => note(ui, format!("Installing {}", r.version)),
        Phase::Ready(d) => note(ui, format!("Restarting into {}", d.version)),
        Phase::Restarting(v) => note(ui, format!("Restarting into {v}")),
        _ => {}
    }
}

fn status_bar(ui: &mut egui::Ui, app: &mut AppState) {
    let g = theme::GAP;
    let outer = egui::Margin { left: g, right: g, top: 0, bottom: g };
    let inner = egui::Margin::symmetric(14, 5);
    theme::card(ui, egui::Panel::bottom("status"), outer, inner, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let weak = |s: String| RichText::new(s).size(12.0).color(theme::MUTED);
                if let Some((p, t)) = &app.loading {
                    ui.spinner();
                    ui.label(weak(format!(
                        "Loading {} … {:.1} s",
                        p.file_name()
                            .map(|f| f.to_string_lossy())
                            .unwrap_or_default(),
                        t.elapsed().as_secs_f32()
                    )));
                } else if let Some(doc) = &app.doc {
                    let s = &doc.scene.stats;
                    ui.label(weak(format!("{} {:.1} MB", s.format, s.bytes as f64 / 1e6)));
                    // Mesh formats (DXF, glTF, STL, Blender) have no B-rep faces to tessellate.
                    let brep = s.tess.faces > 0;
                    let tess = if brep { format!(" · tessellate {}", ms(s.tessellate)) } else { String::new() };
                    ui.label(weak(format!(
                        "parse {}{tess} · GPU {:.0} ms · total {}",
                        ms(s.parse + s.build),
                        doc.upload_ms,
                        ms(doc.load_time)
                    )));
                    let faces = if brep { format!(" · {} faces", fmt_count(s.tess.faces as u64)) } else { String::new() };
                    ui.label(weak(format!(
                    "{} parts · {} instances{faces} · {} triangles · {} draws · {:.0} MB GPU",
                    fmt_count(s.parts as u64),
                    fmt_count(s.instances as u64),
                    fmt_count(doc.triangles),
                    doc.draw_calls,
                    doc.gpu_bytes as f64 / 1e6
                )));
                    if !s.warnings.is_empty() {
                        let n = s.warnings.len();
                        ui.label(
                            RichText::new(if n == 1 { "1 warning".to_string() } else { format!("{n} warnings") })
                                .size(12.0)
                                .color(theme::AMBER),
                        )
                        .on_hover_text(s.warnings.join("\n"));
                    }
                    if s.tess.failed_faces > 0 {
                        ui.label(
                            RichText::new(format!("{} faces skipped", s.tess.failed_faces))
                                .size(12.0)
                                .color(theme::AMBER),
                        )
                        .on_hover_text(s.tess.first_errors.join("\n"));
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(doc) = &app.doc {
                        ui.label(weak(format!("{:.1} ms", app.frame_ms.min(999.0))));
                        if let Some(n) = app.selected {
                            // Full assembly path of the selection, root first.
                            let mut path = Vec::new();
                            let mut cur = Some(n);
                            while let Some(x) = cur {
                                let node = &doc.scene.nodes[x as usize];
                                if !node.name.is_empty() {
                                    path.push(node.name.as_str());
                                }
                                cur = node.parent;
                            }
                            path.reverse();
                            ui.add(
                                egui::Label::new(
                                    RichText::new(path.join("  ›  "))
                                        .size(12.0)
                                        .color(theme::BLUE),
                                )
                                .truncate(),
                            );
                        }
                    }
                });
            });
        });
}

/// Flattened visible rows of the tree (DFS through expanded nodes).
fn visible_rows(app: &AppState, out: &mut Vec<(u32, u32)>) {
    let Some(doc) = &app.doc else { return };
    let filter = app.ui.filter.to_lowercase();
    let mut stack: Vec<(u32, u32)> = doc.scene.roots.iter().rev().map(|&r| (r, 0)).collect();
    while let Some((n, depth)) = stack.pop() {
        let node = &doc.scene.nodes[n as usize];
        if filter.is_empty() || node.name.to_lowercase().contains(&filter) {
            out.push((n, depth));
        }
        if app.ui.expanded.contains(&n) || !filter.is_empty() {
            for &c in node.children.iter().rev() {
                stack.push((c, depth + 1));
            }
        }
    }
}

fn tree_panel(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    let g = theme::GAP;
    let outer = egui::Margin { left: g, right: 0, top: g, bottom: g };
    let panel = egui::Panel::left("tree")
        .resizable(true)
        .default_size(270.0)
        .min_size(170.0);
    theme::card(ui, panel, outer, egui::Margin::same(16), |ui| {
            ui.label(theme::heading("Assembly", 17.0));
            ui.add_space(6.0);
            egui::Frame::NONE
                .fill(theme::TINT)
                .corner_radius(CornerRadius::same(17))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());
                        icons::paint(
                            ui.painter(),
                            Icon::Search,
                            egui::Rect::from_center_size(r.center(), Vec2::splat(15.0)),
                            theme::MUTED,
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut app.ui.filter)
                                .hint_text("Search parts")
                                .frame(egui::Frame::NONE)
                                .margin(egui::Margin::ZERO)
                                .min_size(Vec2::new(0.0, 18.0))
                                .align(egui::Align2::LEFT_CENTER)
                                .desired_width(f32::INFINITY),
                        );
                    });
                });
            ui.add_space(8.0);
            let mut rows = Vec::new();
            visible_rows(app, &mut rows);
            let row_h = 20.0;
            let scroll_to = app
                .ui
                .scroll_to
                .take()
                .and_then(|n| rows.iter().position(|r| r.0 == n));
            let mut sa = egui::ScrollArea::both().auto_shrink([false, false]);
            if let Some(i) = scroll_to {
                sa = sa.vertical_scroll_offset((i as f32 * (row_h + ui.spacing().item_spacing.y) - 120.0).max(0.0));
            }
            // Rows must come out exactly `row_h` tall for the scroll offsets.
            ui.spacing_mut().button_padding = Vec2::new(6.0, 1.0);
            ui.spacing_mut().interact_size.y = row_h;
            sa.show_rows(ui, row_h, rows.len(), |ui, range| {
                for &(n, depth) in &rows[range] {
                    let doc = app.doc.as_ref().unwrap();
                    let node = &doc.scene.nodes[n as usize];
                    let has_kids = !node.children.is_empty();
                    let expanded = app.ui.expanded.contains(&n);
                    let selected = app.selected == Some(n);
                    let name = if node.name.is_empty() {
                        "(unnamed)".to_string()
                    } else {
                        node.name.clone()
                    };
                    let hidden = app.is_hidden(n);
                    ui.horizontal(|ui| {
                        ui.set_height(row_h);
                        ui.add_space(depth as f32 * 14.0);
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(14.0, row_h), egui::Sense::click());
                        if has_kids {
                            let c = rect.center();
                            let col = if resp.hovered() {
                                theme::TEXT
                            } else {
                                theme::MUTED
                            };
                            let pts = if expanded {
                                vec![
                                    c + egui::vec2(-4.0, -2.5),
                                    c + egui::vec2(4.0, -2.5),
                                    c + egui::vec2(0.0, 3.0),
                                ]
                            } else {
                                vec![
                                    c + egui::vec2(-2.5, -4.0),
                                    c + egui::vec2(3.0, 0.0),
                                    c + egui::vec2(-2.5, 4.0),
                                ]
                            };
                            ui.painter()
                                .add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
                            if resp.clicked() {
                                if expanded {
                                    app.ui.expanded.remove(&n);
                                } else {
                                    app.ui.expanded.insert(n);
                                }
                            }
                        }
                        let (er, eresp) =
                            ui.allocate_exact_size(Vec2::new(18.0, row_h), egui::Sense::click());
                        let eye_color = if eresp.hovered() {
                            theme::BLUE
                        } else if hidden {
                            theme::DISABLED
                        } else {
                            icons::INK.gamma_multiply(0.75)
                        };
                        icons::paint(
                            ui.painter(),
                            if hidden { Icon::EyeOff } else { Icon::Eye },
                            egui::Rect::from_center_size(er.center(), Vec2::splat(13.0)),
                            eye_color,
                        );
                        if eresp.on_hover_text(if hidden { "Show" } else { "Hide" }).clicked() {
                            actions.push(Action::Hide(n, !hidden));
                        }
                        let mut text = RichText::new(name).size(12.5);
                        if hidden {
                            text = text.color(theme::DISABLED);
                        }
                        let r = ui.add(egui::Button::selectable(selected, text));
                        if r.clicked() {
                            actions.push(Action::Select(if selected { None } else { Some(n) }));
                        }
                        r.context_menu(|ui| {
                            if ui.button(if hidden { "Show" } else { "Hide" }).clicked() {
                                actions.push(Action::Hide(n, !hidden));
                                ui.close();
                            }
                            if ui.button("Isolate").clicked() {
                                actions.push(Action::Isolate(n));
                                ui.close();
                            }
                            if ui.button("Show all").clicked() {
                                actions.push(Action::ShowAll);
                                ui.close();
                            }
                        });
                        if r.double_clicked() && has_kids {
                            if expanded {
                                app.ui.expanded.remove(&n);
                            } else {
                                app.ui.expanded.insert(n);
                            }
                        }
                    });
                }
            });
        });
}

/// Orientation triad in the lower-left corner of `area` (the 3D view).
pub fn triad(painter: &egui::Painter, area: egui::Rect, cam: &crate::camera::Camera) {
    let c = area.left_bottom() + egui::vec2(52.0, -52.0);
    let (r, u, f) = (cam.right(), cam.up(), cam.forward());
    let axes = [
        (glam::Vec3::X, "X", Color32::from_rgb(222, 64, 64)),
        (glam::Vec3::Y, "Y", Color32::from_rgb(52, 168, 83)),
        (glam::Vec3::Z, "Z", Color32::from_rgb(48, 110, 235)),
    ];
    // Far axes first so nearer ones are drawn on top.
    let mut order: Vec<_> = axes.iter().collect();
    order.sort_by(|a, b| b.0.dot(f).total_cmp(&a.0.dot(f)));
    painter.circle_filled(c, 40.0, theme::VEIL);
    for (e, name, col) in order {
        let d = egui::vec2(e.dot(r), -e.dot(u)) * 32.0;
        let tip = c + d;
        let faded = if e.dot(f) > 0.3 {
            col.gamma_multiply(0.55)
        } else {
            *col
        };
        painter.line_segment([c, tip], Stroke::new(2.5, faded));
        painter.circle_filled(tip, 8.0, faded);
        painter.text(
            tip,
            egui::Align2::CENTER_CENTER,
            *name,
            egui::FontId::proportional(10.5),
            Color32::WHITE,
        );
    }
}

fn overlay(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    let rect = ui.max_rect();
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("stepper-overlay"),
    ));
    if app.doc.is_some() {
        if let Some(area) = app.ui.central {
            triad(&painter, area, &app.cam);
        }
        planes(ui, app);
        view_cube(ui, app, actions);
        context_menu(ui, app, actions);
    }
    if app.hover_file {
        painter.rect(
            rect.shrink(16.0),
            CornerRadius::same(14),
            theme::BLUE.gamma_multiply(0.16),
            Stroke::new(2.0, theme::BLUE),
            egui::StrokeKind::Inside,
        );
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Drop to open",
            egui::FontId::proportional(28.0),
            theme::TEXT,
        );
    } else if app.doc.is_none() && app.loading.is_none() && app.ui.mcp.is_none() && !app.ui.update && !app.ui.default_app {
        welcome(ui, app, actions);
    }
    mcp_window(ui, app, actions);
    update_window(ui, app, actions);
    default_app_window(ui, app, actions);
    if let Some(err) = app.error.clone() {
        egui::Window::new("That did not work")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
            .show(ui.ctx(), |ui| {
                ui.label(err);
                if ui.button("OK").clicked() {
                    app.error = None;
                    actions.push(Action::Redraw);
                }
            });
    }
}

/// Over the 3D view: the names of the planes shown, and the arrows that move
/// the section planes.
fn planes(ui: &mut egui::Ui, app: &AppState) {
    let Some(area) = app.ui.central else { return };
    let painter = ui
        .ctx()
        .layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::unique("planes")))
        .with_clip_rect(area);
    let ppp = ui.ctx().pixels_per_point();
    let blue = Color32::from_rgb(0x1f, 0x4f, 0xb8);
    // On white, to be read over any part.
    let label = |at: egui::Pos2, align: egui::Align2, text: String, color: Color32| {
        let text = painter.layout_no_wrap(text, egui::FontId::proportional(12.0), color);
        let r = align.anchor_size(at, text.size() + vec2(12.0, 6.0));
        painter.rect_filled(r, 7.0, Color32::WHITE);
        painter.galley(r.min + vec2(6.0, 3.0), text, color);
    };
    for p in app.style.planes.iter().flatten() {
        // At the corner highest on the screen.
        let corner = p
            .corners(0.0)
            .iter()
            .filter_map(|c| app.project(*c))
            .min_by(|a, b| a.y.total_cmp(&b.y));
        if let Some(c) = corner {
            label(egui::pos2(c.x / ppp, c.y / ppp) + vec2(0.0, -4.0), egui::Align2::CENTER_BOTTOM, crate::planes::NAMES[p.axis].into(), blue);
        }
    }
    let over = app.dragged_plane().or_else(|| {
        let p = ui.ctx().pointer_latest_pos()?;
        (!ui.ctx().is_pointer_over_egui()).then(|| app.handle_at(glam::Vec2::new(p.x, p.y) * ppp)).flatten()
    });
    for axis in 0..3 {
        let Some((a, b)) = app.plane_handle(axis) else { continue };
        let (a, b) = (egui::pos2(a.x / ppp, a.y / ppp), egui::pos2(b.x / ppp, b.y / ppp));
        let hot = over == Some(axis);
        let color = if hot { Color32::from_rgb(0xff, 0x9a, 0x1f) } else { theme::BLUE };
        let d = b - a;
        painter.circle(a, 5.5, color, Stroke::new(1.5, Color32::WHITE));
        if d.length() > 10.0 {
            let n = d.normalized();
            let side = vec2(-n.y, n.x) * 6.5;
            painter.line_segment([a + n * 6.0, b - n * 14.0], Stroke::new(if hot { 4.5 } else { 3.5 }, color));
            let head = vec![b, b - n * 17.0 + side, b - n * 17.0 - side];
            painter.add(egui::Shape::convex_polygon(head, color, Stroke::new(1.0, Color32::WHITE)));
        }
        if hot {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            label(b + vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, format!("{:.2} mm", app.style.section.cuts[axis].at), theme::TEXT);
        }
    }
}

/// The section view's settings, where the tree was: as SolidWorks has them,
/// with a check mark to accept, a cross to cancel, and up to three sections.
fn section_panel(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    let Some((lo, hi)) = app.section_range() else { return };
    app.ui.section_order = crate::section::order(app.ui.section_order, &app.style.section);
    let order = app.ui.section_order;
    let used = app.style.section.cuts.iter().filter(|c| c.on).count();
    let g = theme::GAP;
    let outer = egui::Margin { left: g, right: 0, top: g, bottom: g };
    let panel = egui::Panel::left("tree").resizable(true).default_size(270.0).min_size(170.0);
    theme::card(ui, panel, outer, egui::Margin::same(16), |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::hover());
            icons::paint(ui.painter(), Icon::Section, r.shrink(3.0), icons::INK);
            ui.label(theme::heading("Section View", 17.0));
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (icon, color, keep, tip) in [
                (Icon::Check, theme::GREEN, true, "OK: keep this view  Enter"),
                (Icon::Cross, theme::RED, false, "Cancel  Esc"),
            ] {
                let (r, resp) = ui.allocate_exact_size(vec2(38.0, 30.0), egui::Sense::click());
                let fill = if resp.hovered() { theme::TINT_HOVER } else { theme::TINT };
                ui.painter().rect_filled(r, 10.0, fill);
                icons::paint(ui.painter(), icon, egui::Rect::from_center_size(r.center(), Vec2::splat(15.0)), color);
                if resp.on_hover_text(tip).clicked() {
                    actions.push(Action::CloseSection(keep));
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for k in 0..3 {
                let axis = order[k];
                let mut on = k < used.max(1);
                let title = theme::heading(format!("Section {}", k + 1), 13.5);
                if k == 0 {
                    ui.label(title);
                } else {
                    // In turn: Section 3 needs Section 2.
                    ui.add_enabled_ui(k <= used, |ui| {
                        if ui.checkbox(&mut on, title).changed() {
                            actions.push(Action::SectionAxis(axis));
                        }
                    });
                }
                if k >= used {
                    ui.add_space(4.0);
                    continue;
                }
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (a, name) in crate::planes::ORDER.into_iter().zip(["Front", "Top", "Right"]) {
                        let taken = a != axis && app.style.section.cuts[a].on;
                        ui.add_enabled_ui(!taken, |ui| {
                            let b = egui::Button::selectable(a == axis, RichText::new(name).size(12.5))
                                .min_size(vec2(54.0, 26.0));
                            if ui.add(b).on_hover_text(crate::planes::NAMES[a]).clicked() && a != axis {
                                actions.push(Action::SectionPlane(k, a));
                            }
                        });
                    }
                });
                let cut = &mut app.style.section.cuts[axis];
                let was = *cut;
                ui.horizontal(|ui| {
                    if icons::button(ui, Icon::Flip, cut.flip, false, "Reverse Section Direction").clicked() {
                        cut.flip = !cut.flip;
                    }
                    let step = ((hi[axis] - lo[axis]) / 400.0).max(1e-4) as f64;
                    ui.add_sized(
                        [100.0, 26.0],
                        egui::DragValue::new(&mut cut.at).speed(step).max_decimals(2).suffix(" mm"),
                    )
                    .on_hover_text(format!(
                        "Offset along {}, from the origin. Drag, or click to type",
                        crate::section::AXES[axis]
                    ));
                });
                ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(60.0);
                ui.add(
                    egui::Slider::new(&mut cut.at, lo[axis]..=hi[axis])
                        .show_value(false)
                        .clamping(egui::SliderClamping::Never),
                );
                if *cut != was {
                    actions.push(Action::Redraw);
                }
                ui.separator();
            }
            ui.add_space(6.0);
            let tip = "Drag the arrows in the view to move a plane.";
            ui.label(RichText::new(tip).size(12.0).color(theme::MUTED));
        });
    });
}

/// The empty window: what to do first.
fn welcome(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    let center = app.ui.central.unwrap_or(ui.max_rect()).center();
    egui::Area::new(egui::Id::unique("welcome"))
        .order(egui::Order::Middle)
        .pivot(egui::Align2::CENTER_CENTER)
        .fixed_pos(center)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(Color32::WHITE)
                .corner_radius(CornerRadius::same(30))
                .shadow(theme::SHADOW)
                .inner_margin(egui::Margin::symmetric(40, 36))
                .show(ui, |ui| {
                    const W: f32 = 360.0;
                    ui.set_width(W);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if let Some(logo) = app.ui.images.logo(ui.ctx()) {
                        ui.add(egui::Image::new((logo.id, logo.size * 0.42)));
                    }
                    ui.add_space(26.0);
                    ui.label(theme::heading("What would you like to open?", 25.0));
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(keys("STEP, Parasolid (.x_t), DXF, GLB, STL or Blender.\nYou can also drop a file here, or press ⌘O."))
                            .size(14.0)
                            .color(theme::MUTED),
                    );
                    ui.add_space(24.0);
                    let open = theme::primary("Open a file", 16.0)
                        .corner_radius(CornerRadius::same(18));
                    if ui.add_sized([W, 52.0], open).clicked() {
                        actions.push(Action::Open);
                    }
                });
        });
}

/// "Install MCP": one row per agent on this computer, and the settings to
/// paste into any other.
fn mcp_window(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    let Some(panel) = &mut app.ui.mcp else { return };
    let red = theme::RED;
    let id = egui::Id::unique("mcp-window");
    let modal = egui::Modal::new(id)
        .area(egui::Modal::default_area(id).fade_in(false))
        .backdrop_color(theme::TEXT.gamma_multiply(0.28))
        .frame(egui::Frame::window(ui.style()).inner_margin(26));
    let resp = modal.show(ui.ctx(), |ui| {
        const W: f32 = 400.0;
        ui.set_width(W);
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.label(theme::heading("Install MCP", 21.0));
        ui.label(
            "Lets an AI agent open, inspect and render your CAD files with Stepper. \
             The agent starts Stepper in the background when it needs it.",
        );
        ui.separator();
        let mut any = false;
        for row in panel.agents.iter().filter(|r| r.status != Status::Absent) {
            any = true;
            ui.horizontal(|ui| {
                icons::agent_tile(ui, row.agent, 28.0);
                ui.add_space(4.0);
                ui.label(RichText::new(row.agent.name()).color(theme::TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if row.busy {
                        ui.add(egui::Spinner::new().size(16.0));
                        return;
                    }
                    let text = match row.status {
                        Status::Installed => "Reinstall",
                        Status::OtherCopy => "Use this copy",
                        _ => "Install",
                    };
                    if ui.button(text).clicked() {
                        actions.push(Action::InstallMcp(row.agent));
                    }
                    if row.status == Status::Installed {
                        ui.label(RichText::new("Installed").color(theme::GREEN));
                    } else if row.status == Status::OtherCopy {
                        ui.label("Uses another copy of Stepper");
                    }
                });
            });
            match &row.result {
                Some(Ok(())) => {
                    ui.label(format!("Restart {} to start using it.", row.agent.name()));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(format!("Not installed: {e}")).color(red));
                }
                None => {}
            }
        }
        if !any {
            ui.label("Claude Code, Claude Desktop, Codex and Cursor were not found on this computer.");
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .button("Copy settings for another agent")
                .on_hover_text("JSON to paste into the agent's MCP settings")
                .clicked()
            {
                panel.copied = Some(crate::mcp::install::settings_json().map(|t| ui.ctx().copy_text(t)));
            }
            match &panel.copied {
                Some(Ok(())) => {
                    ui.label("Copied");
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).color(red));
                }
                None => {}
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(theme::primary("Done", 13.5)).clicked()
            })
            .inner
        })
        .inner
    });
    if resp.inner || resp.should_close() {
        app.ui.mcp = None;
        actions.push(Action::Redraw);
    }
}

/// "Software update": what the last check found, and what became of it.
fn update_window(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    if !app.ui.update {
        return;
    }
    let id = egui::Id::unique("update-window");
    let modal = egui::Modal::new(id)
        .area(egui::Modal::default_area(id).fade_in(false))
        .backdrop_color(theme::TEXT.gamma_multiply(0.28))
        .frame(egui::Frame::window(ui.style()).inner_margin(26));
    let resp = modal.show(ui.ctx(), |ui| {
        ui.set_width(380.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.label(theme::heading("Software update", 21.0));
        let ours = env!("CARGO_PKG_VERSION");
        let working = |ui: &mut egui::Ui, text: String| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(text);
            });
        };
        // This copy may be unable to replace itself.
        let stuck = crate::update::install_target().err();
        match &app.update {
            Phase::Idle | Phase::Checking => working(ui, "Checking…".into()),
            Phase::UpToDate => {
                ui.label(format!("Stepper {ours} is the latest version."));
            }
            Phase::Available(r) => {
                ui.label(format!("Stepper {} is available. You have {ours}.", r.version));
                match &stuck {
                    Some(why) => {
                        ui.label(format!("It cannot be installed from here: {why}."));
                    }
                    None => {
                        ui.label("It downloads in the background. Then Stepper restarts, with your file as you left it.");
                    }
                }
                ui.hyperlink_to("What's new", &r.page);
            }
            Phase::Downloading(r, done) => working(ui, format!("Downloading {} · {done}%", r.version)),
            Phase::Installing(r) => working(ui, format!("Installing {}", r.version)),
            Phase::Ready(d) => working(ui, format!("Restarting into {}", d.version)),
            Phase::Restarting(v) => working(ui, format!("Restarting into {v}")),
            Phase::HandedOver => {}
            Phase::Failed(e) => {
                ui.label(RichText::new(e).color(theme::RED));
                ui.hyperlink_to("Download it from the web", crate::update::PAGE);
            }
        }
        ui.separator();
        let mut auto = crate::update::automatic();
        if ui.checkbox(&mut auto, "Check for updates automatically").changed() {
            crate::update::set_automatic(auto);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let main = |text| theme::primary(text, 13.5);
            match &app.update {
                Phase::Available(r) => {
                    if stuck.is_some() {
                        if ui.add(main("Download")).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(&r.page));
                        }
                    } else if ui.add(main("Update and restart")).clicked() {
                        actions.push(Action::InstallUpdate);
                    }
                    ui.button("Later").clicked()
                }
                Phase::Failed(_) => {
                    if ui.add(main("Try again")).clicked() {
                        actions.push(Action::CheckUpdate);
                    }
                    ui.button("Close").clicked()
                }
                _ => ui.add(main("Done")).clicked(),
            }
        })
        .inner
    });
    if resp.inner || resp.should_close() {
        app.ui.update = false;
        actions.push(Action::Redraw);
    }
}

/// Windows, once: open CAD files with Stepper from now on?
fn default_app_window(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    // One window at a time.
    if !app.ui.default_app || app.ui.update || app.ui.mcp.is_some() {
        return;
    }
    let id = egui::Id::unique("default-app-window");
    let modal = egui::Modal::new(id)
        .area(egui::Modal::default_area(id).fade_in(false))
        .backdrop_color(theme::TEXT.gamma_multiply(0.28))
        .frame(egui::Frame::window(ui.style()).inner_margin(26));
    let resp = modal.show(ui.ctx(), |ui| {
        ui.set_width(380.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.label(theme::heading("Open CAD files with Stepper?", 21.0));
        ui.label("Make Stepper the default, and a double-click on a STEP, Parasolid, DXF, GLB or STL file opens it here.");
        ui.label("Windows Settings opens next. Pick Stepper there for the file types you want.");
        ui.add_space(6.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let yes = ui.add(theme::primary("Open Settings", 13.5)).clicked();
            if yes {
                actions.push(Action::ChooseDefault);
            }
            ui.button("Not now").clicked() || yes
        })
        .inner
    });
    if resp.inner || resp.should_close() {
        app.ui.default_app = false;
        actions.push(Action::Redraw);
    }
}

/// Right-click menu for the part under the cursor (or empty space).
fn context_menu(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    let Some(menu) = &app.ui.menu else { return };
    let (pos, node) = (menu.pos, menu.node);
    let Some(doc) = &app.doc else { return };
    let name = node.map(|n| {
        let s = &doc.scene.nodes[n as usize].name;
        if s.is_empty() { "(unnamed)".to_string() } else { s.clone() }
    });
    let any_hidden = app.flags.iter().any(|f| f & crate::render::FLAG_HIDDEN != 0);
    let resp = egui::Area::new(egui::Id::unique("context-menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .constrain(true)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                const W: f32 = 180.0;
                ui.set_width(W);
                ui.spacing_mut().button_padding = Vec2::new(8.0, 4.0);
                let item = |ui: &mut egui::Ui, text: &str, shortcut: &str, enabled: bool| {
                    ui.add_enabled(
                        enabled,
                        egui::Button::new(text)
                            .shortcut_text(shortcut)
                            .frame_when_inactive(false)
                            .min_size(Vec2::new(W, 0.0)),
                    )
                    .clicked()
                };
                if app.style.section.on && !app.ui.section_panel {
                    if item(ui, "Section View Properties", "", true) {
                        actions.push(Action::EditSection);
                        actions.push(Action::CloseMenu);
                    }
                    ui.separator();
                }
                if let (Some(n), Some(name)) = (node, &name) {
                    ui.add(
                        egui::Label::new(RichText::new(name).size(11.5).color(theme::MUTED))
                            .truncate(),
                    );
                    ui.separator();
                    if item(ui, "Hide", "", true) {
                        actions.push(Action::Hide(n, true));
                        if app.selected == Some(n) {
                            actions.push(Action::Select(None));
                        }
                        actions.push(Action::CloseMenu);
                    }
                    if item(ui, "Isolate", "", true) {
                        actions.push(Action::Isolate(n));
                        actions.push(Action::CloseMenu);
                    }
                    if item(ui, "Select", "", app.selected != Some(n)) {
                        actions.push(Action::Select(Some(n)));
                        actions.push(Action::CloseMenu);
                    }
                    ui.separator();
                }
                if item(ui, "Show all", &keys("⇧H"), any_hidden) {
                    actions.push(Action::ShowAll);
                    actions.push(Action::CloseMenu);
                }
                if item(ui, "Undo", &keys("⌘Z"), app.can_undo_visibility()) {
                    actions.push(Action::Undo);
                    actions.push(Action::CloseMenu);
                }
                if item(ui, "Zoom to Fit", "F", true) {
                    actions.push(Action::Fit);
                    actions.push(Action::CloseMenu);
                }
            });
        });
    // A press anywhere else dismisses it (presses over the 3D view are
    // handled, and swallowed, by the app).
    let outside = ui.ctx().input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !resp.response.rect.contains(p))
    });
    if outside {
        actions.push(Action::CloseMenu);
    }
}

/// Cube faces: outward normal, label right / up directions (as seen from the
/// matching standard view), label.
const CUBE_FACES: [(Vec3, Vec3, Vec3, &str); 6] = [
    (Vec3::X, Vec3::Y, Vec3::Z, "RIGHT"),
    (Vec3::NEG_X, Vec3::NEG_Y, Vec3::Z, "LEFT"),
    (Vec3::Y, Vec3::NEG_X, Vec3::Z, "BACK"),
    (Vec3::NEG_Y, Vec3::X, Vec3::Z, "FRONT"),
    (Vec3::Z, Vec3::X, Vec3::Y, "TOP"),
    (Vec3::NEG_Z, Vec3::X, Vec3::NEG_Y, "BOTTOM"),
];

fn point_in_convex(q: egui::Pos2, poly: &[egui::Pos2]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let c = (b - a).x * (q - a).y - (b - a).y * (q - a).x;
        if c != 0.0 {
            if sign != 0.0 && c.signum() != sign {
                return false;
            }
            sign = c.signum();
        }
    }
    true
}

/// Orientation cube in the top-right corner of the 3D view. It turns with
/// the camera; click a face, edge or corner to look from there, drag it to
/// orbit.
fn view_cube(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    let Some(area) = app.ui.central else { return };
    let size = Vec2::new(140.0, 148.0);
    let origin = area.right_top() + Vec2::new(-size.x - 8.0, 8.0);
    let (r, u, f) = (app.cam.right(), app.cam.up(), app.cam.forward());
    // Mild perspective: eye at D half-sizes from the cube centre.
    const D: f32 = 7.0;
    const HALF: f32 = 34.0;
    // Face cells: |s| or |t| beyond this is an edge / corner region.
    const E: f32 = 0.6;
    let family = if HAVE_CUBE_FONT.load(Ordering::Relaxed) {
        egui::FontFamily::Name(CUBE_FONT.into())
    } else {
        egui::FontFamily::Proportional
    };
    egui::Area::new(egui::Id::unique("view-cube"))
        .order(egui::Order::Foreground)
        .fixed_pos(origin)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
            let c = rect.center() - Vec2::new(0.0, 6.0);
            let proj = |p: Vec3| -> egui::Pos2 {
                let k = D / (D + p.dot(f));
                c + Vec2::new(p.dot(r), -p.dot(u)) * HALF * k
            };
            let painter = ui.painter();
            // How directly a face looks at the viewer; > 0 means visible.
            let facing = |n: Vec3| -n.dot(f) - 1.0 / D;

            // Cells of the visible faces, with the view direction each picks.
            let span = |i: i32| match i {
                -1 => (-1.0, -E),
                0 => (-E, E),
                _ => (E, 1.0),
            };
            let mut cells: Vec<([egui::Pos2; 4], Vec3)> = Vec::new();
            for &(n, a, b, _) in &CUBE_FACES {
                if facing(n) <= 0.0 {
                    continue;
                }
                for i in -1..=1 {
                    for j in -1..=1 {
                        let ((s0, s1), (t0, t1)) = (span(i), span(j));
                        let q = |s: f32, t: f32| proj(n + a * s + b * t);
                        cells.push((
                            [q(s0, t0), q(s1, t0), q(s1, t1), q(s0, t1)],
                            n + a * i as f32 + b * j as f32,
                        ));
                    }
                }
            }
            let hovered = resp
                .hover_pos()
                .filter(|_| !resp.dragged())
                .and_then(|p| cells.iter().find(|(q, _)| point_in_convex(p, q)))
                .map(|(_, d)| *d);

            // Soft shadow on a ground plane below the cube.
            let up_z = u.z.clamp(0.0, 1.0);
            if up_z > 0.05 {
                let g = [(-1.1, -1.1), (1.1, -1.1), (1.1, 1.1), (-1.1, 1.1)]
                    .map(|(x, y)| proj(Vec3::new(x, y, -1.55)));
                let mid = egui::pos2(
                    g.iter().map(|p| p.x).sum::<f32>() / 4.0,
                    g.iter().map(|p| p.y).sum::<f32>() / 4.0,
                );
                for l in 0..6 {
                    let k = 1.0 + l as f32 * 0.07;
                    let pts = g.iter().map(|p| mid + (*p - mid) * k).collect();
                    let a = (9.0 * up_z) as u8;
                    painter.add(egui::Shape::convex_polygon(
                        pts,
                        Color32::from_black_alpha(a),
                        Stroke::NONE,
                    ));
                }
            }

            // Faces.
            let light = (-f * 0.5 + u * 0.8 - r * 0.25).normalize();
            for &(n, a, b, _) in &CUBE_FACES {
                if facing(n) <= 0.0 {
                    continue;
                }
                let l = n.dot(light).max(0.0);
                let gray = (236.0 + 19.0 * l).min(255.0) as u8;
                let pts = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                    .map(|(s, t)| proj(n + a * s + b * t))
                    .to_vec();
                painter.add(egui::Shape::convex_polygon(
                    pts,
                    Color32::from_rgb(gray - 6, gray - 3, gray),
                    Stroke::NONE,
                ));
            }
            if let Some(d) = hovered {
                for (q, cd) in &cells {
                    if *cd == d {
                        painter.add(egui::Shape::convex_polygon(
                            q.to_vec(),
                            theme::BLUE.gamma_multiply(0.4),
                            Stroke::NONE,
                        ));
                    }
                }
            }

            // Dashed edges of the visible faces.
            let edge_stroke = Stroke::new(1.2, Color32::from_rgb(0xb4, 0xc0, 0xd2));
            for axis in 0..3 {
                for (sa, sb) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    let (ea, eb) = (
                        Vec3::AXES[(axis + 1) % 3] * sa,
                        Vec3::AXES[(axis + 2) % 3] * sb,
                    );
                    if facing(ea) <= 0.0 && facing(eb) <= 0.0 {
                        continue;
                    }
                    let e = Vec3::AXES[axis];
                    let (p0, p1) = (proj(ea + eb - e), proj(ea + eb + e));
                    painter.extend(egui::Shape::dashed_line(&[p0, p1], edge_stroke, 6.0, 3.5));
                }
            }

            // Labels, mapped onto the faces (so they turn and foreshorten).
            let galleys: Vec<_> = CUBE_FACES
                .iter()
                .map(|(_, _, _, text)| {
                    painter.layout_no_wrap(
                        text.to_string(),
                        egui::FontId::new(20.0, family.clone()),
                        Color32::WHITE,
                    )
                })
                .collect();
            let scale = galleys
                .iter()
                .map(|g| (1.5 / g.mesh_bounds.width()).min(0.6 / g.mesh_bounds.height()))
                .fold(f32::INFINITY, f32::min);
            let [tw, th] = ui.ctx().fonts(|fonts| fonts.font_image_resolution());
            let uv = Vec2::new(1.0 / tw as f32, 1.0 / th as f32);
            let mut mesh = egui::Mesh::default();
            for ((n, a, b, _), galley) in CUBE_FACES.iter().zip(&galleys) {
                let fade = (facing(*n) * 4.0).clamp(0.0, 1.0);
                if fade <= 0.0 {
                    continue;
                }
                let col = Color32::from_rgba_unmultiplied(0x5a, 0x68, 0x82, (235.0 * fade) as u8);
                let mid = galley.mesh_bounds.center();
                for row in &galley.rows {
                    let base = mesh.vertices.len() as u32;
                    let m = &row.visuals.mesh;
                    mesh.indices.extend(m.indices.iter().map(|i| i + base));
                    mesh.vertices.extend(m.vertices.iter().map(|v| {
                        let gp = row.pos + v.pos.to_vec2();
                        let (s, t) = ((gp.x - mid.x) * scale, (mid.y - gp.y) * scale);
                        egui::epaint::Vertex {
                            pos: proj(*n * 1.001 + *a * s + *b * t),
                            uv: egui::pos2(v.uv.x * uv.x, v.uv.y * uv.y),
                            color: col,
                        }
                    }));
                }
            }
            painter.add(egui::Shape::mesh(mesh));

            if hovered.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.dragged() {
                actions.push(Action::Orbit(resp.drag_delta()));
            } else if resp.clicked()
                && let Some(d) = hovered
            {
                actions.push(Action::ViewFrom(d));
            }
        });
}
