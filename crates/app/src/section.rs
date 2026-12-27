//! Section view: up to three axis-aligned planes cut the model open. One
//! plane removes everything on its side; two or three remove only the corner
//! they share, so most of the model stays (a quarter or an eighth cut out).

use glam::Vec3;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cut {
    pub on: bool,
    /// Where the plane sits along its axis (mm).
    pub at: f32,
    /// Remove the low side of the plane instead of the high one.
    pub flip: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Section {
    pub on: bool,
    /// The planes across X, Y and Z.
    pub cuts: [Cut; 3],
}

pub const AXES: [&str; 3] = ["X", "Y", "Z"];

impl Section {
    /// Something is being cut away.
    pub fn active(&self) -> bool {
        self.on && self.cuts.iter().any(|c| c.on)
    }

    /// The planes for the shaders: normal toward the removed side, and
    /// offset. A point is removed when it is on that side of all of them, so
    /// an unused plane has everything on its removed side. `eps` moves the
    /// planes a hair, off faces that lie exactly at a round position (they
    /// would flicker between cut and kept).
    pub fn planes(&self, eps: f32) -> [[f32; 4]; 3] {
        std::array::from_fn(|i| {
            let c = self.cuts[i];
            if !(self.on && c.on) {
                return [0.0, 0.0, 0.0, -1.0];
            }
            let sign = if c.flip { -1.0 } else { 1.0 };
            (Vec3::AXES[i] * sign).extend(c.at * sign + eps).to_array()
        })
    }

    /// Switch on the plane across `axis`, removing the side toward the
    /// viewer so the cut faces them.
    pub fn cut_toward(&mut self, axis: usize, forward: Vec3) {
        self.cuts[axis].on = true;
        self.cuts[axis].flip = forward[axis] > 0.0;
    }

    /// Read `y`, `x=12.5`, `-z=3`, comma separated; `-` removes the low
    /// side. A plane without a position goes through `mid`.
    pub fn parse(text: &str, mid: Vec3) -> Option<Section> {
        let mut s = Section { on: true, ..Section::default() };
        for t in text.split(',').map(str::trim) {
            let (flip, t) = t.strip_prefix('-').map_or((false, t), |t| (true, t));
            let (name, at) = t.split_once('=').map_or((t, None), |(n, a)| (n, Some(a)));
            let i = AXES.iter().position(|a| a.eq_ignore_ascii_case(name.trim()))?;
            let at = match at {
                Some(a) => a.trim().parse().ok()?,
                None => mid[i],
            };
            s.cuts[i] = Cut { on: true, at, flip };
        }
        Some(s)
    }
}

/// The axes of Section 1, 2 and 3: those in use first, keeping their order in
/// `was`, then the rest as the planes are listed.
pub fn order(was: [usize; 3], s: &Section) -> [usize; 3] {
    let mut out: Vec<usize> = Vec::new();
    for on in [true, false] {
        for a in was.into_iter().chain(crate::planes::ORDER) {
            if s.cuts[a].on == on && !out.contains(&a) {
                out.push(a);
            }
        }
    }
    [out[0], out[1], out[2]]
}

/// Where the ray `o + t d` (t ≥ `from`) comes out of the removed region.
/// As `cut_exit` in the shaders.
pub fn exit(planes: &[[f32; 4]; 3], o: Vec3, d: Vec3, from: f32) -> Option<f32> {
    let (mut enter, mut exit) = (from, f32::INFINITY);
    for p in planes {
        let n = Vec3::new(p[0], p[1], p[2]);
        let (s, k) = (n.dot(o) - p[3], n.dot(d));
        if k == 0.0 {
            if s <= 0.0 {
                return None;
            }
        } else if k < 0.0 {
            exit = exit.min(-s / k);
        } else {
            enter = enter.max(-s / k);
        }
    }
    (exit.is_finite() && exit > enter).then_some(exit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_keep_their_order() {
        let mut s = Section::parse("x", Vec3::ZERO).unwrap();
        assert_eq!(order([0; 3], &s), [0, 1, 2]);
        s.cuts[2].on = true;
        assert_eq!(order([0, 1, 2], &s), [0, 2, 1]);
        s.cuts[1].on = true;
        assert_eq!(order([0, 2, 1], &s), [0, 2, 1]);
        s.cuts[0].on = false;
        assert_eq!(order([0, 2, 1], &s), [2, 1, 0]);
    }

    #[test]
    fn rays_leave_the_removed_region() {
        // One plane: everything above z = 5 is gone.
        let one = Section::parse("z=5", Vec3::ZERO).unwrap().planes(0.0);
        let down = Vec3::NEG_Z;
        assert_eq!(exit(&one, Vec3::new(0.0, 0.0, 20.0), down, 0.0), Some(15.0));
        // From below, or looking away, the cut face is not met.
        assert_eq!(exit(&one, Vec3::ZERO, down, 0.0), None);
        assert_eq!(exit(&one, Vec3::new(0.0, 0.0, 20.0), Vec3::Z, 0.0), None);
        // Two planes remove only the corner x > 0, y < 0.
        let two = Section::parse("x=0,-y=0", Vec3::ZERO).unwrap().planes(0.0);
        assert_eq!(exit(&two, Vec3::new(3.0, -10.0, 0.0), Vec3::Y, 0.0), Some(10.0));
        assert_eq!(exit(&two, Vec3::new(-3.0, -10.0, 0.0), Vec3::Y, 0.0), None);
        // Along the kept side of one of them, however long.
        assert_eq!(exit(&two, Vec3::new(3.0, 1.0, 0.0), Vec3::NEG_X, 0.0), None);
    }

    #[test]
    fn parses_planes() {
        let s = Section::parse("y, -x=12.5", Vec3::new(1.0, 2.0, 3.0)).unwrap();
        assert!(s.active() && !s.cuts[2].on);
        assert_eq!(s.cuts[1], Cut { on: true, at: 2.0, flip: false });
        assert_eq!(s.cuts[0], Cut { on: true, at: 12.5, flip: true });
        assert!(Section::parse("w=1", Vec3::ZERO).is_none());
        assert!(!Section::default().active());
    }

    #[test]
    fn the_first_cut_faces_the_viewer() {
        let mut s = Section::default();
        // Looking along +Y (the front view): the near side is low Y.
        s.cut_toward(1, Vec3::Y);
        assert!(s.cuts[1].flip);
        s.cut_toward(2, Vec3::NEG_Z);
        assert!(!s.cuts[2].flip);
    }
}
