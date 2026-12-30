//! Stepper geometry kernel: B-rep data model, NURBS, and parallel tessellation.

pub mod brep;
pub mod curve;
pub mod edges;
pub mod mesh;
pub mod nurbs;
pub mod studio;
pub mod surface;
pub mod tess;

pub use brep::{Brep, Edge, Face, Loop, Model, Node, Part, Rgba};
pub use curve::{Curve, Frame};
pub use glam;
pub use mesh::Mesh;
pub use nurbs::{NurbsCurve, NurbsSurface};
pub use surface::Surface;
pub use tess::{TessOptions, TessStats, tessellate};
