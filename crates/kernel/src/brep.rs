//! Format-neutral boundary representation that STEP and Parasolid readers fill in.
//!
//! Flat arrays with `u32` indices keep it compact and cheap to share across
//! tessellation threads.

use crate::curve::Curve;
use crate::surface::Surface;
use glam::{DMat4, DVec3};

/// Linear RGBA in 0..1.
pub type Rgba = [f32; 4];

#[derive(Clone, Debug)]
pub struct Edge {
    /// `None` for degenerate edges (poles, seams of collapsed surfaces).
    pub curve: Option<u32>,
    pub v0: u32,
    pub v1: u32,
    /// Curve parameter direction runs from `v0` to `v1`.
    pub same_sense: bool,
}

#[derive(Clone, Debug)]
pub struct Loop {
    /// (edge index, traversed from v0 to v1)
    pub edges: Vec<(u32, bool)>,
}

#[derive(Clone, Debug)]
pub struct Face {
    pub surface: u32,
    /// Face normal agrees with the surface's natural normal (Su x Sv).
    pub same_sense: bool,
    pub loops: Vec<Loop>,
    pub color: Option<Rgba>,
}

#[derive(Clone, Debug, Default)]
pub struct Brep {
    pub vertices: Vec<DVec3>,
    pub curves: Vec<Curve>,
    pub surfaces: Vec<Surface>,
    pub edges: Vec<Edge>,
    pub faces: Vec<Face>,
    /// Ready-made triangles (e.g. faceted B-reps or tessellated items).
    pub triangles: Vec<[DVec3; 3]>,
    /// Loose wireframe curves to draw as lines.
    pub wires: Vec<Vec<DVec3>>,
}

impl Brep {
    pub fn is_empty(&self) -> bool {
        self.faces.is_empty() && self.triangles.is_empty() && self.wires.is_empty()
    }

    pub fn bounds(&self) -> Option<(DVec3, DVec3)> {
        let mut lo = DVec3::splat(f64::MAX);
        let mut hi = DVec3::splat(f64::MIN);
        let mut any = false;
        for p in self
            .vertices
            .iter()
            .chain(self.triangles.iter().flatten())
            .chain(self.wires.iter().flatten())
        {
            if p.is_finite() {
                lo = lo.min(*p);
                hi = hi.max(*p);
                any = true;
            }
        }
        any.then_some((lo, hi))
    }

    /// Apply a rigid/affine transform in place (used when flattening mapped items).
    pub fn transform(&mut self, m: &DMat4) {
        use crate::curve::Frame;
        use crate::surface::Surface as S;
        let tp = |p: DVec3| m.transform_point3(p);
        let tv = |v: DVec3| m.transform_vector3(v);
        let scale = tv(DVec3::X).length();
        let tf = |f: &Frame| Frame::new(tp(f.o), tv(f.z), Some(tv(f.x)));
        fn tcurve(
            c: &mut Curve,
            tp: &dyn Fn(DVec3) -> DVec3,
            tv: &dyn Fn(DVec3) -> DVec3,
            tf: &dyn Fn(&Frame) -> Frame,
            scale: f64,
        ) {
            match c {
                Curve::Line { o, d } => {
                    *o = tp(*o);
                    *d = tv(*d).normalize_or_zero();
                }
                Curve::Circle { f, r } => {
                    *f = tf(f);
                    *r *= scale;
                }
                Curve::Ellipse { f, a, b } => {
                    *f = tf(f);
                    *a *= scale;
                    *b *= scale;
                }
                Curve::Nurbs(n) => {
                    for c in &mut n.ctrl {
                        let w = c.w;
                        let p = tp(c.truncate() / w);
                        *c = (p * w).extend(w);
                    }
                }
                Curve::Polyline(ps) => ps.iter_mut().for_each(|p| *p = tp(*p)),
            }
        }
        fn tsurf(
            s: &mut S,
            tp: &dyn Fn(DVec3) -> DVec3,
            tv: &dyn Fn(DVec3) -> DVec3,
            tf: &dyn Fn(&Frame) -> Frame,
            scale: f64,
        ) {
            // Mirroring transforms flip handedness; Frame::new keeps frames right-handed,
            // which would silently flip parameterizations. Mapped items are rigid in practice.
            match s {
                S::Plane(f) => *f = tf(f),
                S::Cylinder { f, r } | S::Sphere { f, r } => {
                    *f = tf(f);
                    *r *= scale;
                }
                S::Cone { f, r, .. } => {
                    *f = tf(f);
                    *r *= scale;
                }
                S::Torus { f, major, minor } => {
                    *f = tf(f);
                    *major *= scale;
                    *minor *= scale;
                }
                S::Nurbs(n) => {
                    for c in &mut n.s.ctrl {
                        let w = c.w;
                        let p = tp(c.truncate() / w);
                        *c = (p * w).extend(w);
                    }
                }
                S::Revolution(r) => {
                    tcurve(&mut r.profile, tp, tv, tf, scale);
                    r.axis = tf(&r.axis);
                }
                S::Extrusion(e) => {
                    tcurve(&mut e.profile, tp, tv, tf, scale);
                    e.dir = tv(e.dir);
                }
                S::Offset(o) => {
                    tsurf(&mut o.base, tp, tv, tf, scale);
                    o.dist *= scale;
                }
            }
        }
        for v in &mut self.vertices {
            *v = tp(*v);
        }
        for c in &mut self.curves {
            tcurve(c, &tp, &tv, &tf, scale);
        }
        for s in &mut self.surfaces {
            tsurf(s, &tp, &tv, &tf, scale);
        }
        for t in &mut self.triangles {
            for p in t.iter_mut() {
                *p = tp(*p);
            }
        }
        for w in &mut self.wires {
            for p in w.iter_mut() {
                *p = tp(*p);
            }
        }
    }

    /// Append another B-rep (indices are rebased).
    pub fn append(&mut self, mut other: Brep) {
        let (vb, cb, sb, eb) = (
            self.vertices.len() as u32,
            self.curves.len() as u32,
            self.surfaces.len() as u32,
            self.edges.len() as u32,
        );
        self.vertices.append(&mut other.vertices);
        self.curves.append(&mut other.curves);
        self.surfaces.append(&mut other.surfaces);
        for mut e in other.edges {
            e.v0 += vb;
            e.v1 += vb;
            e.curve = e.curve.map(|c| c + cb);
            self.edges.push(e);
        }
        for mut f in other.faces {
            f.surface += sb;
            for l in &mut f.loops {
                for e in &mut l.edges {
                    e.0 += eb;
                }
            }
            self.faces.push(f);
        }
        self.triangles.append(&mut other.triangles);
        self.wires.append(&mut other.wires);
    }
}

/// A unique piece of geometry (a "part" / body definition).
#[derive(Clone, Debug, Default)]
pub struct Part {
    pub name: String,
    pub brep: Brep,
    pub color: Option<Rgba>,
}

/// Assembly tree node. `transform` maps this node's space into its parent's.
#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub transform: DMat4,
    pub parts: Vec<u32>,
    pub children: Vec<u32>,
    pub color: Option<Rgba>,
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    pub parts: Vec<Part>,
    pub nodes: Vec<Node>,
    pub roots: Vec<u32>,
    /// Multiply model coordinates by this to get millimetres.
    pub unit_to_mm: f64,
    pub warnings: Vec<String>,
}

impl Model {
    pub fn add_node(&mut self, node: Node) -> u32 {
        self.nodes.push(node);
        (self.nodes.len() - 1) as u32
    }
}
