//! The 3D view's camera: a turntable about the
//! board's normal that tilts from straight above to straight below and never rolls,
//! turning about the centre of the view.
//!
//! Coordinates are the 3D Scene's: board millimetres, x and y as in 2D (y up), z up out
//! of the top. Screen positions are egui points (y down), as the 2D [`Camera`]'s.

use egui::{Pos2, Rect, Vec2, pos2};
use reda_3d::Bounds3;
use reda_3d::vec3::{dot, sub};

use crate::canvas::Camera;

pub use reda_3d::camera::{Basis, FIELD_OF_VIEW, FaceView, Projection, THREE_QUARTER, Turn};

/// How far a drag of one point turns or tilts the view, in radians.
pub const TURN_PER_POINT: f64 = 0.008;
/// How far in front of the view's centre an orthographic ray starts, in mm: in front of
/// any board.
const FAR: f64 = 100_000.0;
/// How strongly the wheel zooms, as on the 2D canvas.
const WHEEL_ZOOM_PER_POINT: f64 = 0.004;

/// A 3D view's camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Orbit {
    /// The point the view turns about, at the centre of the view.
    pub target: [f64; 3],
    pub turn: Turn,
    /// Millimetres per point at the target's depth: the zoom, as the 2D canvas's.
    pub mm_per_point: f64,
    pub projection: Projection,
}

impl Orbit {
    /// Looking at exactly what the 2D `camera` shows (mirrored when the board is seen
    /// from below), turning about the middle of a board `thickness` mm thick.
    pub fn from_2d(camera: &Camera, mirrored: bool, thickness: f64) -> Orbit {
        Orbit {
            target: [
                camera.center.0 / 1e6,
                camera.center.1 / 1e6,
                thickness / 2.0,
            ],
            turn: Turn::flat(mirrored),
            mm_per_point: camera.nm_per_point / 1e6,
            projection: Projection::Orthographic,
        }
    }

    /// The 2D camera looking at what this view looks at, at its zoom.
    pub fn to_2d(&self) -> Camera {
        Camera {
            center: (self.target[0] * 1e6, self.target[1] * 1e6),
            nm_per_point: (self.mm_per_point * 1e6)
                .clamp(Camera::MIN_NM_PER_POINT, Camera::MAX_NM_PER_POINT),
        }
    }

    pub fn basis(&self) -> Basis {
        self.turn.basis()
    }

    /// Turns the view about its centre by a drag of `delta` points: across turns it about
    /// the board's normal, down and up tilt it, from straight above to straight below.
    pub fn turn_by(&mut self, delta: Vec2) {
        self.turn.yaw -= f64::from(delta.x) * TURN_PER_POINT;
        self.turn.tilt =
            (self.turn.tilt - f64::from(delta.y) * TURN_PER_POINT).clamp(0.0, std::f64::consts::PI);
    }

    /// Moves the board by `delta` points on screen, as when dragging it.
    pub fn pan(&mut self, delta: Vec2) {
        let b = self.basis();
        let (dx, dy) = (f64::from(delta.x), f64::from(delta.y));
        for i in 0..3 {
            self.target[i] -= (b.right[i] * dx - b.up[i] * dy) * self.mm_per_point;
        }
    }

    /// The point at the target's depth under the screen position `pos` of a view in
    /// `rect`.
    fn point_at(&self, rect: Rect, pos: Pos2) -> [f64; 3] {
        let b = self.basis();
        let d = pos - rect.center();
        let (dx, dy) = (f64::from(d.x), f64::from(d.y));
        [0, 1, 2].map(|i| self.target[i] + (b.right[i] * dx - b.up[i] * dy) * self.mm_per_point)
    }

    /// Zooms in by `factor` (below 1 zooms out), keeping the point under `pos` where it
    /// is on screen.
    pub fn zoom_at(&mut self, rect: Rect, pos: Pos2, factor: f64) {
        let before = self.point_at(rect, pos);
        let min = Camera::MIN_NM_PER_POINT / 1e6;
        let max = Camera::MAX_NM_PER_POINT / 1e6;
        self.mm_per_point = (self.mm_per_point / factor).clamp(min, max);
        let after = self.point_at(rect, pos);
        for i in 0..3 {
            self.target[i] += before[i] - after[i];
        }
    }

    /// The ray from the eye through the screen position `pos` of a view in `rect`: what a
    /// click there points at. In orthographic it runs along the view from well in front
    /// of the board.
    pub fn ray(&self, rect: Rect, pos: Pos2) -> reda_3d::Ray {
        let at = self.point_at(rect, pos);
        let forward = self.basis().forward;
        match self.eye(rect.size()) {
            Some(eye) => reda_3d::Ray {
                origin: eye,
                direction: sub(at, eye),
            },
            None => reda_3d::Ray {
                origin: [0, 1, 2].map(|i| at[i] - forward[i] * FAR),
                direction: forward,
            },
        }
    }

    /// Looks at the middle of `bounds` (min, max), zoomed so all of it fits a view `size`
    /// points large, with a margin, as it shows turned as it is now
    /// ([`reda_3d::camera::Camera::fit`]).
    pub fn fit(&mut self, size: Vec2, bounds: Bounds3) {
        let mut camera = self.camera();
        camera.fit(units(size), bounds);
        self.target = camera.target;
        self.mm_per_point = camera.mm_per_unit.clamp(
            Camera::MIN_NM_PER_POINT / 1e6,
            Camera::MAX_NM_PER_POINT / 1e6,
        );
    }

    /// Applies one frame's wheel and pan input, as the 2D camera does; returns whether
    /// the view moved.
    pub fn apply(&mut self, rect: Rect, input: &crate::canvas::CanvasInput) -> bool {
        let before = *self;
        if input.pan != Vec2::ZERO {
            self.pan(input.pan);
        }
        if let Some(pointer) = input.pointer.filter(|p| rect.contains(*p)) {
            let mut factor = (f64::from(input.scroll) * WHEEL_ZOOM_PER_POINT).exp();
            if input.zoom > 0.0 {
                factor *= f64::from(input.zoom);
            }
            if factor != 1.0 {
                self.zoom_at(rect, pointer, factor);
            }
        }
        *self != before
    }

    /// The shared camera this view looks through, its zoom in mm per point.
    pub fn camera(&self) -> reda_3d::camera::Camera {
        reda_3d::camera::Camera {
            target: self.target,
            turn: self.turn,
            mm_per_unit: self.mm_per_point,
            projection: self.projection,
            field_of_view: FIELD_OF_VIEW,
        }
    }

    /// Where the eye is in perspective, on a view `size` points large; `None` in
    /// orthographic, which looks along [`Basis::forward`] from everywhere.
    pub fn eye(&self, size: Vec2) -> Option<[f64; 3]> {
        self.camera().eye(units(size))
    }

    /// Board millimetres to clip space (x and y −1..1, z 0..1 near to far), column-major,
    /// for a view `size` points large showing a scene within `bounds` (min, max).
    pub fn view_proj(&self, size: Vec2, bounds: Bounds3) -> [[f32; 4]; 4] {
        self.camera().view_proj(units(size), bounds)
    }

    /// Where the board point `p` shows on a view in `rect`, in orthographic.
    pub fn screen_point(&self, rect: Rect, p: [f64; 3]) -> Pos2 {
        let b = self.basis();
        let v = sub(p, self.target);
        let c = rect.center();
        pos2(
            c.x + (dot(v, b.right) / self.mm_per_point) as f32,
            c.y - (dot(v, b.up) / self.mm_per_point) as f32,
        )
    }

    /// The camera `share` (0..1) of the way from `self` to `to`, turning the short way
    /// round.
    pub fn lerp(&self, to: &Orbit, share: f64) -> Orbit {
        let mix = |a: f64, b: f64| a + (b - a) * share;
        let tau = std::f64::consts::TAU;
        let yaw = (to.turn.yaw - self.turn.yaw + tau * 1.5).rem_euclid(tau) - tau / 2.0;
        Orbit {
            target: [0, 1, 2].map(|i| mix(self.target[i], to.target[i])),
            turn: Turn {
                yaw: self.turn.yaw + yaw * share,
                tilt: mix(self.turn.tilt, to.turn.tilt),
                roll: 0.0,
            },
            // The zoom moves by ratio, so it changes evenly on screen.
            mm_per_point: self.mm_per_point * (to.mm_per_point / self.mm_per_point).powf(share),
            projection: if share < 1.0 {
                self.projection
            } else {
                to.projection
            },
        }
    }

    /// Whether the view looks at the board from below its plane.
    pub fn from_below(&self) -> bool {
        self.turn.tilt > std::f64::consts::FRAC_PI_2
    }
}

/// `turn` with the board turned over left to right (`view.3d.turn_over`, `*`): half a
/// turn about the screen's vertical, so the top view becomes the bottom view and a view
/// from above becomes the same view from as far below, from the far side. Up on screen
/// stays up.
pub fn turned_over(turn: Turn) -> Turn {
    use std::f64::consts::{PI, TAU};
    Turn {
        // Kept in (−π, π], so turning over twice comes back to the same numbers.
        yaw: PI - (PI - (turn.yaw + PI)).rem_euclid(TAU),
        tilt: PI - turn.tilt,
        roll: 0.0,
    }
}

/// A view's size as the shared camera takes it.
fn units(size: Vec2) -> [f64; 2] {
    [f64::from(size.x), f64::from(size.y)]
}
