//! The DXF document: header units, layers, blocks and entities, parsed into
//! typed records. Geometry is still in DXF terms here (OCS points, bulges,
//! angles); `geom` turns it into lines, triangles and text.

use crate::aci;
use crate::reader::{Pair, Reader, decode};
use glam::DVec3;
use rustc_hash::FxHashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    ByLayer,
    ByBlock,
    /// 0xRRGGBB.
    Rgb(u32),
}

#[derive(Clone, Debug)]
pub struct Layer {
    pub name: String,
    pub color: u32,
    pub on: bool,
    pub frozen: bool,
}

#[derive(Clone, Debug)]
pub struct Common {
    pub layer: u32,
    pub color: Color,
    pub paper: bool,
    pub invisible: bool,
    /// Extrusion direction (the OCS normal).
    pub n: DVec3,
}

#[derive(Clone, Debug, Default)]
pub struct PolyVertex {
    pub p: DVec3,
    pub bulge: f64,
    pub w0: f64,
    pub w1: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Text {
    pub text: String,
    /// First alignment point (OCS for TEXT; WCS for MTEXT).
    pub p: DVec3,
    /// Second alignment point (TEXT, when justified).
    pub p2: Option<DVec3>,
    pub height: f64,
    /// Radians.
    pub rotation: f64,
    pub width_factor: f64,
    /// Radians.
    pub oblique: f64,
    pub halign: i64,
    pub valign: i64,
    pub mirror_x: bool,
    pub mirror_y: bool,
}

#[derive(Clone, Debug, Default)]
pub struct MText {
    pub text: String,
    pub p: DVec3,
    pub height: f64,
    pub width: f64,
    pub attach: i64,
    /// Text direction in WCS, if given (wins over `rotation`).
    pub dir: Option<DVec3>,
    pub rotation: f64,
    pub spacing: f64,
}

#[derive(Clone, Debug)]
pub enum Edge {
    Line(glam::DVec2, glam::DVec2),
    Arc {
        c: glam::DVec2,
        r: f64,
        a0: f64,
        a1: f64,
        ccw: bool,
    },
    Ellipse {
        c: glam::DVec2,
        major: glam::DVec2,
        ratio: f64,
        a0: f64,
        a1: f64,
        ccw: bool,
    },
    Spline {
        degree: usize,
        knots: Vec<f64>,
        ctrl: Vec<glam::DVec2>,
        weights: Vec<f64>,
        fit: Vec<glam::DVec2>,
    },
}

#[derive(Clone, Debug)]
pub enum Boundary {
    /// Always closed.
    Poly(Vec<(glam::DVec2, f64)>),
    Edges(Vec<Edge>),
}

#[derive(Clone, Debug, Default)]
pub struct PatternLine {
    pub angle: f64,
    pub base: glam::DVec2,
    pub offset: glam::DVec2,
    pub dashes: Vec<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Hatch {
    pub elevation: f64,
    pub solid: bool,
    pub paths: Vec<Boundary>,
    pub pattern: Vec<PatternLine>,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Line(DVec3, DVec3),
    Circle {
        c: DVec3,
        r: f64,
    },
    Arc {
        c: DVec3,
        r: f64,
        a0: f64,
        a1: f64,
    },
    Ellipse {
        c: DVec3,
        major: DVec3,
        ratio: f64,
        t0: f64,
        t1: f64,
    },
    /// LWPOLYLINE and 2D / 3D POLYLINE. `ocs`: 2D (points in OCS).
    Poly {
        v: Vec<PolyVertex>,
        closed: bool,
        ocs: bool,
    },
    PolygonMesh {
        m: usize,
        n: usize,
        closed_m: bool,
        closed_n: bool,
        v: Vec<DVec3>,
    },
    /// Faces index `v` from 1; a negative index hides the edge after it.
    Polyface {
        v: Vec<DVec3>,
        faces: Vec<[i32; 4]>,
    },
    Mesh {
        v: Vec<DVec3>,
        faces: Vec<Vec<u32>>,
    },
    Spline {
        degree: usize,
        knots: Vec<f64>,
        ctrl: Vec<DVec3>,
        weights: Vec<f64>,
        fit: Vec<DVec3>,
        closed: bool,
    },
    Face3d {
        p: [DVec3; 4],
        hidden_edges: u8,
    },
    /// SOLID / TRACE, corners in DXF order (OCS).
    Solid([DVec3; 4]),
    Text(Box<Text>),
    MText(Box<MText>),
    Insert {
        block: String,
        p: DVec3,
        scale: DVec3,
        rotation: f64,
        cols: u32,
        rows: u32,
        col_sp: f64,
        row_sp: f64,
        attribs: Vec<Entity>,
    },
    /// The dimension's picture lives in an anonymous block, in WCS.
    Dimension(String),
    Leader(Vec<DVec3>),
    Hatch(Box<Hatch>),
    Point,
    /// Read but never drawn: attribute definitions (inserts show their
    /// ATTRIB values), viewports.
    Ignored,
}

#[derive(Clone, Debug)]
pub struct Entity {
    pub c: Common,
    pub kind: Kind,
}

#[derive(Clone, Debug, Default)]
pub struct Block {
    pub name: String,
    pub base: DVec3,
    pub entities: Vec<Entity>,
}

#[derive(Debug, Default)]
pub struct Document {
    /// $INSUNITS.
    pub units: i64,
    /// $EXTMIN / $EXTMAX, when the header has sane values.
    pub extents: Option<(DVec3, DVec3)>,
    pub layers: Vec<Layer>,
    layer_ids: FxHashMap<String, u32>,
    pub blocks: Vec<Block>,
    block_ids: FxHashMap<String, u32>,
    pub entities: Vec<Entity>,
    /// Entity types we read but do not draw, with counts.
    pub skipped: FxHashMap<String, usize>,
    pub entity_count: usize,
}

impl Document {
    pub fn block_index(&self, name: &str) -> Option<usize> {
        let i = self
            .block_ids
            .get(name)
            .or_else(|| self.block_ids.get(&name.to_uppercase()))?;
        Some(*i as usize)
    }

    pub fn layer_id(&mut self, name: &str) -> u32 {
        let key = name.to_lowercase();
        if let Some(&i) = self.layer_ids.get(&key) {
            return i;
        }
        let i = self.layers.len() as u32;
        self.layers.push(Layer {
            name: name.to_string(),
            color: aci::rgb(7),
            on: true,
            frozen: false,
        });
        self.layer_ids.insert(key, i);
        i
    }

    /// Millimetres per drawing unit ($INSUNITS; unitless counts as mm).
    pub fn unit_to_mm(&self) -> f64 {
        match self.units {
            1 => 25.4,
            2 => 304.8,
            3 => 1_609_344.0,
            5 => 10.0,
            6 => 1000.0,
            7 => 1_000_000.0,
            8 => 25.4e-6,
            9 => 0.0254,
            10 => 914.4,
            11 => 1e-7,
            12 => 1e-6,
            13 => 1e-3,
            14 => 100.0,
            15 => 10_000.0,
            16 => 100_000.0,
            _ => 1.0,
        }
    }
}

pub fn parse(buf: &[u8]) -> Result<Document, String> {
    let mut r = Reader::new(buf);
    let mut doc = Document::default();
    doc.layer_id("0");
    let mut scratch: Vec<Pair> = Vec::new();
    let mut saw_section = false;
    while let Some(p) = r.next() {
        if p.is(0, b"EOF") {
            break;
        }
        if !p.is(0, b"SECTION") {
            continue;
        }
        saw_section = true;
        let Some(name) = r.next() else { break };
        match name.raw() {
            b"HEADER" => parse_header(&mut r, &mut doc),
            b"TABLES" => parse_tables(&mut r, &mut doc),
            b"BLOCKS" => parse_blocks(&mut r, &mut doc, &mut scratch),
            b"ENTITIES" => {
                let ents = parse_entities(&mut r, &mut doc, &mut scratch, b"ENDSEC");
                doc.entities.extend(ents);
            }
            _ => skip_section(&mut r),
        }
    }
    if !saw_section {
        return Err("not a DXF file (no SECTION found)".into());
    }
    Ok(doc)
}

fn skip_section(r: &mut Reader) {
    while let Some(p) = r.next() {
        if p.is(0, b"ENDSEC") {
            return;
        }
    }
}

fn parse_header(r: &mut Reader, doc: &mut Document) {
    let mut var: &[u8] = b"";
    let (mut lo, mut hi) = ([f64::NAN; 3], [f64::NAN; 3]);
    while let Some(p) = r.next() {
        match p.code {
            0 if p.raw() == b"ENDSEC" => break,
            9 => var = p.raw(),
            70 if var == b"$INSUNITS" => doc.units = p.i(),
            10 | 20 | 30 if var == b"$EXTMIN" => lo[(p.code / 10 - 1) as usize] = p.f(),
            10 | 20 | 30 if var == b"$EXTMAX" => hi[(p.code / 10 - 1) as usize] = p.f(),
            _ => {}
        }
    }
    let (lo, hi) = (DVec3::from_array(lo), DVec3::from_array(hi));
    if lo.x.is_finite() && lo.y.is_finite() && hi.x.is_finite() && hi.y.is_finite() {
        let size = (hi - lo).truncate();
        if size.min_element() >= 0.0 && size.max_element() > 0.0 && size.max_element() < 1e15 {
            doc.extents = Some((lo, hi));
        }
    }
}

fn parse_tables(r: &mut Reader, doc: &mut Document) {
    while let Some(p) = r.next() {
        if p.is(0, b"ENDSEC") {
            return;
        }
        if !p.is(0, b"LAYER") {
            continue;
        }
        let (mut name, mut aci_color, mut true_color, mut flags) = (String::new(), 7i64, None, 0);
        while let Some(q) = r.peek() {
            if q.code == 0 {
                break;
            }
            r.next();
            match q.code {
                2 => name = q.s().into_owned(),
                62 => aci_color = q.i(),
                420 => true_color = Some(q.i() as u32 & 0xff_ffff),
                70 => flags = q.i(),
                _ => {}
            }
        }
        let id = doc.layer_id(&name);
        let l = &mut doc.layers[id as usize];
        l.name = name;
        l.on = aci_color >= 0;
        l.frozen = flags & 1 != 0;
        l.color = true_color.unwrap_or_else(|| aci::rgb(aci_color.unsigned_abs() as usize));
    }
}

fn parse_blocks<'a>(r: &mut Reader<'a>, doc: &mut Document, scratch: &mut Vec<Pair<'a>>) {
    while let Some(p) = r.next() {
        if p.is(0, b"ENDSEC") {
            return;
        }
        if !p.is(0, b"BLOCK") {
            continue;
        }
        let mut block = Block::default();
        let mut base = [0.0; 3];
        while let Some(q) = r.peek() {
            if q.code == 0 {
                break;
            }
            r.next();
            match q.code {
                2 => block.name = q.s().into_owned(),
                10 => base[0] = q.f(),
                20 => base[1] = q.f(),
                30 => base[2] = q.f(),
                _ => {}
            }
        }
        block.base = DVec3::from_array(base);
        let ents = parse_entities(r, doc, scratch, b"ENDBLK");
        // ENDBLK's own attributes.
        while let Some(q) = r.peek() {
            if q.code == 0 {
                break;
            }
            r.next();
        }
        block.entities = ents;
        let i = doc.blocks.len() as u32;
        doc.block_ids.insert(block.name.clone(), i);
        doc.block_ids.entry(block.name.to_uppercase()).or_insert(i);
        doc.blocks.push(block);
    }
}

/// Entities up to the `end` marker (ENDSEC or ENDBLK), which is consumed.
fn parse_entities<'a>(
    r: &mut Reader<'a>,
    doc: &mut Document,
    scratch: &mut Vec<Pair<'a>>,
    end: &[u8],
) -> Vec<Entity> {
    let mut out = Vec::new();
    while let Some(p) = r.next() {
        if p.code != 0 {
            continue;
        }
        let kind = p.raw();
        if kind == end || kind == b"ENDSEC" || kind == b"EOF" {
            break;
        }
        collect(r, scratch);
        doc.entity_count += 1;
        let ent = match kind {
            b"POLYLINE" => {
                let head = std::mem::take(scratch);
                let mut verts: Vec<Vec<Pair>> = Vec::new();
                while let Some(q) = r.peek() {
                    if q.is(0, b"VERTEX") {
                        r.next();
                        let mut v = Vec::new();
                        collect(r, &mut v);
                        verts.push(v);
                    } else if q.is(0, b"SEQEND") {
                        r.next();
                        collect(r, scratch);
                        break;
                    } else {
                        break;
                    }
                }
                let e = polyline(doc, &head, &verts);
                *scratch = head;
                e
            }
            b"INSERT" => {
                let head = std::mem::take(scratch);
                let follows = head.iter().any(|q| q.code == 66 && q.i() != 0);
                let mut attribs = Vec::new();
                // ATTRIBs follow until SEQEND (or anything unexpected).
                while follows && r.peek().is_some_and(|q| q.is(0, b"ATTRIB")) {
                    r.next();
                    let mut v = Vec::new();
                    collect(r, &mut v);
                    if let Some(a) = text(doc, &v, true) {
                        attribs.push(a);
                    }
                }
                if follows && r.peek().is_some_and(|q| q.is(0, b"SEQEND")) {
                    r.next();
                    collect(r, scratch);
                }
                let e = insert(doc, &head, attribs);
                *scratch = head;
                e
            }
            _ => entity(doc, kind, scratch),
        };
        match ent {
            Some(e) => out.push(e),
            None => *doc.skipped.entry(decode(kind).into_owned()).or_default() += 1,
        }
    }
    out
}

/// The pairs of one entity (up to, not including, the next code 0).
fn collect<'a>(r: &mut Reader<'a>, out: &mut Vec<Pair<'a>>) {
    out.clear();
    while let Some(q) = r.peek() {
        if q.code == 0 {
            break;
        }
        r.next();
        out.push(q);
    }
}

fn common(doc: &mut Document, pairs: &[Pair]) -> Common {
    let mut layer = None;
    let mut aci_color = 256;
    let mut true_color = None;
    let mut c = Common {
        layer: 0,
        color: Color::ByLayer,
        paper: false,
        invisible: false,
        n: DVec3::Z,
    };
    for p in pairs {
        match p.code {
            8 => layer = Some(p.s()),
            62 => aci_color = p.i(),
            420 => true_color = Some(p.i() as u32 & 0xff_ffff),
            67 => c.paper = p.i() == 1,
            60 => c.invisible = p.i() == 1,
            210 => c.n.x = p.f(),
            220 => c.n.y = p.f(),
            230 => c.n.z = p.f(),
            _ => {}
        }
    }
    c.layer = doc.layer_id(layer.as_deref().unwrap_or("0"));
    c.color = match (true_color, aci_color) {
        (Some(rgb), _) => Color::Rgb(rgb),
        (None, 0) => Color::ByBlock,
        (None, 256) => Color::ByLayer,
        (None, i) => Color::Rgb(aci::rgb(i.unsigned_abs() as usize)),
    };
    if c.n.length_squared() < 1e-20 {
        c.n = DVec3::Z;
    }
    c.n = c.n.normalize();
    c
}

/// Collects repeated points: code `x` starts a point, `x+10` / `x+20` fill y / z.
fn push_coord(pts: &mut Vec<DVec3>, x: i32, p: &Pair) {
    if p.code == x {
        pts.push(DVec3::new(p.f(), 0.0, 0.0));
    } else if let Some(last) = pts.last_mut() {
        if p.code == x + 10 {
            last.y = p.f();
        } else {
            last.z = p.f();
        }
    }
}

fn point(pairs: &[Pair], x: i32) -> Option<DVec3> {
    let mut v = DVec3::ZERO;
    let mut any = false;
    for p in pairs {
        if p.code == x {
            v.x = p.f();
            any = true;
        } else if p.code == x + 10 {
            v.y = p.f();
        } else if p.code == x + 20 {
            v.z = p.f();
        }
    }
    any.then_some(v)
}

fn real(pairs: &[Pair], code: i32) -> Option<f64> {
    pairs.iter().find(|p| p.code == code).map(|p| p.f())
}

fn int(pairs: &[Pair], code: i32) -> Option<i64> {
    pairs.iter().find(|p| p.code == code).map(|p| p.i())
}

fn entity(doc: &mut Document, kind: &[u8], pairs: &[Pair]) -> Option<Entity> {
    let k = match kind {
        b"LINE" => Kind::Line(point(pairs, 10)?, point(pairs, 11)?),
        b"CIRCLE" => Kind::Circle {
            c: point(pairs, 10)?,
            r: real(pairs, 40)?,
        },
        b"ARC" => Kind::Arc {
            c: point(pairs, 10)?,
            r: real(pairs, 40)?,
            a0: real(pairs, 50).unwrap_or(0.0).to_radians(),
            a1: real(pairs, 51).unwrap_or(360.0).to_radians(),
        },
        b"ELLIPSE" => Kind::Ellipse {
            c: point(pairs, 10)?,
            major: point(pairs, 11)?,
            ratio: real(pairs, 40).unwrap_or(1.0),
            t0: real(pairs, 41).unwrap_or(0.0),
            t1: real(pairs, 42).unwrap_or(std::f64::consts::TAU),
        },
        b"LWPOLYLINE" => lwpolyline(pairs),
        b"SPLINE" => spline(pairs),
        b"3DFACE" => Kind::Face3d {
            p: corners(pairs),
            hidden_edges: int(pairs, 70).unwrap_or(0) as u8,
        },
        b"SOLID" | b"TRACE" => Kind::Solid(corners(pairs)),
        b"TEXT" => return text(doc, pairs, false),
        b"MTEXT" => Kind::MText(Box::new(mtext(pairs))),
        b"DIMENSION" => Kind::Dimension(pairs.iter().find(|p| p.code == 2)?.s().into_owned()),
        b"LEADER" => {
            let mut v = Vec::new();
            for p in pairs {
                if matches!(p.code, 10 | 20 | 30) {
                    push_coord(&mut v, 10, p);
                }
            }
            Kind::Leader(v)
        }
        b"HATCH" => Kind::Hatch(Box::new(crate::hatch::parse(pairs))),
        b"MESH" => mesh(pairs)?,
        b"POINT" => Kind::Point,
        b"ATTDEF" | b"VIEWPORT" => Kind::Ignored,
        _ => return None,
    };
    Some(Entity {
        c: common(doc, pairs),
        kind: k,
    })
}

fn corners(pairs: &[Pair]) -> [DVec3; 4] {
    let p0 = point(pairs, 10).unwrap_or_default();
    let p1 = point(pairs, 11).unwrap_or(p0);
    let p2 = point(pairs, 12).unwrap_or(p1);
    let p3 = point(pairs, 13).unwrap_or(p2);
    [p0, p1, p2, p3]
}

fn lwpolyline(pairs: &[Pair]) -> Kind {
    let mut v: Vec<PolyVertex> = Vec::new();
    let (mut closed, mut elevation, mut width) = (false, 0.0, 0.0);
    for p in pairs {
        match p.code {
            70 => closed = p.i() & 1 != 0,
            38 => elevation = p.f(),
            43 => width = p.f(),
            10 => v.push(PolyVertex {
                p: DVec3::new(p.f(), 0.0, 0.0),
                w0: f64::NAN,
                w1: f64::NAN,
                ..Default::default()
            }),
            20 => {
                if let Some(l) = v.last_mut() {
                    l.p.y = p.f();
                }
            }
            40 => {
                if let Some(l) = v.last_mut() {
                    l.w0 = p.f();
                }
            }
            41 => {
                if let Some(l) = v.last_mut() {
                    l.w1 = p.f();
                }
            }
            42 => {
                if let Some(l) = v.last_mut() {
                    l.bulge = p.f();
                }
            }
            _ => {}
        }
    }
    for x in &mut v {
        x.p.z = elevation;
        if x.w0.is_nan() {
            x.w0 = width;
        }
        if x.w1.is_nan() {
            x.w1 = width;
        }
    }
    Kind::Poly {
        v,
        closed,
        ocs: true,
    }
}

fn polyline(doc: &mut Document, head: &[Pair], verts: &[Vec<Pair>]) -> Option<Entity> {
    let flags = int(head, 70).unwrap_or(0);
    let c = common(doc, head);
    let vflags = |v: &[Pair]| int(v, 70).unwrap_or(0);
    let kind = if flags & 64 != 0 {
        // Polyface mesh: location vertices, then face records.
        let mut v = Vec::new();
        let mut faces = Vec::new();
        for vx in verts {
            let f = vflags(vx);
            if f & 64 != 0 {
                v.push(point(vx, 10).unwrap_or_default());
            } else if f & 128 != 0 {
                let idx = |code| int(vx, code).unwrap_or(0) as i32;
                faces.push([idx(71), idx(72), idx(73), idx(74)]);
            }
        }
        Kind::Polyface { v, faces }
    } else if flags & 16 != 0 {
        let m = int(head, 71).unwrap_or(0).max(0) as usize;
        let n = int(head, 72).unwrap_or(0).max(0) as usize;
        let v: Vec<DVec3> = verts
            .iter()
            .filter(|vx| vflags(vx) & 16 == 0)
            .map(|vx| point(vx, 10).unwrap_or_default())
            .collect();
        // Smoothed meshes carry the evaluated grid at their own density.
        let (m, n) = if v.len() == m * n {
            (m, n)
        } else {
            let (sm, sn) = (
                int(head, 73).unwrap_or(0) as usize,
                int(head, 74).unwrap_or(0) as usize,
            );
            if sm * sn == v.len() { (sm, sn) } else { (0, 0) }
        };
        Kind::PolygonMesh {
            m,
            n,
            closed_m: flags & 1 != 0,
            closed_n: flags & 32 != 0,
            v,
        }
    } else {
        let is3d = flags & 8 != 0;
        let elevation = point(head, 10).map(|p| p.z).unwrap_or(0.0);
        let (dw0, dw1) = (real(head, 40).unwrap_or(0.0), real(head, 41).unwrap_or(0.0));
        let v = verts
            .iter()
            // Spline frame control points are not on the curve.
            .filter(|vx| vflags(vx) & 16 == 0)
            .map(|vx| {
                let mut p = point(vx, 10).unwrap_or_default();
                if !is3d {
                    p.z = elevation;
                }
                PolyVertex {
                    p,
                    bulge: real(vx, 42).unwrap_or(0.0),
                    w0: real(vx, 40).unwrap_or(dw0),
                    w1: real(vx, 41).unwrap_or(dw1),
                }
            })
            .collect();
        Kind::Poly {
            v,
            closed: flags & 1 != 0,
            ocs: !is3d,
        }
    };
    Some(Entity { c, kind })
}

fn spline(pairs: &[Pair]) -> Kind {
    let (mut ctrl, mut fit, mut knots, mut weights) = (vec![], vec![], vec![], vec![]);
    let (mut degree, mut flags) = (3usize, 0i64);
    for p in pairs {
        match p.code {
            70 => flags = p.i(),
            71 => degree = p.i().max(1) as usize,
            40 => knots.push(p.f()),
            41 => weights.push(p.f()),
            10 | 20 | 30 => push_coord(&mut ctrl, 10, p),
            11 | 21 | 31 => push_coord(&mut fit, 11, p),
            _ => {}
        }
    }
    Kind::Spline {
        degree,
        knots,
        ctrl,
        weights,
        fit,
        closed: flags & 1 != 0,
    }
}

fn mesh(pairs: &[Pair]) -> Option<Kind> {
    let mut v = Vec::new();
    let mut faces = Vec::new();
    let mut i = 0;
    while i < pairs.len() {
        let p = &pairs[i];
        match p.code {
            10 | 20 | 30 => push_coord(&mut v, 10, p),
            93 => {
                // Face list: n, i1..in, n, ...
                let size = p.i().max(0) as usize;
                let list: Vec<u32> = pairs[i + 1..]
                    .iter()
                    .take_while(|q| q.code == 90)
                    .take(size)
                    .map(|q| q.i().max(0) as u32)
                    .collect();
                i += list.len();
                let mut k = 0;
                while k < list.len() {
                    let n = list[k] as usize;
                    if k + 1 + n <= list.len() {
                        faces.push(list[k + 1..k + 1 + n].to_vec());
                    }
                    k += 1 + n;
                }
            }
            94 | 95 => break,
            _ => {}
        }
        i += 1;
    }
    Some(Kind::Mesh { v, faces })
}

/// TEXT or ATTRIB (`attrib`: vertical alignment is code 74, and invisible
/// attributes are dropped).
fn text(doc: &mut Document, pairs: &[Pair], attrib: bool) -> Option<Entity> {
    if attrib && int(pairs, 70).unwrap_or(0) & 1 != 0 {
        return None;
    }
    let gen_flags = int(pairs, 71).unwrap_or(0);
    let t = Text {
        text: pairs
            .iter()
            .find(|p| p.code == 1)
            .map(|p| p.s().into_owned())
            .unwrap_or_default(),
        p: point(pairs, 10)?,
        p2: point(pairs, 11),
        height: real(pairs, 40).unwrap_or(1.0),
        rotation: real(pairs, 50).unwrap_or(0.0).to_radians(),
        width_factor: real(pairs, 41).unwrap_or(1.0),
        oblique: real(pairs, 51).unwrap_or(0.0).to_radians(),
        halign: int(pairs, 72).unwrap_or(0),
        valign: int(pairs, if attrib { 74 } else { 73 }).unwrap_or(0),
        mirror_x: gen_flags & 2 != 0,
        mirror_y: gen_flags & 4 != 0,
    };
    Some(Entity {
        c: common(doc, pairs),
        kind: Kind::Text(Box::new(t)),
    })
}

fn mtext(pairs: &[Pair]) -> MText {
    let mut text = String::new();
    // Code 3 chunks come first, then the final code 1 chunk.
    for p in pairs.iter().filter(|p| p.code == 3) {
        text.push_str(&p.s());
    }
    for p in pairs.iter().filter(|p| p.code == 1) {
        text.push_str(&p.s());
    }
    MText {
        text,
        p: point(pairs, 10).unwrap_or_default(),
        height: real(pairs, 40).unwrap_or(1.0),
        width: real(pairs, 41).unwrap_or(0.0),
        attach: int(pairs, 71).unwrap_or(1),
        dir: point(pairs, 11),
        rotation: real(pairs, 50).unwrap_or(0.0),
        spacing: real(pairs, 44).unwrap_or(1.0),
    }
}

fn insert(doc: &mut Document, pairs: &[Pair], attribs: Vec<Entity>) -> Option<Entity> {
    let block = pairs.iter().find(|p| p.code == 2)?.s().into_owned();
    let kind = Kind::Insert {
        block,
        p: point(pairs, 10).unwrap_or_default(),
        scale: DVec3::new(
            real(pairs, 41).unwrap_or(1.0),
            real(pairs, 42).unwrap_or(1.0),
            real(pairs, 43).unwrap_or(1.0),
        ),
        rotation: real(pairs, 50).unwrap_or(0.0).to_radians(),
        cols: int(pairs, 70).unwrap_or(1).max(1) as u32,
        rows: int(pairs, 71).unwrap_or(1).max(1) as u32,
        col_sp: real(pairs, 44).unwrap_or(0.0),
        row_sp: real(pairs, 45).unwrap_or(0.0),
        attribs,
    };
    Some(Entity {
        c: common(doc, pairs),
        kind,
    })
}
