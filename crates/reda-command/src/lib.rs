//! The Command trait, kinds, errors, results and the registry.
//!
//! Every action in REDA is a Command. A crate defines its Commands as types
//! implementing [`Command`] and adds them in its own `register_all(&mut Registry)`; the
//! engine assembles the full [`Registry`] from every crate's `register_all()`.

mod appearance;
mod batch;
mod command;
mod context;
mod error;
mod files;
mod fingerprint;
mod fonts;
mod guide;
mod history;
mod inputs;
mod library;
mod models;
mod pad;
pub mod permission;
mod places;
mod registry;
mod schema;
mod signals;
mod trash;
mod units;
mod user;
mod view;
mod waivers;

pub use appearance::{BodyChoiceEdit, ModelChoice, ModelChoices, nullable};
pub use command::{
    AvailabilityContext, Command, Kind, Meta, NO_ELEMENTS, NO_PROJECT, NoParams, Preset,
    Unavailable, needs_pcb, no_pcb, pcb_of,
};
pub use context::{Context, Env, Session};
pub use error::{CommandError, ErrorCode};
pub use files::{FileWriter, Files};
pub use fingerprint::Fingerprint;
pub use fonts::{FontFace, Fonts};
pub use guide::{GuideEdit, NewGuide, refuse_locked};
pub use history::{Entry, History, HistoryStep};
#[cfg(not(target_arch = "wasm32"))]
pub use inputs::SystemClock;
pub use inputs::{Clock, FixedClock, IdSource, RandomIds, SeededIds, Timestamp};
pub use library::{ElementLocation, FootprintCopyData, NoLibraries, PartCopy, PartSource};
pub use models::{Contacts, Models, Points};
pub use pad::{
    HoleParam, HoleToleranceParam, MaskParam, PadCopperParam, PasteParam, RatioParam,
    ZoneConnectionParam, mask, paste, zone_connection,
};
pub use permission::{Authority, Need, Permission, Unrestricted};
pub use places::Places;
pub use registry::{Registry, Settle, scope_key};
pub use schema::{
    Mismatch as SchemaMismatch, check as check_schema, check_part as check_schema_part,
};
pub use signals::{CancelToken, Progress, Signals};
pub use trash::Trash;
pub use units::{Angle, AreaValue, CopperThickness, Delay, Length};
pub use user::{UserDirs, UserNameLookup, os_user_name};
pub use view::{SelectionReader, ViewState};

pub use waivers::{WaiveChecks, waive};
