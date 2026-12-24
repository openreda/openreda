//! The camera a 3D view and a Board Image look at a Scene through
//! (board-image.md#parameters-in-3d): a turntable
//! about the board's normal that tilts from straight above to straight below, looking at a
//! target point, in orthographic or perspective. The 3D view never rolls it; a view an agent
//! asks for by its up vector may.
//!
//! Coordinates are the Scene's: board millimetres, x and y as in 2D (y up), z up out of
//! the top. A view's size is in whatever units it is drawn in (egui points for the 3D
//! view, pixels for an image); the zoom is millimetres per unit.

pub use reda_model::FaceView;

use crate::scene::Bounds3;
use crate::vec3::{dist, dot, sub, unit};

/// The three-quarter view entering tilts to: turned a little and tilted towards the
/// board's front (−Y).
pub const THREE_QUARTER: Turn = Turn {
    yaw: -0.35,
    tilt: 0.67,
    roll: 0.0,
};
/// The vertical field of view of the 3D view in perspective.
pub const FIELD_OF_VIEW: f64 = 35.0 * std::f64::consts::PI / 180.0;
/// How much of the view a fitted box fills, its longer way.
pub const FIT_SHARE: f64 = 0.9;

/// How the view projects the board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Projection {
    #[default]
    Orthographic,
    Perspective,
}

impl Projection {
    /// The name Commands use: `orthographic` or `perspective`.
    pub fn name(self) -> &'static str {
        match self {
            Projection::Orthographic => "orthographic",
            Projection::Perspective => "perspective",
        }
    }

    pub fn from_name(name: &str) -> Option<Projection> {
        [Projection::Orthographic, Projection::Perspective]
            .into_iter()
            .find(|p| p.name() == name)
    }
}

/// Which way the camera faces: its turn about the board's normal, its tilt and its roll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    /// The turn about the board's normal (+z), radians; 0 has the board's +Y up on screen.
    pub yaw: f64,
    /// The tilt from straight above, radians: 0 looks straight down at the top, π
    /// straight up at the bottom.
    pub tilt: f64,
    /// How far up on screen leans to the left after that, radians; 0 keeps the board's normal
    /// upright.
    pub roll: f64,
}

/// The camera's axes in board coordinates: screen right, screen up, and the way it
/// looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Basis {
    pub right: [f64; 3],
    pub up: [f64; 3],
    pub forward: [f64; 3],
}

impl Turn {
    /// The way face view `face` faces. Bottom is the board turned over left to right, as
    /// 2D shows a board from below, so text on the bottom reads.
    pub fn of(face: FaceView) -> Turn {
        use std::f64::consts::{FRAC_PI_2, PI};
        let (yaw, tilt) = match face {
            FaceView::Top => (0.0, 0.0),
            FaceView::Bottom => (PI, PI),
            FaceView::Front => (0.0, FRAC_PI_2),
            FaceView::Back => (PI, FRAC_PI_2),
            FaceView::Left => (-FRAC_PI_2, FRAC_PI_2),
            FaceView::Right => (FRAC_PI_2, FRAC_PI_2),
            FaceView::ThreeQuarter => return THREE_QUARTER,
        };
        Turn {
            yaw,
            tilt,
            roll: 0.0,
        }
    }

    pub fn basis(self) -> Basis {
        let (sy, cy) = self.yaw.sin_cos();
        let (st, ct) = self.tilt.sin_cos();
        // At yaw 0: right +X; forward and up turn about X as the view tilts.
        let yaw = |v: [f64; 3]| [cy * v[0] - sy * v[1], sy * v[0] + cy * v[1], v[2]];
        let (right, up) = (yaw([1.0, 0.0, 0.0]), yaw([0.0, ct, st]));
        let (sr, cr) = self.roll.sin_cos();
        Basis {
            right: [0, 1, 2].map(|i| cr * right[i] + sr * up[i]),
            up: [0, 1, 2].map(|i| cr * up[i] - sr * right[i]),
            forward: yaw([0.0, st, -ct]),
        }
    }

    /// The turn that looks along `forward` with `up` as far up on screen as that allows;
    /// `None` when either is no direction or they are along one line.
    pub fn looking(forward: [f64; 3], up: [f64; 3]) -> Option<Turn> {
        let (forward, up) = (unit(forward)?, unit(up)?);
        let along = dot(up, forward);
        if along.abs() > 1.0 - 1e-9 {
            return None;
        }
        let tilt = (-forward[2]).clamp(-1.0, 1.0).acos();
        // Straight up or down there is no way to turn towards: the roll says it all.
        let yaw = match forward[0].hypot(forward[1]) > 1e-9 {
            true => (-forward[0]).atan2(forward[1]),
            false => 0.0,
        };
        let plain = Turn {
            yaw,
            tilt,
            roll: 0.0,
        };
        let b = plain.basis();
        let roll = (-dot(up, b.right)).atan2(dot(up, b.up));
        Some(Turn { roll, ..plain })
    }

    /// The turn that looks at the board as the 2D canvas does: straight down, or from
    /// below turned over left to right when the 2D canvas is `mirrored`.
    pub fn flat(mirrored: bool) -> Turn {
        if mirrored {
            Turn::of(FaceView::Bottom)
        } else {
            Turn::of(FaceView::Top)
        }
    }

    /// The turn `azimuth` degrees about the board's normal, from looking at its front
    /// (0) towards its right (90), and tilted to look down from `elevation` degrees
    /// above the board's plane (90 straight down at the top, −90 straight up at the
    /// bottom; clamped to that).
    pub fn from_angles(azimuth: f64, elevation: f64) -> Turn {
        Turn {
            yaw: azimuth.to_radians(),
            tilt: (90.0 - elevation.clamp(-90.0, 90.0)).to_radians(),
            roll: 0.0,
        }
    }

    /// The turn about the board's normal in degrees, as [`from_angles`](Self::from_angles)
    /// takes it, in (−180, 180].
    pub fn azimuth(self) -> f64 {
        let a = self.yaw.to_degrees().rem_euclid(360.0);
        let a = if a > 180.0 + 1e-9 { a - 360.0 } else { a };
        tidy(a)
    }

    /// The height of the eye above the board's plane, in degrees from −90 to 90.
    pub fn elevation(self) -> f64 {
        tidy(90.0 - self.tilt.to_degrees())
    }
}

/// `v` with a rounding error of a few ulps about a whole number taken off, so a face's
/// angles read as the whole degrees they are.
fn tidy(v: f64) -> f64 {
    let r = v.round();
    if (v - r).abs() < 1e-9 { r } else { v }
}

/// What a view looks at and how: the point it turns about, at its centre, which way it
/// faces, its zoom and its projection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub target: [f64; 3],
    pub turn: Turn,
    /// Millimetres per unit of the view's size, at the target's depth.
    pub mm_per_unit: f64,
    pub projection: Projection,
    /// The vertical field of view in perspective, in radians: [`FIELD_OF_VIEW`] in the 3D
    /// view.
    pub field_of_view: f64,
}

impl Camera {
    pub fn basis(&self) -> Basis {
        self.turn.basis()
    }

    /// The width and height (mm) of `bounds` (min, max) seen straight along `turn`, about
    /// its centre: what a fitted view's shape follows.
    pub fn extent(turn: Turn, bounds: Bounds3) -> [f64; 2] {
        let b = turn.basis();
        let centre = centre(bounds);
        let (mut w, mut h) = (0.0f64, 0.0f64);
        for c in corners(bounds) {
            let v = sub(c, centre);
            w = w.max(dot(v, b.right).abs());
            h = h.max(dot(v, b.up).abs());
        }
        [2.0 * w, 2.0 * h]
    }

    /// Looks at the middle of `bounds` (min, max), zoomed so all of it fits a view `size`
    /// units large with a margin, turned as it is now. In perspective the nearer corners
    /// show larger, so it zooms out until they fit too.
    pub fn fit(&mut self, size: [f64; 2], bounds: Bounds3) {
        let b = self.basis();
        self.target = centre(bounds);
        let (w, h) = (size[0].max(1.0), size[1].max(1.0));
        // In perspective the eye stands `mm * k` from the target.
        let k = h / 2.0 / (self.field_of_view / 2.0).tan();
        let mut mm = f64::MIN_POSITIVE;
        for c in corners(bounds) {
            let v = sub(c, self.target);
            let flat = (2.0 * dot(v, b.right).abs() / (FIT_SHARE * w))
                .max(2.0 * dot(v, b.up).abs() / (FIT_SHARE * h));
            // A corner `z` nearer than the target shows `d / (d + z)` larger: it fits when
            // `mm >= flat - z / k`.
            let need = match self.projection {
                Projection::Orthographic => flat,
                Projection::Perspective => flat - dot(v, b.forward) / k,
            };
            mm = mm.max(need);
        }
        self.mm_per_unit = mm;
    }

    /// How far the eye is from the target: in perspective the distance at which the
    /// field of view spans the zoom; in orthographic, far enough to see everything in
    /// `reach` mm of the target in front of it.
    fn eye_distance(&self, height: f64, reach: f64) -> f64 {
        match self.projection {
            Projection::Perspective => {
                self.mm_per_unit * height / 2.0 / (self.field_of_view / 2.0).tan()
            }
            Projection::Orthographic => reach + 1.0,
        }
    }

    /// Where the eye is in perspective, on a view `size` units large; `None` in
    /// orthographic, which looks along [`Basis::forward`] from everywhere.
    pub fn eye(&self, size: [f64; 2]) -> Option<[f64; 3]> {
        (self.projection == Projection::Perspective).then(|| {
            let d = self.eye_distance(size[1].max(1.0), 0.0);
            let forward = self.basis().forward;
            [0, 1, 2].map(|i| self.target[i] - forward[i] * d)
        })
    }

    /// Board millimetres to clip space (x and y −1..1, z 0..1 near to far), column-major,
    /// for a view `size` units large showing a scene within `bounds` (min, max).
    pub fn view_proj(&self, size: [f64; 2], bounds: Bounds3) -> [[f32; 4]; 4] {
        let (w, h) = (size[0].max(1.0), size[1].max(1.0));
        let b = self.basis();
        let reach = corners(bounds)
            .map(|c| dist(c, self.target))
            .fold(0.0, f64::max);
        let d = self.eye_distance(h, reach);
        let eye = [0, 1, 2].map(|i| self.target[i] - b.forward[i] * d);
        // The depth of every corner, so nothing of the scene is cut by near or far.
        let depths = corners(bounds).map(|c| dot(sub(c, eye), b.forward));
        let (lo, hi) = depths.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), z| {
            (lo.min(z), hi.max(z))
        });
        let margin = 1.0 + (hi - lo) * 0.01;
        let (mut near, far) = (lo - margin, hi + margin);
        // Rows of the view matrix: screen x, screen y, depth along forward.
        let view = [
            [b.right[0], b.right[1], b.right[2], -dot(b.right, eye)],
            [b.up[0], b.up[1], b.up[2], -dot(b.up, eye)],
            [
                b.forward[0],
                b.forward[1],
                b.forward[2],
                -dot(b.forward, eye),
            ],
        ];
        let rows: [[f64; 4]; 4] = match self.projection {
            Projection::Orthographic => {
                let (sx, sy) = (2.0 / (w * self.mm_per_unit), 2.0 / (h * self.mm_per_unit));
                let k = 1.0 / (far - near);
                [
                    view[0].map(|v| v * sx),
                    view[1].map(|v| v * sy),
                    [
                        view[2][0] * k,
                        view[2][1] * k,
                        view[2][2] * k,
                        (view[2][3] - near) * k,
                    ],
                    [0.0, 0.0, 0.0, 1.0],
                ]
            }
            Projection::Perspective => {
                near = near.max(d * 0.01);
                let t = 1.0 / (self.field_of_view / 2.0).tan();
                let (sx, sy) = (t * h / w, t);
                let a = far / (far - near);
                [
                    view[0].map(|v| v * sx),
                    view[1].map(|v| v * sy),
                    [
                        view[2][0] * a,
                        view[2][1] * a,
                        view[2][2] * a,
                        view[2][3] * a - near * a,
                    ],
                    view[2],
                ]
            }
        };
        // Column-major for the shader.
        std::array::from_fn(|c| std::array::from_fn(|r| rows[r][c] as f32))
    }

    /// The way towards the Studio's key light, from over the viewer's left shoulder, so faces
    /// read as the board turns.
    pub fn light(&self) -> [f32; 3] {
        let b = self.basis();
        [0, 1, 2].map(|i| (-0.79 * b.forward[i] + 0.52 * b.up[i] - 0.32 * b.right[i]) as f32)
    }

    /// The viewer as `reda-render`'s 3D pass takes them, on a view of `size` units: the way
    /// towards them and 0 in orthographic, the eye's position and 1 in perspective.
    pub fn viewer(&self, size: [f64; 2]) -> [f32; 4] {
        let (at, w) = match self.eye(size) {
            Some(eye) => (eye, 1.0),
            None => (self.basis().forward.map(|v| -v), 0.0),
        };
        [at[0] as f32, at[1] as f32, at[2] as f32, w]
    }
}

fn centre(bounds: Bounds3) -> [f64; 3] {
    [0, 1, 2].map(|i| (bounds.min[i] + bounds.max[i]) / 2.0)
}

fn corners(bounds: Bounds3) -> impl Iterator<Item = [f64; 3]> + Clone {
    (0..8).map(move |n| {
        [0, 1, 2].map(|i| match n >> i & 1 {
            0 => bounds.min[i],
            _ => bounds.max[i],
        })
    })
}
