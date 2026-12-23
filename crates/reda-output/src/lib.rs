//! Manufacturing outputs: the Fab Presets REDA ships, the Output Job Commands, and the
//! writers a job run uses: Gerber X2 ([`gerber_files`]), Excellon drill ([`drill_files`]),
//! the CSV BOM and CPL ([`bom_file`], [`cpl_file`]), the files that go to the fab beside
//! them (Fab Notes [`fab_notes_file`], the drill report [`drill_report_file`] and the
//! Gerber job file [`gerber_job_file`]) and the zip ([`zip`]); and beside the zip, for
//! MCAD, the DXF of the board ([`dxf_file`]) and the STEP of the board and its Bodies
//! ([`step_export`]).
//!
//! `output.job.run` itself reads several Documents (Sync, ERC), so it lives in the engine.

mod archive;
mod assembly;
mod drill;
mod drill_report;
mod dxf;
mod fab_notes;
mod gerber;
mod instance;
mod job_file;
mod jobs;
mod plot;
mod presets;
mod sha256;
mod step;

pub use archive::zip;
pub use assembly::{Bom, Cpl, CplPlacement, MissingField, Table, bom_file, cpl_file, cpl_table};
pub use drill::{DrillSpan, Drills, drill_file_names, drill_files};
pub use drill_report::{drill_report_file, drill_report_name};
pub use dxf::{
    DxfFile, DxfLayer, EntryProblem, HOLES_LAYER, check_entries, dxf_file, dxf_origin, entry_name,
};
pub use fab_notes::{fab_notes_file, fab_notes_name};
pub use gerber::MAX_COORDINATE;
pub use instance::{BoardInstance, InstanceTransform, resolve_origin};
pub use job_file::{gerber_job_file, gerber_job_name};
pub use jobs::{
    BoardImagesParam, StepParam, check_skip, job_destination, name_values, new_job, register_all,
    resolve_destination,
};
pub use plot::{
    CoordinateOutOfRange, FileAttributes, GerberError, GerberLayer, Gerbers, OutputFile, Part,
    Plot, SkippedFile, copper_file_name, gerber_files, plated_edges_name,
};
pub use presets::{GENERIC_NAME, generic, shipped, shipped_named};
pub use sha256::sha256_hex;
pub use step::{
    STAND_IN_COLOUR, StepCompression, StepExport, StepInput, StepProblem, StepRefusal, step_export,
};
