//! Orbit/pan/zoom camera with free rotation about an arbitrary pivot.
//! Projection is reversed-Z (infinite far plane for perspective) for depth
//! precision across assemblies that span microns to metres.

use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use stepper_loader::stepper_kernel::studio::Shot;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// Point the camera looks at (orbit centre when nothing is picked).
    pub target: Vec3,
    /// World-from-camera rotation. Camera looks down its -Z, up is +Y.
    pub rot: Quat,
    pub dist: f32,
    pub fov_y: f32,
    pub ortho: bool,
    pub aspect: f32,
    /// Scene size, for near/far planes.
    pub scene_radius: f32,
}

impl Default for Camera {
    fn default() -> Self {
        let mut c = Camera {
            target: Vec3::ZERO,
            rot: Quat::IDENTITY,
            dist: 100.0,
            fov_y: Self::FOV_Y,
            ortho: false,
            aspect: 1.0,
            scene_radius: 50.0,
        };
        c.set_view(View::Iso);
        c
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Front,
    Back,
    Left,
    Right,
    Top,
    Bottom,
    Iso,
}

impl View {
    pub const ALL: [(View, &'static str, &'static str); 7] = [
        (View::Iso, "Iso", "0"),
        (View::Front, "Front", "1"),
        (View::Back, "Back", "2"),
        (View::Left, "Left", "3"),
        (View::Right, "Right", "4"),
        (View::Top, "Top", "5"),
        (View::Bottom, "Bottom", "6"),
    ];
}

impl Camera {
    pub fn eye(&self) -> Vec3 {
        self.target + self.rot * Vec3::new(0.0, 0.0, self.dist)
    }
    pub fn forward(&self) -> Vec3 {
        self.rot * -Vec3::Z
    }
    pub fn up(&self) -> Vec3 {
        self.rot * Vec3::Y
    }
    pub fn right(&self) -> Vec3 {
        self.rot * Vec3::X
    }

    /// Standard views use a Z-up world (KiCad, SolidWorks STEP exports and
    /// most mechanical CAD place parts that way).
    pub fn set_view(&mut self, v: View) {
        let (fwd, up) = match v {
            View::Front => (Vec3::Y, Vec3::Z),
            View::Back => (-Vec3::Y, Vec3::Z),
            View::Left => (Vec3::X, Vec3::Z),
            View::Right => (-Vec3::X, Vec3::Z),
            View::Top => (-Vec3::Z, Vec3::Y),
            View::Bottom => (Vec3::Z, -Vec3::Y),
            View::Iso => (Vec3::new(-1.0, 1.0, -0.8), Vec3::Z),
        };
        self.look_along(fwd, up);
    }

    /// Orient the camera to look along `fwd` with `up` as screen-up.
    pub fn look_along(&mut self, fwd: Vec3, up: Vec3) {
        let z = -fwd.normalize();
        let x = up.cross(z).normalize();
        let y = z.cross(x);
        self.rot = Quat::from_mat3(&glam::Mat3::from_cols(x, y, z));
    }

    pub const FOV_Y: f32 = 30.0 * std::f32::consts::PI / 180.0;

    /// Take a file's own view, from where it stands. `center` is what the
    /// camera then turns about.
    pub fn set_shot(&mut self, s: &Shot, center: Vec3) {
        let (eye, fwd) = (Vec3::from_array(s.eye), Vec3::from_array(s.forward));
        self.look_along(fwd, Vec3::from_array(s.up));
        self.fov_y = s.fov_y.unwrap_or(Self::FOV_Y);
        self.dist = (center - eye).dot(fwd).max(1e-3);
        self.target = eye + fwd * self.dist;
    }

    /// Look at the scene from direction `dir` (world, from the target toward
    /// the eye), Z-up unless looking straight down or up.
    pub fn view_from(&mut self, dir: Vec3) {
        let d = dir.normalize();
        let up = if d.z.abs() > 0.999 {
            Vec3::Y * d.z.signum()
        } else {
            Vec3::Z
        };
        self.look_along(-d, up);
    }

    /// Camera part way between `a` (t = 0) and `b` (t = 1).
    pub fn lerp(a: &Camera, b: &Camera, t: f32) -> Camera {
        Camera {
            target: a.target.lerp(b.target, t),
            rot: a.rot.slerp(b.rot, t).normalize(),
            dist: (a.dist.ln() + (b.dist.ln() - a.dist.ln()) * t).exp(),
            scene_radius: b.scene_radius,
            ..*b
        }
    }

    pub fn view(&self) -> Mat4 {
        Mat4::from_rotation_translation(self.rot, self.eye()).inverse()
    }

    fn half_height(&self) -> f32 {
        self.dist * (self.fov_y * 0.5).tan()
    }

    pub fn proj(&self) -> Mat4 {
        let r = self.scene_radius.max(1e-6);
        if self.ortho {
            let h = self.half_height();
            let w = h * self.aspect;
            // Reversed Z: near -> 1, far -> 0. Eye-relative depth range covers the scene.
            let near = -(self.dist + r * 4.0);
            let far = self.dist + r * 4.0;
            glam::camera::rh::proj::directx::orthographic(-w, w, -h, h, far, near)
        } else {
            let near = (self.dist * 1e-3).max(r * 1e-6).max(1e-6);
            glam::camera::rh::proj::directx::perspective_infinite_reverse(
                self.fov_y,
                self.aspect,
                near,
            )
        }
    }

    pub fn view_proj(&self) -> Mat4 {
        self.proj() * self.view()
    }

    /// Fit a bounding box into view, keeping the current orientation.
    /// Frame the box `lo..hi` inside the NDC rectangle `area` ([x0, y0, x1, y1],
    /// e.g. the part of the window not covered by panels), keeping the current
    /// orientation. Solves exactly for the smallest distance at which all eight
    /// corners project inside the area, then centres the target.
    pub fn fit(&mut self, lo: Vec3, hi: Vec3, area: [f32; 4]) {
        let c = (lo + hi) * 0.5;
        self.scene_radius = ((hi - lo).length() * 0.5).max(1e-3);
        let (r, u, f) = (self.right(), self.up(), self.forward());
        let corners: Vec<Vec3> = (0..8)
            .map(|i| {
                Vec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                ) - c
            })
            .collect();
        let ty = (self.fov_y * 0.5).tan();
        let tx = ty * self.aspect;
        let [x0, y0, x1, y1] = area;
        // Along one screen axis with NDC range [a0, a1] and tangent t, a point at
        // lateral offset x and depth z + d stays inside iff
        //   a0 t (z + d) <= x - s <= a1 t (z + d)   (ortho: z = 0).
        let z = |p: &Vec3| if self.ortho { 0.0 } else { p.dot(f) };
        let need = |axis: Vec3, a0: f32, a1: f32, t: f32| -> f32 {
            let mut d: f32 = 0.0;
            for pi in &corners {
                for pj in &corners {
                    let v = (pi.dot(axis) - pj.dot(axis)) - t * (a1 * z(pi) - a0 * z(pj));
                    d = d.max(v / (t * (a1 - a0)));
                }
            }
            d
        };
        let mut d = need(r, x0, x1, tx)
            .max(need(u, y0, y1, ty))
            .max(self.scene_radius * 1e-3);
        if !self.ortho {
            // Keep the camera outside the box.
            d = d.max(corners.iter().map(|p| -z(p)).fold(0.0, f32::max) * 1.01);
        }
        let shift = |axis: Vec3, a0: f32, a1: f32, t: f32| -> f32 {
            let (mut lo_s, mut hi_s) = (f32::MIN, f32::MAX);
            for p in &corners {
                let depth = z(p) + d;
                lo_s = lo_s.max(p.dot(axis) - a1 * t * depth);
                hi_s = hi_s.min(p.dot(axis) - a0 * t * depth);
            }
            // On the binding axis lo_s == hi_s in exact arithmetic; rounding
            // may cross them, and the midpoint is still the answer.
            0.5 * (lo_s + hi_s)
        };
        self.target = c + r * shift(r, x0, x1, tx) + u * shift(u, y0, y1, ty);
        self.dist = d;
    }

    /// World ray through a pixel (ndc in -1..1).
    pub fn ray(&self, ndc: Vec2) -> (Vec3, Vec3) {
        let inv = self.view_proj().inverse();
        let a = inv * Vec4::new(ndc.x, ndc.y, 1.0, 1.0);
        let b = inv * Vec4::new(ndc.x, ndc.y, 0.5, 1.0);
        let a = a.truncate() / a.w;
        let b = b.truncate() / b.w;
        if self.ortho {
            (a, self.forward())
        } else {
            (self.eye(), (b - self.eye()).normalize_or(self.forward()))
        }
    }

    /// Unproject an NDC point with a reversed-Z depth value.
    pub fn unproject(&self, ndc: Vec2, depth: f32) -> Vec3 {
        let p = self.view_proj().inverse() * Vec4::new(ndc.x, ndc.y, depth, 1.0);
        p.truncate() / p.w
    }

    /// Point at the depth of the target plane under `ndc`.
    pub fn point_on_target_plane(&self, ndc: Vec2) -> Vec3 {
        let (o, d) = self.ray(ndc);
        let n = self.forward();
        let t = (self.target - o).dot(n) / d.dot(n).max(1e-6);
        o + d * t
    }

    /// Free orbit: horizontal drag yaws about the screen-up axis, vertical
    /// drag pitches about screen-right; both about `pivot`.
    pub fn orbit(&mut self, delta_px: Vec2, viewport_h: f32, pivot: Vec3) {
        let k = std::f32::consts::PI / viewport_h.max(1.0) * 1.2;
        let q = Quat::from_axis_angle(self.up(), -delta_px.x * k)
            * Quat::from_axis_angle(self.right(), -delta_px.y * k);
        self.rotate_about(q, pivot);
    }

    pub fn roll(&mut self, angle: f32, pivot: Vec3) {
        let q = Quat::from_axis_angle(self.forward(), angle);
        self.rotate_about(q, pivot);
    }

    fn rotate_about(&mut self, q: Quat, pivot: Vec3) {
        let eye = pivot + q * (self.eye() - pivot);
        self.target = pivot + q * (self.target - pivot);
        self.rot = (q * self.rot).normalize();
        // Keep dist consistent with the new eye/target.
        self.dist = (eye - self.target).length().max(1e-6);
    }

    /// Pan so that `grab` (the point under the cursor when the drag began)
    /// follows the cursor exactly, whatever its depth.
    pub fn pan(&mut self, delta_px: Vec2, viewport_h: f32, grab: Vec3) {
        let half_h = if self.ortho {
            self.half_height()
        } else {
            let depth = (grab - self.eye()).dot(self.forward());
            let depth = if depth > self.dist * 1e-3 {
                depth
            } else {
                self.dist
            };
            depth * (self.fov_y * 0.5).tan()
        };
        let units_per_px = 2.0 * half_h / viewport_h.max(1.0);
        let d = (-self.right() * delta_px.x + self.up() * delta_px.y) * units_per_px;
        self.target += d;
    }

    /// Zoom by `factor` (<1 zooms in) keeping `anchor` fixed on screen.
    pub fn zoom_at(&mut self, factor: f32, anchor: Vec3) {
        let factor = factor.clamp(0.2, 5.0);
        let min_dist = self.scene_radius * 1e-5;
        let new_dist = (self.dist * factor).max(min_dist);
        let f = new_dist / self.dist;
        if self.ortho {
            // Shrink the view around the anchor's projection on the target plane.
            let to_anchor = anchor - self.target;
            let lateral = to_anchor - self.forward() * to_anchor.dot(self.forward());
            self.target += lateral * (1.0 - f);
        } else {
            self.target = anchor + (self.target - anchor) * f;
        }
        self.dist = new_dist;
    }
}
