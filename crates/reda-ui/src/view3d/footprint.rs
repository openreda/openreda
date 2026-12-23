//! The Footprint editor's 3D view: the
//! open Footprint at its origin on the top of a piece of board, with its Pads, mask
//! openings, silkscreen and Bodies drawn as a board's 3D view draws a placed Footprint. Z
//! is then from the board surface, as a Body's numbers are.
//!
//! The board is the blank one the 2D editor previews the Footprint on
//! ([`reda_engine::footprint_board`]), with an outline a margin clear of everything the
//! Footprint draws. The Footprint is placed on it as the one Component, so its Bodies, or
//! its Stand-in Body with none, are those a board would show. What a mesh selects
//! ([`SceneMesh::object`](reda_3d::SceneMesh)) is what the editor selects: a Body's
//! meshes their Body ([`reda_3d::Options::select_bodies`]), a Pad's, graphic's or text's
//! that object, as the editor's 2D Scene tags them. The Stand-in Body selects the
//! Footprint itself, which the editor does not select.
//!
//! The board also reaches past each Model a Model Body places, as placed, so a Model
//! larger than the Footprint's outlines (or not yet seated or centred) stands on it.

use std::sync::Arc;

use reda_engine::command::Fonts;
use reda_engine::model::geom::{Bounds, Millideg, Nm, Point, Vertex};
use reda_engine::model::{Footprint, ModelBody, Side};

use super::models::ModelLoad;

/// How far the board reaches past what the Footprint draws, in nm.
pub const MARGIN: Nm = Nm(1_000_000);

/// The job that makes `footprint`'s 3D input on the worker's thread, with text in
/// `fonts` and the Models its Model Bodies place meshed from `models`
/// ([`super::models::ModelCache::prepare`] with [`super::models::wanted`] of its Bodies).
pub fn footprint_job(
    footprint: Footprint,
    fonts: Fonts,
    options: reda_3d::Options,
    models: ModelLoad,
) -> impl FnOnce() -> Option<reda_3d::Input> + Send + 'static {
    move || {
        let models = models.load(&super::models::wanted(&footprint.bodies));
        footprint_input(&footprint, &fonts, options, models)
    }
}

/// `footprint`'s 3D input, drawing `models`.
pub fn footprint_input(
    footprint: &Footprint,
    fonts: &Fonts,
    options: reda_3d::Options,
    models: reda_3d::Models,
) -> Option<reda_3d::Input> {
    let options = reda_3d::Options {
        select_bodies: true,
        ..options
    };
    let board = reda_engine::footprint_board(footprint, fonts);
    let reach = reach(footprint, &board.scene, &models);
    let flat = Arc::new(board.scene);
    let mut input = reda_3d::Input::new(&board.project, board.document, flat, options)?;
    input.document = footprint.uuid;
    let b = &mut input.board;
    b.outline = Some(rectangle(reach));
    // The Pads are the board's own in the editor's Scene: their copper is the finish.
    b.free_pads = footprint.pads.iter().map(|p| p.uuid).collect();
    b.footprints = vec![reda_3d::Placed {
        instance: footprint.uuid,
        at: Point::new(Nm(0), Nm(0)),
        rotation: Millideg::ZERO,
        side: Side::Top,
        body_box: footprint.body_box(),
        height: footprint.height,
        bodies: footprint.bodies.clone(),
    }];
    Some(input.with_models(models))
}

/// What the board must cover: the Footprint's 2D Scene, its Bodies' outlines, the Models
/// its Model Bodies place as placed, and its origin, `MARGIN` clear.
fn reach(
    footprint: &Footprint,
    scene: &reda_engine::render::Scene,
    models: &reda_3d::Models,
) -> Bounds {
    let origin = Bounds::of_point(Point::new(Nm(0), Nm(0)));
    let drawn = scene.bounds().map(|(lo, hi)| Bounds { min: lo, max: hi });
    let bodies = (footprint.bodies.iter()).filter_map(|b| match b {
        reda_engine::model::Body::Extruded(e) => e.outline.bounds(),
        reda_engine::model::Body::Model(m) => placed_model(m, models.get(&m.model)?),
    });
    let all = drawn
        .into_iter()
        .chain(bodies)
        .chain(footprint.body_box())
        .fold(origin, Bounds::union);
    Bounds {
        min: Point::new(all.min.x - MARGIN, all.min.y - MARGIN),
        max: Point::new(all.max.x + MARGIN, all.max.y + MARGIN),
    }
}

/// The box in the board plane around what `model` draws, placed by `body`; `None` when
/// it draws nothing.
fn placed_model(body: &ModelBody, model: &reda_3d::Model) -> Option<Bounds> {
    let nm = |mm: f64| Nm((mm * 1e6).round() as i64);
    (model.meshes.iter())
        .flat_map(|(_, mesh)| &mesh.positions)
        .map(|p| {
            let [x, y, _] = body.place(p.map(f64::from));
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
