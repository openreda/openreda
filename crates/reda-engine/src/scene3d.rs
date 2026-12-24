//! What a 3D Scene is built from, gathered from one snapshot of the design.
//!
//! Every 3D view and every headless picture makes its [`Input`] here: [`board_input`] for a
//! PCB Document (the 3D view and Board Images), [`footprint_input`] for an open Footprint.
//! Both place, finish and tag the Bodies with [`reda_3d::Placed`], as the STEP export does.
//!
//! # The Footprint preview
//!
//! The Footprint editor's 3D view: the
//! open Footprint at its origin on the top of a piece of board, with its Pads, mask
//! openings, silkscreen and Bodies drawn as a board's 3D view draws a placed Footprint. Z
//! is then from the board surface, as a Body's numbers are.
//!
//! The board is the blank one the 2D editor previews the Footprint on
//! ([`footprint_board`](crate::footprint_board)), with an outline a margin clear of everything the
//! Footprint draws. The Footprint is placed on it as the one Component, so its Bodies
//! are those a board would show. What a mesh selects
//! ([`SceneMesh::object`](reda_3d::SceneMesh)) is what the editor selects: a Body's
//! meshes their Body ([`Options::select_bodies`]), a Pad's, graphic's or text's
//! that object, as the editor's 2D Scene tags them.
//!
//! The board also reaches past each Model a Model Body places, as placed, so a Model
//! larger than the Footprint's outlines (or not yet seated or centred) stands on it.

use std::sync::Arc;

use reda_3d::{BodyShape, Input, Models, Options, Placed, PlacedBody, Placing};
use reda_command::{CommandError, Fonts};
use reda_model::geom::{Bounds, Millideg, Nm, Point, Vertex};
use reda_model::{Appearance, Footprint, Project, Side, Uuid};

/// How far the board reaches past what the Footprint draws, in nm.
pub const MARGIN: Nm = Nm(1_000_000);

/// The 3D input of PCB Document `document`: its plain 2D Scene (text in `fonts`, the
/// fabricated mask openings) and what the 3D Scene reads of the Document, its Footprints
/// placed. The caller loads [`Input::wanted_models`] and hands them in.
pub fn board_input(
    project: &Project,
    document: Uuid,
    fonts: &Fonts,
    options: Options,
) -> Result<Input, CommandError> {
    let flat = crate::board_scene(project, document, fonts, &reda_3d::flat_style())?;
    Input::new(project, document, Arc::new(flat), options)
        .ok_or_else(|| CommandError::not_found(format!("no PCB Document {document}")))
}

/// `footprint`'s 3D input, drawing `models`.
pub fn footprint_input(
    footprint: &Footprint,
    fonts: &Fonts,
    options: Options,
    models: Models,
) -> Option<Input> {
    footprint_input_as(footprint, &Appearance::default(), fonts, options, models)
}

/// [`footprint_input`] with its Models in the configurations and finishes `appearance` chooses.
pub fn footprint_input_as(
    footprint: &Footprint,
    appearance: &Appearance,
    fonts: &Fonts,
    options: Options,
    models: Models,
) -> Option<Input> {
    let options = Options {
        select_bodies: true,
        ..options
    };
    let board = crate::footprint_board(footprint, fonts);
    let flat = Arc::new(board.scene);
    let mut input = Input::new(&board.project, board.document, flat.clone(), options)?;
    input.document = footprint.uuid;
    let b = &mut input.board;
    let placing = Placing {
        instance: footprint.uuid,
        at: Point::new(Nm(0), Nm(0)),
        rotation: Millideg::ZERO,
        side: Side::Top,
        fitted: true,
        // Nothing says yet what Component it is for: its `height` tells whether it has a body.
        mounted: false,
        appearance: appearance.clone(),
    };
    let placed = Placed::resolve(&placing, Some(footprint), b.thickness).selecting_bodies();
    b.outline = Some(rectangle(reach(&placed, &flat, &models)));
    // The Pads are the board's own in the editor's Scene: their copper is the finish.
    b.free_pads = footprint.pads.iter().map(|p| p.uuid).collect();
    b.footprints = vec![placed];
    Some(input.with_models(models))
}

/// What the board must cover: the Footprint's 2D Scene, its Bodies' outlines, the Models
/// its Model Bodies place as placed, and its origin, `MARGIN` clear.
fn reach(placed: &Placed, scene: &reda_render::Scene, models: &Models) -> Bounds {
    let origin = Bounds::of_point(Point::new(Nm(0), Nm(0)));
    let drawn = scene.bounds().map(|(lo, hi)| Bounds { min: lo, max: hi });
    let bodies = (placed.bodies.iter()).filter_map(|b| match &b.shape {
        BodyShape::Extruded(b) => b.outline.bounds(),
        BodyShape::Model { model, .. } => placed_model(b, models.get(model)?),
    });
    let all = drawn
        .into_iter()
        .chain(bodies)
        .chain(placed.body_box)
        .fold(origin, Bounds::union);
    Bounds {
        min: Point::new(all.min.x - MARGIN, all.min.y - MARGIN),
        max: Point::new(all.max.x + MARGIN, all.max.y + MARGIN),
    }
}

/// The box in the board plane around what `model` draws, placed by `body` in the
/// Footprint's frame; `None` when it draws nothing.
fn placed_model(body: &PlacedBody, model: &reda_3d::Model) -> Option<Bounds> {
    let nm = |mm: f64| Nm((mm * 1e6).round() as i64);
    (model.points())
        .map(|p| {
            let [x, y, _] = body.local.apply(p);
            Bounds::of_point(Point::new(nm(x), nm(y)))
        })
        .reduce(Bounds::union)
}

fn rectangle(b: Bounds) -> Vec<Vertex> {
    [
        Point::new(b.min.x, b.min.y),
        Point::new(b.max.x, b.min.y),
        Point::new(b.max.x, b.max.y),
        Point::new(b.min.x, b.max.y),
    ]
    .into_iter()
    .map(Vertex::at)
    .collect()
}
