//! A material's one colour, from its shader nodes or its viewport colour.

use crate::file::Rec;
use stepper_kernel::mesh::pack_linear;
use stepper_kernel::studio::Coating;

/// Glass (a shader that transmits light) is drawn this opaque at most.
const GLASS: f64 = 0.35;
/// The viewport colour of a new material: nobody chose it.
const UNSET: [f64; 3] = [0.8; 3];

/// Packed sRGB, as in `Mesh::colors`.
pub fn color(m: &Rec) -> u32 {
    let get = |k| m.float(k).unwrap_or(0.8);
    let viewport = [get("r"), get("g"), get("b")];
    let view_alpha = m.float("a").unwrap_or(1.0);
    let nodes = m.int("use_nodes") != Some(0);
    let (rgb, alpha) = Tree::of(m)
        .filter(|_| nodes)
        .and_then(|t| shader(&t, viewport))
        .unwrap_or((viewport, view_alpha));
    pack_linear([rgb[0], rgb[1], rgb[2], alpha].map(|c| c as f32))
}

/// The node and link lists of a material's tree.
struct Tree<'a> {
    nodes: Vec<Rec<'a>>,
    links: Vec<Rec<'a>>,
}

impl<'a> Tree<'a> {
    fn of(m: &Rec<'a>) -> Option<Tree<'a>> {
        let t = m.follow("nodetree", "bNodeTree")?;
        Some(Tree { nodes: t.list("nodes", "bNode"), links: t.list("links", "bNodeLink") })
    }

    /// The node linked into a socket.
    fn source(&self, socket: &Rec) -> Option<Rec<'a>> {
        let l = self.links.iter().find(|l| l.ptr("tosock") == Some(socket.addr))?;
        l.follow("fromnode", "bNode")
    }

    /// A socket's own value, if nothing is linked into it.
    fn rgb(&self, n: &Rec<'a>, name: &str) -> Option<[f32; 3]> {
        let s = input(n, &[name]).filter(|s| self.source(s).is_none())?;
        let c = s.follow("default_value", "bNodeSocketValueRGBA")?.floats::<4>("value")?;
        Some([c[0] as f32, c[1] as f32, c[2] as f32])
    }
}

/// A coated window: a glossy shader whose colour is a ramp over the viewing
/// angle, with or without a see-through one.
pub fn coating(m: &Rec) -> Option<Coating> {
    let t = Tree::of(m)?;
    let is = |n: &Rec, id: &str| n.text("idname") == id;
    let ramp = t.nodes.iter().find_map(|n| {
        let glossy = is(n, "ShaderNodeBsdfAnisotropic") || is(n, "ShaderNodeBsdfGlossy");
        let ramp = t.source(&input(n, &["Color"]).filter(|_| glossy)?)?;
        let angle = t.source(&input(&ramp, &["Fac", "Factor"])?)?;
        (is(&ramp, "ShaderNodeValToRGB") && is(&angle, "ShaderNodeLayerWeight")).then_some(ramp)
    })?;
    let band = ramp.follow("storage", "ColorBand")?;
    let stops: Vec<(f32, [f32; 3])> = band
        .items("data", "CBData")
        .into_iter()
        .take(band.count("tot"))
        .map(|s| {
            let k = |n| s.float(n).unwrap_or(0.0) as f32;
            (k("pos"), [k("r"), k("g"), k("b")])
        })
        .collect();
    let (first, last) = (*stops.first()?, *stops.last()?);
    let (ease, constant) = (band.flags("ipotype") == 1, band.flags("ipotype") == 4);
    let at = |x: f32| {
        if x <= first.0 {
            return first.1;
        }
        let Some(w) = stops.windows(2).find(|w| x <= w[1].0) else { return last.1 };
        let mut k = (x - w[0].0) / (w[1].0 - w[0].0).max(1e-6);
        if ease {
            k = k * k * (3.0 - 2.0 * k);
        }
        if constant {
            k = 0.0;
        }
        std::array::from_fn(|i| w[0].1[i] + (w[1].1[i] - w[0].1[i]) * k)
    };
    // Clear glass (white) is the pane's back.
    let through = t
        .nodes
        .iter()
        .filter(|n| is(n, "ShaderNodeBsdfTransparent"))
        .filter_map(|n| t.rgb(n, "Color"))
        .find(|c| c.iter().any(|x| *x < 0.99));
    Some(Coating {
        tint: std::array::from_fn(|i| at(i as f32 / 7.0)),
        through: through.unwrap_or([0.0; 3]),
    })
}

/// The light a material gives off, if that is all it does.
pub fn emission(m: &Rec) -> Option<[f32; 3]> {
    let t = Tree::of(m)?;
    let out = t.nodes.iter().find(|n| n.text("idname") == "ShaderNodeOutputMaterial")?;
    let n = t.source(&input(out, &["Surface"])?)?;
    if n.text("idname") != "ShaderNodeEmission" {
        return None;
    }
    let strength = input(&n, &["Strength"]).filter(|s| t.source(s).is_none())?;
    let strength = strength.follow("default_value", "bNodeSocketValueFloat")?.float("value")? as f32;
    Some(t.rgb(&n, "Color")?.map(|c| c * strength))
}

fn input<'a>(n: &Rec<'a>, names: &[&str]) -> Option<Rec<'a>> {
    n.list("inputs", "bNodeSocket")
        .into_iter()
        .find(|s| names.contains(&s.text("identifier").as_str()))
}

/// Colour and opacity of the shader that feeds the material's output.
fn shader(tree: &Tree, viewport: [f64; 3]) -> Option<([f64; 3], f64)> {
    let nodes = &tree.nodes;
    let source = |socket: &Rec| tree.source(socket);
    let is = |n: &Rec, id: &str| n.text("idname") == id;
    let surface = nodes
        .iter()
        .filter(|n| is(n, "ShaderNodeOutputMaterial"))
        .find_map(|n| source(&input(n, &["Surface"])?))?;
    // A mix of shaders goes by its main one.
    let base = ["Base Color", "Color"];
    let (node, socket) = match input(&surface, &base) {
        Some(s) => (surface, s),
        None => {
            let n = *nodes.iter().find(|n| is(n, "ShaderNodeBsdfPrincipled"))?;
            (n, input(&n, &base)?)
        }
    };
    let rgba = |s: &Rec| s.follow("default_value", "bNodeSocketValueRGBA")?.floats::<4>("value");
    let own = rgba(&socket)?;
    let c = match source(&socket) {
        None => own,
        Some(n) if is(&n, "ShaderNodeRGB") => {
            n.list("outputs", "bNodeSocket").first().and_then(rgba).unwrap_or(own)
        }
        // A texture: the viewport colour, if one was chosen, stands for it.
        Some(_) if viewport.iter().zip(UNSET).any(|(a, b)| (a - b).abs() > 1e-3) => {
            [viewport[0], viewport[1], viewport[2], 1.0]
        }
        Some(_) => own,
    };
    let value = |names: &[&str]| {
        let s = input(&node, names).filter(|s| source(s).is_none())?;
        s.follow("default_value", "bNodeSocketValueFloat")?.float("value")
    };
    let mut alpha = value(&["Alpha"]).unwrap_or(1.0);
    if value(&["Transmission Weight", "Transmission"]).is_some_and(|t| t > 0.5) {
        alpha = alpha.min(GLASS);
    }
    Some(([c[0], c[1], c[2]], alpha))
}
