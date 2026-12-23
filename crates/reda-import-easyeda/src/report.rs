//! What an EasyEDA import reports (easyeda-import.md#dialog-report-and-provenance):
//! dropped layers and primitives with counts, anchor-Pad substitutions, the Courtyard
//! note, where `height` came from, the Model (or that it is missing, by title) and any
//! scale mismatches.

use reda_model::geom::Nm;
use schemars::JsonSchema;
use serde::Serialize;

/// The import's report, which `library.import_part` returns.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Report {
    /// Layers and primitives REDA's elements do not have, in the order first met.
    pub dropped: Vec<Dropped>,
    /// The numbers of POLYGON Pads imported as their anchor Pad.
    pub anchor_pads: Vec<String>,
    /// How the Courtyard was made.
    pub courtyard: String,
    pub height: Height,
    /// The device's 3D model, when it names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelReport>,
    /// Everything else that could not be carried over exactly, in file order.
    pub warnings: Vec<String>,
}

/// Something dropped, and how many times.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Dropped {
    /// Such as `TRACK on the Document layer` or `VIA`.
    pub what: String,
    pub count: u32,
}

/// The Footprint's `height` and where it came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Height {
    pub source: HeightSource,
    /// In nm; left out when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Nm>,
}

/// Where `height` came from, in the spec's order of preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HeightSource {
    /// The top of the placed Model Body.
    Model,
    /// The `-H<mm>` part of the 3D model's title, LCSC's naming convention.
    ModelTitle,
    /// Neither: the Stand-in Body is 1 mm high.
    Unset,
}

/// The device's 3D model.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ModelReport {
    /// The model's title, by which a missing one is named.
    pub title: String,
    pub status: ModelStatus,
    /// The file it was placed from, when one was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Why the supplied file was refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Axes whose fitted size is more than 2 % from the Model's own; the scale is dropped.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scale_mismatches: Vec<ScaleMismatch>,
}

/// What became of a device's model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelStatus {
    /// Found beside the input or in its zip, by title or UUID.
    Matched,
    /// The file the user chose (`models`).
    Picked,
    /// No file was found or given: the Footprint has no Model Body.
    NotFound,
    /// A file was found or given, but the attach checks refused it.
    Refused,
}

/// One axis whose `size / extent` is more than 2 % from 1.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ScaleMismatch {
    pub axis: Axis,
    /// `size / extent`.
    pub ratio: f64,
    /// The size EasyEDA fits the model to, in mm.
    pub size: f64,
    /// The Model's own extent on the axis, in mm.
    pub extent: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub fn name(self) -> &'static str {
        match self {
            Axis::X => "x",
            Axis::Y => "y",
            Axis::Z => "z",
        }
    }
}
