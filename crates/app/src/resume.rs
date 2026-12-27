//! Carrying on after an update: the old version writes down what its window
//! shows, and the new one opens showing the same (`stepper --resume file`).

use crate::camera::Camera;
use crate::mcp::json::{J, obj};
use crate::section::{Cut, Section};
use glam::{Quat, Vec3};
use std::path::PathBuf;
use stepper_gltf::json::{Value, parse};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resume {
    pub file: Option<PathBuf>,
    /// Outer position and inner size, in pixels.
    pub window: Option<([i32; 2], [u32; 2])>,
    pub maximized: bool,
    pub fullscreen: bool,
    /// The app was not in front, so do not come to the front.
    pub background: bool,
    pub view: Option<View>,
}

/// The view of the open document.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub cam: Camera,
    /// Hidden instances.
    pub hidden: Vec<u32>,
    pub selected: Option<u32>,
    pub explode: f32,
    /// Index in `ExplodeMode::ALL`.
    pub explode_mode: u32,
    pub section: Section,
    pub edges: bool,
    pub ghosts: bool,
    pub tree: bool,
}

fn nums(v: impl IntoIterator<Item = f64>) -> J {
    J::Arr(v.into_iter().map(J::Num).collect())
}

impl Resume {
    pub fn to_json(&self) -> String {
        let mut j = obj([
            ("maximized", self.maximized.into()),
            ("fullscreen", self.fullscreen.into()),
            ("background", self.background.into()),
        ]);
        if let Some(f) = self.file.as_ref().and_then(|f| f.to_str()) {
            j = j.with("file", f.into());
        }
        if let Some((p, s)) = self.window {
            j = j.with("window", nums([p[0] as f64, p[1] as f64, s[0] as f64, s[1] as f64]));
        }
        if let Some(v) = &self.view {
            let (t, r) = (v.cam.target, v.cam.rot);
            let cam = [t.x, t.y, t.z, r.x, r.y, r.z, r.w, v.cam.dist, v.cam.scene_radius];
            let cuts = v.section.cuts.map(|c| {
                obj([("on", c.on.into()), ("at", J::Num(c.at as f64)), ("flip", c.flip.into())])
            });
            let mut o = obj([
                ("camera", nums(cam.map(f64::from))),
                ("ortho", v.cam.ortho.into()),
                ("hidden", J::Arr(v.hidden.iter().map(|&i| J::Int(i as i64)).collect())),
                ("explode", J::Num(v.explode as f64)),
                ("explodeMode", J::Int(v.explode_mode as i64)),
                ("section", v.section.on.into()),
                ("cuts", J::Arr(cuts.into())),
                ("edges", v.edges.into()),
                ("ghosts", v.ghosts.into()),
                ("tree", v.tree.into()),
            ]);
            if let Some(n) = v.selected {
                o = o.with("selected", J::Int(n as i64));
            }
            j = j.with("view", o);
        }
        j.to_string()
    }

    /// Whatever can be read; the rest starts afresh.
    pub fn from_json(text: &str) -> Resume {
        let Ok(v) = parse(text) else { return Resume::default() };
        let flag = |v: &Value| v.as_bool().unwrap_or(false);
        Resume {
            file: v.get("file").as_str().map(|s| PathBuf::from(s.into_owned())),
            window: v
                .get("window")
                .as_f64s::<4>()
                .map(|[x, y, w, h]| ([x as i32, y as i32], [w as u32, h as u32])),
            maximized: flag(v.get("maximized")),
            fullscreen: flag(v.get("fullscreen")),
            background: flag(v.get("background")),
            view: View::read(v.get("view")),
        }
    }
}

impl View {
    fn read(v: &Value) -> Option<View> {
        let c = v.get("camera").as_f64s::<9>()?.map(|x| x as f32);
        let rot = Quat::from_xyzw(c[3], c[4], c[5], c[6]);
        if !c.iter().all(|x| x.is_finite()) || rot.length() < 0.5 || c[7] <= 0.0 {
            return None;
        }
        let flag = |k: &str| v.get(k).as_bool().unwrap_or(false);
        let index = |v: &Value| v.as_index().and_then(|i| u32::try_from(i).ok());
        let mut section = Section { on: flag("section"), ..Section::default() };
        for (cut, c) in section.cuts.iter_mut().zip(v.get("cuts").as_array()) {
            *cut = Cut {
                on: c.get("on").as_bool().unwrap_or(false),
                at: c.get("at").as_f32().unwrap_or(0.0),
                flip: c.get("flip").as_bool().unwrap_or(false),
            };
        }
        Some(View {
            cam: Camera {
                target: Vec3::new(c[0], c[1], c[2]),
                rot: rot.normalize(),
                dist: c[7],
                scene_radius: c[8],
                ortho: flag("ortho"),
                ..Camera::default()
            },
            hidden: v.get("hidden").as_array().iter().filter_map(index).collect(),
            selected: index(v.get("selected")),
            explode: v.get("explode").as_f32().unwrap_or(0.0).clamp(0.0, 1.0),
            explode_mode: index(v.get("explodeMode")).unwrap_or(0),
            section,
            edges: flag("edges"),
            ghosts: flag("ghosts"),
            tree: flag("tree"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut cam = Camera { dist: 123.4, ortho: true, ..Camera::default() };
        cam.rot = cam.rot.normalize();
        let r = Resume {
            file: Some("/tmp/a \"b\" ü.step".into()),
            window: Some(([-1200, 40], [2800, 1800])),
            maximized: false,
            fullscreen: true,
            background: true,
            view: Some(View {
                cam,
                hidden: vec![0, 7, 70_000],
                selected: Some(3),
                explode: 0.25,
                explode_mode: 2,
                section: Section::parse("y,-x=0.1", Vec3::ONE).unwrap(),
                edges: false,
                ghosts: true,
                tree: false,
            }),
        };
        let back = Resume::from_json(&r.to_json());
        let (a, b) = (r.view.clone().unwrap().cam.rot, back.view.clone().unwrap().cam.rot);
        assert!(a.angle_between(b) < 1e-3);
        let mut back = back;
        back.view.as_mut().unwrap().cam.rot = a;
        assert_eq!(back, r);
        assert_eq!(Resume::from_json("nonsense"), Resume::default());
        assert_eq!(Resume::from_json(&Resume::default().to_json()), Resume::default());
    }
}
