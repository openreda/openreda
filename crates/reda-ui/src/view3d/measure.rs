//! Measure in the 3D view: `view.3d.measure`
//! (`Mod`+M, or the 3D view menu's Measure entry) takes two points, each snapped to a
//! Hotspot of what is under the pointer by `reda-3d`'s snapping engine
//! ([`reda_3d::Scene::snap`]), and draws the span between them with its length and how
//! far apart its ends are along the board's X and Y and in height. While measuring, the
//! readout by the pointer gives the snapped point's height above the nearest board
//! surface, before the first click and between clicks. Clicks go on measuring, the next
//! first click replacing the span shown, until Esc (`view.3d.measure {end}`).
//!
//! The state is the canvas's own ([`View3d::measure`](super::View3d::measure)), so it
//! ends when the canvas leaves 3D; nothing about it is stored.

use egui::{Align2, Id, Order, Pos2, Rect, Stroke, Ui, pos2, vec2};
use reda_3d::Span;
use reda_engine::model::Uuid;
use reda_engine::model::geom::Nm;
use reda_engine::preferences::Units;

use super::{Orbit, Projection};
use crate::pcb::view::format_length;
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// Measure under way on a canvas in 3D.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Measure {
    /// The first point of the span being taken (board coordinates, mm).
    pub first: Option<[f64; 3]>,
    /// The last span taken, shown until the next first click.
    pub span: Option<Span>,
    /// Whether an end taken is a place on the mesh of an imported Model and none of its
    /// geometry: the span is an estimate then.
    pub estimate: bool,
}

impl Measure {
    /// A click on the snapped `point`: the first end of a new span, or the second of the
    /// one being taken.
    pub fn click(&mut self, point: [f64; 3], estimate: bool) {
        match self.first.take() {
            Some(from) => {
                self.span = Some(Span { from, to: point });
                self.estimate |= estimate;
            }
            None => {
                self.estimate = estimate;
                self.first = Some(point);
                self.span = None;
            }
        }
    }
}

/// Whether Command `id` with `params` is Esc's `view.3d.measure {end}` while nothing is
/// being measured (Measure, or Measure Clearance, [`super::clearance`]) or picked
/// ([`super::pick`]): a key then runs nothing, rather than a Command that is refused.
pub(crate) fn ends_nothing(
    shell: &crate::shell::Shell,
    id: &str,
    params: &serde_json::Value,
) -> bool {
    if id != "view.3d.measure" || params["end"] != true {
        return false;
    }
    let document = params["document"]
        .as_str()
        .and_then(|d| d.parse().ok())
        .or_else(|| shell.active_document().map(|t| t.document));
    let measuring = shell
        .engine()
        .view()
        .get::<super::View3dState>()
        .is_some_and(|s| {
            document.is_some_and(|d| s.measuring.contains(&d) || s.picking.contains(&d))
        });
    !measuring
}

/// What the pointer snaps to this frame: where it is on screen, the snapped point and its
/// height above the board, if the Scene has one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hover {
    pub pointer: Pos2,
    pub point: [f64; 3],
    /// Whether it is only a place on the mesh of an imported Model.
    pub estimate: bool,
    pub height: Option<f64>,
    /// The Component whose place this is and of which nothing is drawn: the point is the
    /// board's, and the Component's own height is not known.
    pub missing: Option<Uuid>,
}

/// Where board point `p` (mm) shows on a view in `rect`, in either projection; `None`
/// when it is behind the eye.
pub fn project(orbit: &Orbit, rect: Rect, p: [f64; 3]) -> Option<Pos2> {
    let flat = orbit.screen_point(rect, p);
    if orbit.projection == Projection::Orthographic {
        return Some(flat);
    }
    let eye = orbit.eye(rect.size())?;
    let forward = orbit.basis().forward;
    let depth = |q: [f64; 3]| (0..3).map(|i| (q[i] - eye[i]) * forward[i]).sum::<f64>();
    let (at, target) = (depth(p), depth(orbit.target));
    if at <= 1e-9 {
        return None;
    }
    // The zoom holds at the target's depth; nearer points spread out from the middle.
    let c = rect.center();
    let scale = (target / at) as f32;
    Some(c + (flat - c) * scale)
}

/// A length in mm, written in `units`.
pub(crate) fn length(mm: f64, units: Units) -> String {
    format_length(Nm((mm * 1e6).round() as i64), units)
}

/// The span's readout: its length and its X, Y and Z parts.
pub(crate) fn span_text(span: &Span, units: Units) -> String {
    let [dx, dy, dz] = span.parts().map(|v| length(v, units));
    tr!(
        "view3d-measure-span",
        length = length(span.length(), units),
        dx = dx,
        dy = dy,
        dz = dz
    )
}

/// Draws Measure over canvas `rect` (id `id`) seen through `orbit`: the span taken, the
/// span being taken out to the pointer, the snapped point and the readout by the pointer.
/// `component` names a placed Footprint.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show(
    ui: &Ui,
    id: Id,
    rect: Rect,
    orbit: &Orbit,
    measure: &Measure,
    hover: Option<Hover>,
    component: &dyn Fn(Uuid) -> String,
    units: Units,
) {
    let t = ui.tokens();
    let painter = ui.painter().with_clip_rect(rect);
    let colour = t.color.accent.solid;
    let line = Stroke::new(t.stroke.accent_line, colour);
    let at = |p: [f64; 3]| project(orbit, rect, p);
    let end = |p: Pos2| {
        painter.circle_filled(p, 3.0, colour);
    };
    let segment = |from: [f64; 3], to: [f64; 3]| {
        if let (Some(a), Some(b)) = (at(from), at(to)) {
            painter.line_segment([a, b], line);
            end(a);
            end(b);
        }
    };
    if let Some(span) = &measure.span {
        show_span(ui, id, rect, orbit, span, units);
        if measure.estimate {
            super::pick::floating(
                ui,
                id.with("view3d-measure-estimate"),
                rect.center_top() + vec2(0.0, 12.0),
                Align2::CENTER_TOP,
                tr!("view3d-clearance-estimate"),
            );
        }
    }
    if let Some(first) = measure.first {
        match hover {
            Some(h) => segment(first, h.point),
            None => {
                if let Some(a) = at(first) {
                    end(a);
                }
            }
        }
    }
    if let Some(h) = hover
        && let Some(p) = at(h.point)
    {
        painter.circle_stroke(p, 5.0, Stroke::new(t.stroke.focus_ring, colour));
    }
    if let Some(h) = hover
        && let Some(height) = h.height
    {
        let mut text = tr!("view3d-measure-height", height = length(height, units));
        if h.estimate {
            text.push('\n');
            text += &tr!("view3d-clearance-estimate");
        }
        if let Some(missing) = h.missing {
            text.push('\n');
            text += &tr!("view3d-missing-height", component = component(missing));
        }
        label(
            ui,
            id.with("view3d-measure-height"),
            h.pointer + vec2(16.0, 16.0),
            text,
        );
    }
}

/// Draws `span` over canvas `rect` (id `id`) seen through `orbit`, with its readout at
/// its middle: its length and its X, Y and Z parts, in `units`. Measure Clearance draws
/// its shortest span with it too.
pub(crate) fn show_span(ui: &Ui, id: Id, rect: Rect, orbit: &Orbit, span: &Span, units: Units) {
    let t = ui.tokens();
    let painter = ui.painter().with_clip_rect(rect);
    let colour = t.color.accent.solid;
    let at = |p: [f64; 3]| project(orbit, rect, p);
    if let (Some(a), Some(b)) = (at(span.from), at(span.to)) {
        painter.line_segment([a, b], Stroke::new(t.stroke.accent_line, colour));
        painter.circle_filled(a, 3.0, colour);
        painter.circle_filled(b, 3.0, colour);
    }
    if let Some(middle) = at(span.middle()) {
        label(
            ui,
            id.with("view3d-measure-span"),
            middle,
            span_text(span, units),
        );
    }
}

/// A readout floating at `at`, which the pointer passes through.
fn label(ui: &Ui, id: Id, at: Pos2, text: String) {
    let t = ui.tokens();
    egui::Area::new(id)
        .order(Order::Foreground)
        .interactable(false)
        .fixed_pos(pos2(at.x.round(), at.y.round()))
        .pivot(Align2::LEFT_TOP)
        .show(ui.ctx(), |ui| {
            widgets::floating_frame(&t).show(ui, |ui| {
                ui.label(t.ty.small.rich(text).color(t.color.text.primary));
            });
        });
}
