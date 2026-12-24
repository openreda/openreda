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
// lowercase hex digits (`is_digest`). It reads as a `&str`; in files and Command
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
    /// The Model's hash, as 64 lowercase hex digits: SHA-256 over its uncompressed STEP
    /// text, or over the `package.json` of a `native` one. A STEP Model is
    /// `models/<model>.stpz` beside the Library's `footprints/`, or in the Project's
    /// `models/` for a Document's copy.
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
    /// Set for one of REDA's own Models, left out for STEP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<Native>,
}

/// What a Model Body keeps of a native Model besides its place: which Model it is, what of
/// it is shown, and which Pads its contacts are soldered to. `model` is then the SHA-256
/// of its `package.json`, which pins everything else of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Native {
    /// The Model's own UUID, the same over all its revisions.
    pub id: Uuid,
    /// The Named configuration shown, unless the Component chooses another.
    pub configuration: Uuid,
    /// The finishes at hand, sorted by UUID.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<PinnedVariant>,
    /// The finish shown, one of `variants`; the base finish when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<Uuid>,
    /// The Pads each contact is soldered to, sorted by contact. A contact that is not here
    /// has no Pad yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<ContactPads>,
}

/// A finish of a native Model, held to one revision.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct PinnedVariant {
    pub id: Uuid,
    /// The SHA-256 of its record.
    pub record: ModelHash,
}

/// The Pads one contact of a native Model is soldered to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContactPads {
    pub contact: Uuid,
    /// UUIDs of the Footprint's Pads, sorted.
    pub pads: Vec<Uuid>,
}

impl Native {
    /// Why it is not valid, if it is not.
    fn problem(&self) -> Option<String> {
        if !self.variants.is_sorted_by(|a, b| a.id < b.id) {
            return Some("its finishes are not sorted, or repeat".into());
        }
        if let Some(bad) = self.variants.iter().find(|v| !is_digest(&v.record)) {
            return Some(format!(
                "the record of finish {} is not a SHA-256 hash",
                bad.id
            ));
        }
        if let Some(finish) = self.finish
            && !self.variants.iter().any(|v| v.id == finish)
        {
            return Some(format!("its finish {finish} is not one it has"));
        }
        if !self.contacts.is_sorted_by(|a, b| a.contact < b.contact) {
            return Some("its contacts are not sorted, or repeat".into());
        }
        let bad = (self.contacts.iter())
            .find(|c| c.pads.is_empty() || !c.pads.is_sorted_by(|a, b| a < b));
        bad.map(|c| format!("the Pads of contact {} are none, or not sorted", c.contact))
    }

    /// The finish shown, with its record.
    pub fn finish(&self) -> Option<&PinnedVariant> {
        self.variants.iter().find(|v| Some(v.id) == self.finish)
    }
}

/// A Model as it is drawn: which one, and for a native Model in which configuration and finish. Two
/// Bodies with the same use share one mesh.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModelUse {
    pub model: ModelHash,
    /// `None` for STEP.
    pub native: Option<NativeUse>,
}

/// The configuration and finish of a native Model.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NativeUse {
    pub configuration: Uuid,
    pub finish: Option<PinnedVariant>,
}

impl NativeUse {
    /// The record of a chosen finish that the Body doesn't list: no file has this digest.
    pub const GONE: &str = "";
}

impl ModelUse {
    /// STEP Model `hash`.
    pub fn step(hash: impl Into<ModelHash>) -> ModelUse {
        ModelUse {
            model: hash.into(),
            native: None,
        }
    }
}

impl From<ModelHash> for ModelUse {
    fn from(hash: ModelHash) -> ModelUse {
        ModelUse::step(hash)
    }
}

impl From<&str> for ModelUse {
    fn from(hash: &str) -> ModelUse {
        ModelUse::step(hash)
    }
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
    /// The box around what it draws; `None` when it parses but draws nothing, which
    /// `model_unreadable` reports.
    pub bounds: Option<ModelBox>,
    /// The same, as large as the part's drawing allows where the Model records that. Heights
    /// are checked with it.
    pub largest: Option<ModelBox>,
}

impl ModelInfo {
    /// Of a Model that records no more than its own size.
    pub fn sized(bounds: Option<ModelBox>) -> ModelInfo {
        ModelInfo {
            bounds,
            largest: bounds,
        }
    }
}

/// Whether `text` is a SHA-256 as REDA writes and compares it, such as the name of a Model
/// or a record: 64 lowercase hex digits.
pub fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl ModelBody {
    /// Why it is not a valid Model Body, if it is not.
    pub fn problem(&self) -> Option<String> {
        let uuid = self.uuid;
        if !is_digest(&self.model) {
            return Some(format!(
                "Body {uuid}: its model `{}` is not a SHA-256 hash in lowercase hex",
                self.model
            ));
        }
        if let Some(why) = file_name_problem(&self.file_name) {
            return Some(format!("Body {uuid}: {why}"));
        }
        let why = self.native.as_ref().and_then(Native::problem)?;
        Some(format!("Body {uuid}: {why}"))
    }

    /// Its Model as it is drawn here.
    pub fn uses(&self) -> ModelUse {
        ModelUse {
            model: self.model.clone(),
            native: self.native.as_ref().map(|n| NativeUse {
                configuration: n.configuration,
                finish: n.finish().cloned(),
            }),
        }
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
