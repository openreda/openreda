//! Measure Clearance in the 3D view:
//! `view.3d.measure_clearance` (the 3D view menu's Measure Clearance entry) picks two
//! objects, each a Body or the board, and shows the shortest
//! distance between their true shapes ([`reda_3d::Scene::clearance`]), drawn as a span with
//! its length and its X, Y and Z parts, and how high the first stands above the board. What
//! isn't pinned down to a nm shows what it surely lies between, what comes from the mesh of
//! an imported Model is called an estimate, and a shape REDA hasn't proved has no distance.
//! A click takes the object under the pointer,
//! through the copper, mask and silkscreen over the board ([`reda_3d::Scene::solid_at`]);
//! the next first click replaces the span shown, until Esc (`view.3d.measure {end}`,
//! which ends Measure too). A Component whose Model is missing has no surface, so it is no
//! object to pick: the view says that its clearance is not known, and when a measured
//! Component lacks one of several Models, that the span leaves it out.
//!
//! The state is the canvas's own ([`View3d::clearance`](super::View3d::clearance)), so
//! it ends when the canvas leaves 3D; nothing about it is stored.

use egui::{Align2, Id, Pos2, Rect, Ui, vec2};
use reda_3d::{Clearance as Found, Height, Known, Scene, Solid, Source, Target, Unknown};
use reda_engine::Engine;
use reda_engine::model::Uuid;
use reda_engine::preferences::Units;

use super::Orbit;
use super::measure::{length, show_span};
use super::pick::floating;
use crate::tr;

/// Measure Clearance under way on a canvas in 3D.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clearance {
    /// The first object picked, while the second is to come.
    pub first: Option<Solid>,
    /// How high that object, a Body, stands above the board.
    pub height: Option<Height>,
    /// The last two objects measured and the shortest distance from the first to the
    /// second, shown until the next first pick.
    pub span: Option<(Solid, Solid, Found)>,
    /// Why the last two objects have no distance.
    pub unknown: Option<Unknown>,
    /// The Component clicked last, when its Model is missing: there is no clearance to it.
    pub missed: Option<Uuid>,
}

/// What Measure Clearance has under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hover {
    Solid(Solid),
    /// A Component nothing is drawn of.
    Missing(Uuid),
}

impl Hover {
    pub fn of(target: Target<'_>) -> Hover {
        match target {
            Target::Solid(solid) => Hover::Solid(solid),
            Target::Missing(missing) => Hover::Missing(missing.instance),
        }
    }
}

impl Clearance {
    /// A click on `solid` in `scene`: the first of a new pair, or the second of the one
    /// being taken, which measures the pair. A second click on the first object waits
    /// on for another.
    pub fn click(&mut self, scene: &Scene, solid: Solid) {
        self.missed = None;
        self.unknown = None;
        match self.first {
            None => {
                self.first = Some(solid);
                self.span = None;
                self.height = (solid.object)
                    .and_then(|_| scene.height_of(solid))
                    .and_then(Result::ok);
            }
            Some(first) if first == solid => {}
            Some(first) => {
                self.first = None;
                match scene.clearance(first, solid) {
                    Ok(found) => self.span = Some((first, solid, found)),
                    Err(why) => self.unknown = Some(why),
                }
            }
        }
    }

    /// A click on the Component `instance`, whose Model is missing: nothing is measured,
    /// and no older span is left looking like its clearance.
    pub fn miss(&mut self, instance: Uuid) {
        self.missed = Some(instance);
        self.span = None;
        self.unknown = None;
    }

    /// The Components of the pair measured that lack part of their geometry, which the
    /// span leaves out.
    pub fn incomplete(&self, scene: &Scene) -> Vec<Uuid> {
        let mut out = Vec::new();
        if let Some((first, second, _)) = &self.span {
            for object in [first.object, second.object].into_iter().flatten() {
                if !out.contains(&object) && scene.missing_of(object).next().is_some() {
                    out.push(object);
                }
            }
        }
        out
    }
}

/// What `solid` on board or Footprint `document` is called: the board, or a Body of the
/// Component its placed Footprint is.
pub(crate) fn name(engine: &Engine, document: Uuid, solid: Solid) -> String {
    let designator = (engine.project())
        .and_then(|p| p.pcb_document(document))
        .zip(solid.object)
        .and_then(|(pcb, object)| pcb.footprint(object))
        .map(|f| f.designator.clone())
        .filter(|d| !d.is_empty());
    match (solid.source, designator) {
        (Source::Board, _) => tr!("view3d-clearance-board"),
        (_, Some(d)) => tr!("view3d-clearance-body-of", designator = d),
        (_, None) => tr!("view3d-clearance-body"),
    }
}

/// The names Measure Clearance shows.
#[derive(Default)]
pub(crate) struct Texts {
    /// The first object, once picked.
    pub first: Option<String>,
    /// Where the pointer is and what is under it: an object the span is to go from or to,
    /// or a Component whose Model is missing.
    pub hover: Option<(Pos2, Result<String, String>)>,
    /// [`Clearance::missed`].
    pub missed: Option<String>,
    /// What [`Clearance::unknown`] says of an object.
    pub unknown: Option<String>,
    /// [`Clearance::incomplete`].
    pub incomplete: Vec<String>,
}

/// How high the first object stands, and how well that is known.
fn height_text(height: &Height, units: Units) -> String {
    let [low, high] = height.within.map(|v| length(v, units));
    match height.known {
        Known::Exact => tr!("view3d-clearance-height", height = high),
        Known::Bounded => tr!("view3d-clearance-height-bounded", low = low, high = high),
        Known::Estimate => tr!("view3d-clearance-height-estimate", height = high),
    }
}

/// Draws Measure Clearance over canvas `rect` (id `id`) seen through `orbit`: what to
/// pick, the span measured, what is known to be left out of it, and what is under the
/// pointer by it.
pub(crate) fn show(
    ui: &Ui,
    id: Id,
    rect: Rect,
    orbit: &Orbit,
    clearance: &Clearance,
    texts: Texts,
    units: Units,
) {
    if let Some((_, _, span)) = &clearance.span {
        show_span(ui, id, rect, orbit, &span.span, units);
    }
    let second = texts.first.is_some();
    let prompt = match texts.first {
        Some(first) => tr!("view3d-clearance-second-prompt", first = first),
        None => tr!("view3d-clearance-first-prompt"),
    };
    let mut text = format!("{} · {prompt}", tr!("view3d-measure-clearance"));
    if let Some(height) = clearance.height.filter(|_| second) {
        text.push('\n');
        text += &height_text(&height, units);
    }
    if let Some((_, _, found)) = &clearance.span {
        let [low, high] = found.within.map(|v| length(v, units));
        match found.known {
            Known::Exact => {}
            Known::Bounded => {
                text.push('\n');
                text += &tr!("view3d-clearance-bounded", low = low, high = high);
            }
            Known::Estimate => {
                text.push('\n');
                text += &tr!("view3d-clearance-estimate");
            }
        }
    }
    if let Some(unknown) = texts.unknown {
        text.push('\n');
        text += &unknown;
    }
    if let Some(component) = texts.missed {
        text.push('\n');
        text += &tr!("view3d-missing-clearance", component = component);
    }
    if !texts.incomplete.is_empty() {
        text.push('\n');
        text += &tr!(
            "view3d-missing-incomplete",
            components = texts.incomplete.join(", ")
        );
    }
    let top = rect.center_top() + vec2(0.0, 12.0);
    floating(
        ui,
        id.with("view3d-clearance-prompt"),
        top,
        Align2::CENTER_TOP,
        text,
    );
    if let Some((pointer, what)) = texts.hover {
        let at = pointer + vec2(16.0, 16.0);
        floating(
            ui,
            id.with("view3d-clearance-hover"),
            at,
            Align2::LEFT_TOP,
            match (what, second) {
                (Ok(what), true) => tr!("view3d-clearance-to", what = what),
                (Ok(what), false) => tr!("view3d-clearance-from", what = what),
                (Err(component), _) => tr!("view3d-missing-clearance", component = component),
            },
        );
    }
}
