//! What a 3D Scene should show and can't.
//!
//! Nothing is drawn in place of a Model that is missing. The Scene lists it instead
//! ([`Scene::missing`]), for the diagnostics of a Board Image, the editor's Missing Models
//! overlay and the measurements that would need it. What was left out on purpose is not
//! missing: a Not Fitted Component is no part of the Scene, a hidden one is the view's
//! choice, and a Model that is still to be loaded is reported once it is known to fail.

use std::fmt;

use reda_model::Uuid;

use crate::input::{Input, mm};
use crate::pick::Ray;
use crate::placed::{BodyShape, Placed};
use crate::scene::Scene;

/// Why something of a Model can't be drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The Footprint has no Body, though its Component is mounted on the board
    /// ([`Placed::expects_body`]).
    NoBody,
    /// Neither the Project nor a Library holds the Model.
    NotFound,
    /// The Model's file can't be read, and why.
    Unreadable(String),
    /// One of REDA's own Models that is damaged or not whole, and why.
    Refused(String),
    /// An Extruded Body's outline makes no solid, and why.
    NoSolid(String),
    /// How the Part looks isn't known, and why: the Model is there, without the Part's print
    /// and finishes.
    NoPrint(String),
    /// The file is read, but nothing in it can be drawn.
    DrawsNothing,
    /// Some of it is drawn. The first thing that isn't, and how many there are.
    Partly { first: String, count: usize },
}

impl Fault {
    /// Whether part of the geometry is there all the same.
    pub fn is_partial(&self) -> bool {
        matches!(self, Fault::Partly { .. } | Fault::NoPrint(_))
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::NoBody => f.write_str("its Footprint has no Model"),
            Fault::NotFound => f.write_str("its Model is not in the Project or a Library"),
            Fault::Unreadable(why) => write!(f, "it can't be read as STEP ({why})"),
            Fault::Refused(why) => write!(f, "it can't be used: {why}"),
            Fault::NoSolid(why) => write!(f, "an Extruded Body makes no solid: {why}"),
            Fault::NoPrint(why) => write!(f, "its print and finishes are left out: {why}"),
            Fault::DrawsNothing => f.write_str("it draws nothing"),
            Fault::Partly { first, count: 1 } => f.write_str(first),
            Fault::Partly { first, count } => write!(f, "{first}, and {} more", count - 1),
        }
    }
}

/// One Body that a placed Footprint should show and doesn't, or the whole Footprint's when
/// it has none.
#[derive(Clone, Debug, PartialEq)]
pub struct Missing {
    /// The placed Footprint.
    pub instance: Uuid,
    /// The Body; `None` for a Footprint without one.
    pub body: Option<Uuid>,
    /// The Model's file name, for a Model Body.
    pub file: Option<String>,
    pub fault: Fault,
    /// Whether nothing at all is drawn of the Footprint's Bodies.
    pub nothing_drawn: bool,
    /// The corners of the Footprint's body box, flat on the board's surface, for a mark
    /// around it. It says where the Component is, not how large.
    pub outline: Option<[[f64; 3]; 4]>,
}

impl Missing {
    /// What is wrong, in the words every diagnostic uses.
    pub fn message(&self) -> String {
        match (&self.file, &self.fault) {
            (Some(file), fault @ Fault::Partly { .. }) => {
                format!("part of {file} can't be drawn: {fault}")
            }
            (Some(file), fault) => format!("{file} is left out: {fault}"),
            (None, fault @ Fault::NoPrint(_)) => fault.to_string(),
            (None, fault) => format!("it is left out: {fault}"),
        }
    }
}

impl Placed {
    /// The corners of its body box, flat on the board's surface.
    fn outline(&self) -> Option<[[f64; 3]; 4]> {
        self.body_box.map(|b| {
            [
                [b.min.x, b.min.y],
                [b.max.x, b.min.y],
                [b.max.x, b.max.y],
                [b.min.x, b.max.y],
            ]
            .map(|[x, y]| self.frame.apply([mm(x), mm(y), 0.0]))
        })
    }

    /// The row for a Part whose print and finishes can't be had, and `why`.
    pub(crate) fn lost_print(&self, why: &str) -> Missing {
        Missing {
            instance: self.instance,
            body: None,
            file: None,
            fault: Fault::NoPrint(why.to_owned()),
            nothing_drawn: false,
            outline: self.outline(),
        }
    }

    /// What of its Bodies can't be drawn with the Models of `input`, in Body order. A Model
    /// that is not among them is not loaded yet, which is no fault. One this Part shows with
    /// print or bands of its own is judged with them on it.
    pub fn missing(&self, input: &Input) -> Vec<Missing> {
        let outline = self.outline();
        let row = |body, file, fault| Missing {
            instance: self.instance,
            body,
            file,
            fault,
            nothing_drawn: false,
            outline,
        };
        let mut out = Vec::new();
        for body in &self.bodies {
            let (file, fault) = match &body.shape {
                BodyShape::Model { model, file_name } => (
                    Some(file_name.clone()),
                    (input.models.get(model)).and_then(|m| {
                        match input.dressed.bodies.get(&(self.instance, body.body)) {
                            Some(shown) => shown.fault(),
                            None => m.fault.clone(),
                        }
                    }),
                ),
                BodyShape::Extruded(b) => {
                    (None, crate::body::extruded(b).err().map(Fault::NoSolid))
                }
            };
            if let Some(fault) = fault {
                out.push(row(Some(body.body), file, fault));
            }
        }
        if self.bodies.is_empty() && self.expects_body {
            out.push(row(None, None, Fault::NoBody));
        }
        let whole = out.iter().filter(|m| !m.fault.is_partial()).count();
        let nothing_drawn = whole == self.bodies.len().max(1);
        for missing in &mut out {
            missing.nothing_drawn = nothing_drawn;
        }
        out
    }
}

impl Scene {
    /// What is missing of `instance`, a placed Footprint.
    pub fn missing_of(&self, instance: Uuid) -> impl Iterator<Item = &Missing> {
        (self.missing.iter()).filter(move |m| m.instance == instance)
    }

    /// The Footprint nothing is drawn of whose place on the board `ray` goes through: there
    /// is no surface to measure to there, and the board behind it is not what was meant.
    pub fn missing_at(&self, ray: &Ray) -> Option<&Missing> {
        (self.missing.iter())
            .filter(|m| m.nothing_drawn)
            .find(|m| m.outline.is_some_and(|o| ray.crosses(&o)))
    }
}

impl Ray {
    /// Whether it goes through the flat, level rectangle with these corners.
    fn crosses(&self, corners: &[[f64; 3]; 4]) -> bool {
        let down = self.direction[2];
        if down.abs() < 1e-9 {
            return false;
        }
        let t = (corners[0][2] - self.origin[2]) / down;
        let at = [0, 1].map(|i| self.origin[i] + self.direction[i] * t);
        let turns = (0..4).map(|i| {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            (b[0] - a[0]) * (at[1] - a[1]) - (b[1] - a[1]) * (at[0] - a[0])
        });
        let (mut left, mut right) = (false, false);
        for turn in turns {
            left |= turn > 0.0;
            right |= turn < 0.0;
        }
        !(left && right)
    }
}
