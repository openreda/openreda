//! Import part from EasyEDA/LCSC files: a reader of
//! EasyEDA's own formats, written from EasyEDA's published specifications, that turns a
//! device into a REDA Symbol, Footprint and Part, and places the user's STEP Model as
//! EasyEDA places it.
//!
//! The work comes in three steps, each a seam the engine's `library.import_part` uses:
//!
//! 1. [`read`] (one file) or [`read_pair`] (a loose symbol and footprint) tells the family
//!    apart by content, never by extension, and lists the [`Device`]s the input holds,
//!    with any STEP files a zip carries ([`Input::files`]). EasyEDA Std, Pro v2 and Pro
//!    v3 are read. A library or project may hold several devices; each has a key of its
//!    own ([`Device::key`]), by which the caller picks the ones to import.
//! 2. [`import`] builds one device's elements and the [`Report`]: the Part fields by the
//!    mapping table ([`fields`]), Pins bound to Pads by number, the Courtyard from the
//!    Pads and Component Shape, and `height` from the Model's title.
//! 3. [`Imported::attach_model`] adds the user's STEP as a Model Body, placed by folding
//!    EasyEDA's transform ([`placement`]), and takes `height` from it.
//!
//! Everything here is pure: no file system, no STEP parsing. The caller reads files,
//! hashes and measures the Model, and writes the results.
//!
//! Std coordinates are 10 mil units, absolute on a canvas whose origin the document's
//! head gives; Pro footprints and the 3D transform are in mil, Pro symbols in 0.01 inch.
//! In every family y points down and is flipped. Angles are degrees, counter-clockwise
//! positive, and keep their sign: a turn that looks counter-clockwise on screen stays so
//! when the y axis flips with the view.

pub mod archive;
mod build;
mod courtyard;
pub mod fields;
mod number;
pub mod placement;
mod pro_v2;
mod pro_v3;
mod report;
mod source;
mod standard;
mod svg_path;

use std::fmt;

use reda_model::{Footprint, ModelHash, ModelInfo, Part, Symbol, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

pub use placement::{EasyedaTransform, Placed};
pub use report::{
    Axis, Dropped, Height, HeightSource, ModelReport, ModelStatus, Report, ScaleMismatch,
};
pub use source::{Device, ModelRef};

/// The service every imported element records in its provenance.
pub const SERVICE: &str = "EasyEDA/LCSC";

/// EasyEDA's terms of use, which also cover LCSC's part data.
pub const TERMS_URL: &str = "https://easyeda.com/legal";

/// The extensions a Model file the user supplies may have, lower-case.
pub const MODEL_EXTENSIONS: [&str; 3] = ["step", "stp", "stpz"];

/// Which EasyEDA format a file is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    /// EasyEDA Standard: an editor source `.json` or `.zip`, or an LCSC part bundle.
    Std,
    /// EasyEDA Pro v2: a project (`.epro`), a library (`.elibz`), or a loose symbol
    /// (`.esym`) and footprint (`.efoo`).
    ProV2,
    /// EasyEDA Pro v3: a project (`.epro2`) or a library (`.elibz2`).
    ProV3,
}

/// A file inside a zip input that is not an EasyEDA document, kept so a Model can be
/// matched by name.
#[derive(Clone, PartialEq, Eq)]
pub struct File {
    /// The entry's name in the zip, with its folders.
    pub name: String,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "File({:?}, {} bytes)", self.name, self.bytes.len())
    }
}

/// What a file (or a loose pair) holds.
#[derive(Clone, Debug)]
pub struct Input {
    pub family: Family,
    /// Each device, which becomes its own Part, in file order.
    pub devices: Vec<Device>,
    /// The STEP files in a zip input (`.step`, `.stp` or `.stpz` entries).
    pub files: Vec<File>,
}

impl Input {
    /// The file in the input that matches `model` by its title or UUID, with a Model
    /// extension, if there is one.
    pub fn model_file(&self, model: &ModelRef) -> Option<&File> {
        self.files.iter().find(|f| {
            let base = f.name.rsplit(['/', '\\']).next().unwrap_or(&f.name);
            model.matches_file_name(base)
        })
    }
}

/// Why a file could not be read or imported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportError {
    pub message: String,
}

impl ImportError {
    pub(crate) fn new(message: impl Into<String>) -> ImportError {
        ImportError {
            message: message.into(),
        }
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ImportError {}

/// Whether `bytes` look like an EasyEDA file this crate reads, without reading it all:
/// a zip, JSON with an EasyEDA Std document's or LCSC bundle's keys, or a Pro document's
/// `DOCTYPE` line. The engine uses it to route a file to this importer rather than the
/// KiCad one.
pub fn sniff(bytes: &[u8]) -> bool {
    archive::is_zip(bytes) || standard::looks_like_std(bytes) || pro_v2::looks_like(bytes)
}

/// Reads one file, told apart by content: an EasyEDA Std editor source (`.json` or
/// `.zip`) or a saved LCSC part bundle, an EasyEDA Pro v2 project (`.epro`) or library
/// (`.elibz`), or a Pro v3 project (`.epro2`) or library (`.elibz2`).
pub fn read(bytes: &[u8]) -> Result<Input, ImportError> {
    let mut input = if archive::is_zip(bytes) {
        let entries = archive::entries(bytes)?;
        if pro_v3::is_zip(&entries) {
            pro_v3::read_zip(entries)
        } else if pro_v2::is_pro_zip(&entries) {
            pro_v2::read_zip(entries)
        } else {
            standard::read_zip(entries)
        }
    } else if pro_v2::looks_like(bytes) {
        pro_v2::read_doc(bytes)
    } else {
        standard::read_json(bytes)
    }?;
    source::unique_keys(&mut input.devices);
    Ok(input)
}

/// Reads a loose symbol and footprint, imported as a pair like the KiCad path's two files:
/// an EasyEDA Std symbol and footprint, or a Pro `.esym` and `.efoo`.
pub fn read_pair(symbol: &[u8], footprint: &[u8]) -> Result<Input, ImportError> {
    read_pair_named(("", symbol), ("", footprint))
}

/// [`read_pair`], with each file's name: a Pro document does not name itself, so its file
/// names the Footprint (and the Part, when its symbol gives no name).
pub fn read_pair_named(
    symbol: (&str, &[u8]),
    footprint: (&str, &[u8]),
) -> Result<Input, ImportError> {
    if pro_v2::looks_like(symbol.1) {
        return pro_v2::read_pair(symbol, footprint);
    }
    standard::read_pair(symbol.1, footprint.1)
}

/// Choices the caller makes about an import.
#[derive(Clone, Debug, Default)]
pub struct ImportOptions {
    /// The Part's name; by default the device's.
    pub name: Option<String>,
}

/// What an import made, not yet written anywhere.
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    pub symbol: Symbol,
    pub footprint: Footprint,
    /// References the Symbol and the Footprint.
    pub part: Part,
    /// The device's 3D model reference, when it has one; nothing of it is stored.
    pub model: Option<ModelRef>,
    pub report: Report,
}

/// A STEP file the caller read and measured, ready to become a Model Body.
#[derive(Clone, Debug)]
pub struct AttachedModel {
    /// The Model's hash (SHA-256 of its STEP text).
    pub hash: ModelHash,
    /// The supplied file's name, which the Model Body shows.
    pub file_name: String,
    /// The box around what it draws, from `reda-step`.
    pub info: ModelInfo,
    /// Matched beside the input or in the zip, or picked by the user.
    pub status: ModelStatus,
}

/// Builds `device`'s Symbol, Footprint and Part. `new_id` hands out the UUIDs.
pub fn import(
    device: &Device,
    options: &ImportOptions,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<Imported, ImportError> {
    build::build(device, options, new_id)
}

impl Imported {
    /// Adds `model` as a Model Body placed as EasyEDA places the device's model, takes
    /// `height` from its top, and notes both in the report. `uuid` is the Body's.
    pub fn attach_model(&mut self, model: AttachedModel, uuid: Uuid) {
        build::attach_model(self, model, uuid);
    }

    /// Notes in the report that the device's model was not supplied, or was refused for
    /// `reason`.
    pub fn model_missing(&mut self, refused: Option<String>) {
        build::model_missing(self, refused);
    }
}
