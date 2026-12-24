//! Proving a `brep` closed and free of self-intersection,
//! and measuring the proven
//! solid.
//!
//! One of planes, cylinders, cones, spheres and rings with straight and circular edges
//! is proved and measured in closed form: agreement of an edge with its faces is bounded
//! by coefficients ([`surface::Wave`]), and faces are held apart by the lines and circles
//! their surfaces meet in. Where that has no answer, [`free`] bounds every surface and
//! curve over cells instead, which holds for any shape and takes longer. No step
//! concludes anything from sample points, so a solid is [`Proof::Proven`],
//! [`Proof::Wrong`], or honestly [`Proof::Open`].

mod closed;
pub(crate) mod curve;
mod face;
pub(crate) mod free;
mod links;
mod prove;
mod surface;
mod swept;

use closed::Closed;
use curve::V;
use free::Free;
pub use free::{OpenCurve, OpenSurface};
pub use swept::Explicit;
pub(crate) use swept::{explicit, straight};

use crate::check::ProvedBy;
use crate::geometry::Brep;
use crate::issue::Code;

/// Something found on the way: the rule, the pointer into the row and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Flaw {
    pub code: Code,
    pub at: String,
    pub why: String,
}

impl Flaw {
    fn new(code: Code, at: String, why: impl Into<String>) -> Flaw {
        Flaw {
            code,
            at,
            why: why.into(),
        }
    }
}

/// What is known of a `brep`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Proof {
    /// Closed, consistently oriented, free of self-intersection, its voids inside.
    Proven(Box<Solid>),
    /// It is none of these, for these reasons.
    Wrong(Vec<Flaw>),
    /// Nothing wrong was found, but these keep it from being proved.
    Open(Vec<Flaw>),
}

/// Proves `b`, taking anything within `tolerance` nm as the same place.
pub(crate) fn prove(b: &Brep, tolerance: f64) -> Proof {
    let flaws = links::check(b);
    if !flaws.is_empty() {
        return Proof::Wrong(flaws);
    }
    match prove::prove(b, tolerance) {
        // The closed forms cover too little, which says nothing of the solid.
        Proof::Open(_) => match free::prove(b, tolerance) {
            Ok(solid) => Proof::Proven(Box::new(Solid(Form::Free(solid)))),
            Err(other) => other,
        },
        known => known,
    }
}

/// The solid that [`prove`] proved `b` to be, by the way it did, without proving it again:
/// only its surfaces, curves and size are worked out. `None` when `b` can't be that.
pub(crate) fn again(b: &Brep, tolerance: f64, by: ProvedBy) -> Option<Solid> {
    if !links::check(b).is_empty() {
        return None;
    }
    Some(Solid(match by {
        ProvedBy::Closed => Form::Closed(prove::unproven(b, tolerance)?),
        ProvedBy::Cells => {
            let mut solid = Free::unproven(b, tolerance)?;
            solid.measure_span();
            Form::Free(solid)
        }
    }))
}

/// A proven solid, in nm. Its shells enclose the material: the first from outside, the
/// others round its voids.
#[derive(Clone, Debug, PartialEq)]
pub struct Solid(Form);

#[derive(Clone, Debug, PartialEq)]
enum Form {
    Closed(Closed),
    Free(Free),
}

/// A solid that is asked how far one point after another is from its surface.
pub(crate) enum Probe<'a> {
    Closed(&'a Closed),
    Free(Box<free::Probe<'a>>),
}

impl Probe<'_> {
    pub fn distance(&self, p: V) -> f64 {
        match self {
            Probe::Closed(s) => s.distance(p),
            Probe::Free(probe) => probe.distance(p),
        }
    }
}

/// Its numbers are all finite, so it equals itself.
impl Eq for Solid {}

/// How near a whole nm a measure counts as that: far above the rounding of binary64
/// coordinates in mm, far below anything that matters.
const WHOLE: f64 = 1e-3;

impl Solid {
    /// Which way it was proved.
    pub(crate) fn proved_by(&self) -> ProvedBy {
        match &self.0 {
            Form::Closed(_) => ProvedBy::Closed,
            Form::Free(_) => ProvedBy::Cells,
        }
    }

    /// How far it reaches from its origin along the unit vector `n`: exactly, or up to
    /// [`WHOLE`] more where its shape has no closed form.
    pub fn reach(&self, n: V) -> f64 {
        match &self.0 {
            Form::Closed(s) => s.reach(n),
            Form::Free(s) => s.reach(n)[1],
        }
    }

    /// [`Solid::reach`], and the whole nm it stands for when it is one.
    pub(crate) fn reach_whole(&self, n: V) -> (f64, Option<i64>) {
        let [low, high] = match &self.0 {
            Form::Closed(s) => [s.reach(n); 2],
            Form::Free(s) => s.reach(n),
        };
        let whole = high.round();
        let near = [low, high].iter().all(|v| (v - whole).abs() <= WHOLE);
        (high, near.then_some(whole as i64))
    }

    /// The volume of its material in nm³, to about ten digits.
    pub fn volume(&self) -> f64 {
        match &self.0 {
            Form::Closed(s) => s.volume(),
            Form::Free(s) => s.volume(),
        }
    }

    /// Whether face `face`, counted over all shells, has the material behind the side its
    /// surface naturally faces: away from the axis or centre, along a plane's Z, or where
    /// U turned towards V leads by the right hand.
    pub fn faces_out(&self, face: usize) -> bool {
        match &self.0 {
            Form::Closed(s) => s.faces_out(face),
            Form::Free(s) => s.faces_out(face),
        }
    }

    /// How far face `face`, counted over all shells, reaches along the unit vector `n`.
    pub fn face_reach(&self, face: usize, n: V) -> f64 {
        match &self.0 {
            Form::Closed(s) => s.face_reach(face, n),
            Form::Free(s) => s.face_reach(face, n)[1],
        }
    }

    /// A length no smaller than any coordinate of it.
    pub(crate) fn furthest(&self) -> f64 {
        let span = match &self.0 {
            Form::Closed(s) => s.span,
            Form::Free(s) => s.span(),
        };
        span.iter().flatten().map(|v| v.abs()).fold(0.0, f64::max)
    }

    /// How far `p` is from its surface, inside or out.
    pub fn distance(&self, p: V) -> f64 {
        match &self.0 {
            Form::Closed(s) => s.distance(p),
            Form::Free(s) => s.distance(p),
        }
    }

    /// Where a face lies in its surface's second parameter; `None` for a solid proven by
    /// its closed forms, which has no surface that needs it.
    pub fn face_height(&self, face: usize) -> Option<[f64; 2]> {
        match &self.0 {
            Form::Closed(_) => None,
            Form::Free(s) => Some(s.face_height(face)),
        }
    }

    /// Asks how far many points are from its surface.
    pub(crate) fn probe(&self) -> Probe<'_> {
        match &self.0 {
            Form::Closed(s) => Probe::Closed(s),
            Form::Free(s) => Probe::Free(Box::new(free::Probe::new(s))),
        }
    }

    /// Whether `p` is in the material; `None` when it is too near the surface to say.
    pub fn contains(&self, p: V) -> Option<bool> {
        match &self.0 {
            Form::Closed(s) => s.contains(p),
            Form::Free(s) => s.contains(p),
        }
    }
}

/// Directions with nothing in common with the axes a part is drawn along.
const RAYS: [V; 8] = [
    [0.5377, 0.3131, 0.7828],
    [-0.4219, 0.7703, 0.4783],
    [0.6911, -0.5147, 0.5077],
    [-0.3517, -0.6229, 0.6989],
    [0.8311, 0.2273, -0.5081],
    [0.1693, 0.9041, -0.3923],
    [-0.7517, 0.1319, -0.6461],
    [-0.2711, -0.4337, -0.8597],
];
