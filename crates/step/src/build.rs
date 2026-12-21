//! Interpret typed STEP entities: assembly structure, colours and B-rep geometry.

use crate::entities::{BsCurve, BsSurface, Ent, Id, Implicit};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use stepper_kernel::glam::{DMat4, DVec3, DVec4};
use stepper_kernel::nurbs::expand_knots;
use stepper_kernel::surface::{Extrusion, NurbsSurf, Offset, Revolution};
use stepper_kernel::{
    Brep, Curve, Edge, Face, Frame, Loop, Model, Node, NurbsCurve, NurbsSurface, Part, Rgba,
    Surface,
};

pub struct Db {
    pub ents: Vec<Ent>,
    pub ids: Vec<Id>,
    map: IdMap,
}

enum IdMap {
    /// Index + 1 per id (0 = absent); filled in parallel.
    Dense(Vec<AtomicU32>),
    Sparse(FxHashMap<Id, u32>),
}

static OTHER: Ent = Ent::Other;

impl Db {
    /// Assemble from per-chunk `(ids, entities)` in file order. Entities are
    /// moved into one array and the id map is filled in parallel; with
    /// duplicate ids the last record wins, as in a sequential read.
    pub fn from_chunks(parts: Vec<(Vec<Id>, Vec<Ent>)>) -> Db {
        let n: usize = parts.iter().map(|p| p.0.len()).sum();
        let max = parts
            .iter()
            .map(|p| p.0.iter().copied().max().unwrap_or(0))
            .max()
            .unwrap_or(0) as usize;
        let mut offs = Vec::with_capacity(parts.len());
        let mut o = 0usize;
        for p in &parts {
            offs.push(o);
            o += p.0.len();
        }
        let dense = max < n * 8 + 1024;
        let map: Vec<AtomicU32> = if dense {
            (0..=max).map(|_| AtomicU32::new(0)).collect()
        } else {
            Vec::new()
        };
        let mut ents: Vec<Ent> = Vec::with_capacity(n);
        let mut ids: Vec<Id> = Vec::with_capacity(n);
        {
            let mut es = &mut ents.spare_capacity_mut()[..n];
            let mut is = &mut ids.spare_capacity_mut()[..n];
            let mut jobs = Vec::with_capacity(parts.len());
            for (p, &off) in parts.into_iter().zip(&offs) {
                let k = p.0.len();
                let (a, r) = std::mem::take(&mut es).split_at_mut(k);
                es = r;
                let (b, r) = std::mem::take(&mut is).split_at_mut(k);
                is = r;
                jobs.push((p, a, b, off));
            }
            jobs.into_par_iter().for_each(|((pid, pent), de, di, off)| {
                if dense {
                    for (k, &id) in pid.iter().enumerate() {
                        map[id as usize].fetch_max((off + k + 1) as u32, Ordering::Relaxed);
                    }
                }
                for (d, s) in di.iter_mut().zip(pid) {
                    d.write(s);
                }
                for (d, s) in de.iter_mut().zip(pent) {
                    d.write(s);
                }
            });
        }
        // SAFETY: the chunks' lengths sum to `n` and every slot of both
        // arrays was written exactly once above.
        unsafe {
            ents.set_len(n);
            ids.set_len(n);
        }
        let map = if dense {
            IdMap::Dense(map)
        } else {
            IdMap::Sparse(ids.iter().enumerate().map(|(i, &id)| (id, i as u32)).collect())
        };
        Db { ents, ids, map }
    }

    #[inline]
    pub fn get(&self, id: Id) -> &Ent {
        let i = match &self.map {
            IdMap::Dense(v) => v
                .get(id as usize)
                .map_or(u32::MAX, |x| x.load(Ordering::Relaxed).wrapping_sub(1)),
            IdMap::Sparse(m) => m.get(&id).copied().unwrap_or(u32::MAX),
        };
        self.ents.get(i as usize).unwrap_or(&OTHER)
    }

    pub fn iter(&self) -> impl Iterator<Item = (Id, &Ent)> {
        self.ids.iter().copied().zip(self.ents.iter())
    }

    /// Record `i` (index into `ents`) with its id.
    #[inline]
    fn at(&self, i: u32) -> (Id, &Ent) {
        (self.ids[i as usize], &self.ents[i as usize])
    }

    fn point(&self, id: Id) -> Option<DVec3> {
        match self.get(id) {
            Ent::Point(p) => Some(DVec3::from_array(*p)),
            Ent::VertexPoint(p) => self.point(*p),
            _ => None,
        }
    }

    fn dir(&self, id: Id) -> Option<DVec3> {
        match self.get(id) {
            Ent::Direction(d) => DVec3::from_array(*d).try_normalize(),
            Ent::Vector { dir, .. } => self.dir(*dir),
            _ => None,
        }
    }

    fn frame(&self, id: Id) -> Option<Frame> {
        match self.get(id) {
            Ent::Axis2 { loc, axis, refd } => {
                let o = self.point(*loc)?;
                let z = axis.and_then(|a| self.dir(a)).unwrap_or(DVec3::Z);
                let x = refd.and_then(|r| self.dir(r));
                Some(Frame::new(o, z, x))
            }
            Ent::Axis1 { loc, axis } => Some(Frame::new(
                self.point(*loc)?,
                axis.and_then(|a| self.dir(a)).unwrap_or(DVec3::Z),
                None,
            )),
            _ => None,
        }
    }

    /// Placement matrix (local -> containing space).
    fn matrix(&self, id: Id) -> Option<DMat4> {
        match self.get(id) {
            Ent::Axis2 { .. } => {
                let f = self.frame(id)?;
                Some(DMat4::from_cols(
                    f.x.extend(0.0),
                    f.y.extend(0.0),
                    f.z.extend(0.0),
                    f.o.extend(1.0),
                ))
            }
            Ent::CartOp {
                axis1,
                axis2,
                origin,
                scale,
                axis3,
            } => {
                let o = self.point(*origin)?;
                let x = axis1.and_then(|a| self.dir(a)).unwrap_or(DVec3::X);
                let z0 = axis3.and_then(|a| self.dir(a)).unwrap_or_else(|| {
                    let y = axis2.and_then(|a| self.dir(a)).unwrap_or(DVec3::Y);
                    x.cross(y).try_normalize().unwrap_or(DVec3::Z)
                });
                let f = Frame::new(o, z0, Some(x));
                let s = if *scale != 0.0 { *scale } else { 1.0 };
                Some(DMat4::from_cols(
                    (f.x * s).extend(0.0),
                    (f.y * s).extend(0.0),
                    (f.z * s).extend(0.0),
                    o.extend(1.0),
                ))
            }
            _ => None,
        }
    }

    fn curve(&self, id: Id) -> Option<Curve> {
        Some(match self.get(id) {
            Ent::Line { pnt, dir } => Curve::Line {
                o: self.point(*pnt)?,
                d: self.dir(*dir)?,
            },
            Ent::Circle { pos, r } => Curve::Circle {
                f: self.frame(*pos)?,
                r: *r,
            },
            Ent::Ellipse { pos, a, b } => Curve::Ellipse {
                f: self.frame(*pos)?,
                a: *a,
                b: *b,
            },
            Ent::BsCurve(b) => Curve::Nurbs(self.nurbs_curve(b)?),
            Ent::Polyline(pts) => {
                let v: Option<Vec<DVec3>> = pts.iter().map(|&p| self.point(p)).collect();
                Curve::Polyline(v?)
            }
            Ent::TrimmedCurve { basis } => return self.curve(*basis),
            Ent::SurfaceCurve { curve } => return self.curve(*curve),
            _ => return None,
        })
    }

    fn nurbs_curve(&self, b: &BsCurve) -> Option<NurbsCurve> {
        let pts: Option<Vec<DVec3>> = b.ctrl.iter().map(|&p| self.point(p)).collect();
        let pts = pts?;
        let knots = match b.implicit {
            Some(k) => implicit_knots(k, b.degree, pts.len()),
            None => expand_knots(&b.knots, &b.mults),
        };
        NurbsCurve::new(b.degree, &pts, b.weights.as_deref(), knots)
    }

    fn surface(&self, id: Id, angle_scale: f64) -> Option<Surface> {
        Some(match self.get(id) {
            Ent::Plane { pos } => Surface::Plane(self.frame(*pos)?),
            Ent::Cylinder { pos, r } => Surface::Cylinder {
                f: self.frame(*pos)?,
                r: *r,
            },
            Ent::Cone { pos, r, semi_angle } => {
                let mut a = semi_angle * angle_scale;
                if a.abs() > std::f64::consts::FRAC_PI_2 + 1e-9 {
                    a = semi_angle.to_radians();
                }
                Surface::Cone {
                    f: self.frame(*pos)?,
                    r: *r,
                    tan_a: a.tan(),
                }
            }
            Ent::Sphere { pos, r } => Surface::Sphere {
                f: self.frame(*pos)?,
                r: *r,
            },
            Ent::Torus { pos, major, minor } => Surface::Torus {
                f: self.frame(*pos)?,
                major: *major,
                minor: *minor,
            },
            Ent::BsSurface(b) => Surface::Nurbs(Box::new(NurbsSurf::new(self.nurbs_surface(b)?))),
            Ent::Revolution { curve, axis } => Surface::Revolution(Box::new(Revolution::new(
                self.curve(*curve)?,
                self.frame(*axis)?,
            ))),
            Ent::Extrusion { curve, vector } => {
                let (dir, mag) = match self.get(*vector) {
                    Ent::Vector { dir, mag } => (self.dir(*dir)?, *mag),
                    Ent::Direction(_) => (self.dir(*vector)?, 1.0),
                    _ => return None,
                };
                Surface::Extrusion(Box::new(Extrusion::new(self.curve(*curve)?, dir * mag)))
            }
            Ent::OffsetSurface { base, dist } => Surface::Offset(Box::new(Offset {
                base: self.surface(*base, angle_scale)?,
                dist: *dist,
            })),
            Ent::TrimmedSurface { basis } => return self.surface(*basis, angle_scale),
            _ => return None,
        })
    }

    fn nurbs_surface(&self, b: &BsSurface) -> Option<NurbsSurface> {
        let nu = b.ctrl.len();
        let nv = b.ctrl.first()?.len();
        if b.ctrl.iter().any(|r| r.len() != nv) {
            return None;
        }
        let mut pts = Vec::with_capacity(nu * nv);
        for row in &b.ctrl {
            for &p in row {
                pts.push(self.point(p)?);
            }
        }
        let weights: Option<Vec<f64>> = b
            .weights
            .as_ref()
            .map(|w| w.iter().flatten().copied().collect());
        if weights.as_ref().is_some_and(|w| w.len() != nu * nv) {
            return None;
        }
        let (ku, kv) = match b.implicit {
            Some(k) => (implicit_knots(k, b.du, nu), implicit_knots(k, b.dv, nv)),
            None => (
                expand_knots(&b.uknots, &b.umults),
                expand_knots(&b.vknots, &b.vmults),
            ),
        };
        NurbsSurface::new(b.du, b.dv, nu, nv, &pts, weights.as_deref(), ku, kv)
    }
}

fn implicit_knots(kind: Implicit, p: usize, n: usize) -> Vec<f64> {
    match kind {
        Implicit::Bezier => {
            let segs = ((n.saturating_sub(1)) / p.max(1)).max(1);
            let mut k = vec![0.0; p + 1];
            for s in 1..segs {
                k.extend(std::iter::repeat_n(s as f64, p));
            }
            k.extend(std::iter::repeat_n(segs as f64, p + 1));
            k
        }
        Implicit::Uniform => (0..n + p + 1).map(|i| i as f64 - p as f64).collect(),
        Implicit::QuasiUniform => {
            let inner = n.saturating_sub(p + 1);
            let mut k = vec![0.0; p + 1];
            k.extend((1..=inner).map(|i| i as f64));
            k.extend(std::iter::repeat_n((inner + 1) as f64, p + 1));
            k
        }
    }
}

// ---------------------------------------------------------------------------
// Colours
// ---------------------------------------------------------------------------

fn resolve_colour(db: &Db, id: Id, depth: u32) -> Option<Rgba> {
    if depth > 12 {
        return None;
    }
    match db.get(id) {
        Ent::Colour(c) => Some([c[0], c[1], c[2], 1.0]),
        Ent::StyleAssignment(v) | Ent::SurfaceSideStyle(v) | Ent::FillAreaStyle(v) => {
            // Prefer fill colour; apply transparency from rendering properties.
            let mut col = None;
            let mut alpha = None;
            for &s in v {
                match db.get(s) {
                    Ent::SurfaceStyleRendering { colour, props } => {
                        for &p in props {
                            if let Ent::Transparency(t) = db.get(p) {
                                alpha = Some((1.0 - *t as f32).clamp(0.05, 1.0));
                            }
                        }
                        if col.is_none() {
                            col = resolve_colour(db, *colour, depth + 1);
                        }
                    }
                    _ => {
                        if let Some(c) = resolve_colour(db, s, depth + 1) {
                            col = Some(c);
                        }
                    }
                }
            }
            col.map(|mut c| {
                if let Some(a) = alpha {
                    c[3] = a;
                }
                c
            })
        }
        Ent::SurfaceStyleUsage { style } => resolve_colour(db, *style, depth + 1),
        Ent::SurfaceStyleFillArea(f) => resolve_colour(db, *f, depth + 1),
        Ent::FillAreaStyleColour(c) => resolve_colour(db, *c, depth + 1),
        Ent::SurfaceStyleRendering { colour, .. } => resolve_colour(db, *colour, depth + 1),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// B-rep construction
// ---------------------------------------------------------------------------

struct BrepBuilder<'a> {
    db: &'a Db,
    colors: &'a FxHashMap<Id, Rgba>,
    hidden: &'a FxHashSet<Id>,
    angle_scale: f64,
    brep: Brep,
    vmap: FxHashMap<Id, u32>,
    cmap: FxHashMap<Id, Option<u32>>,
    smap: FxHashMap<Id, Option<u32>>,
    emap: FxHashMap<Id, Option<u32>>,
}

impl<'a> BrepBuilder<'a> {
    fn vertex(&mut self, id: Id) -> Option<u32> {
        if let Some(&v) = self.vmap.get(&id) {
            return Some(v);
        }
        let p = self.db.point(id)?;
        let i = self.brep.vertices.len() as u32;
        self.brep.vertices.push(p);
        self.vmap.insert(id, i);
        Some(i)
    }

    fn curve(&mut self, id: Id) -> Option<u32> {
        if let Some(&c) = self.cmap.get(&id) {
            return c;
        }
        let r = self.db.curve(id).map(|c| {
            self.brep.curves.push(c);
            (self.brep.curves.len() - 1) as u32
        });
        self.cmap.insert(id, r);
        r
    }

    fn surface(&mut self, id: Id) -> Option<u32> {
        if let Some(&s) = self.smap.get(&id) {
            return s;
        }
        let r = self.db.surface(id, self.angle_scale).map(|s| {
            self.brep.surfaces.push(s);
            (self.brep.surfaces.len() - 1) as u32
        });
        self.smap.insert(id, r);
        r
    }

    fn edge(&mut self, id: Id) -> Option<u32> {
        if let Some(&e) = self.emap.get(&id) {
            return e;
        }
        let r = match self.db.get(id) {
            &Ent::EdgeCurve { v0, v1, geom, same } => (|| {
                let a = self.vertex(v0)?;
                let b = self.vertex(v1)?;
                let curve = self.curve(geom);
                self.brep.edges.push(Edge {
                    curve,
                    v0: a,
                    v1: b,
                    same_sense: same,
                });
                Some((self.brep.edges.len() - 1) as u32)
            })(),
            _ => None,
        };
        self.emap.insert(id, r);
        r
    }

    fn straight_edge(&mut self, a: u32, b: u32) -> u32 {
        self.brep.edges.push(Edge {
            curve: None,
            v0: a,
            v1: b,
            same_sense: true,
        });
        (self.brep.edges.len() - 1) as u32
    }

    fn item(&mut self, id: Id, color: Option<Rgba>, depth: u32) {
        if depth > 16 || self.hidden.contains(&id) {
            return;
        }
        let color = self.colors.get(&id).copied().or(color);
        match self.db.get(id) {
            Ent::SolidBrep(s) => self.item(*s, color, depth + 1),
            Ent::BrepWithVoids { outer, voids } => {
                self.item(*outer, color, depth + 1);
                for &v in voids {
                    self.item(v, color, depth + 1);
                }
            }
            Ent::SurfaceModel(v) => {
                for &s in v {
                    self.item(s, color, depth + 1);
                }
            }
            Ent::Shell(faces) => {
                for &f in faces {
                    self.face(f, color, false);
                }
            }
            Ent::OrientedShell { shell, orient } => {
                if let Ent::Shell(faces) = self.db.get(*shell) {
                    let color = self.colors.get(shell).copied().or(color);
                    for &f in faces {
                        self.face(f, color, !orient);
                    }
                }
            }
            Ent::Face { .. } => self.face(id, color, false),
            _ => {}
        }
    }

    fn face(&mut self, id: Id, color: Option<Rgba>, flip: bool) {
        let Ent::Face {
            bounds,
            surface,
            same,
        } = self.db.get(id)
        else {
            return;
        };
        let color = self.colors.get(&id).copied().or(color);
        let mut loops = Vec::with_capacity(bounds.len());
        let mut poly_pts: Vec<DVec3> = Vec::new();
        for &b in bounds {
            let Ent::FaceBound { lp, orient } = self.db.get(b) else {
                continue;
            };
            match self.db.get(*lp) {
                Ent::EdgeLoop(oes) => {
                    let mut edges = Vec::with_capacity(oes.len());
                    for &oe in oes {
                        if let Ent::OrientedEdge { edge, orient: o } = self.db.get(oe) {
                            if let Some(e) = self.edge(*edge) {
                                edges.push((e, *o));
                            }
                        }
                    }
                    if !orient {
                        edges.reverse();
                        for e in &mut edges {
                            e.1 = !e.1;
                        }
                    }
                    if !edges.is_empty() {
                        loops.push(Loop { edges });
                    }
                }
                Ent::PolyLoop(pts) => {
                    let vs: Vec<u32> = pts.iter().filter_map(|&p| self.vertex(p)).collect();
                    if vs.len() < 3 {
                        continue;
                    }
                    poly_pts.extend(vs.iter().map(|&v| self.brep.vertices[v as usize]));
                    let mut edges: Vec<(u32, bool)> = (0..vs.len())
                        .map(|i| (self.straight_edge(vs[i], vs[(i + 1) % vs.len()]), true))
                        .collect();
                    if !orient {
                        edges.reverse();
                        for e in &mut edges {
                            e.1 = !e.1;
                        }
                    }
                    loops.push(Loop { edges });
                }
                _ => {}
            }
        }
        if loops.is_empty() {
            return;
        }
        let surf = match surface.and_then(|s| self.surface(s)) {
            Some(s) => s,
            None if !poly_pts.is_empty() => {
                // Faceted face without geometry: plane from Newell's method.
                let mut n = DVec3::ZERO;
                let c = poly_pts.iter().copied().sum::<DVec3>() / poly_pts.len() as f64;
                for i in 0..poly_pts.len() {
                    let (a, b) = (poly_pts[i], poly_pts[(i + 1) % poly_pts.len()]);
                    n += (a - c).cross(b - c);
                }
                self.brep
                    .surfaces
                    .push(Surface::Plane(Frame::new(c, n, None)));
                (self.brep.surfaces.len() - 1) as u32
            }
            None => return,
        };
        self.brep.faces.push(Face {
            surface: surf,
            same_sense: *same != flip,
            loops,
            color,
        });
    }
}

// ---------------------------------------------------------------------------
// Assembly structure
// ---------------------------------------------------------------------------

struct Uf(Vec<u32>);
impl Uf {
    fn find(&mut self, mut x: u32) -> u32 {
        while self.0[x as usize] != x {
            let p = self.0[self.0[x as usize] as usize];
            self.0[x as usize] = p;
            x = p;
        }
        x
    }
    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[b as usize] = a;
        }
    }
}

fn is_geometry(e: &Ent) -> bool {
    matches!(
        e,
        Ent::SolidBrep(_)
            | Ent::BrepWithVoids { .. }
            | Ent::SurfaceModel(_)
            | Ent::Shell(_)
            | Ent::OrientedShell { .. }
            | Ent::Face { .. }
    )
}

/// Indices of the records the structure pass looks at, in file order; one
/// parallel sweep instead of a sequential pass over every record per kind.
#[derive(Default)]
struct Kinds {
    styled: Vec<u32>,
    invisible: Vec<u32>,
    reps: Vec<u32>,
    rep_rels: Vec<u32>,
    shape_def_reps: Vec<u32>,
    ctx_dep: Vec<u32>,
}

impl Kinds {
    fn of(db: &Db) -> Kinds {
        const CHUNK: usize = 1 << 16;
        let parts: Vec<Kinds> = db
            .ents
            .par_chunks(CHUNK)
            .enumerate()
            .map(|(c, ents)| {
                let mut k = Kinds::default();
                let base = (c * CHUNK) as u32;
                for (i, e) in ents.iter().enumerate() {
                    let i = base + i as u32;
                    match e {
                        Ent::StyledItem { .. } => k.styled.push(i),
                        Ent::Invisibility(_) => k.invisible.push(i),
                        Ent::ShapeRep { .. } => k.reps.push(i),
                        Ent::RepRel { .. } => k.rep_rels.push(i),
                        Ent::ShapeDefRep { .. } => k.shape_def_reps.push(i),
                        Ent::CtxDepShapeRep { .. } => k.ctx_dep.push(i),
                        _ => {}
                    }
                }
                k
            })
            .collect();
        let mut k = Kinds::default();
        for p in parts {
            k.styled.extend(p.styled);
            k.invisible.extend(p.invisible);
            k.reps.extend(p.reps);
            k.rep_rels.extend(p.rep_rels);
            k.shape_def_reps.extend(p.shape_def_reps);
            k.ctx_dep.extend(p.ctx_dep);
        }
        k
    }
}

pub fn build_model(db: &Db) -> Model {
    let kinds = Kinds::of(db);
    let mut model = Model {
        unit_to_mm: 1.0,
        ..Default::default()
    };

    // Units.
    let length_mm = |unit: Id| -> Option<f64> {
        match db.get(unit) {
            Ent::LengthUnit { mm: Some(v), .. } => Some(*v),
            Ent::LengthUnit {
                mm: None,
                conv: Some(c),
            } => match db.get(*c) {
                Ent::MeasureWithUnit { value, unit } => match db.get(*unit) {
                    Ent::LengthUnit { mm: Some(m), .. } => Some(value * m),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    };
    let angle_rad = |unit: Id| -> Option<f64> {
        match db.get(unit) {
            Ent::AngleUnit { rad: Some(v), .. } => Some(*v),
            Ent::AngleUnit {
                rad: None,
                conv: Some(c),
            } => match db.get(*c) {
                Ent::MeasureWithUnit { value, unit } => match db.get(*unit) {
                    Ent::AngleUnit { rad: Some(r), .. } => Some(value * r),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    };
    let ctx_units = |ctx: Option<Id>| -> (Option<f64>, Option<f64>) {
        let Some(c) = ctx else { return (None, None) };
        let Ent::Context { units } = db.get(c) else {
            return (None, None);
        };
        (
            units.iter().find_map(|&u| length_mm(u)),
            units.iter().find_map(|&u| angle_rad(u)),
        )
    };

    // Colours / visibility.
    let mut colors: FxHashMap<Id, Rgba> = FxHashMap::default();
    let mut styled_items: FxHashMap<Id, Id> = FxHashMap::default();
    let mut hidden: FxHashSet<Id> = FxHashSet::default();
    for (id, e) in kinds.styled.iter().map(|&i| db.at(i)) {
        if let Ent::StyledItem { styles, item } = e {
            styled_items.insert(id, *item);
            if let Some(c) = styles.iter().find_map(|&s| resolve_colour(db, s, 0)) {
                colors.insert(*item, c);
            }
        }
    }
    for (_, e) in kinds.invisible.iter().map(|&i| db.at(i)) {
        if let Ent::Invisibility(items) = e {
            for i in items {
                hidden.insert(styled_items.get(i).copied().unwrap_or(*i));
            }
        }
    }

    // Representations and their groups (reps linked without a transform).
    let reps: Vec<Id> = kinds.reps.iter().map(|&i| db.ids[i as usize]).collect();
    let rep_idx: FxHashMap<Id, u32> = reps
        .iter()
        .enumerate()
        .map(|(i, &r)| (r, i as u32))
        .collect();
    let mut uf = Uf((0..reps.len() as u32).collect());
    for (_, e) in kinds.rep_rels.iter().map(|&i| db.at(i)) {
        if let Ent::RepRel {
            rep1,
            rep2,
            xform: None,
        } = e
        {
            if let (Some(&a), Some(&b)) = (rep_idx.get(rep1), rep_idx.get(rep2)) {
                uf.union(a, b);
            }
        }
    }
    let group_of: Vec<u32> = (0..reps.len() as u32).map(|i| uf.find(i)).collect();

    // Product names per group.
    let product_name = |pd: Id| -> Option<String> {
        let Ent::ProductDef { formation } = db.get(pd) else {
            return None;
        };
        let Ent::ProductDefFormation { product } = db.get(*formation) else {
            return None;
        };
        let Ent::Product { name } = db.get(*product) else {
            return None;
        };
        Some(name.clone())
    };
    let mut pd_groups: FxHashMap<Id, Vec<u32>> = FxHashMap::default();
    let mut group_name: FxHashMap<u32, String> = FxHashMap::default();
    for (_, e) in kinds.shape_def_reps.iter().map(|&i| db.at(i)) {
        if let Ent::ShapeDefRep { def, rep } = e {
            if let (Ent::ProductDefShape { def: pd }, Some(&ri)) = (db.get(*def), rep_idx.get(rep))
            {
                let g = group_of[ri as usize];
                pd_groups.entry(*pd).or_default().push(g);
                if let Some(n) = product_name(*pd) {
                    group_name.entry(g).or_insert(n);
                }
            }
        }
    }

    // Placements: (parent group, child group, transform, name).
    let mut placements: Vec<(u32, u32, DMat4, Option<String>)> = Vec::new();
    let mut rel_nauo: FxHashMap<Id, Id> = FxHashMap::default();
    for (_, e) in kinds.ctx_dep.iter().map(|&i| db.at(i)) {
        if let Ent::CtxDepShapeRep { rel, pds } = e {
            if let Ent::ProductDefShape { def } = db.get(*pds) {
                if matches!(db.get(*def), Ent::Nauo { .. }) {
                    rel_nauo.insert(*rel, *def);
                }
            }
        }
    }
    for (id, e) in kinds.rep_rels.iter().map(|&i| db.at(i)) {
        let Ent::RepRel {
            rep1,
            rep2,
            xform: Some(x),
        } = e
        else {
            continue;
        };
        let (Some(&r1), Some(&r2)) = (rep_idx.get(rep1), rep_idx.get(rep2)) else {
            continue;
        };
        let (g1, g2) = (group_of[r1 as usize], group_of[r2 as usize]);
        let (it1, it2) = match db.get(*x) {
            Ent::ItemXform { it1, it2 } => (*it1, *it2),
            _ => continue,
        };
        let (Some(m1), Some(m2)) = (db.matrix(it1), db.matrix(it2)) else {
            continue;
        };
        let mut reversed = false;
        let mut name = None;
        if let Some(&nauo) = rel_nauo.get(&id) {
            if let Ent::Nauo {
                name: n,
                relating,
                related,
            } = db.get(nauo)
            {
                let child_groups = pd_groups.get(related);
                let parent_groups = pd_groups.get(relating);
                if child_groups.is_some_and(|c| c.contains(&g2))
                    || parent_groups.is_some_and(|p| p.contains(&g1))
                {
                    reversed = true;
                }
                let pname = product_name(*related);
                name = Some(occurrence_name(n, pname.as_deref()));
            }
        }
        if reversed {
            placements.push((g1, g2, m1 * m2.inverse(), name));
        } else {
            placements.push((g2, g1, m2 * m1.inverse(), name));
        }
    }

    // Geometry items and mapped items per group.
    let mut group_items: FxHashMap<u32, Vec<Id>> = FxHashMap::default();
    let mut group_ctx: FxHashMap<u32, Option<Id>> = FxHashMap::default();
    for (i, &r) in reps.iter().enumerate() {
        let Ent::ShapeRep { items, ctx } = db.get(r) else {
            continue;
        };
        let g = group_of[i];
        group_ctx.entry(g).or_insert(*ctx);
        for &it in items {
            match db.get(it) {
                e if is_geometry(e) => group_items.entry(g).or_default().push(it),
                Ent::MappedItem { source, target } => {
                    if let Ent::RepMap { origin, rep } = db.get(*source) {
                        if let (Some(&ci), Some(mo), Some(mt)) =
                            (rep_idx.get(rep), db.matrix(*origin), db.matrix(*target))
                        {
                            placements.push((g, group_of[ci as usize], mt * mo.inverse(), None));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    for items in group_items.values_mut() {
        items.sort_unstable();
        items.dedup();
    }

    // Representations attached only to a SHAPE_ASPECT / property definition
    // ("properties for subshape") repeat geometry owned by a product: skip them.
    let pd_linked: FxHashSet<u32> = pd_groups.values().flatten().copied().collect();
    let placed: FxHashSet<u32> = placements.iter().map(|p| p.1).collect();
    let mut aspect_only: FxHashSet<u32> = FxHashSet::default();
    for (_, e) in kinds.shape_def_reps.iter().map(|&i| db.at(i)) {
        if let Ent::ShapeDefRep { def, rep } = e {
            if !matches!(db.get(*def), Ent::ProductDefShape { .. }) {
                if let Some(&ri) = rep_idx.get(rep) {
                    let g = group_of[ri as usize];
                    if !pd_linked.contains(&g) && !placed.contains(&g) {
                        aspect_only.insert(g);
                    }
                }
            }
        }
    }
    group_items.retain(|g, _| !aspect_only.contains(g));

    // Global units: from the first context used by geometry (else any).
    let mut global_mm = None;
    let mut angle_scale = None;
    for (g, ctx) in &group_ctx {
        let (l, a) = ctx_units(*ctx);
        if group_items.contains_key(g) || global_mm.is_none() {
            if l.is_some() {
                global_mm = global_mm.or(l);
            }
            if a.is_some() {
                angle_scale = angle_scale.or(a);
            }
        }
    }
    model.unit_to_mm = global_mm.unwrap_or(1.0);
    let angle_scale = angle_scale.unwrap_or(1.0);

    // Build parts in parallel.
    let mut geo_groups: Vec<u32> = group_items.keys().copied().collect();
    geo_groups.sort_unstable();
    let parts: Vec<(u32, Part)> = geo_groups
        .par_iter()
        .map(|&g| {
            let mut b = BrepBuilder {
                db,
                colors: &colors,
                hidden: &hidden,
                angle_scale,
                brep: Brep::default(),
                vmap: FxHashMap::default(),
                cmap: FxHashMap::default(),
                smap: FxHashMap::default(),
                emap: FxHashMap::default(),
            };
            for &it in &group_items[&g] {
                b.item(it, None, 0);
            }
            let mut brep = b.brep;
            // Mixed units: scale into the global unit.
            if let Some(mm) = ctx_units(group_ctx.get(&g).copied().flatten()).0 {
                let s = mm / model.unit_to_mm;
                if (s - 1.0).abs() > 1e-9 {
                    brep.transform(&DMat4::from_scale(DVec3::splat(s)));
                }
            }
            (
                g,
                Part {
                    name: group_name.get(&g).cloned().unwrap_or_default(),
                    brep,
                    color: None,
                },
            )
        })
        .collect();
    let mut part_of: FxHashMap<u32, u32> = FxHashMap::default();
    for (g, p) in parts {
        if p.brep.is_empty() {
            continue;
        }
        part_of.insert(g, model.parts.len() as u32);
        model.parts.push(p);
    }

    // Tree.
    let mut children: FxHashMap<u32, Vec<(u32, DMat4, Option<String>)>> = FxHashMap::default();
    let mut is_child: FxHashSet<u32> = FxHashSet::default();
    for (p, c, m, n) in placements {
        if p == c {
            continue;
        }
        is_child.insert(c);
        children.entry(p).or_default().push((c, m, n));
    }
    let mut all_groups: Vec<u32> = group_of.clone();
    all_groups.sort_unstable();
    all_groups.dedup();
    let mut budget = 4_000_000usize;
    #[allow(clippy::too_many_arguments)]
    fn expand(
        model: &mut Model,
        g: u32,
        transform: DMat4,
        name: String,
        children: &FxHashMap<u32, Vec<(u32, DMat4, Option<String>)>>,
        part_of: &FxHashMap<u32, u32>,
        group_name: &FxHashMap<u32, String>,
        depth: u32,
        budget: &mut usize,
    ) -> Option<u32> {
        if depth > 64 || *budget == 0 {
            return None;
        }
        *budget -= 1;
        let mut kids = Vec::new();
        if let Some(cs) = children.get(&g) {
            for (c, m, n) in cs {
                let nm = n
                    .clone()
                    .unwrap_or_else(|| group_name.get(c).cloned().unwrap_or_default());
                if let Some(k) = expand(
                    model,
                    *c,
                    *m,
                    nm,
                    children,
                    part_of,
                    group_name,
                    depth + 1,
                    budget,
                ) {
                    kids.push(k);
                }
            }
        }
        let parts: Vec<u32> = part_of.get(&g).copied().into_iter().collect();
        if parts.is_empty() && kids.is_empty() {
            return None;
        }
        Some(model.add_node(Node {
            name,
            transform,
            parts,
            children: kids,
            color: None,
        }))
    }
    for &g in &all_groups {
        if is_child.contains(&g) {
            continue;
        }
        let name = group_name.get(&g).cloned().unwrap_or_default();
        if let Some(n) = expand(
            &mut model,
            g,
            DMat4::IDENTITY,
            name,
            &children,
            &part_of,
            &group_name,
            0,
            &mut budget,
        ) {
            model.roots.push(n);
        }
    }
    if budget == 0 {
        model.warnings.push("assembly too large; truncated".into());
    }
    model
}

fn occurrence_name(nauo_name: &str, product: Option<&str>) -> String {
    let n = nauo_name.trim();
    // Exporter boilerplate rather than an instance name.
    let generic = ["next assembly relationship", "nauo", "none", "unknown"]
        .iter()
        .any(|g| n.eq_ignore_ascii_case(g));
    let meaningful = !n.is_empty()
        && !generic
        && !n.starts_with("=>")
        && !n
            .chars()
            .all(|c| c.is_ascii_digit() || c == ':' || c == '.');
    match (meaningful, product) {
        (true, Some(p)) if p != n => n.to_string(),
        (_, Some(p)) => p.to_string(),
        (true, None) => n.to_string(),
        _ => String::new(),
    }
}

#[allow(dead_code)]
fn _unused(_: DVec4) {}
