//! EasyEDA's model placement folded into a Model Body's offset and rotation
//! (easyeda-import.md#placement).
//!
//! EasyEDA places a model by `OFFSET × rotateZXY(rotZ, rotX, rotY) × scale(size / extent)
//! × translate(−cx, −cy, −bz)`: it moves the model's bottom-centre (X/Y midpoints, lowest
//! Z) to the origin, stretches it to `size`, turns it about Y, then X, then Z, and moves it
//! by the offset. A Model Body has no scale, so the fold:
//!
//! 1. takes the model's box (which the caller reads through `reda-step`);
//! 2. turns EasyEDA's rotation into the Model Body's, whose matrix is Rz(−z)·Ry(−y)·Rx(−x)
//!    (KiCad's convention), rounded to millidegrees;
//! 3. folds `−(cx, cy, bz)`, turned by that rotation, into the offset, so the model's box
//!    centre lands exactly where EasyEDA puts it;
//! 4. compares `size / extent` per axis, skipping an axis whose size is 0, and reports any
//!    ratio more than 2 % from 1. The scale itself is dropped.
//!
//! Every family's reader fills an [`EasyedaTransform`] in REDA's frame (mm, y up, angles
//! counter-clockwise positive), so the fold is shared.

use reda_model::geom::{Millideg, Nm};
use reda_model::{ModelBody, ModelBox, Offset3, Rotation3, Uuid};

use crate::report::{Axis, ScaleMismatch};

/// How far `size / extent` may be from 1 before it is reported.
pub const SCALE_TOLERANCE: f64 = 0.02;

/// How EasyEDA places a model, in REDA's Footprint frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EasyedaTransform {
    /// The size EasyEDA fits the model to on x, y and z, in mm; 0 leaves that axis out
    /// of the comparison (Pro's "auto-fit height", and Std's z).
    pub size: [f64; 3],
    /// `rotX`, `rotY`, `rotZ` in degrees, applied as `rotateZXY(rotZ, rotX, rotY)`: about
    /// y first, then x, then z, counter-clockwise looking down each axis.
    pub rotation: [f64; 3],
    /// Where the model's bottom-centre goes, in mm, y up.
    pub offset: [f64; 3],
}

impl EasyedaTransform {
    /// The transform that places nothing: no size, no turn, no offset.
    pub const NONE: EasyedaTransform = EasyedaTransform {
        size: [0.0; 3],
        rotation: [0.0; 3],
        offset: [0.0; 3],
    };

    /// A Pro device's `3D Model Transform`: `sizeX,sizeY,sizeZ,rotZ,rotX,rotY,offX,offY,
    /// offZ`, sizes and offsets in mil, angles in degrees, y down. `None` unless it is nine
    /// numbers.
    pub fn from_pro(text: &str) -> Option<EasyedaTransform> {
        let v = crate::number::list(text).filter(|v| v.len() == 9)?;
        let mm = |mil: f64| mil * crate::number::PRO_FOOTPRINT_UNIT / 1e6;
        Some(EasyedaTransform {
            size: [mm(v[0].abs()), mm(v[1].abs()), mm(v[2].abs())],
            rotation: [v[4], v[5], v[3]],
            offset: [mm(v[6]), -mm(v[7]), mm(v[8])],
        })
    }
}

/// A Model Body's placement folded from an [`EasyedaTransform`].
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub offset: Offset3,
    pub rotation: Rotation3,
    /// Axes whose `size / extent` is more than 2 % from 1.
    pub mismatches: Vec<ScaleMismatch>,
}

type M3 = [[f64; 3]; 3];

fn mul(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

fn apply(m: &M3, p: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2])
}

/// EasyEDA's rotation matrix, Rz(rotZ)·Rx(rotX)·Ry(rotY), from degrees.
fn easyeda_matrix(rotation: [f64; 3]) -> M3 {
    let [x, y, z] = rotation.map(f64::to_radians);
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    mul(&rz, &mul(&rx, &ry))
}

/// The Model Body rotation whose matrix Rz(−z)·Ry(−y)·Rx(−x) is `m`, in millidegrees.
fn body_rotation(m: &M3) -> Rotation3 {
    // m = Rz(g)·Ry(b)·Rx(a) with a = −x, b = −y, g = −z.
    let sb = (-m[2][0]).clamp(-1.0, 1.0);
    let b = sb.asin();
    let (a, g) = if sb.abs() > 1.0 - 1e-12 {
        // Gimbal lock: only a + g (or g − a) is fixed; take a = 0.
        (0.0, (-m[0][1]).atan2(m[1][1]))
    } else {
        (m[2][1].atan2(m[2][2]), m[1][0].atan2(m[0][0]))
    };
    let milli = |radians: f64| {
        let degrees = -radians.to_degrees();
        let mut v = (degrees * 1000.0).round() as i64;
        if v <= -180_000 {
            v += 360_000;
        }
        Millideg(v)
    };
    Rotation3 {
        x: milli(a),
        y: milli(b),
        z: milli(g),
    }
}

fn body_matrix(rotation: Rotation3) -> M3 {
    ModelBody {
        uuid: Uuid::NIL,
        model: Default::default(),
        file_name: String::new(),
        offset: Offset3::default(),
        rotation,
        material: None,
        native: None,
    }
    .rotation_matrix()
}

/// Folds `t` into a Model Body's offset and rotation for a model whose box is `bounds`
/// (in its own mm coordinates); a model that draws nothing has no box, and is placed as
/// if it sat bottom-centred already.
pub fn place(t: &EasyedaTransform, bounds: Option<&ModelBox>) -> Placed {
    let rotation = body_rotation(&easyeda_matrix(t.rotation));
    let m = body_matrix(rotation);
    let centre = bounds.map_or([0.0; 3], |b| {
        [
            (b.min[0] + b.max[0]) / 2.0,
            (b.min[1] + b.max[1]) / 2.0,
            b.min[2],
        ]
    });
    let turned = apply(&m, centre);
    let nm = |mm: f64| Nm((mm * 1e6).round() as i64);
    let offset = Offset3 {
        x: nm(t.offset[0] - turned[0]),
        y: nm(t.offset[1] - turned[1]),
        z: nm(t.offset[2] - turned[2]),
    };
    let mut mismatches = Vec::new();
    if let Some(b) = bounds {
        for (i, axis) in [Axis::X, Axis::Y, Axis::Z].into_iter().enumerate() {
            let (size, extent) = (t.size[i], b.max[i] - b.min[i]);
            if size <= 0.0 || extent <= 0.0 {
                continue;
            }
            let ratio = size / extent;
            if (ratio - 1.0).abs() > SCALE_TOLERANCE {
                mismatches.push(ScaleMismatch {
                    axis,
                    ratio,
                    size,
                    extent,
                });
            }
        }
    }
    Placed {
        offset,
        rotation,
        mismatches,
    }
}
