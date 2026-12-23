//! The 2D | 3D switch at a board canvas's top left, in both modes, clear of the Active
//! Bar at the top centre and the Layer chip at the top right.
//! The Active Bar keeps clear of it:
//! [`bar_room`] is the part of the canvas the bar is laid out in. On a canvas too narrow
//! for the bar's Tools beside the switch (the Footprint editor's, beside its panel), the
//! switch sits under the bar instead of sending Tools to More Tools.

use egui::{Align2, Id, LayerId, Order, Rect, Role, Ui, WidgetInfo, vec2};

use super::ViewMode;
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// How far the switch sits from the canvas's left side, as the Layer chip from its right,
/// and how far the Active Bar keeps from it.
const INSET: f32 = 8.0;

fn area(id: Id) -> Id {
    id.with("view-mode-switch")
}

/// Shows the switch over the canvas `canvas` (id `id`) in `mode`; returns the Command a
/// click on the other mode runs.
pub(crate) fn show(ui: &Ui, id: Id, canvas: Rect, mode: ViewMode) -> Option<&'static str> {
    let t = ui.tokens();
    let mut picked = mode;
    let top = match lowered(ui, id) {
        true => crate::bars::draw::active_bar_bottom(&t) + crate::bars::draw::ACTIVE_BAR_TOP,
        false => crate::bars::draw::ACTIVE_BAR_TOP,
    };
    egui::Area::new(area(id))
        .order(Order::Middle)
        .fixed_pos(canvas.left_top() + vec2(INSET, top))
        .pivot(Align2::LEFT_TOP)
        .show(ui.ctx(), |ui| {
            widgets::floating_frame(&t).show(ui, |ui| {
                let options = [
                    (ViewMode::TwoD, tr!("canvas-mode-2d")),
                    (ViewMode::ThreeD, tr!("canvas-mode-3d")),
                ];
                let switch = ui.add(widgets::segmented(&mut picked, &options));
                switch.widget_info(|| {
                    WidgetInfo::labeled(Role::RadioGroup, true, tr!("canvas-mode"))
                });
            });
        });
    (picked != mode).then(|| picked.command())
}

/// Whether the switch over canvas `id` sits under the Active Bar, as [`bar_room`] last
/// decided.
fn lowered(ui: &Ui, id: Id) -> bool {
    ui.data(|d| d.get_temp(lowered_id(id))).unwrap_or(false)
}

/// How far below the top of canvas `canvas` (id `id`) an overlay that sits under the
/// Active Bar starts clear of the bar and of the switch: the bar's bottom, or the
/// switch's while it sits under the bar.
pub(crate) fn under_bar(ui: &Ui, id: Id, canvas: Rect) -> f32 {
    let bar = crate::bars::draw::active_bar_bottom(&ui.tokens());
    match last_rect(ui, area(id)).filter(|_| lowered(ui, id)) {
        Some(switch) => bar.max(switch.bottom() - canvas.top()),
        None => bar,
    }
}

fn lowered_id(id: Id) -> Id {
    area(id).with("lowered")
}

/// The rect of the area `area` if it showed last frame.
fn last_rect(ui: &Ui, area: Id) -> Option<Rect> {
    ui.memory(|m| {
        let layer = LayerId::new(Order::Middle, area);
        m.areas()
            .visible_last_frame(&layer)
            .then(|| m.area_rect(area))
            .flatten()
    })
}

/// The part of the canvas `canvas` (id `id`) the Active Bar is laid out in, given
/// `shown`, how many of its items show in a room so wide (`None`: the bar hides).
///
/// The centred bar keeps as far from each side as the switch reaches in from the left or
/// the chip at the top right (the Layer swatch, or the 3D view's chip) from the right. When
/// the switch would cost the bar items that a room clear of the chip alone shows, the
/// switch sits under the bar instead and the bar has that room. Sizes are last frame's.
pub(crate) fn bar_room(
    ui: &Ui,
    id: Id,
    canvas: Rect,
    shown: impl Fn(f32) -> Option<usize>,
) -> Rect {
    let side = |reach: f32| (reach + INSET).clamp(0.0, canvas.width() / 2.0);
    let switch = last_rect(ui, area(id));
    let left = switch.map_or(0.0, |r| side(r.right() - canvas.left()));
    let chip = super::menu::last_rect(ui, id)
        .or_else(|| last_rect(ui, crate::pcb::layer_control::swatch_area(id)));
    let right = chip.map_or(0.0, |r| side(canvas.right() - r.left()));
    let beside = canvas.shrink2(vec2(left.max(right), 0.0));
    let under = canvas.shrink2(vec2(right, 0.0));
    let lower = switch.is_some() && shown(under.width()) > shown(beside.width());
    if lowered(ui, id) != lower {
        ui.data_mut(|d| d.insert_temp(lowered_id(id), lower));
        ui.ctx().request_repaint();
    }
    if lower { under } else { beside }
}
