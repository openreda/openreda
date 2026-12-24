//! The 3D view's Commands, app-registered view
//! Commands:
//!
//! - `view.3d` and `view.2d` switch a board's canvas between 2D and 3D
//!   (3d-view.md#entering-and-leaving).
//! - `view.3d.show` sets a row of the board's Show set, which every view of the board
//!   shares; it is kept in the engine's view state ([`View3dState`]), so it changes at
//!   once from any front end.
//! - `view.3d.projection`, `view.3d.fit`, `view.3d.look` and `view.3d.turn_over` move a
//!   canvas in 3D.
//! - `view.3d.save_image` saves what a canvas shows in 3D ([`super::save_image`]).
//! - `view.3d.measure` starts Measure on a canvas in 3D, and with `end` (Esc) ends it
//!   (3d-view.md#measuring), or Measure Clearance or a pick under way.
//! - `view.3d.measure_clearance` starts Measure Clearance on a canvas in 3D, which Esc
//!   ends as it ends Measure.
//! - `view.3d.pick` starts placing a Model Body by picking its geometry on the Footprint
//!   editor's canvas, switching it to 3D first (bodies.md#placing-a-model-by-picking).
//!
//! The window owns the canvases, so the mode switch and the camera Commands each queue a
//! [`Request`] that the window carries out.

use reda_engine::command::{Command, CommandError, Context, Kind, Meta, Registry};
use reda_engine::model::{ShowKind, Uuid, opacity_fraction, opacity_percent};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::pick::PickKind;
use super::{Ask, FaceView, Projection, View3dState, ViewMode};
use crate::bars::Request;
use crate::bars::commands::request;
use crate::layout::Layout;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModeParams {
    /// The board or open Footprint whose canvas to switch; the active Document when left
    /// out.
    #[serde(default)]
    document: Option<Uuid>,
}

/// The canvas switched.
#[derive(Serialize, JsonSchema)]
pub struct ModeResult {
    document: Uuid,
    /// `2d` or `3d`.
    mode: &'static str,
}

/// Adds the Commands to `registry`.
pub fn register_all(registry: &mut Registry) {
    registry.add(Enter3d);
    registry.add(Leave3d);
    registry.add(ShowKindCommand);
    registry.add(SetProjection);
    registry.add(Fit);
    registry.add(Look);
    registry.add(TurnOver);
    registry.add(MeasureCommand);
    registry.add(MeasureClearance);
    registry.add(PickCommand);
    super::save_image::register(registry);
}

/// The board `document` names, the active Document when `None`; refused unless it is a
/// PCB Document or an open Footprint, whose editor has the same 3D view
/// (bodies.md#in-the-footprint-editor).
fn board(cx: &mut Context<'_>, document: Option<Uuid>) -> Result<Uuid, CommandError> {
    let document = match document {
        Some(document) => document,
        None => cx
            .view::<Layout>()?
            .active_document()
            .ok_or_else(|| CommandError::unavailable("no Document is active"))?,
    };
    let project = cx
        .project()
        .map_err(|_| CommandError::not_found(format!("no Document {document}")))?;
    let footprint = matches!(
        project.element(document),
        Some(reda_engine::model::LibraryElement::Footprint(_))
    );
    if project.pcb_document(document).is_none() && !footprint {
        return Err(match project.document(document) {
            Some(_) => CommandError::unavailable("only a board or a Footprint has a 3D view"),
            None if project.element(document).is_some() => {
                CommandError::unavailable("only a board or a Footprint has a 3D view")
            }
            None => CommandError::not_found(format!("no Document {document}")),
        });
    }
    Ok(document)
}

/// [`board`], refused unless its canvas is in 3D.
pub(super) fn board_in_3d(
    cx: &mut Context<'_>,
    document: Option<Uuid>,
) -> Result<Uuid, CommandError> {
    let document = board(cx, document)?;
    let state = cx.view::<View3dState>()?;
    if !state.in_3d.contains(&document) {
        return Err(CommandError::unavailable(
            match state.other_in_3d.contains(&document) {
                true => {
                    "the view of the board in use is in 2D, and another view of it is in 3D: \
                     activate that view's tab (`layout.tab.activate`), or press 3"
                }
                false => "the board's canvas is not in 3D: press 3",
            },
        ));
    }
    Ok(document)
}

fn switch(cx: &mut Context<'_>, p: ModeParams, mode: ViewMode) -> Result<ModeResult, CommandError> {
    let document = board(cx, p.document)?;
    request(cx, Request::ViewMode(document, mode))?;
    Ok(ModeResult {
        document,
        mode: match mode {
            ViewMode::TwoD => "2d",
            ViewMode::ThreeD => "3d",
        },
    })
}

struct Enter3d;

impl Command for Enter3d {
    const META: Meta = Meta {
        id: "view.3d",
        title: "3D View",
        description: "Shows a board's or an open Footprint's canvas, the active one by \
                      default, in 3D: it tilts from what 2D showed to a three-quarter view. \
                      Nothing is edited in 3D.",
        category: "view",
        icon: "view_3d",
        kind: Kind::View,
    };
    type Params = ModeParams;
    type Output = ModeResult;

    fn run(&self, cx: &mut Context<'_>, p: ModeParams) -> Result<ModeResult, CommandError> {
        switch(cx, p, ViewMode::ThreeD)
    }
}

struct Leave3d;

impl Command for Leave3d {
    const META: Meta = Meta {
        id: "view.2d",
        title: "2D View",
        description: "Shows a board's or an open Footprint's canvas, the active one by \
                      default, in 2D again: it tilts back to straight down, looking at what 3D \
                      looked at.",
        category: "view",
        icon: "view_2d",
        kind: Kind::View,
    };
    type Params = ModeParams;
    type Output = ModeResult;

    fn run(&self, cx: &mut Context<'_>, p: ModeParams) -> Result<ModeResult, CommandError> {
        switch(cx, p, ViewMode::TwoD)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowParams {
    /// The board; the active Document when left out.
    #[serde(default)]
    document: Option<Uuid>,
    kind: ShowKind,
    /// Switches the kind on or off.
    #[serde(default)]
    on: Option<bool>,
    /// In whole percent, from 0 (clear) to 100, as `document.render` and an Output Job
    /// take it; `solder_mask`, `height_areas` and `missing_models` have a switch only.
    #[serde(default)]
    #[schemars(range(min = 0, max = 100))]
    opacity: Option<u8>,
}

/// The row as it now is.
#[derive(Serialize, JsonSchema)]
pub struct ShowResult {
    document: Uuid,
    kind: ShowKind,
    on: bool,
    /// In whole percent; left out for a kind with a switch only.
    #[serde(skip_serializing_if = "Option::is_none")]
    opacity: Option<u8>,
}

struct ShowKindCommand;

impl Command for ShowKindCommand {
    const META: Meta = Meta {
        id: "view.3d.show",
        title: "Show in 3D",
        description: "Sets a row of a board's 3D Show set: switches Bodies, Silkscreen, \
                      Copper, Board, Solder mask, Height Areas or Missing Models on or \
                      off, and sets the first four's opacity. Height Areas (Keepouts with a `max_height`, \
                      drawn as see-through prisms) are off until switched on, as are Missing Models: a mark around each \
                      Component whose Model is missing, which no image or export has. With the \
                      board faded, inner copper shows through it. Every view of the board \
                      shares the Show set.",
        category: "view",
        icon: "view_3d",
        kind: Kind::View,
    };
    type Params = ShowParams;
    type Output = ShowResult;

    fn run(&self, cx: &mut Context<'_>, p: ShowParams) -> Result<ShowResult, CommandError> {
        let document = board(cx, p.document)?;
        if p.on.is_none() && p.opacity.is_none() {
            return Err(CommandError::invalid_params(
                "",
                "give `on`, `opacity` or both",
            ));
        }
        let kind = p.kind;
        let state = cx.view::<View3dState>()?;
        let show = state.show.entry(document).or_default();
        // The params' schema refuses an opacity past 100.
        let fraction = p.opacity.map(opacity_fraction);
        show.set(kind, p.on, fraction).map_err(|message| {
            let pointer = if p.opacity.is_some() { "/opacity" } else { "" };
            CommandError::invalid_params(pointer, message)
        })?;
        let row = show.row(kind);
        Ok(ShowResult {
            document,
            kind: p.kind,
            on: row.on,
            opacity: kind.fades().then(|| opacity_percent(row.opacity)),
        })
    }
}

/// How the view projects: `orthographic` or `perspective`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionParam {
    Orthographic,
    Perspective,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectionParams {
    /// The board; the active Document when left out.
    #[serde(default)]
    document: Option<Uuid>,
    projection: ProjectionParam,
}

#[derive(Serialize, JsonSchema)]
pub struct ProjectionResult {
    document: Uuid,
    projection: ProjectionParam,
}

struct SetProjection;

impl Command for SetProjection {
    const META: Meta = Meta {
        id: "view.3d.projection",
        title: "3D Projection",
        description: "Draws a board's canvas in 3D orthographic or in perspective, for this \
                      view only.",
        category: "view",
        icon: "view_3d",
        kind: Kind::View,
    };
    type Params = ProjectionParams;
    type Output = ProjectionResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ProjectionParams,
    ) -> Result<ProjectionResult, CommandError> {
        let document = board_in_3d(cx, p.document)?;
        let projection = match p.projection {
            ProjectionParam::Orthographic => Projection::Orthographic,
            ProjectionParam::Perspective => Projection::Perspective,
        };
        request(cx, Request::View3d(document, Ask::Projection(projection)))?;
        Ok(ProjectionResult {
            document,
            projection: p.projection,
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FitParams {
    /// The board; the active Document when left out.
    #[serde(default)]
    document: Option<Uuid>,
}

#[derive(Serialize, JsonSchema)]
pub struct BoardResult {
    document: Uuid,
}

struct Fit;

impl Command for Fit {
    const META: Meta = Meta {
        id: "view.3d.fit",
        title: "Fit in 3D",
        description: "Fits the whole board, Bodies included, in its canvas in 3D, turned as \
                      it is.",
        category: "view",
        icon: "zoom_fit",
        kind: Kind::View,
    };
    type Params = FitParams;
    type Output = BoardResult;

    fn run(&self, cx: &mut Context<'_>, p: FitParams) -> Result<BoardResult, CommandError> {
        let document = board_in_3d(cx, p.document)?;
        request(cx, Request::View3d(document, Ask::Fit))?;
        Ok(BoardResult { document })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LookParams {
    /// The board; the active Document when left out.
    #[serde(default)]
    document: Option<Uuid>,
    face: FaceView,
}

#[derive(Serialize, JsonSchema)]
pub struct LookResult {
    document: Uuid,
    face: FaceView,
}

struct Look;

impl Command for Look {
    const META: Meta = Meta {
        id: "view.3d.look",
        title: "Look at a Face",
        description: "Turns a board's canvas in 3D to a face view: top, bottom, front, back, \
                      left, right or three_quarter. Bottom is the board turned over left to \
                      right, so text on the bottom reads correctly.",
        category: "view",
        icon: "view_3d",
        kind: Kind::View,
    };
    type Params = LookParams;
    type Output = LookResult;

    fn run(&self, cx: &mut Context<'_>, p: LookParams) -> Result<LookResult, CommandError> {
        let document = board_in_3d(cx, p.document)?;
        request(cx, Request::View3d(document, Ask::Look(p.face)))?;
        Ok(LookResult {
            document,
            face: p.face,
        })
    }
}

struct TurnOver;

impl Command for TurnOver {
    const META: Meta = Meta {
        id: "view.3d.turn_over",
        title: "Turn the Board Over",
        description: "Turns a board's canvas in 3D over left to right, about the centre of \
                      the view, as `*` swaps top and bottom in 2D: the top view becomes \
                      the bottom view, and a view from above the same view from as far \
                      below, from the far side.",
        category: "view",
        icon: "view_3d",
        kind: Kind::View,
    };
    type Params = FitParams;
    type Output = BoardResult;

    fn run(&self, cx: &mut Context<'_>, p: FitParams) -> Result<BoardResult, CommandError> {
        let document = board_in_3d(cx, p.document)?;
        request(cx, Request::View3d(document, Ask::TurnOver))?;
        Ok(BoardResult { document })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MeasureParams {
    /// The board; the active Document when left out.
    #[serde(default)]
    document: Option<Uuid>,
    /// Ends measuring (Measure or Measure Clearance), or the pick under way, instead
    /// (Esc); refused when neither is.
    #[serde(default)]
    end: bool,
}

#[derive(Serialize, JsonSchema)]
pub struct MeasureResult {
    document: Uuid,
    /// Whether the canvas is measuring now.
    measuring: bool,
}

struct MeasureCommand;

impl Command for MeasureCommand {
    const META: Meta = Meta {
        id: "view.3d.measure",
        title: "Measure in 3D",
        description: "Measures between two points on a board's canvas in 3D: each click \
                      snaps to a Hotspot of what is under the pointer (a vertex, an edge \
                      midpoint, a circle or arc centre, a planar face centre), and the span \
                      shows its length with how far apart its ends are in X, Y and height. \
                      While measuring, the readout by the pointer gives the snapped point's \
                      height above the nearest board surface. Clicks go on measuring until \
                      `end` (Esc), which also ends Measure Clearance \
                      (view.3d.measure_clearance) or a pick (view.3d.pick) under way, \
                      running nothing.",
        category: "view",
        icon: "measure",
        kind: Kind::View,
    };
    type Params = MeasureParams;
    type Output = MeasureResult;

    fn run(&self, cx: &mut Context<'_>, p: MeasureParams) -> Result<MeasureResult, CommandError> {
        let document = board_in_3d(cx, p.document)?;
        let state = cx.view::<View3dState>()?;
        if p.end {
            let measured = state.measuring.remove(&document);
            if !state.picking.remove(&document) && !measured {
                return Err(CommandError::unavailable(
                    "nothing is being measured or picked",
                ));
            }
        } else {
            state.picking.remove(&document);
            state.measuring.insert(document);
        }
        let ask = if p.end { Ask::End } else { Ask::Measure };
        request(cx, Request::View3d(document, ask))?;
        Ok(MeasureResult {
            document,
            measuring: !p.end,
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClearanceParams {
    /// The board; the active Document when left out.
    #[serde(default)]
    document: Option<Uuid>,
}

struct MeasureClearance;

impl Command for MeasureClearance {
    const META: Meta = Meta {
        id: "view.3d.measure_clearance",
        title: "Measure Clearance",
        description: "Measures the clearance between two objects on a board's canvas in 3D: \
                      each click picks a Body or the board, through the copper, mask \
                      and silkscreen over it, and the shortest \
                      distance between the two objects shows as a span with its \
                      length and its X, Y and Z parts (0 where they touch or pass through \
                      each other). It comes from the exact shapes, each as large as its \
                      drawing allows. From an imported Model, of which there is only a \
                      mesh, it is called an estimate. An unproven shape has no distance, \
                      and the view says so. A Component whose Model is missing has no clearance: \
                      it can't be picked, and the view says so. Clicks go on measuring pairs until view.3d.measure with \
                      `end` (Esc).",
        category: "view",
        icon: "measure",
        kind: Kind::View,
    };
    type Params = ClearanceParams;
    type Output = MeasureResult;

    fn run(&self, cx: &mut Context<'_>, p: ClearanceParams) -> Result<MeasureResult, CommandError> {
        let document = board_in_3d(cx, p.document)?;
        let state = cx.view::<View3dState>()?;
        // Esc ends it as it ends Measure, so it counts as measuring.
        state.picking.remove(&document);
        state.measuring.insert(document);
        request(cx, Request::View3d(document, Ask::MeasureClearance))?;
        Ok(MeasureResult {
            document,
            measuring: true,
        })
    }
}

/// A pick that places a Model Body.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PickParam {
    /// Stand the Model on a picked planar face or circular edge.
    FaceOnBoard,
    /// Move a picked Hotspot of the Model onto a picked target of the Footprint.
    PointToPoint,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PickParams {
    /// The open Footprint; the active Document when left out.
    #[serde(default)]
    document: Option<Uuid>,
    /// One of its Model Bodies.
    body: Uuid,
    pick: PickParam,
}

#[derive(Serialize, JsonSchema)]
pub struct PickResult {
    document: Uuid,
    body: Uuid,
    pick: PickParam,
}

struct PickCommand;

impl Command for PickCommand {
    const META: Meta = Meta {
        id: "view.3d.pick",
        title: "Pick to Place a Model",
        description: "Starts placing one of an open Footprint's Model Bodies by picking its \
                      geometry in the Footprint editor's 3D view, switching its canvas to 3D \
                      if it is in 2D. `face_on_board`: the pointer snaps to a planar face or \
                      a circular edge of the Model, and a click runs \
                      library.footprint.body.face_on_board. `point_to_point`: a click takes \
                      a Hotspot of the Model, then one on a target of the Footprint (a Pad \
                      centre, the origin, a Hotspot of its graphics) runs \
                      library.footprint.body.move_point_to. Esc (view.3d.measure with \
                      `end`) ends a pick with no edit. A PCB's 3D view has no picks, and \
                      Extruded Bodies none either.",
        category: "view",
        icon: "view_3d",
        kind: Kind::View,
    };
    type Params = PickParams;
    type Output = PickResult;

    fn run(&self, cx: &mut Context<'_>, p: PickParams) -> Result<PickResult, CommandError> {
        use reda_engine::model::{Body, LibraryElement};
        let document = board(cx, p.document)?;
        let body = match cx.project()?.element(document) {
            Some(LibraryElement::Footprint(footprint)) => footprint.body(p.body).cloned(),
            _ => {
                return Err(CommandError::unavailable(
                    "a PCB's 3D view has no picks: a Model Body is placed in its \
                     Footprint's editor",
                ));
            }
        };
        match body {
            Some(Body::Model(_)) => {}
            Some(Body::Extruded(_)) => {
                return Err(CommandError::rejected(
                    "an Extruded Body has no picks: it is placed by its own outline, \
                     bottom and top",
                ));
            }
            None => {
                return Err(CommandError::not_found(format!(
                    "no Body has UUID {}",
                    p.body
                )));
            }
        }
        let kind = match p.pick {
            PickParam::FaceOnBoard => PickKind::FaceOnBoard,
            PickParam::PointToPoint => PickKind::PointToPoint,
        };
        let state = cx.view::<View3dState>()?;
        state.measuring.remove(&document);
        state.picking.insert(document);
        let in_3d = state.in_3d.contains(&document);
        if !in_3d {
            request(cx, Request::ViewMode(document, ViewMode::ThreeD))?;
        }
        request(cx, Request::View3d(document, Ask::Pick(p.body, kind)))?;
        Ok(PickResult {
            document,
            body: p.body,
            pick: p.pick,
        })
    }
}
