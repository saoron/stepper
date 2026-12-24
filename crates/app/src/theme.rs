//! The app's look: solid white cards with large corners and soft shadows,
//! floating over a pale sky. Navy text, grey labels, and one blue for the
//! main action and whatever is active.

use egui::{Color32, CornerRadius, Margin, Rect, RichText, Shadow, Shape, Stroke};
use std::sync::atomic::{AtomicBool, Ordering};

/// Headings and values.
pub const TEXT: Color32 = Color32::from_rgb(0x24, 0x30, 0x4a);
/// Idle icons and secondary text.
pub const SOFT: Color32 = Color32::from_rgb(0x55, 0x61, 0x78);
/// Labels and figures that should stay in the background.
pub const MUTED: Color32 = Color32::from_rgb(0x6b, 0x76, 0x8c);
pub const DISABLED: Color32 = Color32::from_rgb(0x9a, 0xa4, 0xb6);
pub const BLUE: Color32 = Color32::from_rgb(0x00, 0x62, 0xff);
/// Blue at a whisper: hovered and secondary controls, input fields.
pub const TINT: Color32 = Color32::from_rgb(0xee, 0xf4, 0xfd);
pub const TINT_HOVER: Color32 = Color32::from_rgb(0xdf, 0xeb, 0xfd);
pub const TINT_PRESS: Color32 = Color32::from_rgb(0xcc, 0xdf, 0xfc);
pub const GREEN: Color32 = Color32::from_rgb(0x12, 0x80, 0x4a);
pub const RED: Color32 = Color32::from_rgb(0xc8, 0x32, 0x3a);
pub const AMBER: Color32 = Color32::from_rgb(0xa8, 0x60, 0x00);

/// Translucent white over the 3D view. The target blends in linear light, so
/// a plain gamma-premultiplied white would come out grey.
pub const VEIL: Color32 = Color32::from_rgba_premultiplied(203, 203, 203, 153);

/// Space around and between the cards.
pub const GAP: i8 = 12;
const RADIUS: u8 = 18;

/// Font family for headings (the system font, semibold).
pub const HEADING_FONT: &str = "heading";
pub static HAVE_HEADING_FONT: AtomicBool = AtomicBool::new(false);

pub fn heading(text: impl Into<String>, size: f32) -> RichText {
    let t = RichText::new(text).size(size).color(TEXT);
    if HAVE_HEADING_FONT.load(Ordering::Relaxed) {
        t.family(egui::FontFamily::Name(HEADING_FONT.into()))
    } else {
        t.strong()
    }
}

pub const SHADOW: Shadow = Shadow {
    offset: [0, 6],
    blur: 22,
    spread: 0,
    color: Color32::from_rgba_premultiplied(5, 11, 24, 34),
};

fn surface(rect: Rect) -> Shape {
    let r = CornerRadius::same(RADIUS);
    Shape::Vec(vec![
        SHADOW.as_shape(rect, r).into(),
        Shape::rect_filled(rect, r, Color32::WHITE),
    ])
}

/// Show `panel` as a floating white card, `outer` away from its surroundings.
pub fn card(
    ui: &mut egui::Ui,
    panel: egui::Panel,
    outer: Margin,
    inner: Margin,
    content: impl FnOnce(&mut egui::Ui),
) {
    // Drawn once the size is known, but underneath the content.
    let back = ui.painter().add(Shape::Noop);
    let painter = ui.painter().clone();
    let r = panel
        .show_separator_line(false)
        .frame(egui::Frame::NONE.outer_margin(outer).inner_margin(inner))
        .show(ui, content);
    painter.set(back, surface(r.response.rect - outer));
}

/// The one main action of a window: a solid blue button.
pub fn primary(text: &str, size: f32) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).size(size).color(Color32::WHITE)).fill(BLUE)
}

pub fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::light();
    v.panel_fill = Color32::WHITE;
    v.window_fill = Color32::WHITE;
    v.window_stroke = Stroke::NONE;
    v.window_shadow = SHADOW;
    v.popup_shadow = SHADOW;
    v.window_corner_radius = CornerRadius::same(24);
    v.menu_corner_radius = CornerRadius::same(14);
    v.extreme_bg_color = TINT;
    v.weak_text_color = Some(MUTED);
    let w = &mut v.widgets;
    w.noninteractive.fg_stroke.color = SOFT;
    w.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0xe6, 0xec, 0xf5));
    for (s, weak, solid, text) in [
        (&mut w.inactive, TINT, TINT_HOVER, TEXT),
        (&mut w.hovered, TINT_HOVER, TINT_PRESS, TEXT),
        (&mut w.active, TINT_PRESS, TINT_PRESS, TEXT),
        (&mut w.open, TINT_HOVER, TINT_PRESS, TEXT),
    ] {
        s.weak_bg_fill = weak;
        s.bg_fill = solid;
        s.fg_stroke.color = text;
        s.bg_stroke = Stroke::NONE;
        s.expansion = 0.0;
    }
    for s in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        s.corner_radius = CornerRadius::same(10);
    }
    v.selection.bg_fill = BLUE;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = BLUE;
    v
}
