//! The explicit topology of a `roundSweep` and a `traceExtrusion`:
//! the `brep` that is proved, measured,
//! drawn and exported in place of the row, so that all four speak of the same solid.

mod extrusion;
mod round;

use std::f64::consts::TAU;

use reda_model::Uuid;

use super::Flaw;
use super::curve::V;
use super::free::spline::Pole;
use crate::geometry::{
    Basis, Brep, CadCurve, CadSurface, Conic, Corner, Edge, EdgeCurve, EdgeUse, Face, Frame, Point,
    Shape, Shell, Span, Spline, Surface, TraceExtrusion, Vertex,
};
use crate::real::Real;
use crate::solid::{arc_miss, arc_radius, arc_sweep, edges};

/// A row as a `brep`.
#[derive(Clone, Debug, PartialEq)]
pub struct Explicit {
    pub brep: Brep,
    /// No point of the row's own surface is further than this from it, in nm, and none of
    /// it further from the row's.
    pub error: f64,
    /// Whether every place it has is a decimal, which STEP writes as it is.
    pub exact: bool,
}

/// Its numbers are all finite, so it equals itself.
impl Eq for Explicit {}

/// `shape` as a `brep`, when it is a sweep. `support` gives the surface a row names.
pub(crate) fn explicit<'a>(
    id: Uuid,
    shape: &Shape,
    support: impl Fn(Uuid) -> Option<&'a Surface>,
    tolerance: f64,
) -> Option<Result<Explicit, Flaw>> {
    let missing = |at: &str| Flaw::new(crate::Code::ReferenceMissing, at.into(), "no support");
    Some(match shape {
        Shape::RoundSweep(sweep) => match support(sweep.trace.support) {
            Some(on) => round::explicit(id, sweep, on, tolerance),
            None => Err(missing("/trace/support")),
        },
        Shape::TraceExtrusion(e) => match support(e.support) {
            Some(on) => extrusion::explicit(id, e, on, tolerance),
            None => Err(missing("/support")),
        },
        _ => return None,
    })
}

/// A prism or a cylinder as a `brep`: its profile pushed up.
pub(crate) fn straight(id: Uuid, shape: &Shape) -> Option<Brep> {
    let whole = |p: [i64; 2]| Point(p.map(Real::Int));
    let arc = |centre: [i64; 2], radius: f64, turn: f64| crate::geometry::Curve::Conic {
        center: whole(centre),
        x: point([radius, 0.0]),
        y: point([0.0, radius * turn]),
        kind: Conic::Ellipse,
    };
    // Whole nm that miss each other by one are the same corner, and so are two arcs that
    // each miss it.
    let mut together = 10.0;
    if let Shape::Prism(p) = shape {
        together = (3.0 * arc_miss(p)).max(together);
    }
    let (depth, trims) = match shape {
        Shape::Cylinder(c) => {
            let round = Span {
                uv: arc([0, 0], c.radius as f64, 1.0),
                interval: point([0.0, TAU]),
            };
            (c.depth, vec![round])
        }
        Shape::Prism(p) => {
            let side = |(from, to): (Corner, Corner)| match from.arc {
                None => Span {
                    uv: crate::geometry::Curve::Line {
                        origin: whole(from.at),
                        direction: whole([0, 1].map(|i| to.at[i] - from.at[i])),
                    },
                    interval: whole([0, 1]),
                },
                Some(a) => {
                    let sweep = arc_sweep(&a, from.at, to.at);
                    let turn = sweep.signum();
                    let [x, y] = [0, 1].map(|i| (from.at[i] - a.centre[i]) as f64);
                    let start = (turn * y).atan2(x);
                    Span {
                        uv: arc(a.centre, arc_radius(&a, from.at, to.at), turn),
                        interval: point([start, start + sweep.abs()]),
                    }
                }
            };
            (p.depth, edges(p).map(side).collect())
        }
        _ => return None,
    };
    let axis = |v: [i64; 3]| Point(v.map(Real::Int));
    let on = Surface::Plane {
        frame: Frame {
            origin: axis([0; 3]),
            x: axis([1, 0, 0]),
            y: axis([0, 1, 0]),
        },
    };
    let row = TraceExtrusion {
        support: id,
        loops: vec![trims],
        vector: axis([0, 0, depth]),
        allowance_nm: Real::Int(0),
    };
    Some(extrusion::explicit(id, &row, &on, together).ok()?.brep)
}

/// The mm in a nm.
const MM: f64 = 1e-6;

fn real(v: f64) -> Real {
    Real::Bits(v.to_bits())
}

fn point<const N: usize>(p: [f64; N]) -> Point<N> {
    Point(p.map(real))
}

fn basis(at: V, x: V, y: V, z: V) -> Basis<3> {
    Basis(point(at), point(x), point(y), Some(point(z)))
}

fn line<const N: usize>(at: [f64; N], along: [f64; N]) -> CadCurve<N> {
    CadCurve::Line {
        origin: point(at),
        direction: point(along),
    }
}

/// One polynomial piece over 0 to 1, or a line when it is one.
fn bezier<const N: usize>(poles: &[Pole<N>]) -> CadCurve<N> {
    let at = |p: &Pole<N>| p.at.map(|v| v / p.weight);
    if let [a, b] = poles {
        let (a, b) = (at(a), at(b));
        return line(a, std::array::from_fn(|i| b[i] - a[i]));
    }
    let count = poles.len() as u32;
    CadCurve::Spline(Spline {
        degree: count - 1,
        periodic: false,
        knots: vec![(Real::Int(0), count), (Real::Int(1), count)],
        poles: (poles.iter())
            .map(|p| (point(at(p)), real(p.weight)))
            .collect(),
    })
}

/// Vertices, edges and faces as they are added, in mm.
struct Draft {
    id: Uuid,
    vertices: Vec<Vertex>,
    edges: Vec<Edge>,
    faces: Vec<Face>,
}

type Uses = Vec<(i64, CadCurve<2>)>;

impl Draft {
    fn new(id: Uuid) -> Draft {
        Draft {
            id,
            vertices: Vec::new(),
            edges: Vec::new(),
            faces: Vec::new(),
        }
    }

    fn vertex(&mut self, at: V) -> i64 {
        let id = self.vertices.len() as i64 + 1;
        self.vertices.push(Vertex(id, point(at), Real::Int(0)));
        id
    }

    fn edge(&mut self, [from, to]: [i64; 2], curve: CadCurve<3>, interval: [f64; 2]) -> i64 {
        let id = self.edges.len() as i64 + 1;
        self.edges.push(Edge {
            id,
            vertices: [from, -to],
            interval: point(interval),
            curve: Some(EdgeCurve::Exact(curve)),
            tolerance: Real::Int(0),
        });
        id
    }

    fn face(&mut self, sign: i8, surface: CadSurface, loops: Vec<Uses>) {
        let id = self.id.child(&format!("face/{}", self.faces.len()));
        self.faces.push(Face {
            id,
            sign,
            surface,
            loops: (loops.into_iter())
                .map(|uses| uses.into_iter().map(|(e, c)| EdgeUse(e, c)).collect())
                .collect(),
            tolerance: Real::Int(0),
        });
    }

    fn finish(self) -> Brep {
        Brep {
            vertices: self.vertices,
            edges: self.edges,
            shells: vec![Shell(1, self.faces)],
            allowance_nm: 0,
        }
    }
}
