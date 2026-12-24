//! REDA's own Model format, "native packages" (package-v2/README.md): exact solids placed by occurrences, numbered
//! contacts, configurations, surface regions, materials and evidence, as canonical JSON
//! Documents with content-addressed resources.
//!
//! [`read`] (or [`read_dir`]) is the only way to a [`Package`], and owns every check:
//! budgets, structure, canonical bytes, digests, references and geometry. What it finds
//! are [`Issue`]s with stable [`Code`]s. A package that passed can be asked for its
//! [`Occurrence`]s, exact [`Bounds`], seats and finishes. [`Latest`] keeps the last valid
//! package while a later one is refused. [`Rows::seal`] goes the other way, from rows to
//! canonical files.
//!
//! Drawing is not here: `reda-3d` meshes a package, and the STEP export will write one.
//! The crate reads files only in [`PackageFiles::from_dir`], and needs no Library,
//! network or generated STEP.

pub mod author;
pub mod brep;
pub mod canonical;
mod check;
pub mod extrusion;
mod files;
pub mod geometry;
mod issue;
pub mod kind;
mod latest;
pub mod measure;
mod overlap;
mod package;
mod profile;
mod real;
pub mod recipe;
pub mod records;
mod resource;
mod rigid;
mod schema;
mod sha256;
pub mod solid;
#[cfg(feature = "synthetic")]
pub mod synthetic;

pub use check::{Known, ProvedBy, Reading, ShapeProof, read, read_dir, read_known};
pub use files::{
    Document, Lost, PackageFiles, Rows, from_base64, original, records_named_by, to_base64, wrap,
};
pub use issue::{Code, Issue, IssueKind};
pub use latest::Latest;
pub use overlap::Overlap;
pub use package::{Occurrence, Package};
pub use real::{BadReal, Real};
pub use reda_model::is_digest;
pub use resource::{PNG, Picture, RECIPE};
pub use rigid::Rigid;
pub use schema::{Schema, check_row};
pub use sha256::{Sha256, sha256_hex};
pub use solid::Bounds;
