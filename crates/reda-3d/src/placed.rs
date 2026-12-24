//! Where a Footprint's Bodies sit, how they are finished and what they select.
//!
//! [`Placed::of_instance`] and [`Placed::resolve`] are the one place this is worked out.
//! The Footprint editor's preview, the PCB's 3D view, Board Images and the STEP export all
//! read the [`PlacedBody`] they make, so none of them turns, finishes or tags a Body its
//! own way. A placement composes, from the inside out, the Body's own offset and
//! rotation, the Footprint's placement and the bottom-side turn.

use reda_model::geom::{Bounds, Millideg, Nm, Point};
use reda_model::{
    Appearance, Body, ExtrudedBody, Footprint, FootprintInstance, Material, ModelUse, PcbDocument,
    Side, Uuid,
};
use reda_render::{Rgba, SurfaceMaterial};
use reda_step::Transform;

use crate::colour::material_surface;
use crate::input::mm;
use crate::model::Model;

/// Where a Footprint is placed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placing {
    /// The placed Footprint, or in the Footprint editor the Footprint itself.
    pub instance: Uuid,
    pub at: Point,
    pub rotation: Millideg,
    pub side: Side,
    /// Whether the Component is fitted.
    pub fitted: bool,
    /// Whether an assembler places it (In CPL), so that it has some body: a fiducial, a
    /// mounting hole or a test point is bare board.
    pub mounted: bool,
    /// What its Component chose for its Bodies.
    pub appearance: Appearance,
}

/// A placed Footprint with its Bodies resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub instance: Uuid,
    pub side: Side,
    pub fitted: bool,
    /// Takes the Footprint's own frame (z up from the board surface on its side) to the
    /// board's.
    pub frame: Transform,
    /// The Footprint's [body box](reda_model::Footprint::body_box), in its own frame.
    pub body_box: Option<Bounds>,
    /// The Footprint's stored `height`.
    pub height: Option<Nm>,
    /// The Footprint's Bodies in order.
    pub bodies: Vec<PlacedBody>,
    /// Whether it should have a Body: its Component is mounted, or its Footprint has a
    /// `height`. Without one its Model is missing ([`Placed::missing`]).
    pub expects_body: bool,
}

/// One Body of a placed Footprint: its shape, where that goes and how it is finished.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedBody {
    /// The Body's own UUID.
    pub body: Uuid,
    /// The object a click on it selects.
    pub selects: Uuid,
    pub shape: BodyShape,
    /// Takes the shape's own coordinates to the Footprint's frame.
    pub local: Transform,
    /// Takes the shape's own coordinates to the board's: the Footprint's
    /// [`frame`](Placed::frame) after [`local`](PlacedBody::local).
    pub transform: Transform,
    /// The Material the whole Body is made of. `None` for a Model Body that keeps its
    /// Model's own colours.
    pub material: Option<Material>,
}

/// What a Body is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BodyShape {
    /// An embedded Model, in the state and finish the Body shows.
    Model { model: ModelUse, file_name: String },
    /// An Extruded Body, in the coordinates of its native construction
    /// ([`extrusion`](crate::extrusion)).
    Extruded(ExtrudedBody),
}

impl Placed {
    /// `footprint` placed as `placing` says on a board `thickness` mm thick. Without a
    /// Footprint it has no Bodies and no body box.
    pub fn resolve(placing: &Placing, footprint: Option<&Footprint>, thickness: f64) -> Placed {
        let frame = frame(placing.at, placing.rotation, placing.side, thickness);
        let bodies = footprint.map_or(&[][..], |f| &f.bodies);
        Placed {
            instance: placing.instance,
            side: placing.side,
            fitted: placing.fitted,
            frame,
            body_box: footprint.and_then(Footprint::body_box),
            height: footprint.and_then(|f| f.height),
            bodies: (bodies.iter())
                .map(|b| PlacedBody::resolve(b, placing, &frame))
                .collect(),
            expects_body: placing.mounted
                || footprint.is_some_and(|f| f.height.is_some_and(|h| h > Nm::ZERO)),
        }
    }

    /// `instance` as it is placed on `pcb`, a click on a Body selecting the Component.
    pub fn of_instance(pcb: &PcbDocument, instance: &FootprintInstance) -> Placed {
        let placing = Placing {
            instance: instance.uuid,
            at: instance.at,
            rotation: instance.rotation,
            side: instance.side,
            fitted: !instance.not_fitted,
            mounted: instance.in_cpl,
            appearance: instance.appearance.clone(),
        };
        let footprint = pcb.footprint_copy(instance.footprint).map(|c| &c.footprint);
        Placed::resolve(&placing, footprint, mm(pcb.stackup().thickness))
    }

    /// The same placement with a click on a Body selecting the Body itself, as the
    /// Footprint editor does ([`Options::select_bodies`](crate::Options::select_bodies)).
    pub fn selecting_bodies(mut self) -> Placed {
        for body in &mut self.bodies {
            body.selects = body.body;
        }
        self
    }
}

impl PlacedBody {
    fn resolve(body: &Body, placing: &Placing, frame: &Transform) -> PlacedBody {
        let (shape, local, transform, material) = match body {
            Body::Model(b) => {
                let local = Transform {
                    rotation: b.rotation_matrix(),
                    translation: b.translation(),
                };
                let shape = BodyShape::Model {
                    model: placing.appearance.uses(b),
                    file_name: b.file_name.clone(),
                };
                (shape, local, frame.compose(&local), b.material)
            }
            Body::Extruded(b) => {
                let local = Transform {
                    translation: reda_package::extrusion::offset(b).map(|v| mm(Nm(v))),
                    ..Transform::IDENTITY
                };
                let shape = BodyShape::Extruded(b.clone());
                (shape, local, frame.compose(&local), Some(b.material))
            }
        };
        PlacedBody {
            body: body.uuid(),
            selects: placing.instance,
            shape,
            local,
            transform,
            material,
        }
    }

    /// The colour of a part of it whose shape names `own`: its Material overrides every
    /// colour of a Model.
    pub fn colour(&self, own: Option<Rgba>) -> Rgba {
        Model::colour(own, self.material)
    }

    /// How that part takes the light: the finish its Material names, else a matte one, as a
    /// Model's own colour says nothing of its finish.
    pub fn surface(&self, own: Option<Rgba>) -> SurfaceMaterial {
        match self.material {
            Some(material) => material_surface(material),
            None => SurfaceMaterial::matte(self.colour(own)),
        }
    }

    /// The Model it places, for a Model Body.
    pub fn model(&self) -> Option<&ModelUse> {
        match &self.shape {
            BodyShape::Model { model, .. } => Some(model),
            BodyShape::Extruded(_) => None,
        }
    }
}

/// Takes a Footprint's own frame (x and y as in the Footprint editor, z up from the board
/// surface on its side) to the board's. A bottom-side Footprint is turned over about its
/// y axis, which mirrors its x as a flipped Footprint does in 2D and points its z down,
/// so its Bodies are rotated, never mirrored.
fn frame(at: Point, rotation: Millideg, side: Side, thickness: f64) -> Transform {
    let (s, c) = sin_cos(rotation.normalized().0);
    let (rotation, z) = match side {
        Side::Top => ([[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]], thickness),
        Side::Bottom => ([[-c, -s, 0.0], [-s, c, 0.0], [0.0, 0.0, -1.0]], 0.0),
    };
    Transform {
        rotation,
        translation: [mm(at.x), mm(at.y), z],
    }
}

/// Sine and cosine of an angle in millidegrees, exact for quarter turns.
fn sin_cos(millideg: i64) -> (f64, f64) {
    match millideg {
        0 => (0.0, 1.0),
        90_000 => (1.0, 0.0),
        180_000 => (0.0, -1.0),
        270_000 => (-1.0, 0.0),
        a => (a as f64 / 1000.0).to_radians().sin_cos(),
    }
}
