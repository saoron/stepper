//! Node layouts: the bundled 13006 base table, deltas for two-group schema
//! keys, and the per-file layouts rebuilt from embedded schema edits.

use std::sync::OnceLock;

/// One effective field of a node type.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: Box<str>,
    /// Schema type letter (`d n u w t p f c l v h i b`).
    pub ty: u8,
    /// 0 = scalar, 1 = variable length, k > 1 = fixed array of k.
    pub n_elts: u32,
    pub ptr_class: u32,
    /// Variable fields can be effective but not transmitted.
    pub xmt: bool,
}

impl Field {
    /// Value slots one element occupies in the decoded value store.
    pub fn elem_slots(&self) -> u32 {
        match self.ty {
            b'v' | b'h' => 3,
            b'i' => 2,
            b'b' => 6,
            _ => 1,
        }
    }
}

/// Field names the reader looks up. Layouts map these to field positions so
/// accessors are O(1) regardless of how a writer's schema reordered fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum F {
    Attributes,
    Owner,
    Next,
    Sense,
    Pvec,
    Direction,
    Centre,
    Normal,
    XAxis,
    Radius,
    MajorRadius,
    MinorRadius,
    Axis,
    SinHalfAngle,
    CosHalfAngle,
    Surface,
    Chart,
    Start,
    End,
    ChartCount,
    Hvec,
    Type,
    Vertices,
    Mult,
    Knots,
    Nurbs,
    Degree,
    NVertices,
    VertexDim,
    NKnots,
    Rational,
    BsplineVertices,
    KnotMult,
    UDegree,
    VDegree,
    NUVertices,
    NVVertices,
    NUKnots,
    NVKnots,
    UKnotMult,
    VKnotMult,
    UKnots,
    VKnots,
    BCurve,
    BasisCurve,
    Point1,
    Point2,
    Parm1,
    Parm2,
    Section,
    Sweep,
    Profile,
    Base,
    Offset,
    BlendType,
    Spine,
    Range,
    Values,
    Loop,
    Shell,
    Face,
    FrontFace,
    NextFront,
    Region,
    Body,
    Halfedge,
    Forward,
    Vertex,
    Other,
    Edge,
    Curve,
    Point,
    Part,
    Transform,
    NextInPart,
    SubInstance,
    RotationMatrix,
    TranslationVector,
    Scale,
    Definition,
    Fields,
    Identifier,
    String,
    NEntries,
    Entries,
    NextBlock,
    Assembly,
    BodyType,
}

pub const NF: usize = F::BodyType as usize + 1;

fn field_id(name: &str) -> Option<F> {
    Some(match name {
        "attributes_features" | "attributes_groups" => F::Attributes,
        "owner" => F::Owner,
        "next" => F::Next,
        "sense" => F::Sense,
        "pvec" => F::Pvec,
        "direction" => F::Direction,
        "centre" => F::Centre,
        "normal" => F::Normal,
        "x_axis" => F::XAxis,
        "radius" => F::Radius,
        "major_radius" => F::MajorRadius,
        "minor_radius" => F::MinorRadius,
        "axis" => F::Axis,
        "sin_half_angle" => F::SinHalfAngle,
        "cos_half_angle" => F::CosHalfAngle,
        "surface" => F::Surface,
        "chart" => F::Chart,
        "start" => F::Start,
        "end" => F::End,
        "chart_count" => F::ChartCount,
        "hvec" => F::Hvec,
        "type" => F::Type,
        "vertices" => F::Vertices,
        "mult" => F::Mult,
        "knots" => F::Knots,
        "nurbs" => F::Nurbs,
        "degree" => F::Degree,
        "n_vertices" => F::NVertices,
        "vertex_dim" => F::VertexDim,
        "n_knots" => F::NKnots,
        "rational" => F::Rational,
        "bspline_vertices" => F::BsplineVertices,
        "knot_mult" => F::KnotMult,
        "u_degree" => F::UDegree,
        "v_degree" => F::VDegree,
        "n_u_vertices" => F::NUVertices,
        "n_v_vertices" => F::NVVertices,
        "n_u_knots" => F::NUKnots,
        "n_v_knots" => F::NVKnots,
        "u_knot_mult" => F::UKnotMult,
        "v_knot_mult" => F::VKnotMult,
        "u_knots" => F::UKnots,
        "v_knots" => F::VKnots,
        "b_curve" => F::BCurve,
        "basis_curve" => F::BasisCurve,
        "point_1" => F::Point1,
        "point_2" => F::Point2,
        "parm_1" => F::Parm1,
        "parm_2" => F::Parm2,
        "section" => F::Section,
        "sweep" => F::Sweep,
        "profile" => F::Profile,
        "base" => F::Base,
        "offset" => F::Offset,
        "blend_type" => F::BlendType,
        "spine" => F::Spine,
        "range" => F::Range,
        "values" => F::Values,
        "loop" => F::Loop,
        "shell" => F::Shell,
        "face" => F::Face,
        "front_face" => F::FrontFace,
        "next_front" => F::NextFront,
        "region" => F::Region,
        "body" => F::Body,
        "halfedge" | "fin" => F::Halfedge,
        "forward" => F::Forward,
        "vertex" => F::Vertex,
        "other" => F::Other,
        "edge" => F::Edge,
        "curve" => F::Curve,
        "point" => F::Point,
        "part" => F::Part,
        "transform" => F::Transform,
        "next_in_part" => F::NextInPart,
        "sub_instance" => F::SubInstance,
        "rotation_matrix" => F::RotationMatrix,
        "translation_vector" => F::TranslationVector,
        "scale" => F::Scale,
        "definition" => F::Definition,
        "fields" => F::Fields,
        "identifier" => F::Identifier,
        "string" => F::String,
        "n_entries" => F::NEntries,
        "entries" => F::Entries,
        "next_block" => F::NextBlock,
        "assembly" => F::Assembly,
        "body_type" => F::BodyType,
        _ => return None,
    })
}

/// A node type's effective fields plus precomputed value-slot offsets.
#[derive(Clone, Debug)]
pub struct Layout {
    pub fields: Vec<Field>,
    /// Index of the variable-length field, if any.
    pub var: Option<usize>,
    /// Slot offset of each field. Fields after the variable one are stored
    /// relative to the end of the variable data (`after_var`).
    pub offs: Vec<u32>,
    pub after_var: Vec<bool>,
    /// Slots before the variable field (= all fixed slots if it is last).
    pub fixed_slots: u32,
    /// Known name -> field index + 1 (0 = absent).
    known: [u8; NF],
}

impl Layout {
    pub fn new(fields: Vec<Field>) -> Layout {
        let var = fields.iter().position(|f| f.n_elts == 1);
        let mut offs = Vec::with_capacity(fields.len());
        let mut after_var = Vec::with_capacity(fields.len());
        let mut off = 0u32;
        let mut fixed_slots = 0;
        let mut past = false;
        for (i, f) in fields.iter().enumerate() {
            if Some(i) == var {
                fixed_slots = off;
                offs.push(0);
                after_var.push(false);
                past = true;
                off = 0;
                continue;
            }
            offs.push(off);
            after_var.push(past);
            let n = if f.n_elts == 0 { 1 } else { f.n_elts };
            if f.xmt {
                off += n * f.elem_slots();
            }
        }
        if var.is_none() {
            fixed_slots = off;
        }
        let mut known = [0u8; NF];
        for (i, f) in fields.iter().enumerate() {
            if let Some(id) = field_id(&f.name)
                && known[id as usize] == 0
                && i < 255
            {
                known[id as usize] = (i + 1) as u8;
            }
        }
        Layout {
            fields,
            var,
            offs,
            after_var,
            fixed_slots,
            known,
        }
    }

    #[inline]
    pub fn find(&self, f: F) -> Option<usize> {
        let k = self.known[f as usize];
        (k != 0).then(|| k as usize - 1)
    }

    /// Slots taken by the variable field's data for a given element count.
    #[inline]
    pub fn var_slots(&self, var_len: u32) -> u32 {
        match self.var {
            Some(i) => {
                let f = &self.fields[i];
                if !f.xmt {
                    0
                } else if f.ty == b'c' {
                    2 // (arena offset, length)
                } else {
                    var_len * f.elem_slots()
                }
            }
            None => 0,
        }
    }

    /// Total slots of a node with this layout.
    #[allow(dead_code)]
    pub fn total_slots(&self, var_len: u32) -> u32 {
        let tail: u32 = match self.var {
            Some(v) => self.fields[v + 1..]
                .iter()
                .filter(|f| f.xmt)
                .map(|f| f.n_elts.max(1) * f.elem_slots())
                .sum(),
            None => 0,
        };
        self.fixed_slots + self.var_slots(var_len) + tail
    }
}

/// Parse one field token such as `surface:p[2]->1006`, `hvec:h[]` or
/// `data:f[](NOT-XMT)`.
fn parse_field(tok: &str) -> Option<Field> {
    let (name, rest) = tok.split_once(':')?;
    let xmt = !rest.ends_with("(NOT-XMT)");
    let rest = rest.trim_end_matches("(NOT-XMT)");
    let (ty_part, class) = match rest.split_once("->") {
        Some((t, c)) => (t, c.parse().ok()?),
        None => (rest, 0),
    };
    let (ty, n_elts) = match ty_part.split_once('[') {
        Some((t, arr)) => {
            let arr = arr.trim_end_matches(']');
            (t, if arr.is_empty() { 1 } else { arr.parse().ok()? })
        }
        None => (ty_part, 0),
    };
    let ty = *ty.as_bytes().first()?;
    Some(Field {
        name: name.into(),
        ty,
        n_elts,
        ptr_class: class,
        xmt,
    })
}

/// Parse `N NAME [(var)]: fields...` into (type, fields).
fn parse_line(line: &str) -> Option<(u32, Vec<Field>)> {
    let (head, body) = line.split_once(':')?;
    let ty: u32 = head.split_whitespace().next()?.parse().ok()?;
    let fields = body
        .split_whitespace()
        .map(parse_field)
        .collect::<Option<Vec<_>>>()?;
    Some((ty, fields))
}

pub type Table = Vec<Option<Vec<Field>>>;

fn table_set(t: &mut Table, ty: u32, f: Vec<Field>) {
    let i = ty as usize;
    if t.len() <= i {
        t.resize(i + 1, None);
    }
    t[i] = Some(f);
}

/// The 13006 base table.
pub fn base() -> &'static Table {
    static BASE: OnceLock<Table> = OnceLock::new();
    BASE.get_or_init(|| {
        let mut t = Table::new();
        for line in include_str!("tables/base_13006.txt").lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            if let Some((ty, f)) = parse_line(line) {
                table_set(&mut t, ty, f);
            }
        }
        t
    })
}

/// Full table for a later schema version (two-group keys carry no embedded
/// schema). Picks the newest bundled delta not newer than `version`.
pub fn for_version(version: u32) -> Table {
    let mut t = base().clone();
    let text = include_str!("tables/deltas.txt");
    let mut best: Option<u32> = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("## vs ")
            && let Ok(v) = v.trim().parse::<u32>()
            && v <= version
            && best.is_none_or(|b| v > b)
        {
            best = Some(v);
        }
    }
    let Some(best) = best else { return t };
    let mut on = false;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("## vs ") {
            on = v.trim().parse::<u32>().ok() == Some(best);
            continue;
        }
        if !on {
            continue;
        }
        let l = line.trim_start();
        let l = l
            .strip_prefix("CHANGED ")
            .or_else(|| l.strip_prefix("NEW "))
            .unwrap_or(l);
        if let Some((ty, f)) = parse_line(l) {
            table_set(&mut t, ty, f);
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_table_parses() {
        let t = base();
        let face = t[14].as_ref().unwrap();
        assert_eq!(face.len(), 14);
        assert_eq!(&*face[7].name, "surface");
        let chart = Layout::new(t[40].clone().unwrap());
        assert_eq!(chart.var, Some(6));
        // base_parameter, base_scale, chart_count, chordal, angular, parameter_error[2]
        assert_eq!(chart.fixed_slots, 7);
        assert_eq!(chart.var_slots(4), 12);
        let ext = t[122].as_ref().unwrap();
        assert!(!ext[3].xmt);
        // HELIX numbering as in the real schema (163 = surface form).
        assert_eq!(&*t[163].as_ref().unwrap()[5].name, "gap");
    }

    #[test]
    fn deltas_apply() {
        let t = for_version(32001);
        let body = t[12].as_ref().unwrap();
        assert!(body.iter().any(|f| &*f.name == "mesh_offset_data"));
        assert!(t[204].is_some());
        let t = for_version(28101);
        assert!(t.get(204).is_none_or(|x| x.is_none()));
        let l = Layout::new(t[41].clone().unwrap());
        assert_eq!(l.fields.len(), 3);
    }

    #[test]
    fn known_names() {
        let l = Layout::new(base()[17].clone().unwrap());
        assert_eq!(l.find(F::Halfedge), None);
        assert_eq!(l.find(F::Forward), Some(2));
        assert_eq!(l.find(F::Sense), Some(9));
    }
}
