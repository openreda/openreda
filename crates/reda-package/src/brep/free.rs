//! Proving a `brep` of any surfaces and curves the format has: splines, turned and
//! pushed curves, and everything [`super::prove`] can't pair up in closed form.
//!
//! Every surface and curve is held by cells: a flat piece round its middle and a bound
//! on how far the rest strays from it, taken from the second derivatives' own bounds over
//! the whole cell. Two cells that a plane holds apart never touch, whatever lies between
//! the places looked at; those that can't be held apart are halved. What is left is what
//! meets by right, along a shared edge or at a shared corner, and there the directions
//! the faces leave in decide. No step concludes anything from sample points, so running
//! out of halvings leaves a solid [`super::Proof::Open`], never proven.

mod apart;
mod arcs;
mod curve;
mod deep;
mod face;
pub(crate) mod measure;
mod open;
pub(crate) mod placed;
mod shapes;
mod shells;
mod spans;
pub(super) mod spline;
mod surface;

use arcs::Room;
use curve::Curve;
use face::Face;

use super::curve::V;
use super::{Flaw, Proof};
use crate::geometry::Brep;
use crate::issue::Code;

pub(crate) use deep::Deep;
pub(crate) use measure::Probe;
pub use open::{OpenCurve, OpenSurface};

/// The nm in a unit of a `brep`.
const UNIT: f64 = 1e6;

/// The low and the high corner of a part of a surface's parameters.
type Rect = [[f64; 2]; 2];

/// An edge: its curve and interval, or the point it collapsed to.
#[derive(Clone, Debug, PartialEq)]
struct Edge {
    curve: Option<(Curve<3>, [f64; 2])>,
    /// The vertices it starts and ends at.
    ends: [usize; 2],
}

/// A solid in nm whose faces may have any shape.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Free {
    vertices: Vec<V>,
    edges: Vec<Edge>,
    faces: Vec<Face>,
    shells: usize,
    tolerance: f64,
    /// No edge is shown to be nearer than this to where its faces have it.
    fine: f64,
    span: [V; 2],
}

impl Free {
    /// How near two parts of the solid may come that share an edge or a corner: right
    /// beside it they are as near as can be, so only touching counts against them. An edge
    /// is as exact as `fine` says, so in the `room` round it nothing can be told apart.
    fn room(&self) -> Room {
        let gap = self.tolerance / 10.0;
        Room {
            gap,
            slack: gap + 2.0 * self.fine,
            room: 4.0 * self.tolerance,
        }
    }

    /// `b` in nm with nothing proved of it, to measure what was proved another way.
    pub fn unproven(b: &Brep, tolerance: f64) -> Option<Free> {
        shapes::shapes(b, tolerance, &mut Found::default())
    }
}

/// Found flaws: what is wrong, and what can't be told.
#[derive(Default)]
struct Found {
    wrong: Vec<Flaw>,
    open: Vec<Flaw>,
}

impl Found {
    fn wrong(&mut self, code: Code, at: String, why: impl Into<String>) {
        self.wrong.push(Flaw::new(code, at, why));
    }

    fn open(&mut self, at: String, why: impl Into<String>) {
        self.open.push(Flaw::new(Code::GeometryUnproven, at, why));
    }

    fn is_clean(&self) -> bool {
        self.wrong.is_empty() && self.open.is_empty()
    }
}

/// Proves `b`, whose references are known to be right.
pub(super) fn prove(b: &Brep, tolerance: f64) -> Result<Free, Proof> {
    let mut found = Found::default();
    let names: Vec<String> = (b.shells.iter().enumerate())
        .flat_map(|(s, shell)| (0..shell.1.len()).map(move |f| format!("/shells/{s}/1/{f}")))
        .collect();
    let mut solid = shapes::shapes(b, tolerance, &mut found);
    if let Some(solid) = solid.as_mut().filter(|_| found.is_clean()) {
        shapes::loops(solid, &names, &mut found);
        if found.is_clean() {
            apart::faces(solid, &names, &mut found);
        }
        if found.is_clean() {
            solid.measure_span();
            shells::check(solid, &mut found);
        }
    }
    match solid.filter(|_| found.is_clean()) {
        Some(solid) => Ok(solid),
        None if found.wrong.is_empty() => Err(Proof::Open(found.open)),
        None => Err(Proof::Wrong(found.wrong)),
    }
}

fn place(p: V) -> String {
    let [x, y, z] = p.map(|v| v.round());
    format!("({x}, {y}, {z}) nm")
}
