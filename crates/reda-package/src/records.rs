//! The rows of the other Documents: the manifest, contacts, configurations, surface
//! regions, materials, evidence and variants, in both formats.

use std::collections::BTreeMap;

use reda_model::Uuid;
use serde::Deserialize;

use crate::geometry::{Corner, Point, Span};
use crate::real::Real;

/// The row of `package.json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    pub id: Uuid,
    /// The geometry tolerance, in nm.
    pub tolerance: i64,
    pub required: Vec<String>,
    /// The digest of each of the other six Documents, by table.
    pub files: BTreeMap<String, String>,
    /// The digest of the source manifest it was built from.
    pub inputs: String,
    #[serde(default)]
    pub resources: Vec<Resource>,
}

/// A resource the package carries.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Resource {
    pub hash: String,
    pub mime: String,
    pub license: String,
    pub evidence: Uuid,
    pub bytes: u64,
}

/// A Named configuration of the Model.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Configuration {
    pub id: Uuid,
    pub name: String,
    pub roots: Vec<Uuid>,
    /// The largest size the drawing allows, where it is above the modelled one.
    pub maximum: Option<Maximum>,
}

/// Sizes in nm: along X, along Y and above the seating plane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Maximum {
    pub length: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
}

/// A physical contact.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Contact {
    pub id: Uuid,
    pub number: String,
    /// One per configuration it is in.
    pub seats: Vec<Seat>,
}

/// Where a contact touches the board in one configuration.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Seat {
    pub state: Uuid,
    /// The occurrences from a root down to the one that places the solid.
    pub path: Vec<Uuid>,
    /// In the solid's own coordinates, in nm.
    pub seat: Point<3>,
    pub region: Uuid,
}

/// A row of `surfaces.json`: part of a solid's surface, or print on it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Region {
    pub id: Uuid,
    pub solid: Uuid,
    /// Its finish; `None` for a `layout` or `sequence`, which draw nothing themselves.
    pub material: Option<Uuid>,
    /// The evidence of a manufacturer's logo.
    pub logo: Option<Uuid>,
    /// The short name a family finds it by.
    pub role: Option<String>,
    pub profile: Option<Profile>,
    pub band: Option<Band>,
    #[serde(flatten)]
    pub scope: Scope,
}

impl Region {
    /// Whether it is part of the solid's own surface, rather than print or a place for it.
    pub fn is_surface(&self) -> bool {
        matches!(
            self.scope,
            Scope::All {} | Scope::Halfspace { .. } | Scope::Partition { .. }
        )
    }

    /// The region it lies on, for print.
    pub fn anchor(&self) -> Option<Uuid> {
        match &self.scope {
            Scope::Art { anchor, .. }
            | Scope::Mark { anchor, .. }
            | Scope::Mesh { anchor, .. }
            | Scope::Layout { anchor, .. }
            | Scope::Ring { anchor, .. } => Some(*anchor),
            _ => None,
        }
    }

    /// The wall print goes round, for print that isn't on a flat face.
    pub fn wall(&self) -> Option<&Wall> {
        match &self.scope {
            Scope::Mark { wall, .. } | Scope::Layout { wall, .. } => wall.as_ref(),
            _ => None,
        }
    }
}

/// The cylindrical wall print lies on. Its chart runs round the wall, counter-clockwise about
/// `axis`, and along `axis`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Wall {
    /// A point of the axis, in the solid's coordinates: where the way along starts.
    pub origin: Point<3>,
    pub axis: Point<3>,
    /// Where the way round starts, in millidegrees, as a ring's `start`.
    pub start: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "scope", rename_all = "camelCase")]
pub enum Scope {
    /// Everything no other region of the solid takes.
    All {},
    /// Where normal · point is at most the fourth number.
    Halfspace { plane: Point<4> },
    /// Parts of faces, trimmed.
    Partition { pieces: Vec<Piece> },
    /// Ink round a cylinder.
    Wrap {
        size: [i64; 2],
        start: i64,
        offset: i64,
        layer: Option<i64>,
    },
    /// Ink round any turned body.
    Ring {
        anchor: Uuid,
        origin: Point<3>,
        axis: Point<3>,
        offset: i64,
        length: i64,
        start: Option<i64>,
        sweep: Option<i64>,
        layer: Option<i64>,
    },
    /// One authored triangle.
    Detail {
        face: Uuid,
        corners: Box<[Point<5>; 3]>,
        normal: Point<3>,
    },
    /// A picture.
    Art {
        anchor: Uuid,
        art: String,
        size: [i64; 2],
        angle: i64,
        origin: Point<2>,
        layer: i64,
    },
    /// Flat shapes of ink, in the chart a `layout` has.
    Mark {
        anchor: Uuid,
        wall: Option<Wall>,
        layer: i64,
        /// The outline, then the holes in it, each counter-clockwise as a prism's profile.
        loops: Vec<Vec<Corner>>,
    },
    /// Authored triangles.
    Mesh {
        anchor: Uuid,
        layer: i64,
        triangles: Vec<[MeshCorner; 3]>,
    },
    /// A box that text can go in.
    Layout {
        anchor: Uuid,
        wall: Option<Wall>,
        origin: Point<2>,
        angle: i64,
        size: [i64; 2],
        letter: i64,
        /// How wide the letters are, and how far each is from the next one's place; the
        /// font's own when absent.
        width: Option<i64>,
        pitch: Option<i64>,
        align: (String, String),
        layer: i64,
    },
    /// The colour bands that name it.
    Sequence {},
}

impl Scope {
    /// Its `scope`, as written.
    pub fn name(&self) -> &'static str {
        match self {
            Scope::All {} => "all",
            Scope::Halfspace { .. } => "halfspace",
            Scope::Partition { .. } => "partition",
            Scope::Wrap { .. } => "wrap",
            Scope::Ring { .. } => "ring",
            Scope::Detail { .. } => "detail",
            Scope::Art { .. } => "art",
            Scope::Mark { .. } => "mark",
            Scope::Mesh { .. } => "mesh",
            Scope::Layout { .. } => "layout",
            Scope::Sequence {} => "sequence",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Piece {
    pub face: Uuid,
    /// The part of the face; the whole face when empty.
    pub loops: Vec<Vec<Span>>,
    pub chart: Point<6>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MeshCorner {
    pub face: Uuid,
    pub uv: Point<2>,
    pub offset: Real,
    pub texture: Point<2>,
    pub normal: Point<3>,
    pub tangent: Point<4>,
}

/// One slot of a sequence of colour bands.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Band {
    pub sequence: Uuid,
    pub index: u32,
    pub palette: Vec<PaletteEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PaletteEntry {
    pub colour: String,
    pub material: Uuid,
}

/// How paint sits on what is under it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Profile {
    pub mode: ProfileMode,
    pub thickness: i64,
    pub edge: i64,
    pub smoothing: i64,
    pub source: Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProfileMode {
    Conformal,
    Levelling,
    Recessed,
}

/// Where a value comes from.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Source {
    pub kind: SourceKind,
    pub evidence: Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    Manufacturer,
    Measured,
    Illustrative,
}

/// A row of `materials.json`. Percentages are 0 to 100, colours linear sRGB.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Material {
    pub id: Uuid,
    /// What it is made of: one of [`crate::kind`]'s. It doesn't change how it is drawn.
    pub kind: Option<String>,
    pub base: Point<3>,
    pub rough: Real,
    pub metal: Real,
    pub transmission: Option<Real>,
    pub ior: Option<Real>,
    pub attenuation: Option<Point<3>>,
    pub distance: Option<i64>,
    pub coat: Option<Point<2>>,
    pub emission: Option<Point<3>>,
    pub anisotropy: Option<Point<2>>,
    pub opacity: Option<Real>,
    #[serde(default)]
    pub maps: BTreeMap<String, Map>,
    pub normal_scale: Option<Real>,
    pub profile: Option<Profile>,
    pub height: Option<Height>,
    pub texture: Option<Texture>,
}

/// A picture that varies one channel.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Map {
    pub resource: String,
    pub space: String,
    pub wrap: String,
    pub filter: String,
    pub channel: String,
    pub transform: Point<6>,
}

/// A height image.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Height {
    pub resource: String,
    pub low: i64,
    pub high: i64,
    pub source: Source,
    pub wrap: String,
    pub transform: Point<6>,
}

/// A procedural texture.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Texture {
    pub resource: String,
    pub source: Source,
}

/// A row of `evidence.json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Evidence {
    pub id: Uuid,
    pub maker: String,
    pub document: String,
    pub title: String,
    pub revision: String,
    pub url: String,
    pub drawing: String,
    /// The order codes it applies to, in evidence 1; evidence 2 keeps them on the Part.
    #[serde(default)]
    pub orders: Vec<String>,
    pub claims: Vec<String>,
    pub sha256: Option<String>,
    #[serde(default)]
    pub values: Vec<Reading>,
}

/// A value read from a drawing.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Reading {
    pub name: String,
    pub unit: String,
    pub page: String,
    pub place: String,
    pub min: Option<String>,
    pub typ: Option<String>,
    pub nominal: Option<String>,
    pub max: Option<String>,
    pub basic: Option<String>,
    pub conditions: Option<String>,
}

/// The row of a `variants/<uuid>.json`: one Part's appearance on the shape.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Variant {
    pub id: Uuid,
    pub shape: Uuid,
    /// The digest of the `package.json` it was made for.
    pub revision: String,
    pub evidence: Vec<Uuid>,
    pub bindings: Vec<Binding>,
    /// What people call the finish, in format 2.
    pub name: Option<String>,
    /// The order code, in format 1.
    pub order: Option<String>,
    /// The Part, in format 2.
    pub part: Option<Uuid>,
    /// The marking rows that apply, in format 2.
    #[serde(default)]
    pub markings: Vec<Uuid>,
}

/// Another finish for one region of one occurrence.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Binding {
    pub state: Uuid,
    pub path: Vec<Uuid>,
    pub region: Uuid,
    pub material: Uuid,
}
