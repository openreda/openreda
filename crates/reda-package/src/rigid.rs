//! Rigid placement of occurrences.
//! A chain of whole-nm
//! moves and quarter turns stays in integers, so it is exact however deep it nests.

use crate::geometry::{Frame, Instance, Point};
use crate::real::Real;

/// How far a frame's axes may be from unit length and square to each other.
pub(crate) const FRAME_TOLERANCE: f64 = 1e-12;

/// A rotation and a move in nm, taking a solid's coordinates to its parent's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rigid {
    /// Rows, as `rotation * point + translation`.
    pub rotation: [[f64; 3]; 3],
    pub translation: [f64; 3],
    /// The same in integers when nothing in it was rounded.
    pub(crate) exact: Option<([[i64; 3]; 3], [i64; 3])>,
}

impl Rigid {
    pub const IDENTITY: Rigid = Rigid {
        rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        translation: [0.0; 3],
        exact: Some(([[1, 0, 0], [0, 1, 0], [0, 0, 1]], [0; 3])),
    };

    fn of_exact(rotation: [[i64; 3]; 3], translation: [i64; 3]) -> Rigid {
        Rigid {
            rotation: rotation.map(|row| row.map(|v| v as f64)),
            translation: translation.map(|v| v as f64),
            exact: Some((rotation, translation)),
        }
    }

    /// A move by rounded numbers: `rotation`'s rows turn, then it goes by `translation` nm.
    pub fn moving(rotation: [[f64; 3]; 3], translation: [f64; 3]) -> Rigid {
        Rigid {
            rotation,
            translation,
            exact: None,
        }
    }

    /// A short occurrence: +90° about X when it is stood up, then `turn` quarter turns
    /// about Z, then the move.
    pub fn of_instance(i: &Instance) -> Rigid {
        let stood = match i.upright {
            // Y goes to Z, and Z to −Y.
            true => [[1, 0, 0], [0, 0, -1], [0, 1, 0]],
            false => [[1, 0, 0], [0, 1, 0], [0, 0, 1]],
        };
        let (s, c) = [(0, 1), (1, 0), (0, -1), (-1, 0)][usize::from(i.turn % 4)];
        let turn = [[c, -s, 0], [s, c, 0], [0, 0, 1]];
        Rigid::of_exact(product(&turn, &stood), i.nm)
    }

    /// Any rigid frame, its Z the cross product of X and Y.
    pub fn of_frame(f: &Frame) -> Rigid {
        let columns = |x: [f64; 3], y: [f64; 3]| {
            let z = cross(x, y);
            [0, 1, 2].map(|i| [x[i], y[i], z[i]])
        };
        let whole = |p: &Point<3>| -> Option<[i64; 3]> {
            let [a, b, c] = &p.0;
            Some([whole(a)?, whole(b)?, whole(c)?])
        };
        if let (Some(origin), Some(x), Some(y)) = (whole(&f.origin), whole(&f.x), whole(&f.y)) {
            let real = |v: [i64; 3]| v.map(|v| v as f64);
            // Whole-number unit axes are quarter turns, so their product is whole too.
            return Rigid::of_exact(
                columns(real(x), real(y)).map(|row| row.map(|v| v as i64)),
                origin,
            );
        }
        Rigid {
            rotation: columns(f.x.f64(), f.y.f64()),
            translation: f.origin.f64(),
            exact: None,
        }
    }

    /// This placement of something already placed by `inner`: `inner` is applied first.
    pub fn compose(&self, inner: &Rigid) -> Rigid {
        if let (Some((r, t)), Some((ri, ti))) = (&self.exact, &inner.exact) {
            let moved: [i64; 3] = std::array::from_fn(|i| {
                (0..3).fold(t[i], |sum, k| {
                    sum.saturating_add(r[i][k].saturating_mul(ti[k]))
                })
            });
            return Rigid::of_exact(product(r, ri), moved);
        }
        let r = &self.rotation;
        Rigid {
            rotation: std::array::from_fn(|i| {
                std::array::from_fn(|j| (0..3).map(|k| r[i][k] * inner.rotation[k][j]).sum())
            }),
            translation: self.apply(inner.translation),
            exact: None,
        }
    }

    /// Where `point` goes, in nm.
    pub fn apply(&self, point: [f64; 3]) -> [f64; 3] {
        let turned = self.apply_vector(point);
        std::array::from_fn(|i| turned[i] + self.translation[i])
    }

    /// `vector`, turned.
    pub fn apply_vector(&self, vector: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|i| (0..3).map(|k| self.rotation[i][k] * vector[k]).sum())
    }

    /// Whether it is whole-nm moves and quarter turns, with nothing rounded.
    pub fn is_exact(&self) -> bool {
        self.exact.is_some()
    }
}

fn product(a: &[[i64; 3]; 3], b: &[[i64; 3]; 3]) -> [[i64; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

/// The value as an integer when it is one, whichever way it is written.
pub(crate) fn whole(value: &Real) -> Option<i64> {
    if let Some(i) = value.int() {
        return Some(i);
    }
    let v = value.f64();
    (matches!(value, Real::Bits(_)) && v.fract() == 0.0 && v.abs() < 9e15).then_some(v as i64)
}

pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// How far `x` and `y` are from square unit axes.
pub(crate) fn residual(x: [f64; 3], y: [f64; 3]) -> f64 {
    let off = [dot(x, x) - 1.0, dot(y, y) - 1.0, dot(x, y)];
    off.iter().fold(0.0, |worst, v| worst.max(v.abs()))
}
