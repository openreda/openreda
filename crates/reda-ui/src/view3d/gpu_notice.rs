//! What a canvas in 3D says when the GPU can't draw what was asked:
//! over an earlier picture, that it
//! is out of date; over nothing, that the view is unavailable. Either way why, the limits
//! in force, Retry and Preferences.
//!
//! In a corner, for as long as it lasts, how many Models are still loading,
//! and which quality levels the GPU
//! can't draw and what is drawn instead.

use egui::{Align2, Id, Order, Rect, Role, Ui, WidgetInfo};
use reda_engine::render::gpu::{FailureKind, GpuFailure, Resource};
use reda_engine::render::{Level, QualityFallback, Support};

use crate::canvas::BoardView;
use crate::preferences_dialog::Kind;
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// The widest the notice gets, in points.
const WIDTH: f32 = 360.0;

/// The button pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pressed {
    Retry,
    Preferences,
}

fn resource(resource: Resource) -> String {
    match resource {
        Resource::Geometry => tr!("view3d-gpu-resource-geometry"),
        Resource::Shadows => tr!("view3d-gpu-resource-shadows"),
        Resource::Target => tr!("view3d-gpu-resource-target"),
        Resource::Readback => tr!("view3d-gpu-resource-readback"),
        Resource::Frame => tr!("view3d-gpu-resource-frame"),
    }
}

/// Why it failed, in a sentence or two with what to do about it.
pub fn cause(failure: &GpuFailure) -> String {
    let what = resource(failure.resource);
    let (required, reason) = (failure.required_mib(), failure.reason.as_str());
    match failure.kind {
        FailureKind::Budget => tr!(
            "view3d-gpu-budget",
            what = what,
            required = required,
            allowed = failure.budget_mib().unwrap_or(0)
        ),
        FailureKind::Allocation => {
            tr!("view3d-gpu-allocation", what = what, required = required)
        }
        FailureKind::Unsupported => {
            tr!("view3d-gpu-unsupported", what = what, reason = reason)
        }
        FailureKind::Geometry => tr!("view3d-gpu-geometry", reason = reason),
        FailureKind::DeviceLost => tr!("view3d-gpu-lost"),
    }
}

/// The limits in force when it failed.
pub fn limits(failure: &GpuFailure) -> String {
    let budget = match failure.budget_mib() {
        Some(mib) => tr!("view3d-gpu-budget-mib", mib = mib),
        None => tr!("view3d-gpu-budget-auto"),
    };
    tr!(
        "view3d-gpu-limits",
        budget = budget,
        buffer = failure.max_buffer_mib()
    )
}

/// What a level of quality setting `setting` (`antialiasing` or `shadows`) is called in Preferences.
pub fn level(setting: &str, name: &str) -> String {
    let key = match setting {
        "antialiasing" => "pcb.view3d.antialiasing_rest",
        "shadows" => "pcb.view3d.shadows_rest",
        _ => return name.to_owned(),
    };
    let label = match crate::preferences_dialog::setting(key).kind {
        Kind::Choice(choices) => (choices.into_iter())
            .find(|c| c.value == name)
            .map(|c| c.label),
        _ => None,
    };
    label.unwrap_or_else(|| name.to_owned())
}

/// `level` as a list offers it: what it is called, and why `support` can't draw it if it can't.
pub fn offered(level: Level, support: &Support) -> String {
    let called = self::level(level.setting(), level.name());
    match support.reason(level) {
        Some(reason) => tr!(
            "pref-view3d-quality-unsupported",
            level = called.as_str(),
            reason = reason
        ),
        None => called,
    }
}

/// What was asked for, what is drawn instead and why, in a sentence.
pub fn fallback(fallback: &QualityFallback) -> String {
    tr!(
        "view3d-quality-fallback",
        requested = level(fallback.setting, fallback.requested),
        effective = level(fallback.setting, fallback.effective),
        reason = fallback.reason.as_str()
    )
}

/// Says over canvas `rect` (id `id`), as long as there are any, that `pending` Models are still
/// loading and which `fallbacks` its picture has.
pub fn show_status(ui: &Ui, id: Id, rect: Rect, pending: usize, fallbacks: &[QualityFallback]) {
    let t = ui.tokens();
    let loading = (pending > 0).then(|| tr!("view3d-models-pending", count = pending));
    let lines: Vec<_> = (loading.into_iter())
        .map(|line| (line, t.color.text.muted))
        .chain((fallbacks.iter()).map(|f| (fallback(f), t.color.warning.text)))
        .collect();
    if lines.is_empty() {
        return;
    }
    let at = rect.left_bottom() + egui::vec2(t.space.section, -t.space.section);
    egui::Area::new(id.with("quality-notice"))
        .order(Order::Foreground)
        .fixed_pos(at.round())
        .pivot(Align2::LEFT_BOTTOM)
        .constrain_to(rect)
        .show(ui.ctx(), |ui| {
            let shown = widgets::floating_frame(&t).show(ui, |ui| {
                ui.set_max_width(WIDTH.min(rect.width()));
                for (line, colour) in &lines {
                    ui.label(t.ty.small.rich(line.as_str()).color(*colour));
                }
            });
            let name = (lines.iter())
                .map(|(line, _)| line.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            (shown.response).widget_info(|| WidgetInfo::labeled(Role::Status, true, name.as_str()));
        });
}

/// Shows the notice over canvas `rect` (id `id`) unless `view` is ready: in the middle of
/// an empty view, at the foot of an earlier picture.
pub(crate) fn show(ui: &Ui, id: Id, rect: Rect, view: &BoardView) -> Option<Pressed> {
    let failure = view.failure()?;
    let t = ui.tokens();
    let (title, pivot, at) = match view {
        BoardView::Stale(_) => (
            tr!("view3d-gpu-stale"),
            Align2::CENTER_BOTTOM,
            rect.center_bottom() - egui::vec2(0.0, t.space.section),
        ),
        _ => (
            tr!("view3d-gpu-unavailable"),
            Align2::CENTER_CENTER,
            rect.center(),
        ),
    };
    let mut pressed = None;
    egui::Area::new(id.with("gpu-notice"))
        .order(Order::Foreground)
        .fixed_pos(at.round())
        .pivot(pivot)
        .constrain_to(rect)
        .show(ui.ctx(), |ui| {
            let shown = widgets::floating_frame(&t).show(ui, |ui| {
                ui.set_max_width(WIDTH.min(rect.width()));
                ui.label(
                    t.ty.body
                        .rich(title.as_str())
                        .color(t.color.warning.text)
                        .strong(),
                );
                ui.label(t.ty.body.rich(cause(failure)).color(t.color.text.primary));
                ui.label(t.ty.small.rich(limits(failure)).color(t.color.text.muted));
                ui.add_space(t.space.gap);
                ui.horizontal(|ui| {
                    let retry = widgets::button(tr!("view3d-gpu-retry"));
                    if ui.add(retry).clicked() {
                        pressed = Some(Pressed::Retry);
                    }
                    let preferences = widgets::button(tr!("view3d-gpu-preferences"));
                    if ui.add(preferences).clicked() {
                        pressed = Some(Pressed::Preferences);
                    }
                });
            });
            // A screen reader says it as it appears.
            let name = format!("{title}. {}", cause(failure));
            (shown.response).widget_info(|| WidgetInfo::labeled(Role::Alert, true, name.as_str()));
        });
    pressed
}
