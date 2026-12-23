//! Measure Clearance in the 3D view:
//! `view.3d.measure_clearance` (the 3D view menu's Measure Clearance entry) picks two
//! objects, each a Body (Stand-in Bodies included) or the board, and shows the shortest
//! distance between their meshes ([`reda_3d::Scene::clearance`]), drawn as a span with
//! its length and its X, Y and Z parts. A click takes the object under the pointer,
//! through the copper, mask and silkscreen over the board ([`reda_3d::Scene::solid_at`]);
//! the next first click replaces the span shown, until Esc (`view.3d.measure {end}`,
//! which ends Measure too).
//!
//! The state is the canvas's own ([`View3d::clearance`](super::View3d::clearance)), so
//! it ends when the canvas leaves 3D; nothing about it is stored.

use egui::{Align2, Id, Pos2, Rect, Ui, vec2};
use reda_3d::{Scene, Solid, Source, Span};
use reda_engine::Engine;
use reda_engine::model::Uuid;
use reda_engine::preferences::Units;

use super::Orbit;
use super::measure::show_span;
use super::pick::floating;
use crate::tr;

/// Measure Clearance under way on a canvas in 3D.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clearance {
    /// The first object picked, while the second is to come.
    pub first: Option<Solid>,
    /// The last two objects measured and the shortest span from the first to the
    /// second, shown until the next first pick.
    pub span: Option<(Solid, Solid, Span)>,
}

impl Clearance {
    /// A click on `solid` in `scene`: the first of a new pair, or the second of the one
    /// being taken, which measures the pair. A second click on the first object waits
    /// on for another.
    pub fn click(&mut self, scene: &Scene, solid: Solid) {
        match self.first {
            None => {
                self.first = Some(solid);
                self.span = None;
            }
            Some(first) if first == solid => {}
            Some(first) => {
                self.first = None;
                self.span = scene.clearance(first, solid).map(|s| (first, solid, s));
            }
        }
    }
}

/// What `solid` on board or Footprint `document` is called: the board, or a Body or
/// Stand-in Body of the Component its placed Footprint is.
pub(crate) fn name(engine: &Engine, document: Uuid, solid: Solid) -> String {
    let designator = (engine.project())
        .and_then(|p| p.pcb_document(document))
        .zip(solid.object)
        .and_then(|(pcb, object)| pcb.footprint(object))
        .map(|f| f.designator.clone())
        .filter(|d| !d.is_empty());
    match (solid.source, designator) {
        (Source::Board, _) => tr!("view3d-clearance-board"),
        (Source::StandIn, Some(d)) => tr!("view3d-clearance-stand-in-of", designator = d),
        (Source::StandIn, None) => tr!("view3d-clearance-stand-in"),
        (_, Some(d)) => tr!("view3d-clearance-body-of", designator = d),
        (_, None) => tr!("view3d-clearance-body"),
    }
}

/// Draws Measure Clearance over canvas `rect` (id `id`) seen through `orbit`: what to
/// pick, with the first object's name once picked (`first`), the span measured, and the
/// name of the object under the pointer by it (`hover`), which the span is to go from or
/// to.
pub(crate) fn show(
    ui: &Ui,
    id: Id,
    rect: Rect,
    orbit: &Orbit,
    clearance: &Clearance,
    (first, hover): (Option<String>, Option<(Pos2, String)>),
    units: Units,
) {
    if let Some((_, _, span)) = &clearance.span {
        show_span(ui, id, rect, orbit, span, units);
    }
    let second = first.is_some();
    let prompt = match first {
        Some(first) => tr!("view3d-clearance-second-prompt", first = first),
        None => tr!("view3d-clearance-first-prompt"),
    };
    let text = format!("{} · {prompt}", tr!("view3d-measure-clearance"));
    let top = rect.center_top() + vec2(0.0, 12.0);
    floating(
        ui,
        id.with("view3d-clearance-prompt"),
        top,
        Align2::CENTER_TOP,
        text,
    );
    if let Some((pointer, what)) = hover {
        let at = pointer + vec2(16.0, 16.0);
        floating(
            ui,
            id.with("view3d-clearance-hover"),
            at,
            Align2::LEFT_TOP,
            match second {
                true => tr!("view3d-clearance-to", what = what),
                false => tr!("view3d-clearance-from", what = what),
            },
        );
    }
}
