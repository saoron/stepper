//! The app's look: charcoal glass. Rounded translucent cards with a hairline
//! edge lit from above, white and grey text, and color only as an accent.

use egui::epaint::{Mesh, PathShape, PathStroke};
use egui::{Color32, CornerRadius, Margin, Rect, Shape, Stroke, Vec2, pos2};

pub const TEXT: Color32 = Color32::from_rgb(0xf4, 0xf4, 0xf6);
/// Idle icons and secondary text.
pub const SOFT: Color32 = Color32::from_rgb(0xc6, 0xc6, 0xce);
/// Labels and figures that should stay in the background.
pub const MUTED: Color32 = Color32::from_rgb(0xa2, 0xa2, 0xac);
pub const DISABLED: Color32 = Color32::from_rgb(0x8a, 0x8a, 0x94);
pub const ACCENT: Color32 = Color32::from_rgb(0x6c, 0xab, 0xff);
/// Accent as a fill, behind white text.
pub const ACCENT_FILL: Color32 = Color32::from_rgb(0x2f, 0x6b, 0xe6);
pub const GREEN: Color32 = Color32::from_rgb(0x3c, 0xc9, 0x50);
pub const RED: Color32 = Color32::from_rgb(0xff, 0x7d, 0x72);
pub const AMBER: Color32 = Color32::from_rgb(0xff, 0xb4, 0x54);

/// Space around and between the cards.
pub const GAP: i8 = 10;
const RADIUS: f32 = 14.0;

/// White at this opacity: how glass surfaces are lightened.
pub fn lift(alpha: u8) -> Color32 {
    Color32::from_white_alpha(alpha)
}

/// A glass card: lighter at the top, with an edge that fades downwards.
/// `on_paper`: nearly solid, so a white drawing behind does not wash it out.
pub fn glass(rect: Rect, radius: f32, on_paper: bool) -> Shape {
    let alpha = if on_paper { 250.0 } else { 226.0 };
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let rect = rect.shrink(0.5);
    let mut pts = Vec::with_capacity(36);
    for (k, c) in [
        pos2(rect.max.x - r, rect.max.y - r),
        pos2(rect.min.x + r, rect.max.y - r),
        pos2(rect.min.x + r, rect.min.y + r),
        pos2(rect.max.x - r, rect.min.y + r),
    ]
    .into_iter()
    .enumerate()
    {
        for i in 0..=8 {
            let a = (k as f32 + i as f32 / 8.0) * std::f32::consts::FRAC_PI_2;
            pts.push(c + Vec2::angled(a) * r);
        }
    }
    let (top, height) = (rect.min.y, rect.height().max(1.0));
    let mix = move |a: [f32; 4], b: [f32; 4], y: f32| {
        let t = ((y - top) / height).clamp(0.0, 1.0);
        let m = |i: usize| (a[i] + (b[i] - a[i]) * t) as u8;
        Color32::from_rgba_unmultiplied(m(0), m(1), m(2), m(3))
    };
    let body = |y| mix([62.0, 62.0, 70.0, alpha], [36.0, 36.0, 42.0, alpha], y);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.center(), body(rect.center().y));
    for p in &pts {
        mesh.colored_vertex(*p, body(p.y));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    let edge = PathStroke::new_uv(1.0, move |_, p| {
        mix([255.0, 255.0, 255.0, 100.0], [255.0, 255.0, 255.0, 40.0], p.y)
    });
    Shape::Vec(vec![Shape::mesh(mesh), PathShape::closed_line(pts, edge).into()])
}

/// Show `panel` as a floating glass card, `outer` away from its surroundings.
pub fn card(
    ui: &mut egui::Ui,
    panel: egui::Panel,
    outer: Margin,
    inner: Margin,
    on_paper: bool,
    content: impl FnOnce(&mut egui::Ui),
) {
    // Drawn once the size is known, but underneath the content.
    let back = ui.painter().add(Shape::Noop);
    let painter = ui.painter().clone();
    let r = panel
        .show_separator_line(false)
        .frame(egui::Frame::NONE.outer_margin(outer).inner_margin(inner))
        .show(ui, content);
    painter.set(back, glass(r.response.rect - outer, RADIUS, on_paper));
}

pub fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    let fill = Color32::from_rgb(0x2c, 0x2c, 0x33);
    v.panel_fill = fill;
    v.window_fill = fill;
    v.window_stroke = Stroke::new(1.0, lift(70));
    v.window_corner_radius = CornerRadius::same(18);
    v.menu_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = Color32::from_black_alpha(70);
    v.weak_text_color = Some(MUTED);
    let w = &mut v.widgets;
    w.noninteractive.fg_stroke.color = SOFT;
    w.noninteractive.bg_stroke = Stroke::new(1.0, lift(46));
    for (s, weak, solid, text) in [
        (&mut w.inactive, 38, 0x62, TEXT),
        (&mut w.hovered, 60, 0x7c, Color32::WHITE),
        (&mut w.active, 80, 0x90, Color32::WHITE),
        (&mut w.open, 60, 0x7c, Color32::WHITE),
    ] {
        s.weak_bg_fill = lift(weak);
        s.bg_fill = Color32::from_rgb(solid, solid, solid + 8);
        s.fg_stroke.color = text;
        s.bg_stroke = Stroke::NONE;
        s.expansion = 0.0;
    }
    for s in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        s.corner_radius = CornerRadius::same(8);
    }
    v.selection.bg_fill = ACCENT_FILL;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = ACCENT;
    v
}
