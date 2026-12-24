//! Bodies: the 3D shapes a Footprint carries.
//!
//! A Footprint's `bodies` is an ordered list, every entry drawn and exported. An
//! [`ExtrudedBody`] is a closed outline raised from a bottom to a top Z in a [`Material`],
//! all in the Footprint's own frame with Z measured from the board surface on its side, so
//! a Footprint placed on the bottom turns its Bodies over with it. A [`ModelBody`] places
//! one embedded Model.

mod model;

use std::borrow::Cow;
use std::fmt;

use reda_geom::{Bounds, Nm, Point, Vertex};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

use crate::Uuid;

pub use model::{
    ContactPads, ModelBody, ModelBox, ModelHash, ModelInfo, ModelUse, Native, NativeUse, Offset3,
    PinnedVariant, Rotation3, file_name_problem, is_digest,
};

/// One Body of a Footprint, tagged by `kind`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    /// One embedded Model, placed.
    Model(ModelBody),
    /// A closed outline raised from `bottom` to `top`.
    Extruded(ExtrudedBody),
}

impl Body {
    /// An Extruded Body as every Command, generator and import makes one, so that each has a
    /// native construction. `Err` says why it
    /// would have none. One in an older file that has none is still read as it is.
    pub fn extruded(
        uuid: Uuid,
        outline: BodyOutline,
        [bottom, top]: [Nm; 2],
        material: Material,
    ) -> Result<Body, String> {
        let body = ExtrudedBody {
            uuid,
            outline,
            bottom,
            top,
            material,
        };
        match body.no_solid() {
            Some(why) => Err(why),
            None => Ok(Body::Extruded(body)),
        }
    }

    pub fn uuid(&self) -> Uuid {
        match self {
            Body::Model(b) => b.uuid,
            Body::Extruded(b) => b.uuid,
        }
    }

    /// Its highest point above the board surface on the Footprint's side. A Model Body's
    /// comes from its Model's largest box, which `model` gives by hash; one whose Model is not at
    /// hand or draws nothing has none.
    pub fn top(&self, model: &dyn Fn(&ModelUse) -> Option<ModelInfo>) -> Option<Nm> {
        match self {
            Body::Model(b) => model(&b.uses())?.largest.map(|bounds| b.top(&bounds)),
            Body::Extruded(b) => Some(b.top),
        }
    }

    /// The Model it places, for a Model Body.
    pub fn model(&self) -> Option<&ModelHash> {
        match self {
            Body::Model(b) => Some(&b.model),
            Body::Extruded(_) => None,
        }
    }

    /// Its Model as it is drawn, for a Model Body.
    pub fn uses(&self) -> Option<ModelUse> {
        match self {
            Body::Model(b) => Some(b.uses()),
            Body::Extruded(_) => None,
        }
    }

    /// Why the row is not a valid Body, if it is not.
    pub fn problem(&self) -> Option<String> {
        match self {
            Body::Model(b) => b.problem(),
            Body::Extruded(b) => b.problem(),
        }
    }

    /// The Body moved by `by` in the board plane.
    pub fn translated(&self, by: Point) -> Body {
        match self {
            Body::Model(b) => Body::Model(b.translated(by)),
            Body::Extruded(b) => Body::Extruded(ExtrudedBody {
                outline: b.outline.translated(by),
                ..b.clone()
            }),
        }
    }
}

/// A closed outline raised from a bottom Z to a top Z, in a Material. Field order is the
/// on-disk key order.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExtrudedBody {
    pub uuid: Uuid,
    /// In Footprint coordinates.
    pub outline: BodyOutline,
    /// The standoff: how far above the board surface on the Footprint's side the Body
    /// starts. Negative reaches into or through the board, as a through-hole lead does.
    pub bottom: Nm,
    /// The Body's height above the board surface; above `bottom`.
    pub top: Nm,
    pub material: Material,
}

impl ExtrudedBody {
    /// Why it is not a valid Extruded Body, if it is not: a polygon needs three corners
    /// enclosing some area, a circle a positive radius, and the top lies above the bottom.
    pub fn problem(&self) -> Option<String> {
        let uuid = self.uuid;
        if let Some(why) = self.outline.problem() {
            return Some(format!("Body {uuid}: {why}"));
        }
        if self.top <= self.bottom {
            return Some(format!("Body {uuid}: its top must lie above its bottom"));
        }
        None
    }

    /// Why it has no native construction, if it has none: what [`problem`](Self::problem)
    /// says, or an outline that crosses itself, which older files may hold.
    pub fn no_solid(&self) -> Option<String> {
        let flat = || (self.top <= self.bottom).then(|| "its top must lie above its bottom".into());
        (self.outline.problem())
            .or_else(flat)
            .or_else(|| self.outline.crossing_problem())
    }
}

/// An Extruded Body's outline: a polygon, or a circle for a cylinder, written as a
/// graphic's shape is.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BodyOutline {
    /// A closed polygon through its corners.
    Polygon {
        points: Vec<Point>,
    },
    Circle {
        center: Point,
        radius: Nm,
    },
}

impl BodyOutline {
    /// Why it encloses no area, if it does not.
    pub fn problem(&self) -> Option<String> {
        match self {
            BodyOutline::Polygon { points } if points.len() < 3 => {
                Some("a polygon outline needs at least three points".into())
            }
            BodyOutline::Polygon { points } if twice_area(points) == 0 => {
                Some("a polygon outline must enclose some area".into())
            }
            BodyOutline::Circle { radius, .. } if radius.0 <= 0 => {
                Some("a circle outline's radius must be greater than zero".into())
            }
            _ => None,
        }
    }

    /// Where it first crosses or touches itself. Such an outline has no exact solid, so
    /// neither the 3D view nor a STEP file has the Body.
    pub fn crossing(&self) -> Option<Point> {
        match self {
            BodyOutline::Polygon { points } => {
                let corners: Vec<Vertex> = points.iter().map(|p| Vertex::at(*p)).collect();
                reda_geom::crossing(&corners)
            }
            BodyOutline::Circle { .. } => None,
        }
    }

    /// Why it makes no solid when it crosses itself.
    pub fn crossing_problem(&self) -> Option<String> {
        let at = self.crossing()?;
        let mm = |v: Nm| v.0 as f64 / 1e6;
        let (x, y) = (mm(at.x), mm(at.y));
        Some(format!(
            "the outline crosses or touches itself at ({x} mm, {y} mm)"
        ))
    }

    /// A box around it.
    pub fn bounds(&self) -> Option<Bounds> {
        match self {
            BodyOutline::Polygon { points } => Bounds::of_points(points.iter().copied()),
            BodyOutline::Circle { center, radius } => Some(Bounds::around(*center, *radius)),
        }
    }

    /// The outline moved by `by`.
    pub fn translated(&self, by: Point) -> BodyOutline {
        match self {
            BodyOutline::Polygon { points } => BodyOutline::Polygon {
                points: points.iter().map(|p| *p + by).collect(),
            },
            BodyOutline::Circle { center, radius } => BodyOutline::Circle {
                center: *center + by,
                radius: *radius,
            },
        }
    }
}

/// Twice the signed area of a polygon, in nm².
fn twice_area(points: &[Point]) -> i128 {
    let n = points.len();
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            a.x.0 as i128 * b.y.0 as i128 - b.x.0 as i128 * a.y.0 as i128
        })
        .sum()
}

/// The named colour and finish of an Extruded Body (bodies.md#materials): one of the
/// short list, or a custom colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Material {
    Named(NamedMaterial),
    /// `{colour: "#rrggbb"}`.
    Custom(CustomMaterial),
}

impl Material {
    pub const BLACK_PLASTIC: Material = Material::Named(NamedMaterial::BlackPlastic);

    /// A custom colour.
    pub fn colour(rgb: Rgb) -> Material {
        Material::Custom(CustomMaterial { colour: rgb })
    }
}

/// The Materials an Extruded Body may name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NamedMaterial {
    BlackPlastic,
    GreyPlastic,
    Tin,
    Gold,
    Copper,
    Ceramic,
    Glass,
}

impl NamedMaterial {
    pub const ALL: [NamedMaterial; 7] = [
        NamedMaterial::BlackPlastic,
        NamedMaterial::GreyPlastic,
        NamedMaterial::Tin,
        NamedMaterial::Gold,
        NamedMaterial::Copper,
        NamedMaterial::Ceramic,
        NamedMaterial::Glass,
    ];
}

/// A custom Material: just a colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CustomMaterial {
    pub colour: Rgb,
}

/// An opaque sRGB colour, written `#rrggbb` in lower case (either case reads).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub [u8; 3]);

impl Rgb {
    /// `#rrggbb` in either case, or why not.
    pub fn parse(text: &str) -> Result<Rgb, String> {
        let digits = text.strip_prefix('#').unwrap_or("");
        let bad = || format!("`{text}` is not a colour of the form #rrggbb");
        if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(bad());
        }
        let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).map_err(|_| bad());
        Ok(Rgb([byte(0)?, byte(2)?, byte(4)?]))
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Rgb, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Rgb;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a colour of the form \"#rrggbb\"")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Rgb, E> {
                Rgb::parse(v).map_err(E::custom)
            }
        }
        deserializer.deserialize_str(V)
    }
}

impl JsonSchema for Rgb {
    fn schema_name() -> Cow<'static, str> {
        "Rgb".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "An sRGB colour as `#rrggbb`.",
            "type": "string",
            "pattern": "^#[0-9a-fA-F]{6}$"
        })
    }
}
