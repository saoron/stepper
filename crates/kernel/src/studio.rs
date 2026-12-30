//! What a scene set up for rendering adds to its parts: coated glass, the
//! light cards it mirrors, and the camera.

/// The coating of an infrared window: a mirror with a tint, over a pane that
/// lets some light through. Linear colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coating {
    /// Tint of what it mirrors, evenly from seen head-on to edge-on.
    pub tint: [[f32; 3]; 8],
    /// Share of the light that passes through it.
    pub through: [f32; 3],
}

impl Coating {
    /// A likely coating for glass that a CAD file gives only a flat colour:
    /// that colour head-on, turning blue-green towards the edge.
    pub fn from_color(c: [f32; 3]) -> Coating {
        let top = c[0].max(c[1]).max(c[2]).max(1e-3);
        let main = c.map(|x| x / top * 0.62);
        let edge = [0.24, 0.45, 0.47];
        let tint = std::array::from_fn(|i| {
            let t = ((i as f32 / 7.0 - 0.45) / 0.55).clamp(0.0, 1.0);
            let t = t * t * (3.0 - 2.0 * t);
            std::array::from_fn(|k| main[k] + (edge[k] - main[k]) * t)
        });
        Coating { tint, through: c.map(|x| x / top * 0.38) }
    }
}

/// A flat, evenly lit panel, seen only in reflections. World millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Card {
    pub center: [f32; 3],
    /// From the centre to the middle of two neighbouring sides.
    pub u: [f32; 3],
    pub v: [f32; 3],
    /// An ellipse in that rectangle rather than all of it.
    pub round: bool,
    /// Linear, 1 is white.
    pub light: [f32; 3],
}

/// Where the file's own camera looks from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub eye: [f32; 3],
    pub forward: [f32; 3],
    pub up: [f32; 3],
    /// Vertical field of view in radians; `None` for a parallel projection.
    pub fov_y: Option<f32>,
}
