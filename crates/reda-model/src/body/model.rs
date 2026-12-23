//! Model Bodies: one embedded Model placed on a Footprint.
//!
//! A Model is a STEP file embedded in a Library or Project as `models/<hash>.stpz`, named
//! by the SHA-256 of its uncompressed STEP text. A [`ModelBody`] names it by that hash and
//! places it in the Footprint's frame by an offset and a rotation; it has no scale.

use reda_geom::{Millideg, Nm, Point};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::Material;
use crate::Uuid;

// The name of an embedded Model: SHA-256 over its uncompressed STEP text, as 64
// lowercase hex digits (`is_model_hash`). It reads as a `&str`; in files and Command
// params it is a plain string.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
#[schemars(inline)]
pub struct ModelHash(String);

impl ModelHash {
    pub fn new(hash: impl Into<String>) -> ModelHash {
        ModelHash(hash.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for ModelHash {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for ModelHash {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ModelHash {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ModelHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for ModelHash {
    fn from(hash: String) -> ModelHash {
        ModelHash(hash)
    }
}

impl From<ModelHash> for String {
    fn from(hash: ModelHash) -> String {
        hash.0
    }
}

impl From<&str> for ModelHash {
    fn from(hash: &str) -> ModelHash {
        ModelHash(hash.to_owned())
    }
}

impl PartialEq<str> for ModelHash {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<String> for ModelHash {
    fn eq(&self, other: &String) -> bool {
        &self.0 == other
    }
}

impl PartialEq<&str> for ModelHash {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// One embedded Model, placed on the Footprint. Field order is the on-disk key order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelBody {
    pub uuid: Uuid,
    /// The Model's hash: SHA-256 over its uncompressed STEP text, as 64 lowercase hex
    /// digits. The Model is `models/<model>.stpz` beside the Library's `footprints/`, or
    /// in the Project's `models/` for a Document's copy.
    pub model: ModelHash,
    /// The name of the file the Model was attached from, for display.
    pub file_name: String,
    /// Where the Model's origin goes, in nm: x and y in the Footprint's frame, z from the
    /// board surface on the Footprint's side.
    pub offset: Offset3,
    /// The Model's rotation about the Footprint's fixed axes, in millidegrees, applied as
    /// KiCad applies a footprint model's `(rotate (xyz …))`: see
    /// [`ModelBody::rotation_matrix`].
    pub rotation: Rotation3,
    /// Overrides every colour of the Model, for Models that carry none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<Material>,
}

/// A 3D offset, in nm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Offset3 {
    pub x: Nm,
    pub y: Nm,
    pub z: Nm,
}

/// A rotation about the x, y and z axes, in millidegrees.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rotation3 {
    pub x: Millideg,
    pub y: Millideg,
    pub z: Millideg,
}

/// The box around everything a Model draws, in its own coordinates, in mm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelBox {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl ModelBox {
    /// Its eight corners.
    pub fn corners(&self) -> [[f64; 3]; 8] {
        let (a, b) = (self.min, self.max);
        std::array::from_fn(|i| {
            [
                if i & 1 == 0 { a[0] } else { b[0] },
                if i & 2 == 0 { a[1] } else { b[1] },
                if i & 4 == 0 { a[2] } else { b[2] },
            ]
        })
    }
}

/// What is known of an embedded Model once it has been read and meshed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelInfo {
    /// The box around what it draws; `None` when it parses but draws nothing, so the
    /// Footprint shows its Stand-in Body and `model_unreadable` reports it.
    pub bounds: Option<ModelBox>,
}

/// Whether `text` can name a Model: 64 lowercase hex digits.
pub fn is_model_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl ModelBody {
    /// Why it is not a valid Model Body, if it is not.
    pub fn problem(&self) -> Option<String> {
        let uuid = self.uuid;
        if !is_model_hash(&self.model) {
            return Some(format!(
                "Body {uuid}: its model `{}` is not a SHA-256 hash in lowercase hex",
                self.model
            ));
        }
        if let Some(why) = file_name_problem(&self.file_name) {
            return Some(format!("Body {uuid}: {why}"));
        }
        None
    }

    /// The rotation that takes Model coordinates into the Footprint's frame, in KiCad's
    /// convention for a footprint model: a point is turned about x by −`rotation.x`
    /// first, then about y by −`rotation.y`, then about z by −`rotation.z`, all about the
    /// fixed axes: the matrix is Rz(−z) · Ry(−y) · Rx(−x). So a KiCad `(rotate (xyz …))`
    /// carries across unchanged.
    pub fn rotation_matrix(&self) -> [[f64; 3]; 3] {
        let rad = |a: Millideg| -(a.0 as f64 / 1000.0).to_radians();
        let (x, y, z) = (
            rad(self.rotation.x),
            rad(self.rotation.y),
            rad(self.rotation.z),
        );
        let (sx, cx) = x.sin_cos();
        let (sy, cy) = y.sin_cos();
        let (sz, cz) = z.sin_cos();
        let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
        let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
        let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
        mul(&rz, &mul(&ry, &rx))
    }

    /// The rotation, to the nearest millidegree, whose [`ModelBody::rotation_matrix`] is
    /// `m` (a proper rotation): each angle in (−180°, 180°], y within ±90°. Where y is a
    /// quarter turn, so x and z turn about the same axis, x is 0.
    pub fn rotation_of(m: &[[f64; 3]; 3]) -> Rotation3 {
        // m = Rz(γ) · Ry(β) · Rx(α), with each angle the negated rotation.
        let sin_beta = (-m[2][0]).clamp(-1.0, 1.0);
        let beta = sin_beta.asin();
        let (alpha, gamma) = if beta.cos() < 1e-9 {
            (0.0, (-m[0][1]).atan2(m[1][1]))
        } else {
            (m[2][1].atan2(m[2][2]), m[1][0].atan2(m[0][0]))
        };
        let angle = |a: f64| {
            let mut milli = (-a.to_degrees() * 1000.0).round() as i64;
            milli = milli.rem_euclid(360_000);
            if milli > 180_000 {
                milli -= 360_000;
            }
            Millideg(milli)
        };
        Rotation3 {
            x: angle(alpha),
            y: angle(beta),
            z: angle(gamma),
        }
    }

    /// The offset, in mm.
    pub fn translation(&self) -> [f64; 3] {
        let mm = |n: Nm| n.0 as f64 / 1e6;
        [mm(self.offset.x), mm(self.offset.y), mm(self.offset.z)]
    }

    /// A point of the Model (mm) in the Footprint's frame (mm, z from the board surface).
    pub fn place(&self, p: [f64; 3]) -> [f64; 3] {
        let r = self.rotation_matrix();
        let t = self.translation();
        std::array::from_fn(|i| r[i][0] * p[0] + r[i][1] * p[1] + r[i][2] * p[2] + t[i])
    }

    /// The highest the Model reaches above the board surface, placed, from the box
    /// around it: exact for quarter-turn rotations, at most the box's corner otherwise.
    pub fn top(&self, bounds: &ModelBox) -> Nm {
        let top = bounds
            .corners()
            .iter()
            .map(|c| self.place(*c)[2])
            .fold(f64::NEG_INFINITY, f64::max);
        Nm((top * 1e6).round() as i64)
    }

    /// The Body with its offset moved by `by` in the board plane.
    pub fn translated(&self, by: Point) -> ModelBody {
        let mut moved = self.clone();
        moved.offset.x = moved.offset.x + by.x;
        moved.offset.y = moved.offset.y + by.y;
        moved
    }
}

/// Why `name` cannot be a Model Body's file name, if it cannot.
pub fn file_name_problem(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return Some("its file name is empty".into());
    }
    if name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return Some(format!("its file name `{name}` must be a bare file name"));
    }
    None
}

fn mul(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}
