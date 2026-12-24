//! Missing Models in the 3D view:
//! Show ▸ Missing Models marks each Component that lacks a Model with a dashed outline of
//! its place on the board and its Designator. It is off until switched on.
//!
//! The mark is flat, since nothing says how tall the part is, and it is painted over the
//! view, not put in the Scene: so no image, export, selection, snap or measurement has it.

use egui::{Align2, Id, Rect, Shape, Stroke, Ui};
use reda_3d::{Missing, Ray, Scene, Show, Snap};
use reda_engine::Engine;
use reda_engine::model::{LibraryElement, Uuid};

use super::Orbit;
use super::measure::project;
use super::pick::floating;
use crate::theme::TokensExt as _;
use crate::tr;

/// A dash of the outline and the gap after it, in points.
const DASH: (f32, f32) = (6.0, 4.0);

/// What placed Footprint `instance` of `document` is called: its Designator, or its
/// Footprint's name without one. In a Footprint editor, the Footprint's name.
pub(crate) fn component(engine: &Engine, document: Uuid, instance: Uuid) -> String {
    if let Some(LibraryElement::Footprint(footprint)) = engine.element(document) {
        return footprint.name.clone();
    }
    let Some(pcb) = engine.project().and_then(|p| p.pcb_document(document)) else {
        return String::new();
    };
    match pcb.footprint(instance) {
        Some(f) if !f.designator.is_empty() => f.designator.clone(),
        Some(f) => {
            (pcb.footprint_copy(f.footprint)).map_or_else(String::new, |c| c.footprint.name.clone())
        }
        None => String::new(),
    }
}

/// The Component nothing is drawn of whose place `ray` goes through, when the pointer
/// snapped to what is under it and not to another Component's Body in front.
pub(crate) fn hidden_under(scene: &Scene, snap: &Snap, ray: &Ray, show: &Show) -> Option<Uuid> {
    let on_body = (scene.meshes.get(snap.hit.mesh))
        .is_some_and(|m| matches!(m.source, reda_3d::Source::Body(_)));
    if on_body || !show.bodies.on {
        return None;
    }
    scene.missing_at(ray).map(|m| m.instance)
}

/// The Components to mark: one entry each, in board order.
pub(crate) fn marked(scene: &Scene) -> Vec<&Missing> {
    let mut out: Vec<&Missing> = Vec::new();
    for missing in &scene.missing {
        if !out.iter().any(|m| m.instance == missing.instance) {
            out.push(missing);
        }
    }
    out
}

/// Marks each Component of `scene` that lacks a Model, over canvas `rect` (id `id`) seen
/// through `orbit`. `component` names one.
pub(crate) fn show(
    ui: &Ui,
    id: Id,
    rect: Rect,
    orbit: &Orbit,
    scene: &Scene,
    component: &dyn Fn(Uuid) -> String,
) {
    let t = ui.tokens();
    let painter = ui.painter().with_clip_rect(rect);
    let line = Stroke::new(t.stroke.accent_line, t.color.warning.solid);
    for missing in marked(scene) {
        let Some(corners) = missing.outline else {
            continue;
        };
        let mut points = Vec::with_capacity(5);
        for corner in corners.iter().chain(&corners[..1]) {
            points.extend(project(orbit, rect, *corner));
        }
        // Part of it is behind the eye.
        if points.len() < 5 {
            continue;
        }
        painter.extend(Shape::dashed_line(&points, line, DASH.0, DASH.1));
        let middle = points[0] + (points[2] - points[0]) / 2.0;
        if !rect.contains(middle) {
            continue;
        }
        let name = component(missing.instance);
        let text = match missing.nothing_drawn {
            true => tr!("view3d-missing-mark", component = name),
            false => tr!("view3d-missing-mark-part", component = name),
        };
        floating(
            ui,
            id.with(("view3d-missing", missing.instance)),
            middle,
            Align2::CENTER_CENTER,
            text,
        );
    }
}
