//! Typed view of the subset of AP203/AP214/AP242 entities a viewer needs.
//! Everything else becomes `Ent::Other` without its parameters being read.

use crate::lexer::P;

pub type Id = u32;

#[derive(Clone, Debug)]
pub struct BsCurve {
    pub degree: usize,
    pub ctrl: Vec<Id>,
    pub mults: Vec<u32>,
    pub knots: Vec<f64>,
    pub weights: Option<Vec<f64>>,
    /// Knot form for curves defined without explicit knots.
    pub implicit: Option<Implicit>,
}

#[derive(Clone, Copy, Debug)]
pub enum Implicit {
    Bezier,
    Uniform,
    QuasiUniform,
}

#[derive(Clone, Debug)]
pub struct BsSurface {
    pub du: usize,
    pub dv: usize,
    /// Row-major: ctrl[i][j], i along u.
    pub ctrl: Vec<Vec<Id>>,
    pub umults: Vec<u32>,
    pub vmults: Vec<u32>,
    pub uknots: Vec<f64>,
    pub vknots: Vec<f64>,
    pub weights: Option<Vec<Vec<f64>>>,
    pub implicit: Option<Implicit>,
}

#[derive(Clone, Debug)]
pub enum Ent {
    Other,
    Point([f64; 3]),
    Direction([f64; 3]),
    Vector {
        dir: Id,
        mag: f64,
    },
    Axis2 {
        loc: Id,
        axis: Option<Id>,
        refd: Option<Id>,
    },
    Axis1 {
        loc: Id,
        axis: Option<Id>,
    },
    /// CARTESIAN_TRANSFORMATION_OPERATOR_3D
    CartOp {
        axis1: Option<Id>,
        axis2: Option<Id>,
        origin: Id,
        scale: f64,
        axis3: Option<Id>,
    },
    Line {
        pnt: Id,
        dir: Id,
    },
    Circle {
        pos: Id,
        r: f64,
    },
    Ellipse {
        pos: Id,
        a: f64,
        b: f64,
    },
    BsCurve(Box<BsCurve>),
    Polyline(Vec<Id>),
    TrimmedCurve {
        basis: Id,
    },
    SurfaceCurve {
        curve: Id,
    },
    Plane {
        pos: Id,
    },
    Cylinder {
        pos: Id,
        r: f64,
    },
    Cone {
        pos: Id,
        r: f64,
        semi_angle: f64,
    },
    Sphere {
        pos: Id,
        r: f64,
    },
    Torus {
        pos: Id,
        major: f64,
        minor: f64,
    },
    BsSurface(Box<BsSurface>),
    Revolution {
        curve: Id,
        axis: Id,
    },
    Extrusion {
        curve: Id,
        vector: Id,
    },
    OffsetSurface {
        base: Id,
        dist: f64,
    },
    TrimmedSurface {
        basis: Id,
    },
    VertexPoint(Id),
    EdgeCurve {
        v0: Id,
        v1: Id,
        geom: Id,
        same: bool,
    },
    OrientedEdge {
        edge: Id,
        orient: bool,
    },
    EdgeLoop(Vec<Id>),
    VertexLoop,
    PolyLoop(Vec<Id>),
    FaceBound {
        lp: Id,
        orient: bool,
    },
    Face {
        bounds: Vec<Id>,
        surface: Option<Id>,
        same: bool,
    },
    Shell(Vec<Id>),
    OrientedShell {
        shell: Id,
        orient: bool,
    },
    SolidBrep(Id),
    BrepWithVoids {
        outer: Id,
        voids: Vec<Id>,
    },
    SurfaceModel(Vec<Id>),
    ShapeRep {
        items: Vec<Id>,
        ctx: Option<Id>,
    },
    RepRel {
        rep1: Id,
        rep2: Id,
        xform: Option<Id>,
    },
    ItemXform {
        it1: Id,
        it2: Id,
    },
    MappedItem {
        source: Id,
        target: Id,
    },
    RepMap {
        origin: Id,
        rep: Id,
    },
    ShapeDefRep {
        def: Id,
        rep: Id,
    },
    CtxDepShapeRep {
        rel: Id,
        pds: Id,
    },
    ProductDefShape {
        def: Id,
    },
    ProductDef {
        formation: Id,
    },
    ProductDefFormation {
        product: Id,
    },
    Product {
        name: String,
    },
    Nauo {
        name: String,
        relating: Id,
        related: Id,
    },
    StyledItem {
        styles: Vec<Id>,
        item: Id,
    },
    StyleAssignment(Vec<Id>),
    SurfaceStyleUsage {
        style: Id,
    },
    SurfaceSideStyle(Vec<Id>),
    SurfaceStyleFillArea(Id),
    FillAreaStyle(Vec<Id>),
    FillAreaStyleColour(Id),
    Colour([f32; 3]),
    SurfaceStyleRendering {
        colour: Id,
        props: Vec<Id>,
    },
    Transparency(f64),
    Invisibility(Vec<Id>),
    Context {
        units: Vec<Id>,
    },
    /// Length unit; scale to millimetres when known directly.
    LengthUnit {
        mm: Option<f64>,
        conv: Option<Id>,
    },
    AngleUnit {
        rad: Option<f64>,
        conv: Option<Id>,
    },
    MeasureWithUnit {
        value: f64,
        unit: Id,
    },
}

pub fn parse_entity(body: &[u8]) -> Ent {
    let mut p = P::new(body);
    if p.peek() == b'(' {
        return parse_complex(body);
    }
    let name = p.keyword();
    if !p.open() {
        return Ent::Other;
    }
    parse_simple(name, &mut p).unwrap_or(Ent::Other)
}

/// Coordinate list `(x, y[, z])`, read without allocating (2D points get
/// z = 0; extra values are ignored).
fn xyz(p: &mut P) -> Option<[f64; 3]> {
    if !p.open() {
        p.skip();
        return None;
    }
    let mut v = [0.0f64; 3];
    let mut k = 0;
    while !p.at_close() {
        let before = p.i;
        if let Some(x) = p.real() {
            if k < 3 {
                v[k] = x;
            }
            k += 1;
        }
        if p.i == before {
            p.skip();
            if p.i == before {
                break;
            }
        }
    }
    p.close();
    (k > 0).then_some(v)
}

fn mults(p: &mut P) -> Vec<u32> {
    p.list(|p| p.int().map(|v| v.max(0) as u32))
        .unwrap_or_default()
}

fn ctrl_grid(p: &mut P) -> Vec<Vec<Id>> {
    p.list(|p| Some(p.refs())).unwrap_or_default()
}

fn weight_grid(p: &mut P) -> Vec<Vec<f64>> {
    p.list(|p| Some(p.reals())).unwrap_or_default()
}

fn colour_name(name: &str) -> Option<[f32; 3]> {
    Some(match name.to_ascii_lowercase().as_str() {
        "red" => [1.0, 0.0, 0.0],
        "green" => [0.0, 1.0, 0.0],
        "blue" => [0.0, 0.0, 1.0],
        "yellow" => [1.0, 1.0, 0.0],
        "magenta" => [1.0, 0.0, 1.0],
        "cyan" => [0.0, 1.0, 1.0],
        "black" => [0.0, 0.0, 0.0],
        "white" => [1.0, 1.0, 1.0],
        _ => return None,
    })
}

/// Parse a simple (single-type) entity whose '(' has been consumed.
fn parse_simple(name: &[u8], p: &mut P) -> Option<Ent> {
    Some(match name {
        b"CARTESIAN_POINT" => {
            p.skip();
            Ent::Point(xyz(p)?)
        }
        b"DIRECTION" => {
            p.skip();
            Ent::Direction(xyz(p)?)
        }
        b"VECTOR" => {
            p.skip();
            Ent::Vector {
                dir: p.eref()?,
                mag: p.real().unwrap_or(1.0),
            }
        }
        b"AXIS2_PLACEMENT_3D" | b"AXIS2_PLACEMENT_2D" => {
            p.skip();
            let loc = p.eref()?;
            let axis = p.eref();
            let refd = if name == b"AXIS2_PLACEMENT_3D" {
                p.eref()
            } else {
                None
            };
            if name == b"AXIS2_PLACEMENT_2D" {
                // 2D: second attribute is ref_direction.
                return Some(Ent::Axis2 {
                    loc,
                    axis: None,
                    refd: axis,
                });
            }
            Ent::Axis2 { loc, axis, refd }
        }
        b"AXIS1_PLACEMENT" => {
            p.skip();
            Ent::Axis1 {
                loc: p.eref()?,
                axis: p.eref(),
            }
        }
        b"CARTESIAN_TRANSFORMATION_OPERATOR_3D" => {
            p.skip(); // name
            p.skip(); // description
            let axis1 = p.eref();
            let axis2 = p.eref();
            let origin = p.eref()?;
            let scale = p.real().unwrap_or(1.0);
            let axis3 = p.eref();
            Ent::CartOp {
                axis1,
                axis2,
                origin,
                scale,
                axis3,
            }
        }
        b"LINE" => {
            p.skip();
            Ent::Line {
                pnt: p.eref()?,
                dir: p.eref()?,
            }
        }
        b"CIRCLE" => {
            p.skip();
            Ent::Circle {
                pos: p.eref()?,
                r: p.real()?,
            }
        }
        b"ELLIPSE" => {
            p.skip();
            Ent::Ellipse {
                pos: p.eref()?,
                a: p.real()?,
                b: p.real()?,
            }
        }
        b"B_SPLINE_CURVE_WITH_KNOTS" => {
            p.skip();
            let degree = p.int()? as usize;
            let ctrl = p.refs();
            p.skip(); // form
            p.skip(); // closed
            p.skip(); // self-intersect
            let mults = mults(p);
            let knots = p.reals();
            Ent::BsCurve(Box::new(BsCurve {
                degree,
                ctrl,
                mults,
                knots,
                weights: None,
                implicit: None,
            }))
        }
        b"BEZIER_CURVE" | b"UNIFORM_CURVE" | b"QUASI_UNIFORM_CURVE" => {
            p.skip();
            let degree = p.int()? as usize;
            let ctrl = p.refs();
            Ent::BsCurve(Box::new(BsCurve {
                degree,
                ctrl,
                mults: vec![],
                knots: vec![],
                weights: None,
                implicit: Some(implicit_of(name)),
            }))
        }
        b"POLYLINE" => {
            p.skip();
            Ent::Polyline(p.refs())
        }
        b"TRIMMED_CURVE" => {
            p.skip();
            Ent::TrimmedCurve { basis: p.eref()? }
        }
        b"SURFACE_CURVE" | b"SEAM_CURVE" | b"INTERSECTION_CURVE" | b"BOUNDED_SURFACE_CURVE" => {
            p.skip();
            Ent::SurfaceCurve { curve: p.eref()? }
        }
        b"PLANE" => {
            p.skip();
            Ent::Plane { pos: p.eref()? }
        }
        b"CYLINDRICAL_SURFACE" => {
            p.skip();
            Ent::Cylinder {
                pos: p.eref()?,
                r: p.real()?,
            }
        }
        b"CONICAL_SURFACE" => {
            p.skip();
            Ent::Cone {
                pos: p.eref()?,
                r: p.real()?,
                semi_angle: p.real()?,
            }
        }
        b"SPHERICAL_SURFACE" => {
            p.skip();
            Ent::Sphere {
                pos: p.eref()?,
                r: p.real()?,
            }
        }
        b"TOROIDAL_SURFACE" | b"DEGENERATE_TOROIDAL_SURFACE" => {
            p.skip();
            Ent::Torus {
                pos: p.eref()?,
                major: p.real()?,
                minor: p.real()?,
            }
        }
        b"B_SPLINE_SURFACE_WITH_KNOTS" => {
            p.skip();
            let du = p.int()? as usize;
            let dv = p.int()? as usize;
            let ctrl = ctrl_grid(p);
            p.skip(); // form
            p.skip(); // u closed
            p.skip(); // v closed
            p.skip(); // self-intersect
            let umults = mults(p);
            let vmults = mults(p);
            let uknots = p.reals();
            let vknots = p.reals();
            Ent::BsSurface(Box::new(BsSurface {
                du,
                dv,
                ctrl,
                umults,
                vmults,
                uknots,
                vknots,
                weights: None,
                implicit: None,
            }))
        }
        b"BEZIER_SURFACE" | b"UNIFORM_SURFACE" | b"QUASI_UNIFORM_SURFACE" => {
            p.skip();
            let du = p.int()? as usize;
            let dv = p.int()? as usize;
            let ctrl = ctrl_grid(p);
            Ent::BsSurface(Box::new(BsSurface {
                du,
                dv,
                ctrl,
                umults: vec![],
                vmults: vec![],
                uknots: vec![],
                vknots: vec![],
                weights: None,
                implicit: Some(implicit_of(name)),
            }))
        }
        b"SURFACE_OF_REVOLUTION" => {
            p.skip();
            Ent::Revolution {
                curve: p.eref()?,
                axis: p.eref()?,
            }
        }
        b"SURFACE_OF_LINEAR_EXTRUSION" => {
            p.skip();
            Ent::Extrusion {
                curve: p.eref()?,
                vector: p.eref()?,
            }
        }
        b"OFFSET_SURFACE" => {
            p.skip();
            Ent::OffsetSurface {
                base: p.eref()?,
                dist: p.real()?,
            }
        }
        b"RECTANGULAR_TRIMMED_SURFACE" | b"CURVE_BOUNDED_SURFACE" => {
            p.skip();
            Ent::TrimmedSurface { basis: p.eref()? }
        }
        b"VERTEX_POINT" => {
            p.skip();
            Ent::VertexPoint(p.eref()?)
        }
        b"EDGE_CURVE" => {
            p.skip();
            Ent::EdgeCurve {
                v0: p.eref()?,
                v1: p.eref()?,
                geom: p.eref()?,
                same: p.boolean().unwrap_or(true),
            }
        }
        b"ORIENTED_EDGE" => {
            p.skip();
            p.skip();
            p.skip();
            Ent::OrientedEdge {
                edge: p.eref()?,
                orient: p.boolean().unwrap_or(true),
            }
        }
        b"EDGE_LOOP" => {
            p.skip();
            Ent::EdgeLoop(p.refs())
        }
        b"VERTEX_LOOP" => Ent::VertexLoop,
        b"POLY_LOOP" => {
            p.skip();
            Ent::PolyLoop(p.refs())
        }
        b"FACE_BOUND" | b"FACE_OUTER_BOUND" => {
            p.skip();
            Ent::FaceBound {
                lp: p.eref()?,
                orient: p.boolean().unwrap_or(true),
            }
        }
        b"ADVANCED_FACE" | b"FACE_SURFACE" => {
            p.skip();
            let bounds = p.refs();
            let surface = p.eref();
            Ent::Face {
                bounds,
                surface,
                same: p.boolean().unwrap_or(true),
            }
        }
        b"FACE" => {
            p.skip();
            Ent::Face {
                bounds: p.refs(),
                surface: None,
                same: true,
            }
        }
        b"CLOSED_SHELL" | b"OPEN_SHELL" | b"CONNECTED_FACE_SET" => {
            p.skip();
            Ent::Shell(p.refs())
        }
        b"ORIENTED_CLOSED_SHELL" | b"ORIENTED_OPEN_SHELL" => {
            p.skip();
            p.skip(); // derived cfs_faces
            Ent::OrientedShell {
                shell: p.eref()?,
                orient: p.boolean().unwrap_or(true),
            }
        }
        b"MANIFOLD_SOLID_BREP" | b"FACETED_BREP" => {
            p.skip();
            Ent::SolidBrep(p.eref()?)
        }
        b"BREP_WITH_VOIDS" => {
            p.skip();
            Ent::BrepWithVoids {
                outer: p.eref()?,
                voids: p.refs(),
            }
        }
        b"SHELL_BASED_SURFACE_MODEL" | b"FACE_BASED_SURFACE_MODEL" => {
            p.skip();
            Ent::SurfaceModel(p.refs())
        }
        b"SHAPE_REPRESENTATION"
        | b"ADVANCED_BREP_SHAPE_REPRESENTATION"
        | b"MANIFOLD_SURFACE_SHAPE_REPRESENTATION"
        | b"FACETED_BREP_SHAPE_REPRESENTATION"
        | b"GEOMETRICALLY_BOUNDED_SURFACE_SHAPE_REPRESENTATION"
        | b"EDGE_BASED_WIREFRAME_SHAPE_REPRESENTATION"
        | b"SHAPE_REPRESENTATION_WITH_PARAMETERS" => {
            p.skip();
            let items = p.refs();
            Ent::ShapeRep {
                items,
                ctx: p.eref(),
            }
        }
        b"SHAPE_REPRESENTATION_RELATIONSHIP" | b"REPRESENTATION_RELATIONSHIP" => {
            p.skip();
            p.skip();
            Ent::RepRel {
                rep1: p.eref()?,
                rep2: p.eref()?,
                xform: None,
            }
        }
        b"ITEM_DEFINED_TRANSFORMATION" => {
            p.skip();
            p.skip();
            Ent::ItemXform {
                it1: p.eref()?,
                it2: p.eref()?,
            }
        }
        b"MAPPED_ITEM" => {
            p.skip();
            Ent::MappedItem {
                source: p.eref()?,
                target: p.eref()?,
            }
        }
        b"REPRESENTATION_MAP" => Ent::RepMap {
            origin: p.eref()?,
            rep: p.eref()?,
        },
        b"SHAPE_DEFINITION_REPRESENTATION" => Ent::ShapeDefRep {
            def: p.eref()?,
            rep: p.eref()?,
        },
        b"CONTEXT_DEPENDENT_SHAPE_REPRESENTATION" => Ent::CtxDepShapeRep {
            rel: p.eref()?,
            pds: p.eref()?,
        },
        b"PRODUCT_DEFINITION_SHAPE" => {
            p.skip();
            p.skip();
            Ent::ProductDefShape { def: p.eref()? }
        }
        b"PRODUCT_DEFINITION" | b"PRODUCT_DEFINITION_WITH_ASSOCIATED_DOCUMENTS" => {
            p.skip();
            p.skip();
            Ent::ProductDef {
                formation: p.eref()?,
            }
        }
        b"PRODUCT_DEFINITION_FORMATION" | b"PRODUCT_DEFINITION_FORMATION_WITH_SPECIFIED_SOURCE" => {
            p.skip();
            p.skip();
            Ent::ProductDefFormation { product: p.eref()? }
        }
        b"PRODUCT" => {
            let id = p.string().unwrap_or_default();
            let name = p.string().unwrap_or_default();
            Ent::Product {
                name: if name.trim().is_empty() { id } else { name },
            }
        }
        b"NEXT_ASSEMBLY_USAGE_OCCURRENCE" => {
            let id = p.string().unwrap_or_default();
            let name = p.string().unwrap_or_default();
            p.skip(); // description
            let relating = p.eref()?;
            let related = p.eref()?;
            Ent::Nauo {
                name: if name.trim().is_empty() { id } else { name },
                relating,
                related,
            }
        }
        b"STYLED_ITEM"
        | b"OVER_RIDING_STYLED_ITEM"
        | b"CONTEXT_DEPENDENT_OVER_RIDING_STYLED_ITEM" => {
            p.skip();
            let styles = p.refs();
            Ent::StyledItem {
                styles,
                item: p.eref()?,
            }
        }
        b"PRESENTATION_STYLE_ASSIGNMENT" | b"PRESENTATION_STYLE_BY_CONTEXT" => {
            Ent::StyleAssignment(p.refs())
        }
        b"SURFACE_STYLE_USAGE" => {
            p.skip();
            Ent::SurfaceStyleUsage { style: p.eref()? }
        }
        b"SURFACE_SIDE_STYLE" => {
            p.skip();
            Ent::SurfaceSideStyle(p.refs())
        }
        b"SURFACE_STYLE_FILL_AREA" => Ent::SurfaceStyleFillArea(p.eref()?),
        b"FILL_AREA_STYLE" => {
            p.skip();
            Ent::FillAreaStyle(p.refs())
        }
        b"FILL_AREA_STYLE_COLOUR" => {
            p.skip();
            Ent::FillAreaStyleColour(p.eref()?)
        }
        b"COLOUR_RGB" => {
            p.skip();
            let r = p.real()? as f32;
            let g = p.real()? as f32;
            let b = p.real()? as f32;
            // Some writers use 0..255.
            let s = if r > 1.0 || g > 1.0 || b > 1.0 {
                1.0 / 255.0
            } else {
                1.0
            };
            Ent::Colour([r * s, g * s, b * s])
        }
        b"DRAUGHTING_PRE_DEFINED_COLOUR" => Ent::Colour(colour_name(&p.string()?)?),
        b"SURFACE_STYLE_RENDERING" => {
            p.skip();
            Ent::SurfaceStyleRendering {
                colour: p.eref()?,
                props: vec![],
            }
        }
        b"SURFACE_STYLE_RENDERING_WITH_PROPERTIES" => {
            p.skip();
            let colour = p.eref()?;
            Ent::SurfaceStyleRendering {
                colour,
                props: p.refs(),
            }
        }
        b"SURFACE_STYLE_TRANSPARENT" => Ent::Transparency(p.real()?),
        b"INVISIBILITY" => Ent::Invisibility(p.refs()),
        b"LENGTH_MEASURE_WITH_UNIT" | b"PLANE_ANGLE_MEASURE_WITH_UNIT" => Ent::MeasureWithUnit {
            value: p.real()?,
            unit: p.eref()?,
        },
        _ => return None,
    })
}

fn implicit_of(name: &[u8]) -> Implicit {
    if name.starts_with(b"BEZIER") {
        Implicit::Bezier
    } else if name.starts_with(b"QUASI") {
        Implicit::QuasiUniform
    } else {
        Implicit::Uniform
    }
}

fn si_prefix(p: &[u8]) -> f64 {
    match p {
        b"EXA" => 1e18,
        b"PETA" => 1e15,
        b"TERA" => 1e12,
        b"GIGA" => 1e9,
        b"MEGA" => 1e6,
        b"KILO" => 1e3,
        b"HECTO" => 1e2,
        b"DECA" => 1e1,
        b"DECI" => 1e-1,
        b"CENTI" => 1e-2,
        b"MILLI" => 1e-3,
        b"MICRO" => 1e-6,
        b"NANO" => 1e-9,
        b"PICO" => 1e-12,
        _ => 1.0,
    }
}

/// Complex instance `(A(..) B(..) ...)`: assemble from the partial records we know.
fn parse_complex(body: &[u8]) -> Ent {
    let mut p = P::new(body);
    p.open();
    // Partial records; real files use at most ~8, extras are ignored.
    let mut buf: [(&[u8], usize); 16] = [(&[], 0); 16];
    let mut np = 0;
    while !p.at_close() {
        let name = p.keyword();
        if name.is_empty() {
            break;
        }
        let at = p.i;
        if p.peek() == b'(' {
            p.skip();
        }
        if np < buf.len() {
            buf[np] = (name, at);
            np += 1;
        }
    }
    let parts = &buf[..np];
    let find = |n: &[u8]| parts.iter().find(|(k, _)| *k == n).map(|(_, at)| *at);
    let cursor = |at: usize| {
        let mut c = P::new(body);
        c.i = at;
        c.open();
        c
    };

    if let Some(at) = find(b"B_SPLINE_CURVE") {
        let mut c = cursor(at);
        let Some(degree) = c.int() else {
            return Ent::Other;
        };
        let ctrl = c.refs();
        let (mut mults_v, mut knots, mut implicit) = (vec![], vec![], None);
        if let Some(k) = find(b"B_SPLINE_CURVE_WITH_KNOTS") {
            let mut c = cursor(k);
            mults_v = mults(&mut c);
            knots = c.reals();
        } else if find(b"BEZIER_CURVE").is_some() {
            implicit = Some(Implicit::Bezier);
        } else if find(b"QUASI_UNIFORM_CURVE").is_some() {
            implicit = Some(Implicit::QuasiUniform);
        } else {
            implicit = Some(Implicit::Uniform);
        }
        let weights = find(b"RATIONAL_B_SPLINE_CURVE").map(|w| cursor(w).reals());
        return Ent::BsCurve(Box::new(BsCurve {
            degree: degree as usize,
            ctrl,
            mults: mults_v,
            knots,
            weights,
            implicit,
        }));
    }
    if let Some(at) = find(b"B_SPLINE_SURFACE") {
        let mut c = cursor(at);
        let (Some(du), Some(dv)) = (c.int(), c.int()) else {
            return Ent::Other;
        };
        let ctrl = ctrl_grid(&mut c);
        let mut s = BsSurface {
            du: du as usize,
            dv: dv as usize,
            ctrl,
            umults: vec![],
            vmults: vec![],
            uknots: vec![],
            vknots: vec![],
            weights: None,
            implicit: None,
        };
        if let Some(k) = find(b"B_SPLINE_SURFACE_WITH_KNOTS") {
            let mut c = cursor(k);
            s.umults = mults(&mut c);
            s.vmults = mults(&mut c);
            s.uknots = c.reals();
            s.vknots = c.reals();
        } else if find(b"BEZIER_SURFACE").is_some() {
            s.implicit = Some(Implicit::Bezier);
        } else if find(b"QUASI_UNIFORM_SURFACE").is_some() {
            s.implicit = Some(Implicit::QuasiUniform);
        } else {
            s.implicit = Some(Implicit::Uniform);
        }
        s.weights = find(b"RATIONAL_B_SPLINE_SURFACE").map(|w| weight_grid(&mut cursor(w)));
        return Ent::BsSurface(Box::new(s));
    }
    if let Some(at) = find(b"REPRESENTATION_RELATIONSHIP") {
        let mut c = cursor(at);
        c.skip();
        c.skip();
        let (Some(rep1), Some(rep2)) = (c.eref(), c.eref()) else {
            return Ent::Other;
        };
        let xform =
            find(b"REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION").and_then(|t| cursor(t).eref());
        return Ent::RepRel { rep1, rep2, xform };
    }
    if let Some(at) = find(b"GLOBAL_UNIT_ASSIGNED_CONTEXT") {
        return Ent::Context {
            units: cursor(at).refs(),
        };
    }
    if find(b"LENGTH_UNIT").is_some() {
        if let Some(at) = find(b"SI_UNIT") {
            let mut c = cursor(at);
            let prefix = c.enumv().map(si_prefix).unwrap_or(1.0);
            return Ent::LengthUnit {
                mm: Some(prefix * 1000.0),
                conv: None,
            };
        }
        if let Some(at) = find(b"CONVERSION_BASED_UNIT") {
            let mut c = cursor(at);
            let name = c.string().unwrap_or_default().to_ascii_uppercase();
            let conv = c.eref();
            let known = match name.as_str() {
                "INCH" | "IN" => Some(25.4),
                "FOOT" | "FT" => Some(304.8),
                "MILLIMETRE" | "MM" => Some(1.0),
                _ => None,
            };
            return Ent::LengthUnit { mm: known, conv };
        }
    }
    if find(b"PLANE_ANGLE_UNIT").is_some() {
        if let Some(at) = find(b"SI_UNIT") {
            let mut c = cursor(at);
            let prefix = c.enumv().map(si_prefix).unwrap_or(1.0);
            return Ent::AngleUnit {
                rad: Some(prefix),
                conv: None,
            };
        }
        if let Some(at) = find(b"CONVERSION_BASED_UNIT") {
            let mut c = cursor(at);
            let name = c.string().unwrap_or_default().to_ascii_uppercase();
            let conv = c.eref();
            let known = name
                .starts_with("DEG")
                .then_some(std::f64::consts::PI / 180.0);
            return Ent::AngleUnit { rad: known, conv };
        }
    }
    // Complex instances of otherwise simple types, e.g. (SHAPE_REPRESENTATION(..) ...).
    for (name, at) in parts {
        let mut c = cursor(*at);
        if let Some(e) = parse_simple(name, &mut c) {
            if !matches!(e, Ent::Other) {
                return e;
            }
        }
    }
    Ent::Other
}
