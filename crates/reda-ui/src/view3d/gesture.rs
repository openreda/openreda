//! What the pointer and the wheel do to a 3D view this frame, the same in every one:
//! a primary drag turns it, a secondary, middle or Shift drag pans, and the wheel follows
//! the wheel Preference.

use egui::{PointerButton, Response, Ui, Vec2};
use reda_engine::preferences::Wheel;

use crate::canvas::CanvasInput;
use crate::wheel::WheelState;

/// This frame's gesture over a 3D view.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Gesture {
    /// The pan and zoom, for [`super::Orbit::apply`].
    pub input: CanvasInput,
    /// How far to turn the view, in points, before the turn speed.
    pub turn: Vec2,
    /// A drag or a wheel zoom or pan is under way.
    pub active: bool,
}

/// Reads the gesture over the view `response` covers.
pub(crate) fn read(ui: &Ui, response: &Response, wheel: &Wheel, state: &mut WheelState) -> Gesture {
    let mut out = Gesture::default();
    let input = &mut out.input;
    if response.hovered() {
        input.pointer = response.hover_pos();
        let gesture = crate::wheel::read(ui.ctx(), wheel, state);
        input.scroll = gesture.zoom;
        input.zoom = gesture.pinch;
        input.pan = gesture.pan;
    }
    out.active = response.dragged()
        || input.pan != Vec2::ZERO
        || input.scroll != 0.0
        || (input.zoom > 0.0 && input.zoom != 1.0);
    let delta = response.drag_delta();
    if response.dragged_by(PointerButton::Secondary)
        || response.dragged_by(PointerButton::Middle)
        || (response.dragged_by(PointerButton::Primary) && ui.input(|i| i.modifiers.shift))
    {
        input.pan += delta;
    } else if response.dragged_by(PointerButton::Primary) {
        out.turn = delta;
    }
    out
}
