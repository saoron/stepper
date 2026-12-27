//! Toolbar icons, drawn as vector strokes on a 16×16 grid (crisp at any
//! scale, nothing to load), and the icon button / segmented control styles.

use crate::theme;
use egui::epaint::PathShape;
use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Open,
    Fit,
    Views,
    Edges,
    Perspective,
    Tree,
    Eye,
    EyeOff,
    Undo,
    Redo,
    Explode,
    Section,
    Ghost,
    Settings,
    Search,
    Flip,
    Update,
    Check,
    Cross,
}

/// Icon color when idle.
pub const INK: Color32 = theme::SOFT;

pub fn paint(p: &Painter, icon: Icon, rect: Rect, color: Color32) {
    let s = rect.width() / 16.0;
    let at = |x: f32, y: f32| pos2(rect.min.x + x * s, rect.min.y + y * s);
    let st = Stroke::new(1.4 * s, color);
    let line = |pts: &[(f32, f32)]| {
        p.add(PathShape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), st));
    };
    let closed = |pts: &[(f32, f32)]| {
        p.add(PathShape::closed_line(
            pts.iter().map(|&(x, y)| at(x, y)).collect(),
            st,
        ));
    };
    // Quadratic curve a -> b with control c, as a polyline.
    let quad = |a: (f32, f32), c: (f32, f32), b: (f32, f32)| -> Vec<Pos2> {
        (0..=12)
            .map(|i| {
                let t = i as f32 / 12.0;
                let u = 1.0 - t;
                at(
                    u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
                    u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
                )
            })
            .collect()
    };
    // Arc around (cx, cy), angles in degrees (0 = +x, 90 = down).
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| -> Vec<Pos2> {
        (0..=12)
            .map(|i| {
                let a = (a0 + (a1 - a0) * i as f32 / 12.0).to_radians();
                at(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    };
    match icon {
        Icon::Open => closed(&[
            (1.5, 3.5),
            (6.0, 3.5),
            (7.5, 5.25),
            (14.5, 5.25),
            (14.5, 12.75),
            (1.5, 12.75),
        ]),
        Icon::Fit => {
            line(&[(1.75, 5.5), (1.75, 1.75), (5.5, 1.75)]);
            line(&[(10.5, 1.75), (14.25, 1.75), (14.25, 5.5)]);
            line(&[(14.25, 10.5), (14.25, 14.25), (10.5, 14.25)]);
            line(&[(5.5, 14.25), (1.75, 14.25), (1.75, 10.5)]);
            p.rect_filled(Rect::from_min_max(at(6.25, 6.25), at(9.75, 9.75)), s, color);
        }
        Icon::Views => {
            closed(&[
                (8.0, 1.5),
                (14.0, 4.75),
                (14.0, 11.25),
                (8.0, 14.5),
                (2.0, 11.25),
                (2.0, 4.75),
            ]);
            line(&[(2.0, 4.75), (8.0, 8.0), (14.0, 4.75)]);
            line(&[(8.0, 8.0), (8.0, 14.5)]);
        }
        Icon::Edges => {
            closed(&[(3.0, 3.0), (13.0, 3.0), (13.0, 13.0), (3.0, 13.0)]);
            for (x, y) in [(3.0, 3.0), (13.0, 3.0), (13.0, 13.0), (3.0, 13.0)] {
                p.circle_filled(at(x, y), 1.9 * s, color);
            }
        }
        Icon::Perspective => {
            closed(&[(5.0, 3.0), (11.0, 3.0), (14.5, 13.0), (1.5, 13.0)]);
            line(&[(8.0, 3.0), (8.0, 13.0)]);
            line(&[(3.4, 7.6), (12.6, 7.6)]);
        }
        Icon::Tree => {
            p.rect_stroke(
                Rect::from_min_max(at(1.5, 2.5), at(14.5, 13.5)),
                2.0 * s,
                st,
                egui::StrokeKind::Middle,
            );
            line(&[(6.0, 2.5), (6.0, 13.5)]);
            line(&[(3.0, 5.5), (4.5, 5.5)]);
            line(&[(3.0, 8.0), (4.5, 8.0)]);
        }
        Icon::Eye | Icon::EyeOff => {
            p.add(PathShape::line(quad((1.0, 8.0), (8.0, 1.0), (15.0, 8.0)), st));
            p.add(PathShape::line(quad((1.0, 8.0), (8.0, 15.0), (15.0, 8.0)), st));
            p.circle_stroke(at(8.0, 8.0), 2.2 * s, st);
            if icon == Icon::EyeOff {
                line(&[(2.5, 13.5), (13.5, 2.5)]);
            }
        }
        Icon::Undo | Icon::Redo => {
            let m = |x: f32| if icon == Icon::Undo { x } else { 16.0 - x };
            line(&[(m(6.0), 9.3), (m(2.7), 6.0), (m(6.0), 2.7)]);
            line(&[(m(2.7), 6.0), (m(9.7), 6.0)]);
            let (a0, a1) = if icon == Icon::Undo {
                (-90.0, 90.0)
            } else {
                (270.0, 90.0)
            };
            p.add(PathShape::line(arc(m(9.7), 9.65, 3.65, a0, a1), st));
            line(&[(m(9.7), 13.3), (m(7.0), 13.3)]);
        }
        Icon::Ghost => {
            // A solid box with the dashed outline of a hidden one behind it.
            for (a, b) in [
                ((5.5f32, 1.5f32), (14.5f32, 1.5f32)),
                ((14.5, 1.5), (14.5, 10.5)),
                ((5.5, 1.5), (5.5, 5.5)),
                ((10.5, 10.5), (14.5, 10.5)),
            ] {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = (dx * dx + dy * dy).sqrt();
                let n = (len / 2.25).round().max(1.0) as usize;
                for k in (0..n).step_by(2) {
                    let t0 = k as f32 / n as f32;
                    let t1 = ((k + 1) as f32 / n as f32).min(1.0);
                    line(&[(a.0 + dx * t0, a.1 + dy * t0), (a.0 + dx * t1, a.1 + dy * t1)]);
                }
            }
            closed(&[(1.5, 5.5), (10.5, 5.5), (10.5, 14.5), (1.5, 14.5)]);
        }
        Icon::Search => {
            let ring = arc(7.0, 7.0, 5.0, 0.0, 180.0).into_iter().chain(arc(7.0, 7.0, 5.0, 180.0, 360.0));
            p.add(PathShape::line(ring.collect(), st));
            line(&[(10.8, 10.8), (14.0, 14.0)]);
        }
        Icon::Settings => {
            // Two sliders.
            for (y, x) in [(5.0, 10.5), (11.0, 5.5)] {
                line(&[(1.75, y), (x - 2.0, y)]);
                line(&[(x + 2.0, y), (14.25, y)]);
                line(&arc(x, y, 2.0, 0.0, 360.0).iter().map(|p| {
                    ((p.x - rect.min.x) / s, (p.y - rect.min.y) / s)
                }).collect::<Vec<_>>());
            }
        }
        Icon::Section => section(p, rect.expand(2.0 * s), color == theme::DISABLED),
        Icon::Check => {
            let st = Stroke::new(2.4 * s, color);
            p.add(PathShape::line(vec![at(2.0, 8.5), at(6.25, 12.75), at(14.0, 3.75)], st));
        }
        Icon::Cross => {
            let st = Stroke::new(2.4 * s, color);
            p.add(PathShape::line(vec![at(3.0, 3.0), at(13.0, 13.0)], st));
            p.add(PathShape::line(vec![at(13.0, 3.0), at(3.0, 13.0)], st));
        }
        Icon::Update => {
            // An arrow down into a tray.
            line(&[(8.0, 1.75), (8.0, 10.25)]);
            line(&[(4.5, 6.75), (8.0, 10.25), (11.5, 6.75)]);
            line(&[(1.75, 10.75), (1.75, 14.25), (14.25, 14.25), (14.25, 10.75)]);
        }
        Icon::Flip => {
            line(&[(8.0, 1.75), (8.0, 14.25)]);
            line(&[(5.75, 4.5), (1.75, 8.0), (5.75, 11.5)]);
            line(&[(10.25, 4.5), (14.25, 8.0), (10.25, 11.5)]);
        }
        Icon::Explode => {
            closed(&[(6.0, 6.0), (10.0, 6.0), (10.0, 10.0), (6.0, 10.0)]);
            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let (x0, y0) = (8.0 + 3.6 * dx, 8.0 + 3.6 * dy);
                let (x1, y1) = (8.0 + 6.4 * dx, 8.0 + 6.4 * dy);
                line(&[(x0, y0), (x1, y1)]);
                line(&[(x1 - 2.4 * dx, y1), (x1, y1), (x1, y1 - 2.4 * dy)]);
            }
        }
    }
}

/// The section view's icon, as CAD users know it: a blue sleeve cut in half,
/// the cut faces yellow.
fn section(p: &Painter, rect: Rect, disabled: bool) {
    let s = rect.width() / 16.0;
    let at = |x: f32, y: f32| pos2(rect.min.x + x * s, rect.min.y + y * s);
    let tone = |r: u8, g: u8, b: u8| {
        if disabled {
            let l = ((r as u32 * 3 + g as u32 * 6 + b as u32) / 10) as u8;
            Color32::from_gray(l / 3 + 160)
        } else {
            Color32::from_rgb(r, g, b)
        }
    };
    let ink = Stroke::new(0.8 * s, tone(0x1d, 0x3f, 0x78));
    // Half ellipses around x = 8: the sleeve and its bore, top and bottom.
    const N: usize = 16;
    let (outer, inner) = ((6.25, 3.0), (3.0, 1.45));
    let (top, bottom) = (5.0, 14.0);
    let arc = |(rx, ry): (f32, f32), y: f32| -> Vec<Pos2> {
        (0..=N)
            .map(|i| {
                let a = std::f32::consts::PI * i as f32 / N as f32;
                at(8.0 - rx * a.cos(), y - ry * a.sin())
            })
            .collect()
    };
    // A strip between two arcs, shaded across.
    let strip = |a: &[Pos2], b: &[Pos2], shade: &dyn Fn(f32) -> Color32| {
        let mut m = egui::Mesh::default();
        for i in 0..=N {
            let c = shade(i as f32 / N as f32);
            m.colored_vertex(a[i], c);
            m.colored_vertex(b[i], c);
            if i > 0 {
                let k = 2 * i as u32;
                m.add_triangle(k - 2, k - 1, k);
                m.add_triangle(k - 1, k, k + 1);
            }
        }
        p.add(m);
    };
    let (rim, bore, end) = (arc(outer, top), arc(inner, top), arc(inner, bottom));
    // The bore's far wall, lit from the left like the rest.
    strip(&bore, &end, &|t| {
        let k = |a: f32, b: f32| (a + (b - a) * t) as u8;
        tone(k(40.0, 120.0), k(92.0, 175.0), k(170.0, 235.0))
    });
    strip(&rim, &bore, &|_| tone(0x9c, 0xc8, 0xf4));
    for (a, b) in [(8.0 - outer.0, 8.0 - inner.0), (8.0 + inner.0, 8.0 + outer.0)] {
        let face = Rect::from_min_max(at(a, top), at(b, bottom));
        p.rect(face, 0.0, tone(0xf5, 0xc8, 0x42), ink, egui::StrokeKind::Middle);
    }
    for line in [rim, bore, end] {
        p.add(PathShape::line(line, ink));
    }
}

/// A toolbar button: an icon on a rounded background that shows on hover,
/// and in blue, with a dot below, while `on`. `menu` adds a chevron (it opens a menu).
pub fn button(ui: &mut egui::Ui, icon: Icon, on: bool, menu: bool, tip: &str) -> egui::Response {
    let size = vec2(if menu { 44.0 } else { 34.0 }, 34.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let enabled = ui.is_enabled();
        let pressed = resp.is_pointer_button_down_on();
        let hover = resp.hovered() && enabled;
        let bg = match (pressed && enabled, hover) {
            (true, _) => theme::TINT_HOVER,
            (_, true) => theme::TINT,
            _ => Color32::TRANSPARENT,
        };
        let p = ui.painter();
        p.rect_filled(rect, 11.0, bg);
        if on {
            let dot = if enabled { theme::BLUE } else { theme::DISABLED };
            p.circle_filled(rect.center_bottom() - vec2(0.0, 4.0), 1.75, dot);
        }
        let fg = if !enabled {
            theme::DISABLED
        } else if on {
            theme::BLUE
        } else {
            INK
        };
        let ic = if menu {
            Rect::from_center_size(rect.left_center() + vec2(17.0, -1.0), Vec2::splat(16.0))
        } else {
            Rect::from_center_size(rect.center() - vec2(0.0, 1.0), Vec2::splat(16.0))
        };
        paint(p, icon, ic, fg);
        if menu {
            let c = rect.right_center() - vec2(10.0, 0.0);
            p.add(PathShape::line(
                vec![c + vec2(-3.0, -1.75), c + vec2(0.0, 1.25), c + vec2(3.0, -1.75)],
                Stroke::new(1.3, fg),
            ));
        }
    }
    resp.on_hover_text(tip)
}

/// A compact segmented control: a pale track with the chosen segment as a
/// white pill. Returns true when the choice changed.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str, &str)],
) -> bool {
    let font = egui::FontId::proportional(12.5);
    let pad = 9.0;
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, label, _)| {
            ui.painter()
                .layout_no_wrap(label.to_string(), font.clone(), INK)
        })
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 2.0 * pad).collect();
    let total = vec2(widths.iter().sum::<f32>() + 4.0, 26.0);
    let (rect, _) = ui.allocate_exact_size(total, egui::Sense::hover());
    let enabled = ui.is_enabled();
    let mut p = ui.painter().clone();
    // Disabled is shown by the text color; fading would grey the pale track.
    p.set_opacity(1.0);
    p.rect_filled(rect, 13.0, theme::TINT);
    let mut changed = false;
    let mut x = rect.min.x + 2.0;
    for (i, ((v, _, tip), galley)) in options.iter().zip(&galleys).enumerate() {
        let seg = Rect::from_min_size(pos2(x, rect.min.y + 2.0), vec2(widths[i], rect.height() - 4.0));
        x += widths[i];
        let resp = ui
            .interact(seg, ui.scope_id().with(("segment", i)), egui::Sense::click())
            .on_hover_text(*tip);
        let chosen = *value == *v;
        if chosen {
            p.add(egui::Shadow {
                offset: [0, 1],
                blur: 5,
                spread: 0,
                color: theme::TEXT.gamma_multiply(0.16),
            }
            .as_shape(seg, 11.0));
            p.rect_filled(seg, 11.0, Color32::WHITE);
        } else if resp.hovered() && enabled {
            p.rect_filled(seg, 11.0, theme::TINT_HOVER);
        }
        let color = if !enabled {
            theme::DISABLED
        } else if chosen {
            theme::BLUE
        } else {
            INK
        };
        p.galley_with_override_text_color(seg.center() - galley.size() / 2.0, galley.clone(), color);
        if resp.clicked() && !chosen {
            *value = *v;
            changed = true;
        }
    }
    changed
}

/// A colored tile for an AI agent in the "Install MCP" window: simple marks
/// drawn here, on the same 16-unit grid, not the products' logo files.
pub fn agent_tile(ui: &mut egui::Ui, agent: crate::mcp::install::Agent, size: f32) {
    use crate::mcp::install::Agent;
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
    let p = ui.painter();
    let s = size / 16.0;
    let at = |x: f32, y: f32| pos2(rect.min.x + x * s, rect.min.y + y * s);
    let clay = Color32::from_rgb(0xd9, 0x77, 0x57);
    let (fill, ink) = match agent {
        Agent::ClaudeCode => (Color32::from_rgb(0x2a, 0x27, 0x25), clay),
        Agent::ClaudeDesktop => (clay, Color32::WHITE),
        Agent::Codex => (Color32::from_rgb(0x10, 0x14, 0x1c), Color32::WHITE),
        Agent::Cursor => (Color32::from_rgb(0xe4, 0xe7, 0xec), Color32::from_rgb(0x1c, 0x1f, 0x26)),
    };
    p.rect_filled(rect, 3.6 * s, fill);
    let st = Stroke::new(1.3 * s, ink);
    let line = |pts: &[(f32, f32)]| {
        p.add(PathShape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), st));
    };
    match agent {
        // A terminal prompt.
        Agent::ClaudeCode => {
            line(&[(4.25, 5.0), (7.25, 8.0), (4.25, 11.0)]);
            line(&[(8.5, 11.0), (12.0, 11.0)]);
        }
        // A burst of rays.
        Agent::ClaudeDesktop => {
            for k in 0..5 {
                let (y, x) = (k as f32 * std::f32::consts::PI / 5.0 + 0.3).sin_cos();
                line(&[(8.0 - 4.75 * x, 8.0 - 4.75 * y), (8.0 + 4.75 * x, 8.0 + 4.75 * y)]);
            }
        }
        // Code brackets.
        Agent::Codex => {
            line(&[(5.75, 5.0), (3.0, 8.0), (5.75, 11.0)]);
            line(&[(10.25, 5.0), (13.0, 8.0), (10.25, 11.0)]);
            line(&[(8.9, 4.5), (7.1, 11.5)]);
        }
        // An arrow pointer.
        Agent::Cursor => {
            p.add(PathShape::convex_polygon(
                vec![at(4.5, 3.0), at(12.5, 8.4), at(8.6, 9.0)],
                ink,
                Stroke::NONE,
            ));
            p.add(PathShape::convex_polygon(
                vec![at(4.5, 3.0), at(8.6, 9.0), at(6.0, 12.6)],
                ink,
                Stroke::NONE,
            ));
        }
    }
}
