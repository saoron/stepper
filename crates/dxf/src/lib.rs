//! DXF reader: ASCII and binary DXF, R12 through current releases.
//!
//! Model-space linework becomes coloured line lists, fills (solid hatches,
//! SOLID / TRACE, wide polylines, text) become flat triangles, and 3D faces
//! and meshes become lit triangles. Each layer's loose entities merge into
//! one mesh; each block reference becomes an instance of a mesh built once
//! per block (and per inherited layer and colour), so repeated symbols are
//! drawn instanced.

pub mod aci;
mod doc;
mod draw;
mod hatch;
mod reader;
mod text;
mod tri;

use doc::{Boundary, Color, Common, Document, Edge, Entity, Kind};
use draw::{Painter, arc2d, bulge_arc, bulge_points, ccw_sweep, ocs, ocs4};
use glam::{DMat4, DVec2, DVec3};
use rustc_hash::FxHashMap;
use std::f64::consts::TAU;
use std::time::{Duration, Instant};
use stepper_kernel::{Mesh, NurbsCurve};
use text::Font;

pub use reader::is_dxf;

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    /// (mesh, mesh space -> drawing units).
    pub instances: Vec<(u32, DMat4)>,
    /// Starts hidden: a layer the drawing has switched off or frozen.
    pub hidden: bool,
}

#[derive(Debug, Default)]
pub struct Drawing {
    pub meshes: Vec<Mesh>,
    pub nodes: Vec<Node>,
    pub roots: Vec<u32>,
    pub unit_to_mm: f64,
    pub warnings: Vec<String>,
    pub entities: usize,
    pub parse: Duration,
    pub build: Duration,
}

/// Read a DXF file. `name` labels the root of the tree.
pub fn read(buf: &[u8], name: &str) -> Result<Drawing, String> {
    let t = Instant::now();
    let doc = doc::parse(buf)?;
    let parse = t.elapsed();
    let t = Instant::now();
    let mut d = Builder::new(&doc).run(name);
    d.parse = parse;
    d.build = t.elapsed();
    d.entities = doc.entity_count;
    d.unit_to_mm = doc.unit_to_mm();
    Ok(d)
}

const NO_LAYER: u32 = u32::MAX;

/// A block reference's tree node: its name and placed meshes.
type InsertNode = (String, Vec<(u32, DMat4)>);
const MAX_DEPTH: u32 = 24;
/// Vertices (triangle corners plus line ends) before we stop adding.
const BUDGET: usize = 80_000_000;
/// Pattern lines per hatch family before it is drawn as outline only.
const PATTERN_LINES: usize = 5000;

#[derive(Clone, Copy)]
struct Ctx {
    xf: DMat4,
    /// Layer that entities on layer "0" take (inside a block), or NO_LAYER.
    layer: u32,
    /// BYBLOCK colour (0xRRGGBB).
    byblock: u32,
    order: f32,
    /// Chord tolerance in mesh units.
    tol: f64,
    depth: u32,
    /// A layer drawn even though it is off or frozen (its tree node starts
    /// hidden instead), or NO_LAYER.
    reveal: u32,
}

struct Builder<'d> {
    doc: &'d Document,
    font: Font,
    tol: f64,
    blocks: FxHashMap<(usize, u32, u32), Option<u32>>,
    meshes: Vec<Mesh>,
    used: usize,
    truncated: bool,
    missing_blocks: usize,
    too_deep: usize,
    dense_hatches: usize,
}

/// Colours as drawn on the light background: white (ACI 7) turns to ink,
/// and very light colours darken enough to read.
fn ink(rgb: u32) -> u32 {
    let (r, g, b) = (
        ((rgb >> 16) & 255) as f32 / 255.0,
        ((rgb >> 8) & 255) as f32 / 255.0,
        (rgb & 255) as f32 / 255.0,
    );
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let (r, g, b) = if luma > 0.94 && (r - g).abs() < 0.08 && (g - b).abs() < 0.08 {
        (0.14, 0.16, 0.20)
    } else if luma > 0.72 {
        let k = 0.62 / luma;
        (r * k, g * k, b * k)
    } else {
        (r, g, b)
    };
    stepper_kernel::mesh::pack_rgba([r, g, b, 1.0])
}

impl<'d> Builder<'d> {
    fn new(doc: &'d Document) -> Builder<'d> {
        let tol = doc
            .extents
            .map(|(lo, hi)| (hi - lo).truncate().length() * 2e-5)
            .unwrap_or(0.0);
        Builder {
            doc,
            font: Font::new(),
            tol,
            blocks: FxHashMap::default(),
            meshes: Vec::new(),
            used: 0,
            truncated: false,
            missing_blocks: 0,
            too_deep: 0,
            dense_hatches: 0,
        }
    }

    fn run(mut self, name: &str) -> Drawing {
        let doc = self.doc;
        let mut warnings = Vec::new();
        let mut list: Vec<&Entity> = doc.entities.iter().filter(|e| !e.c.paper).collect();
        if !list.iter().any(|e| self.drawable(e)) {
            let paper: Vec<&Entity> = doc
                .entities
                .iter()
                .filter(|e| e.c.paper)
                .chain(
                    doc.blocks
                        .iter()
                        .filter(|b| b.name.eq_ignore_ascii_case("*Paper_Space"))
                        .flat_map(|b| &b.entities),
                )
                .collect();
            if paper.iter().any(|e| self.drawable(e)) {
                warnings.push("Model space is empty; showing the paper-space layout.".into());
                list = paper;
            }
        }

        let nl = doc.layers.len();
        let mut layer_mesh: Vec<Mesh> = vec![Mesh::default(); nl];
        let mut layer_nodes: Vec<Vec<InsertNode>> = vec![Vec::new(); nl];
        let n = list.len().max(1) as f32;
        for (i, e) in list.iter().enumerate() {
            if self.truncated {
                break;
            }
            let top = Ctx {
                xf: DMat4::IDENTITY,
                layer: NO_LAYER,
                byblock: aci::rgb(7),
                order: (i as f32 + 0.5) / n,
                tol: self.tol,
                depth: 0,
                reveal: e.c.layer,
            };
            if let Kind::Insert { .. } = e.kind {
                if let Some(node) = self.top_insert(e, &top) {
                    layer_nodes[e.c.layer as usize].push(node);
                }
            } else {
                self.emit(e, &top, &mut layer_mesh[e.c.layer as usize]);
            }
        }

        let mut nodes = vec![Node {
            name: name.to_string(),
            parent: None,
            children: Vec::new(),
            instances: Vec::new(),
            hidden: false,
        }];
        for (l, (mesh, inserts)) in layer_mesh.into_iter().zip(layer_nodes).enumerate() {
            if mesh.is_empty() && inserts.is_empty() {
                continue;
            }
            let id = nodes.len() as u32;
            nodes[0].children.push(id);
            let mut instances = Vec::new();
            if !mesh.is_empty() {
                instances.push((self.meshes.len() as u32, DMat4::IDENTITY));
                self.meshes.push(mesh);
            }
            let layer = &doc.layers[l];
            nodes.push(Node {
                name: layer.name.clone(),
                parent: Some(0),
                children: Vec::new(),
                instances,
                hidden: !layer.on || layer.frozen,
            });
            for (bname, inst) in inserts {
                let k = nodes.len() as u32;
                nodes[id as usize].children.push(k);
                nodes.push(Node {
                    name: bname,
                    parent: Some(id),
                    children: Vec::new(),
                    instances: inst,
                    hidden: false,
                });
            }
        }

        let mut skipped: Vec<_> = doc.skipped.iter().collect();
        skipped.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        if !skipped.is_empty() {
            let list: Vec<String> = skipped
                .iter()
                .take(8)
                .map(|(k, n)| format!("{n} × {k}"))
                .collect();
            warnings.push(format!("Not drawn: {}", list.join(", ")));
        }
        if self.missing_blocks > 0 {
            warnings.push(format!(
                "{} references to blocks that are not defined",
                self.missing_blocks
            ));
        }
        if self.too_deep > 0 {
            warnings.push(format!(
                "{} block references nested deeper than {MAX_DEPTH} levels were skipped",
                self.too_deep
            ));
        }
        if self.dense_hatches > 0 {
            warnings.push(format!(
                "{} hatch patterns too dense to draw; showing their outlines",
                self.dense_hatches
            ));
        }
        if self.truncated {
            warnings.push("The drawing is too large to show in full; it was cut short.".into());
        }
        Drawing {
            meshes: self.meshes,
            nodes,
            roots: vec![0],
            warnings,
            ..Default::default()
        }
    }

    fn drawable(&self, e: &Entity) -> bool {
        !matches!(e.kind, Kind::Point | Kind::Ignored) && self.doc.layers[e.c.layer as usize].on
    }

    fn eff_layer(&self, c: &Common, ctx: &Ctx) -> u32 {
        if c.layer == 0 && ctx.layer != NO_LAYER {
            ctx.layer
        } else {
            c.layer
        }
    }

    fn rgb(&self, c: &Common, ctx: &Ctx) -> u32 {
        match c.color {
            Color::ByLayer => self.doc.layers[self.eff_layer(c, ctx) as usize].color,
            Color::ByBlock => ctx.byblock,
            Color::Rgb(x) => x,
        }
    }

    fn block_index(&mut self, name: &str) -> Option<usize> {
        let b = self.doc.block_index(name);
        if b.is_none() {
            self.missing_blocks += 1;
        }
        b
    }

    /// A model-space INSERT: an instanced block mesh, plus its attributes.
    fn top_insert(&mut self, e: &Entity, top: &Ctx) -> Option<InsertNode> {
        let Kind::Insert {
            block,
            p,
            scale,
            rotation,
            cols,
            rows,
            col_sp,
            row_sp,
            attribs,
        } = &e.kind
        else {
            return None;
        };
        let layer = e.c.layer;
        let rgb = self.rgb(&e.c, top);
        let mut instances = Vec::new();
        if let Some(bi) = self.block_index(block) {
            let key = (bi, layer, rgb);
            let mesh = match self.blocks.get(&key) {
                Some(m) => *m,
                None => {
                    let b = &self.doc.blocks[bi];
                    let s = scale.abs().max_element().max(1e-12);
                    let ctx = Ctx {
                        xf: DMat4::from_translation(-b.base),
                        layer,
                        byblock: rgb,
                        order: top.order,
                        tol: self.tol / s,
                        depth: 1,
                        reveal: top.reveal,
                    };
                    let mut m = Mesh::default();
                    for be in &b.entities {
                        self.emit(be, &ctx, &mut m);
                    }
                    let id = (!m.is_empty()).then(|| {
                        self.meshes.push(m);
                        self.meshes.len() as u32 - 1
                    });
                    self.blocks.insert(key, id);
                    id
                }
            };
            if let Some(mesh) = mesh {
                let cells = (*cols as u64 * *rows as u64).min(100_000) as u32;
                for k in 0..cells {
                    let (c, r) = (k % cols, k / cols);
                    let m = insert_matrix(
                        e.c.n,
                        *p,
                        *rotation,
                        DVec3::new(c as f64 * col_sp, r as f64 * row_sp, 0.0),
                        *scale,
                    );
                    instances.push((mesh, m));
                }
            }
        }
        if !attribs.is_empty() {
            let ctx = Ctx {
                layer,
                byblock: rgb,
                depth: 1,
                ..*top
            };
            let mut m = Mesh::default();
            for a in attribs {
                self.emit(a, &ctx, &mut m);
            }
            if !m.is_empty() {
                self.meshes.push(m);
                instances.push((self.meshes.len() as u32 - 1, DMat4::IDENTITY));
            }
        }
        (!instances.is_empty()).then(|| (block.clone(), instances))
    }

    fn emit(&mut self, e: &Entity, ctx: &Ctx, mesh: &mut Mesh) {
        if self.truncated || e.c.invisible {
            return;
        }
        let li = self.eff_layer(&e.c, ctx);
        let layer = &self.doc.layers[li as usize];
        let (on, frozen) = if li == ctx.reveal {
            (true, false)
        } else {
            (layer.on, layer.frozen)
        };
        if frozen {
            return;
        }
        let rgb = self.rgb(&e.c, ctx);
        match &e.kind {
            Kind::Insert {
                block,
                p,
                scale,
                rotation,
                cols,
                rows,
                col_sp,
                row_sp,
                attribs,
            } => {
                if ctx.depth >= MAX_DEPTH {
                    self.too_deep += 1;
                    return;
                }
                let inner = Ctx {
                    layer: self.eff_layer(&e.c, ctx),
                    byblock: rgb,
                    depth: ctx.depth + 1,
                    ..*ctx
                };
                if let Some(bi) = self.block_index(block) {
                    let b = &self.doc.blocks[bi];
                    let cells = (*cols as u64 * *rows as u64).min(100_000) as u32;
                    for k in 0..cells {
                        let (c, r) = (k % cols, k / cols);
                        let m = insert_matrix(
                            e.c.n,
                            *p,
                            *rotation,
                            DVec3::new(c as f64 * col_sp, r as f64 * row_sp, 0.0),
                            *scale,
                        );
                        let ictx = Ctx {
                            xf: ctx.xf * m * DMat4::from_translation(-b.base),
                            ..inner
                        };
                        for be in &b.entities {
                            self.emit(be, &ictx, mesh);
                        }
                    }
                }
                for a in attribs {
                    self.emit(a, &inner, mesh);
                }
            }
            Kind::Dimension(block) => {
                if ctx.depth >= MAX_DEPTH {
                    self.too_deep += 1;
                    return;
                }
                let inner = Ctx {
                    layer: self.eff_layer(&e.c, ctx),
                    byblock: rgb,
                    depth: ctx.depth + 1,
                    ..*ctx
                };
                if let Some(bi) = self.block_index(block) {
                    for be in &self.doc.blocks[bi].entities {
                        self.emit(be, &inner, mesh);
                    }
                }
            }
            _ => {
                if !on {
                    return;
                }
                let before = mesh.positions.len() + mesh.wires.len();
                // Fills keep file order among themselves; text goes above
                // them all (exports rarely mean text to vanish under copper).
                let order = match e.kind {
                    Kind::Text(_) | Kind::MText(_) => 0.5 + ctx.order * 0.5,
                    _ => ctx.order * 0.5,
                };
                let mut pt = Painter::new(mesh, ctx.xf, ink(rgb), order, ctx.tol);
                self.geometry(e, &mut pt);
                let added = pt.mesh.positions.len() + pt.mesh.wires.len() - before;
                self.used += added;
                if self.used > BUDGET {
                    self.truncated = true;
                }
            }
        }
    }

    fn geometry(&mut self, e: &Entity, pt: &mut Painter) {
        let n = e.c.n;
        match &e.kind {
            Kind::Line(a, b) => pt.seg(*a, *b),
            Kind::Circle { c, r } => {
                let pts = arc2d(pt, c.truncate(), *r, 0.0, TAU);
                let m = ocs4(n);
                let p3: Vec<DVec3> = pts
                    .iter()
                    .map(|p| m.transform_point3(p.extend(c.z)))
                    .collect();
                pt.polyline(&p3, false);
            }
            Kind::Arc { c, r, a0, a1 } => {
                let pts = arc2d(pt, c.truncate(), *r, *a0, ccw_sweep(*a0, *a1));
                let m = ocs4(n);
                let p3: Vec<DVec3> = pts
                    .iter()
                    .map(|p| m.transform_point3(p.extend(c.z)))
                    .collect();
                pt.polyline(&p3, false);
            }
            Kind::Ellipse {
                c,
                major,
                ratio,
                t0,
                t1,
            } => {
                let minor = n.cross(*major) * *ratio;
                let sweep = if (t1 - t0).abs() >= TAU - 1e-9 {
                    TAU
                } else {
                    ccw_sweep(*t0, *t1)
                };
                let k = pt.segments(major.length(), sweep);
                let p3: Vec<DVec3> = (0..=k)
                    .map(|i| {
                        let t = t0 + sweep * i as f64 / k as f64;
                        *c + *major * t.cos() + minor * t.sin()
                    })
                    .collect();
                pt.polyline(&p3, false);
            }
            Kind::Poly { v, closed, ocs: is_ocs } => {
                if v.is_empty() {
                    return;
                }
                if *is_ocs {
                    let m = ocs4(n);
                    let z = v[0].p.z;
                    let wide = v.iter().any(|x| x.w0 > 0.0 || x.w1 > 0.0);
                    if wide {
                        wide_polyline(pt, v, *closed, &(m * DMat4::from_translation(DVec3::Z * z)));
                    } else {
                        let pv: Vec<(DVec2, f64)> =
                            v.iter().map(|x| (x.p.truncate(), x.bulge)).collect();
                        let pts = bulge_points(pt, &pv, *closed);
                        let p3: Vec<DVec3> = pts
                            .iter()
                            .map(|p| m.transform_point3(p.extend(z)))
                            .collect();
                        pt.polyline(&p3, false);
                    }
                } else {
                    let p3: Vec<DVec3> = v.iter().map(|x| x.p).collect();
                    pt.polyline(&p3, *closed);
                }
            }
            Kind::PolygonMesh {
                m,
                n: nn,
                closed_m,
                closed_n,
                v,
            } => {
                let (m, nn) = (*m, *nn);
                if m < 2 || nn < 2 || v.len() < m * nn {
                    return;
                }
                let at = |i: usize, j: usize| v[(i % m) * nn + (j % nn)];
                let im = if *closed_m { m } else { m - 1 };
                let jn = if *closed_n { nn } else { nn - 1 };
                for i in 0..im {
                    for j in 0..jn {
                        pt.face(&[at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
                    }
                }
                for i in 0..m {
                    for j in 0..jn {
                        pt.edge(at(i, j), at(i, j + 1));
                    }
                }
                for j in 0..nn {
                    for i in 0..im {
                        pt.edge(at(i, j), at(i + 1, j));
                    }
                }
            }
            Kind::Polyface { v, faces } => {
                for f in faces {
                    let idx: Vec<i32> = f.iter().copied().filter(|&i| i != 0).collect();
                    let pts: Vec<DVec3> = idx
                        .iter()
                        .filter_map(|&i| v.get(i.unsigned_abs() as usize - 1).copied())
                        .collect();
                    if pts.len() != idx.len() || pts.len() < 2 {
                        continue;
                    }
                    pt.face(&pts);
                    for k in 0..pts.len() {
                        if idx[k] > 0 {
                            pt.edge(pts[k], pts[(k + 1) % pts.len()]);
                        }
                    }
                }
            }
            Kind::Mesh { v, faces } => {
                for f in faces {
                    let pts: Vec<DVec3> =
                        f.iter().filter_map(|&i| v.get(i as usize).copied()).collect();
                    if pts.len() < 3 {
                        continue;
                    }
                    pt.face(&pts);
                    for k in 0..pts.len() {
                        pt.edge(pts[k], pts[(k + 1) % pts.len()]);
                    }
                }
            }
            Kind::Spline {
                degree,
                knots,
                ctrl,
                weights,
                fit,
                closed,
            } => {
                let pts = spline_points(*degree, knots, ctrl, weights, fit, *closed);
                pt.polyline(&pts, false);
            }
            Kind::Face3d { p, hidden_edges } => {
                let pts: Vec<DVec3> = if p[3] == p[2] {
                    p[..3].to_vec()
                } else {
                    p.to_vec()
                };
                pt.face(&pts);
                for k in 0..pts.len() {
                    if hidden_edges & (1 << k) == 0 {
                        pt.edge(pts[k], pts[(k + 1) % pts.len()]);
                    }
                }
            }
            Kind::Solid(p) => {
                let m = ocs4(n);
                let w: Vec<DVec3> = p
                    .iter()
                    .map(|q| m.transform_point3(DVec3::new(q.x, q.y, p[0].z)))
                    .collect();
                // Corner order is 1, 2, 4, 3 around the outline.
                pt.flat_tri(w[0], w[1], w[2]);
                if p[3] != p[2] {
                    pt.flat_tri(w[1], w[3], w[2]);
                }
            }
            Kind::Text(t) => self.text(t, n, pt),
            Kind::MText(t) => self.mtext(t, n, pt),
            Kind::Leader(v) => pt.polyline(v, false),
            Kind::Hatch(h) => self.hatch(h, n, pt),
            Kind::Point | Kind::Ignored | Kind::Insert { .. } | Kind::Dimension(_) => {}
        }
    }

    fn text(&mut self, t: &doc::Text, n: DVec3, pt: &mut Painter) {
        let s = text::decode_specials(&t.text);
        if s.trim().is_empty() {
            return;
        }
        let w = self.font.measure(&s).max(1e-9);
        let h = if t.height > 0.0 { t.height } else { 1.0 };
        let wf = if t.width_factor > 0.0 {
            t.width_factor
        } else {
            1.0
        };
        let rot = DVec2::new(t.rotation.cos(), t.rotation.sin());
        let (anchor, dir, mut sx, mut sy, origin) = match (t.halign, t.p2) {
            (3 | 5, Some(p2)) if (p2 - t.p).truncate().length() > 1e-12 => {
                let d = (p2 - t.p).truncate();
                let sx = d.length() / w;
                let sy = if t.halign == 3 { sx / wf } else { h };
                (t.p, d, sx, sy, DVec2::ZERO)
            }
            _ => {
                let anchor = if t.halign == 0 && t.valign == 0 {
                    t.p
                } else {
                    t.p2.unwrap_or(t.p)
                };
                let o = text::align(w, t.halign, t.valign, self.font.descent);
                (anchor, rot, h * wf, h, o)
            }
        };
        if t.mirror_x {
            sx = -sx;
        }
        if t.mirror_y {
            sy = -sy;
        }
        let frame = ocs4(n) * text::frame(anchor, dir, sx, sy);
        text::draw_line(&mut self.font, pt, &s, &frame, origin, t.oblique);
    }

    fn mtext(&mut self, t: &doc::MText, n: DVec3, pt: &mut Painter) {
        let h = if t.height > 0.0 { t.height } else { 1.0 };
        let width = if t.width > 0.0 { t.width / h } else { 0.0 };
        let lines: Vec<String> = text::mtext_paragraphs(&t.text)
            .iter()
            .flat_map(|p| text::wrap(&mut self.font, p, width))
            .collect();
        if lines.iter().all(|l| l.trim().is_empty()) {
            return;
        }
        let basis = ocs(n);
        let x = t
            .dir
            .map(|d| d - n * d.dot(n))
            .and_then(|d| d.try_normalize())
            .unwrap_or_else(|| basis.x_axis * t.rotation.cos() + basis.y_axis * t.rotation.sin());
        let y = n.cross(x);
        let frame = DMat4::from_cols(
            (x * h).extend(0.0),
            (y * h).extend(0.0),
            n.extend(0.0),
            t.p.extend(1.0),
        );
        let ls = 5.0 / 3.0 * if t.spacing > 0.0 { t.spacing } else { 1.0 };
        let total = 1.0 + (lines.len() - 1) as f64 * ls;
        let a = (t.attach.clamp(1, 9) - 1) as usize;
        let (col, row) = (a % 3, a / 3);
        let top = match row {
            0 => 0.0,
            1 => total / 2.0,
            _ => total,
        };
        for (i, line) in lines.iter().enumerate() {
            let lw = self.font.measure(line);
            let x0 = match col {
                0 => 0.0,
                1 => -lw / 2.0,
                _ => -lw,
            };
            let y0 = top - 1.0 - i as f64 * ls;
            text::draw_line(&mut self.font, pt, line, &frame, DVec2::new(x0, y0), 0.0);
        }
    }

    fn hatch(&mut self, h: &doc::Hatch, n: DVec3, pt: &mut Painter) {
        let loops: Vec<Vec<DVec2>> = h
            .paths
            .iter()
            .map(|b| boundary_points(pt, b))
            .filter(|l| l.len() >= 3)
            .collect();
        if loops.is_empty() {
            return;
        }
        let plane = ocs4(n) * DMat4::from_translation(DVec3::Z * h.elevation);
        let outline = |pt: &mut Painter| {
            for l in &loops {
                let p3: Vec<DVec3> = l
                    .iter()
                    .map(|p| plane.transform_point3(p.extend(0.0)))
                    .collect();
                pt.polyline(&p3, true);
            }
        };
        if h.solid || h.pattern.is_empty() {
            let (pts, tris) = tri::fill(&loops);
            if tris.is_empty() {
                outline(pt);
            } else {
                pt.fill2d(&pts, &tris, &plane);
            }
            return;
        }
        let mut segs = Vec::new();
        for l in &h.pattern {
            match hatch::pattern_segments(&loops, l, PATTERN_LINES) {
                Some(s) => segs.extend(s),
                None => {
                    self.dense_hatches += 1;
                    outline(pt);
                    return;
                }
            }
        }
        for (a, b) in segs {
            pt.seg(
                plane.transform_point3(a.extend(0.0)),
                plane.transform_point3(b.extend(0.0)),
            );
        }
    }
}

/// Block reference placement (without the block's base point).
fn insert_matrix(n: DVec3, p: DVec3, rotation: f64, cell: DVec3, scale: DVec3) -> DMat4 {
    let s = DVec3::new(
        if scale.x == 0.0 { 1.0 } else { scale.x },
        if scale.y == 0.0 { 1.0 } else { scale.y },
        if scale.z == 0.0 { 1.0 } else { scale.z },
    );
    ocs4(n)
        * DMat4::from_translation(p)
        * DMat4::from_rotation_z(rotation)
        * DMat4::from_translation(cell)
        * DMat4::from_scale(s)
}

/// Wide polyline: each segment a filled quad (or annular strip for arcs),
/// with bevelled joins. `plane` maps OCS 2D (at the elevation) to entity space.
fn wide_polyline(pt: &mut Painter, v: &[doc::PolyVertex], closed: bool, plane: &DMat4) {
    let n = v.len();
    let segs = if closed { n } else { n.saturating_sub(1) };
    let to3 = |p: DVec2| plane.transform_point3(p.extend(0.0));
    // (left, right) edge points at the start and end of each segment, and
    // the vertex it ends on.
    type Side = (DVec2, DVec2);
    let mut ends: Vec<(Side, Side, DVec2)> = Vec::new();
    for i in 0..segs {
        let (a, b) = (&v[i], &v[(i + 1) % n]);
        let (p0, p1) = (a.p.truncate(), b.p.truncate());
        let (h0, h1) = (a.w0 * 0.5, a.w1 * 0.5);
        if (p1 - p0).length_squared() < 1e-24 {
            continue;
        }
        match bulge_arc(p0, p1, a.bulge) {
            Some((c, r, a0, sw)) => {
                let k = pt.segments(r + h0.max(h1), sw);
                let ring = |t: f64| {
                    let ang = a0 + sw * t;
                    let dir = DVec2::new(ang.cos(), ang.sin());
                    let hw = h0 + (h1 - h0) * t;
                    let s = if sw > 0.0 { 1.0 } else { -1.0 };
                    (c + dir * (r - hw * s), c + dir * (r + hw * s))
                };
                let first = ring(0.0);
                let mut prev = first;
                for j in 1..=k {
                    let cur = ring(j as f64 / k as f64);
                    pt.flat_quad(to3(prev.0), to3(cur.0), to3(cur.1), to3(prev.1));
                    prev = cur;
                }
                ends.push((first, prev, p1));
            }
            None => {
                let d = (p1 - p0).normalize();
                let nl = d.perp();
                let s = (p0 + nl * h0, p0 - nl * h0);
                let e = (p1 + nl * h1, p1 - nl * h1);
                if h0 > 0.0 || h1 > 0.0 {
                    pt.flat_quad(to3(s.0), to3(e.0), to3(e.1), to3(s.1));
                } else {
                    pt.seg(to3(p0), to3(p1));
                }
                ends.push((s, e, p1));
            }
        }
    }
    // Bevel joins: fill the wedge between one segment's end and the next's start.
    let joins = if closed {
        ends.len()
    } else {
        ends.len().saturating_sub(1)
    };
    for i in 0..joins {
        let (_, e, p) = ends[i];
        let (s, _, _) = ends[(i + 1) % ends.len()];
        if (e.0 - s.0).length_squared() > 0.0 {
            pt.flat_tri(to3(p), to3(e.0), to3(s.0));
        }
        if (e.1 - s.1).length_squared() > 0.0 {
            pt.flat_tri(to3(p), to3(e.1), to3(s.1));
        }
    }
}

fn spline_points(
    degree: usize,
    knots: &[f64],
    ctrl: &[DVec3],
    weights: &[f64],
    fit: &[DVec3],
    closed: bool,
) -> Vec<DVec3> {
    if ctrl.len() > degree && !knots.is_empty() {
        let w = (weights.len() == ctrl.len()).then_some(weights);
        if let Some(c) = NurbsCurve::new(degree, ctrl, w, knots.to_vec()) {
            let (t0, t1) = c.domain();
            let k = (ctrl.len() * 12).clamp(24, 4000);
            return (0..=k)
                .map(|i| c.eval(t0 + (t1 - t0) * i as f64 / k as f64))
                .collect();
        }
    }
    if fit.len() >= 2 {
        return catmull_rom(fit, closed);
    }
    ctrl.to_vec()
}

/// A smooth curve through fit points (centripetal-free uniform Catmull-Rom).
fn catmull_rom(p: &[DVec3], closed: bool) -> Vec<DVec3> {
    let n = p.len();
    let get = |i: isize| -> DVec3 {
        if closed {
            p[i.rem_euclid(n as isize) as usize]
        } else {
            p[i.clamp(0, n as isize - 1) as usize]
        }
    };
    let spans = if closed { n } else { n - 1 };
    let mut out = Vec::with_capacity(spans * 12 + 1);
    for i in 0..spans as isize {
        let (p0, p1, p2, p3) = (get(i - 1), get(i), get(i + 1), get(i + 2));
        for k in 0..12 {
            let t = k as f64 / 12.0;
            let t2 = t * t;
            let t3 = t2 * t;
            out.push(
                0.5 * ((2.0 * p1)
                    + (p2 - p0) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                    + (3.0 * p1 - p0 - 3.0 * p2 + p3) * t3),
            );
        }
    }
    out.push(if closed { p[0] } else { p[n - 1] });
    out
}

/// A hatch boundary as one closed point loop (2D, OCS).
fn boundary_points(pt: &Painter, b: &Boundary) -> Vec<DVec2> {
    match b {
        Boundary::Poly(pts) => {
            let mut v = bulge_points(pt, pts, true);
            v.pop();
            v
        }
        Boundary::Edges(edges) => {
            let mut out: Vec<DVec2> = Vec::new();
            for e in edges {
                let mut seg = edge_points(pt, e);
                if seg.is_empty() {
                    continue;
                }
                // Edges should chain end to start; flip any that run backwards.
                if let Some(&last) = out.last() {
                    let (f, l) = (seg[0], seg[seg.len() - 1]);
                    if (l - last).length_squared() < (f - last).length_squared() {
                        seg.reverse();
                    }
                    if (seg[0] - last).length_squared() < 1e-18 {
                        seg.remove(0);
                    }
                }
                out.extend(seg);
            }
            if out.len() > 1 && (out[0] - out[out.len() - 1]).length_squared() < 1e-18 {
                out.pop();
            }
            out
        }
    }
}

fn edge_points(pt: &Painter, e: &Edge) -> Vec<DVec2> {
    match e {
        Edge::Line(a, b) => vec![*a, *b],
        Edge::Arc { c, r, a0, a1, ccw } => {
            if *ccw {
                arc2d(pt, *c, *r, *a0, ccw_sweep(*a0, *a1))
            } else {
                // Clockwise arcs store their angles mirrored.
                arc2d(pt, *c, *r, -a0, -ccw_sweep(*a0, *a1))
            }
        }
        Edge::Ellipse {
            c,
            major,
            ratio,
            a0,
            a1,
            ccw,
        } => {
            let minor = major.perp() * *ratio;
            let sweep = ccw_sweep(*a0, *a1);
            let (start, sw) = if *ccw { (*a0, sweep) } else { (-a0, -sweep) };
            let k = pt.segments(major.length(), sweep);
            (0..=k)
                .map(|i| {
                    let t = start + sw * i as f64 / k as f64;
                    *c + *major * t.cos() + minor * t.sin()
                })
                .collect()
        }
        Edge::Spline {
            degree,
            knots,
            ctrl,
            weights,
            fit,
        } => {
            let c3: Vec<DVec3> = ctrl.iter().map(|p| p.extend(0.0)).collect();
            let f3: Vec<DVec3> = fit.iter().map(|p| p.extend(0.0)).collect();
            spline_points(*degree, knots, &c3, weights, &f3, false)
                .iter()
                .map(|p| p.truncate())
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dxf(entities: &str) -> String {
        format!(
            "0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n\
             0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n\
             0\nLAYER\n2\nWalls\n62\n1\n70\n0\n\
             0\nLAYER\n2\nHidden\n62\n-3\n70\n0\n\
             0\nENDTAB\n0\nENDSEC\n\
             0\nSECTION\n2\nBLOCKS\n\
             0\nBLOCK\n2\nBOX\n10\n1\n20\n1\n30\n0\n\
             0\nLINE\n8\n0\n62\n0\n10\n1\n20\n1\n30\n0\n11\n2\n21\n1\n31\n0\n\
             0\nENDBLK\n0\nENDSEC\n\
             0\nSECTION\n2\nENTITIES\n{entities}0\nENDSEC\n0\nEOF\n"
        )
    }

    #[test]
    fn layers_blocks_and_colours() {
        let src = dxf("0\nLINE\n8\nWalls\n10\n0\n20\n0\n30\n0\n11\n10\n21\n0\n31\n0\n\
             0\nCIRCLE\n8\nHidden\n10\n0\n20\n0\n30\n0\n40\n5\n\
             0\nINSERT\n8\nWalls\n2\nBOX\n10\n10\n20\n20\n30\n0\n62\n3\n\
             0\nINSERT\n8\nWalls\n2\nBOX\n10\n30\n20\n20\n30\n0\n62\n3\n\
             0\nINSERT\n8\nWalls\n2\nNOPE\n10\n0\n20\n0\n30\n0\n");
        let d = read(src.as_bytes(), "test").unwrap();
        assert_eq!(d.unit_to_mm, 1.0);
        // Root -> Walls, and Hidden (off: built, but starts hidden).
        assert_eq!(d.nodes[0].children.len(), 2);
        let walls = &d.nodes[d.nodes[0].children[0] as usize];
        assert_eq!(walls.name, "Walls");
        assert!(!walls.hidden);
        let hidden = &d.nodes[d.nodes[0].children[1] as usize];
        assert_eq!((hidden.name.as_str(), hidden.hidden), ("Hidden", true));
        assert_eq!(walls.children.len(), 2);
        // Both inserts share one block mesh.
        let a = &d.nodes[walls.children[0] as usize].instances[0];
        let b = &d.nodes[walls.children[1] as usize].instances[0];
        assert_eq!(a.0, b.0);
        // BYBLOCK line takes the insert's green; the base point is removed.
        let m = &d.meshes[a.0 as usize];
        assert_eq!(m.wire_colors[0], ink(0x00ff00));
        assert_eq!(m.wires[0], [0.0, 0.0, 0.0]);
        let p = a.1.transform_point3(DVec3::new(1.0, 0.0, 0.0));
        assert!((p - DVec3::new(11.0, 20.0, 0.0)).length() < 1e-9);
        // The loose line is red (layer colour).
        let lm = &d.meshes[walls.instances[0].0 as usize];
        assert_eq!(lm.wire_colors[0], ink(0xff0000));
        assert!(d.warnings.iter().any(|w| w.contains("not defined")));
    }

    #[test]
    fn hatch_text_and_wide_polyline() {
        let hatch = "0\nHATCH\n8\n0\n10\n0\n20\n0\n30\n0\n2\nSOLID\n70\n1\n71\n0\n91\n1\n\
             92\n2\n72\n0\n73\n1\n93\n4\n10\n0\n20\n0\n10\n4\n20\n0\n10\n4\n20\n4\n10\n0\n20\n4\n\
             97\n0\n75\n0\n76\n1\n98\n0\n";
        let text = "0\nTEXT\n8\n0\n10\n0\n20\n10\n30\n0\n40\n2\n1\nAB\n";
        let poly = "0\nLWPOLYLINE\n8\n0\n90\n2\n70\n0\n43\n1\n10\n0\n20\n20\n10\n10\n20\n20\n";
        let d = read(dxf(&format!("{hatch}{text}{poly}")).as_bytes(), "t").unwrap();
        let m = &d.meshes[d.nodes[1].instances[0].0 as usize];
        assert_eq!(m.flat_order.len(), m.positions.len());
        assert!(m.flat_order.iter().all(|&o| o >= 0.0));
        let area = |range: std::ops::Range<usize>| -> f64 {
            m.indices[range]
                .as_chunks::<3>()
                .0
                .iter()
                .map(|t| {
                    let p = |i: u32| DVec2::new(
                        m.positions[i as usize][0] as f64,
                        m.positions[i as usize][1] as f64,
                    );
                    let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
                    ((b - a).perp_dot(c - a) / 2.0).abs()
                })
                .sum()
        };
        // Hatch: a 4 x 4 square.
        let total = area(0..m.indices.len());
        // Wide polyline: 10 x 1.
        assert!(total > 16.0 + 10.0 - 1e-3, "{total}");
        // Text sits at y 10..12 (cap height 2).
        let ys: Vec<f32> = m
            .positions
            .iter()
            .filter(|p| p[1] > 5.0 && p[1] < 15.0)
            .map(|p| p[1])
            .collect();
        let top = ys.iter().cloned().fold(f32::MIN, f32::max);
        let bot = ys.iter().cloned().fold(f32::MAX, f32::min);
        assert!((top - 12.0).abs() < 0.1 && (bot - 10.0).abs() < 0.1, "{bot}..{top}");
    }

    #[test]
    fn paper_space_fallback() {
        let src = dxf("0\nLINE\n67\n1\n8\n0\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n");
        let d = read(src.as_bytes(), "t").unwrap();
        assert_eq!(d.meshes.len(), 1);
        assert!(d.warnings.iter().any(|w| w.contains("paper")));
    }
}
