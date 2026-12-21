//! egui overlay: toolbar, assembly tree, status bar, empty/loading/drop states.
//! Kept deliberately light: the tree is virtualized, so even assemblies with
//! tens of thousands of nodes cost only the visible rows per frame.

use crate::AppState;
use crate::camera::View;
use egui::{Align, Color32, CornerRadius, Layout, RichText, Stroke, Vec2};
use std::collections::HashSet;

pub enum Action {
    Open,
    Fit,
    View(View),
    Select(Option<u32>),
    Hide(u32, bool),
    ShowAll,
    #[allow(dead_code)]
    Quit,
    Redraw,
}

#[derive(Default)]
pub struct UiState {
    pub expanded: HashSet<u32>,
    pub show_tree: bool,
    pub scroll_to: Option<u32>,
    pub filter: String,
    /// Area left for the 3D view after panels, in points.
    pub central: Option<egui::Rect>,
    initialized: bool,
}

pub fn setup_style(ctx: &egui::Context) {
    // Native look: use the system UI font (San Francisco) when available;
    // the bundled egui fonts stay as fallbacks for symbols.
    #[cfg(target_os = "macos")]
    if let Ok(bytes) = std::fs::read("/System/Library/Fonts/SFNS.ttf") {
        use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
        ctx.add_font(FontInsert {
            name: "SF".into(),
            data: egui::FontData::from_owned(bytes),
            families: vec![InsertFontFamily {
                family: egui::FontFamily::Proportional,
                priority: FontPriority::Highest,
            }],
        });
    }
    ctx.set_visuals(egui::Visuals::light());
    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(6.0, 4.0);
    style.spacing.button_padding = Vec2::new(8.0, 3.0);
    style.visuals.widgets.inactive.corner_radius = CornerRadius::same(5);
    style.visuals.widgets.hovered.corner_radius = CornerRadius::same(5);
    style.visuals.widgets.active.corner_radius = CornerRadius::same(5);
    style.visuals.panel_fill = Color32::from_rgba_unmultiplied(246, 247, 249, 250);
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
    status_bar(ui, app);
    if app.ui.show_tree && app.doc.is_some() {
        tree_panel(ui, app, actions);
    }
    app.ui.central = Some(ui.available_rect_before_wrap());
    overlay(ui, app, actions);
}

fn toolbar(ui: &mut egui::Ui, app: &mut AppState, actions: &mut Vec<Action>) {
    egui::Panel::top("toolbar")
        .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 5)))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .button("Open…")
                    .on_hover_text("Open a STEP or Parasolid file (⌘O)")
                    .clicked()
                {
                    actions.push(Action::Open);
                }
                ui.separator();
                let has = app.doc.is_some();
                ui.add_enabled_ui(has, |ui| {
                    if ui
                        .button("Fit")
                        .on_hover_text("Fit all (F / double-click)")
                        .clicked()
                    {
                        actions.push(Action::Fit);
                    }
                    for (v, name, key) in View::ALL {
                        if ui
                            .button(name)
                            .on_hover_text(format!("{name} view ({key})"))
                            .clicked()
                        {
                            actions.push(Action::View(v));
                        }
                    }
                    ui.separator();
                    if ui
                        .toggle_value(&mut app.style.edges, "Edges")
                        .on_hover_text("Show B-rep edges (E)")
                        .changed()
                    {
                        actions.push(Action::Redraw);
                    }
                    let mut persp = !app.cam.ortho;
                    if ui
                        .toggle_value(&mut persp, "Perspective")
                        .on_hover_text("Perspective / orthographic (P)")
                        .changed()
                    {
                        app.cam.ortho = !persp;
                        actions.push(Action::Redraw);
                    }
                    ui.toggle_value(&mut app.ui.show_tree, "Tree");
                    if ui
                        .button("Show all")
                        .on_hover_text("Unhide everything (⇧H)")
                        .clicked()
                    {
                        actions.push(Action::ShowAll);
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(doc) = &app.doc {
                        let name = doc
                            .path
                            .file_name()
                            .map(|f| f.to_string_lossy().to_string())
                            .unwrap_or_default();
                        ui.label(RichText::new(name).strong());
                    }
                });
            });
        });
}

fn status_bar(ui: &mut egui::Ui, app: &mut AppState) {
    egui::Panel::bottom("status")
        .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 3)))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let weak = |s: String| RichText::new(s).size(12.0).color(Color32::from_gray(70));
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
                    ui.label(weak(format!(
                        "parse {} · tessellate {} · GPU {:.0} ms · total {}",
                        ms(s.parse + s.build),
                        ms(s.tessellate),
                        doc.upload_ms,
                        ms(doc.load_time)
                    )));
                    ui.label(weak(format!(
                    "{} parts · {} instances · {} faces · {} triangles · {} draws · {:.0} MB GPU",
                    fmt_count(s.parts as u64),
                    fmt_count(s.instances as u64),
                    fmt_count(s.tess.faces as u64),
                    fmt_count(doc.triangles),
                    doc.draw_calls,
                    doc.gpu_bytes as f64 / 1e6
                )));
                    if s.tess.failed_faces > 0 {
                        ui.label(
                            RichText::new(format!("{} faces skipped", s.tess.failed_faces))
                                .size(12.0)
                                .color(Color32::from_rgb(170, 100, 0)),
                        )
                        .on_hover_text(s.tess.first_errors.join("\n"));
                    }
                } else {
                    ui.label(weak("Drop a .step / .stp / .x_t file, or press ⌘O".into()));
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
                            ui.label(
                                RichText::new(path.join("  ›  "))
                                    .size(12.0)
                                    .color(Color32::from_rgb(25, 90, 200)),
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
    egui::Panel::left("tree")
        .resizable(true)
        .default_size(260.0)
        .min_size(160.0)
        .show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Assembly").strong());
                ui.add(
                    egui::TextEdit::singleline(&mut app.ui.filter)
                        .hint_text("filter")
                        .desired_width(f32::INFINITY),
                );
            });
            ui.separator();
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
                sa = sa.vertical_scroll_offset((i as f32 * row_h - 120.0).max(0.0));
            }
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
                                Color32::from_gray(30)
                            } else {
                                Color32::from_gray(110)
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
                        let eye = if hidden { "◯" } else { "●" };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(eye).size(10.0).color(if hidden {
                                    Color32::GRAY
                                } else {
                                    Color32::from_rgb(40, 110, 220)
                                }))
                                .frame(false),
                            )
                            .on_hover_text(if hidden { "Show" } else { "Hide" })
                            .clicked()
                        {
                            actions.push(Action::Hide(n, !hidden));
                        }
                        let mut text = RichText::new(name).size(12.5);
                        if hidden {
                            text = text.color(Color32::GRAY);
                        }
                        let r = ui.add(egui::Button::selectable(selected, text));
                        if r.clicked() {
                            actions.push(Action::Select(if selected { None } else { Some(n) }));
                        }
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

/// Orientation triad in the lower-left corner of the 3D view.
fn triad(painter: &egui::Painter, app: &AppState) {
    let Some(area) = app.ui.central else { return };
    let c = area.left_bottom() + egui::vec2(52.0, -52.0);
    let (r, u, f) = (app.cam.right(), app.cam.up(), app.cam.forward());
    let axes = [
        (glam::Vec3::X, "X", Color32::from_rgb(222, 64, 64)),
        (glam::Vec3::Y, "Y", Color32::from_rgb(52, 168, 83)),
        (glam::Vec3::Z, "Z", Color32::from_rgb(48, 110, 235)),
    ];
    // Far axes first so nearer ones are drawn on top.
    let mut order: Vec<_> = axes.iter().collect();
    order.sort_by(|a, b| b.0.dot(f).total_cmp(&a.0.dot(f)));
    painter.circle_filled(c, 40.0, Color32::from_rgba_unmultiplied(255, 255, 255, 40));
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
        triad(&painter, app);
    }
    if app.hover_file {
        painter.rect(
            rect.shrink(16.0),
            CornerRadius::same(14),
            Color32::from_rgba_unmultiplied(40, 110, 220, 40),
            Stroke::new(2.0, Color32::from_rgb(40, 110, 220)),
            egui::StrokeKind::Inside,
        );
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Drop to open",
            egui::FontId::proportional(28.0),
            Color32::from_rgb(30, 80, 170),
        );
    } else if app.doc.is_none() && app.loading.is_none() {
        painter.text(
            rect.center() - egui::vec2(0.0, 18.0),
            egui::Align2::CENTER_CENTER,
            "Stepper",
            egui::FontId::proportional(34.0),
            Color32::from_gray(60),
        );
        painter.text(
            rect.center() + egui::vec2(0.0, 22.0),
            egui::Align2::CENTER_CENTER,
            "Drop a STEP or Parasolid (.x_t) file here, or press ⌘O",
            egui::FontId::proportional(15.0),
            Color32::from_gray(80),
        );
    }
    if let Some(err) = app.error.clone() {
        egui::Window::new("Could not open file")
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
