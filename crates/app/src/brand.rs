//! Stepper brand: palette and logo images (see `packaging/logo.svg`; the
//! PNGs are rendered from it by `packaging/make_assets.py`).

use egui::Color32;

/// Wordmark and document outline.
pub const NAVY: Color32 = Color32::from_rgb(0x03, 0x15, 0x38);
/// Primary accent: selection, toggles, highlights.
pub const BLUE: Color32 = Color32::from_rgb(0x00, 0x71, 0xf4);
/// Accent for text on light backgrounds.
pub const BLUE_DEEP: Color32 = Color32::from_rgb(0x00, 0x44, 0xd5);
/// Lighter accent (3D selection tint).
pub const SKY: Color32 = Color32::from_rgb(0x00, 0x99, 0xf6);

/// Viewport background, top and bottom (sRGB), after the logo's cube stroke.
pub const BG_TOP: [f32; 3] = [0x32 as f32 / 255.0, 0x6f as f32 / 255.0, 0x9e as f32 / 255.0];
pub const BG_BOTTOM: [f32; 3] = [0xdc as f32 / 255.0, 0xe7 as f32 / 255.0, 0xee as f32 / 255.0];
/// Background for flat drawings: a sheet of paper, cool and nearly white.
pub const PAPER_TOP: [f32; 3] = [0xfb as f32 / 255.0, 0xfc as f32 / 255.0, 0xfd as f32 / 255.0];
pub const PAPER_BOTTOM: [f32; 3] = [0xe9 as f32 / 255.0, 0xee as f32 / 255.0, 0xf3 as f32 / 255.0];

pub fn rgb(c: Color32) -> [f32; 3] {
    [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0]
}

/// Mark + wordmark, 2x of 380 pt wide.
const LOGO_PNG: &[u8] = include_bytes!("../assets/logo.png");
/// Mark only, 2x of 22 pt tall.
const MARK_PNG: &[u8] = include_bytes!("../assets/mark.png");

/// Logo textures, decoded the first time they are drawn (a launch that
/// opens a file never decodes the big one).
#[derive(Default)]
pub struct Images {
    logo: Option<egui::TextureHandle>,
    mark: Option<egui::TextureHandle>,
}

impl Images {
    pub fn logo(&mut self, ctx: &egui::Context) -> Option<egui::load::SizedTexture> {
        texture(ctx, &mut self.logo, "logo", LOGO_PNG)
    }

    pub fn mark(&mut self, ctx: &egui::Context) -> Option<egui::load::SizedTexture> {
        texture(ctx, &mut self.mark, "mark", MARK_PNG)
    }
}

/// The texture, at its size in points (the PNGs are 2x).
fn texture(
    ctx: &egui::Context,
    slot: &mut Option<egui::TextureHandle>,
    name: &str,
    png: &[u8],
) -> Option<egui::load::SizedTexture> {
    if slot.is_none() {
        let img = decode_png(png)?;
        *slot = Some(ctx.load_texture(name, img, egui::TextureOptions::LINEAR));
    }
    let t = slot.as_ref()?;
    Some(egui::load::SizedTexture::new(t.id(), t.resolution_vec2() * 0.5))
}

fn decode_png(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [info.width as usize, info.height as usize],
        &buf[..info.buffer_size()],
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn logos_decode() {
        for png in [super::LOGO_PNG, super::MARK_PNG] {
            let img = super::decode_png(png).expect("RGBA8 PNG");
            let [w, h] = img.size();
            assert!(w > 0 && h > 0);
        }
    }
}
