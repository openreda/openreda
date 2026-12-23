//! `library.footprint.body.face_on_board` and `.move_point_to`: the Commands the two picks
//! that place a Model Body end in.
//! The Footprint editor's 3D view picks the geometry; an MCP client that knows the
//! coordinates calls them directly. Nothing about a pick is stored: each is one edit, one
//! undo step, and returns the resulting [`Placement`].

use reda_3d::vec3::{cross, dot, mul, sub, unit};
use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry, Unavailable,
};
use reda_library::edit::PointParam;
use reda_model::geom::Nm;
use reda_model::{ModelBody, Uuid};
use schemars::JsonSchema;
use serde::Deserialize;

use super::models::{Placement, model_body, nm, place, placed_extent};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(FaceOnBoard);
    registry.add(MovePointTo);
}

const fn meta(id: &'static str, title: &'static str, description: &'static str) -> Meta {
    Meta {
        id,
        title,
        description,
        category: "library",
        icon: "footprint_edit",
        kind: Kind::Edit,
    }
}

/// A point in a Model's own coordinates: each coordinate an integer in nanometres or a
/// length string.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelPoint {
    pub x: Length,
    pub y: Length,
    pub z: Length,
}

impl ModelPoint {
    /// In mm.
    fn mm(self) -> [f64; 3] {
        [self.x, self.y, self.z].map(|l| l.nm().0 as f64 / 1e6)
    }
}

/// A direction in a Model's own coordinates; its length does not matter.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Direction {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FaceOnBoardParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// One of its Model Bodies.
    pub body: Uuid,
    /// A point on the picked face (or the circular edge's plane), in Model coordinates.
    pub point: ModelPoint,
    /// The face's outward normal in Model coordinates; for a circular edge, the normal of
    /// its plane on the side away from the Model's centre.
    pub normal: Direction,
    /// How far above the board surface the face goes; 0 when left out.
    #[serde(default)]
    pub standoff: Option<Length>,
}

pub struct FaceOnBoard;

impl Command for FaceOnBoard {
    const META: Meta = meta(
        "library.footprint.body.face_on_board",
        "Face on Board",
        "Places one of an open Footprint's Model Bodies by a picked face: turns the Model, \
         from how it is placed now, by the smallest rotation that points `normal` (the \
         face's outward normal in Model coordinates) straight down, then sets Z so the face \
         through `point` sits at `standoff` above the board surface (0 when left out). The \
         centre of the box around the placed Model keeps its X and Y. For a circular edge, \
         give its plane's normal on the side away from the Model's centre. Returns the \
         resulting placement.",
    );
    type Params = FaceOnBoardParams;
    type Output = Placement;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: FaceOnBoardParams) -> Result<Placement, CommandError> {
        let normal = unit([p.normal.x, p.normal.y, p.normal.z])
            .ok_or_else(|| CommandError::invalid_params("/normal", "the normal has no length"))?;
        let body = model_body(cx, p.footprint, p.body, "placed")?;
        let turn = smallest_turn(mul(&body.rotation_matrix(), normal), [0.0, 0.0, -1.0]);
        let mut turned = body.clone();
        turned.rotation = ModelBody::rotation_of(&matmul(&turn, &body.rotation_matrix()));
        let (lo, hi) = placed_extent(cx, &body, "placed")?;
        let (lo2, hi2) = placed_extent(cx, &turned, "placed")?;
        let shift = |k: usize| (lo[k] + hi[k] - lo2[k] - hi2[k]) / 2.0;
        let (x, y) = (body.offset.x + nm(shift(0)), body.offset.y + nm(shift(1)));
        let standoff = p.standoff.map_or(Nm::ZERO, Length::nm);
        let face = turned.place(p.point.mm())[2];
        let z = body.offset.z + standoff - nm(face);
        let rotation = turned.rotation;
        place(cx, p.footprint, p.body, |b| {
            b.rotation = rotation;
            b.offset.x = x;
            b.offset.y = y;
            b.offset.z = z;
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MovePointToParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// One of its Model Bodies.
    pub body: Uuid,
    /// The picked Hotspot on the Model, in Model coordinates.
    pub from: ModelPoint,
    /// Where it goes: an X/Y point in the Footprint's frame, such as a Pad centre.
    pub to: PointParam,
}

pub struct MovePointTo;

impl Command for MovePointTo {
    const META: Meta = meta(
        "library.footprint.body.move_point_to",
        "Point to Point",
        "Moves one of an open Footprint's Model Bodies in X and Y so the Model point `from` \
         (in Model coordinates), as placed, lands on the Footprint point `to`: picking a \
         lead and then its Pad gives a pin-to-pad placement. Z and the rotation are kept, \
         so the Model never leaves the board. Returns the resulting placement.",
    );
    type Params = MovePointToParams;
    type Output = Placement;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: MovePointToParams) -> Result<Placement, CommandError> {
        let body = model_body(cx, p.footprint, p.body, "placed")?;
        let at = body.place(p.from.mm());
        let to = p.to.point();
        let x = body.offset.x + to.x - nm(at[0]);
        let y = body.offset.y + to.y - nm(at[1]);
        place(cx, p.footprint, p.body, |b| {
            b.offset.x = x;
            b.offset.y = y;
        })
    }
}

/// The smallest rotation taking unit direction `from` to unit direction `to`: about their
/// common perpendicular. Opposite directions turn half a turn about the Footprint's x
/// axis, or its y axis if they lie along x.
fn smallest_turn(from: [f64; 3], to: [f64; 3]) -> [[f64; 3]; 3] {
    let cos = dot(from, to).clamp(-1.0, 1.0);
    let axis = cross(from, to);
    let sin = dot(axis, axis).sqrt();
    let axis = if sin > 1e-12 {
        axis.map(|v| v / sin)
    } else if cos > 0.0 {
        return IDENTITY;
    } else {
        let side = if from[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        // Perpendicular to `from`: `side` less its part along `from`.
        unit(sub(side, from.map(|v| v * dot(side, from)))).unwrap_or(side)
    };
    // Rodrigues: I + sin K + (1 − cos) K².
    let [x, y, z] = axis;
    let k = [[0.0, -z, y], [z, 0.0, -x], [-y, x, 0.0]];
    let k2 = matmul(&k, &k);
    std::array::from_fn(|i| {
        std::array::from_fn(|j| IDENTITY[i][j] + sin * k[i][j] + (1.0 - cos) * k2[i][j])
    })
}

const IDENTITY: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn matmul(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}
