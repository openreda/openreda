//! Auto-pan: while an operation is in flight (a
//! drag, a move, a Wire or route being drawn), a cursor near or past the canvas edge pans
//! the view, in the style the `editing.auto_pan` Preference picks.
//!
//! - **Off:** never.
//! - **Ballistic** (the default): the further into the edge band, or past the edge, the
//!   faster, up to four times the speed.
//! - **Fixed Size Jump:** a steady speed anywhere in the band.
//! - **Re-Center:** the view centres on the cursor once it reaches the band, then waits
//!   until the cursor has left the band before it does again.
//!
//! Shift held pans three times faster. [`AutoPan::step`] is pure: the canvas feeds it the
//! pointer and the frame time and applies what it returns.

use egui::{Pos2, Rect, Vec2, vec2};
use reda_engine::preferences::{AutoPan as AutoPanPreference, AutoPanStyle};

/// How deep the band along each canvas edge is, in points.
pub const EDGE: f32 = 24.0;
/// How much faster Shift pans.
pub const SHIFT_FACTOR: f32 = 3.0;
/// Ballistic panning tops out at this many times the speed.
const MAX_BALLISTIC: f32 = 4.0;

/// What one frame of auto-pan does to the view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pan {
    /// Nothing.
    Still,
    /// Move the view this far, in points on screen: positive x shows more of what is to
    /// the right.
    By(Vec2),
    /// Centre the view on this screen point.
    Center(Pos2),
}

/// The auto-pan state of one canvas: only Re-Center remembers anything between frames.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AutoPan {
    /// Re-Center has centred and waits for the cursor to leave the band.
    latched: bool,
}

impl AutoPan {
    /// One frame `dt` seconds long, with the pointer at `pointer` (anywhere, even outside
    /// the canvas `rect`) and Shift `shift`.
    pub fn step(
        &mut self,
        prefs: &AutoPanPreference,
        rect: Rect,
        pointer: Pos2,
        shift: bool,
        dt: f32,
    ) -> Pan {
        // How far into the band (0 at its inner edge, 1 on the canvas edge, more past it)
        // along each axis, signed toward the edge.
        let depth = |p: f32, lo: f32, hi: f32| -> f32 {
            if p < lo + EDGE {
                -((lo + EDGE - p) / EDGE)
            } else if p > hi - EDGE {
                (p - (hi - EDGE)) / EDGE
            } else {
                0.0
            }
        };
        let d = vec2(
            depth(pointer.x, rect.left(), rect.right()),
            depth(pointer.y, rect.top(), rect.bottom()),
        );
        if d == Vec2::ZERO {
            self.latched = false;
            return Pan::Still;
        }
        let speed = prefs.speed.max(0.0) as f32 * if shift { SHIFT_FACTOR } else { 1.0 };
        match prefs.style {
            AutoPanStyle::Off => Pan::Still,
            AutoPanStyle::Ballistic => {
                let v = d.clamp(Vec2::splat(-MAX_BALLISTIC), Vec2::splat(MAX_BALLISTIC));
                Pan::By(v * speed * dt)
            }
            AutoPanStyle::FixedSizeJump => {
                // `f32::signum(0.0)` is 1, so an axis outside the band is kept at 0.
                let sign = |v: f32| if v == 0.0 { 0.0 } else { v.signum() };
                Pan::By(vec2(sign(d.x), sign(d.y)) * speed * dt)
            }
            AutoPanStyle::ReCenter if self.latched => Pan::Still,
            AutoPanStyle::ReCenter => {
                self.latched = true;
                Pan::Center(pointer)
            }
        }
    }
}

/// How the view follows an Edit Cursor the arrow keys put at the screen point `at`:
/// nothing while it is inside
/// the edge band's inner edge of `rect`; else Re-Center centres on it, the panning styles
/// pan just far enough to bring it back there, and Off leaves it out of view.
pub fn follow(prefs: &AutoPanPreference, rect: Rect, at: Pos2) -> Pan {
    let inner = rect.shrink(EDGE);
    let past = |p: f32, lo: f32, hi: f32| {
        if p < lo {
            p - lo
        } else if p > hi {
            p - hi
        } else {
            0.0
        }
    };
    let v = vec2(
        past(at.x, inner.left(), inner.right()),
        past(at.y, inner.top(), inner.bottom()),
    );
    if v == Vec2::ZERO {
        return Pan::Still;
    }
    match prefs.style {
        AutoPanStyle::Off => Pan::Still,
        AutoPanStyle::Ballistic | AutoPanStyle::FixedSizeJump => Pan::By(v),
        AutoPanStyle::ReCenter => Pan::Center(at),
    }
}
