//! The JSON Schemas each release shipped, frozen in `schemas/v<n>/`.
//!
//! A migration step reads a file as its format was declared, so before the step runs
//! the file is checked against that format's frozen schemas, not the current ones.

use std::sync::LazyLock;

use serde_json::Value;

use super::{FileKind, RELEASED};

const _: () = assert!(RELEASED == 4, "add the new release's frozen schemas here");

/// Checks `file` against the schema format `format` shipped for `kind`. Formats no release
/// shipped, and kinds a format did not have, have nothing to check against and fail.
pub fn check_released(format: u32, kind: FileKind, file: &Value) -> Result<(), String> {
    if !(1..=RELEASED).contains(&format) {
        return Err(format!("format {format} was never released"));
    }
    let schema = released_schema(format, kind)
        .ok_or_else(|| format!("format {format} had no {} files", kind.extension()))?;
    reda_command::check_schema(schema, file).map_err(|e| format!("{}: {}", e.pointer, e.message))
}

/// The schema format `format` shipped for `kind`, if it did.
pub(crate) fn released_schema(format: u32, kind: FileKind) -> Option<&'static Value> {
    match format {
        1 => v1(kind),
        2 => v2(kind),
        3 => v3(kind),
        4 => v4(kind),
        _ => None,
    }
}

/// One frozen schema, parsed once and kept across all Project Documents.
macro_rules! frozen {
    ($version:literal, $ext:literal) => {{
        static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
            serde_json::from_str(include_str!(concat!(
                "../../../../schemas/",
                $version,
                "/",
                $ext,
                ".schema.json"
            )))
            .expect("a frozen schema is JSON")
        });
        &*SCHEMA
    }};
}

fn v1(kind: FileKind) -> Option<&'static Value> {
    Some(match kind {
        FileKind::Project => frozen!("v1", "reda"),
        FileKind::Pcb => frozen!("v1", "redapcb"),
        FileKind::Sheet => frozen!("v1", "redasch"),
        FileKind::Library => frozen!("v1", "redalib"),
        FileKind::Symbol => frozen!("v1", "redasym"),
        FileKind::Footprint => frozen!("v1", "redafp"),
        FileKind::Part => frozen!("v1", "redapart"),
        FileKind::FabPreset => frozen!("v1", "redafab"),
        FileKind::Rules => frozen!("v1", "redarules"),
        FileKind::BoardTemplate => return None,
    })
}

fn v2(kind: FileKind) -> Option<&'static Value> {
    Some(match kind {
        FileKind::Project => frozen!("v2", "reda"),
        FileKind::Pcb => frozen!("v2", "redapcb"),
        FileKind::Sheet => frozen!("v2", "redasch"),
        FileKind::Library => frozen!("v2", "redalib"),
        FileKind::Symbol => frozen!("v2", "redasym"),
        FileKind::Footprint => frozen!("v2", "redafp"),
        FileKind::Part => frozen!("v2", "redapart"),
        FileKind::FabPreset => frozen!("v2", "redafab"),
        FileKind::Rules => frozen!("v2", "redarules"),
        FileKind::BoardTemplate => frozen!("v2", "redaboard"),
    })
}

fn v3(kind: FileKind) -> Option<&'static Value> {
    Some(match kind {
        FileKind::Project => frozen!("v3", "reda"),
        FileKind::Pcb => frozen!("v3", "redapcb"),
        FileKind::Sheet => frozen!("v3", "redasch"),
        FileKind::Library => frozen!("v3", "redalib"),
        FileKind::Symbol => frozen!("v3", "redasym"),
        FileKind::Footprint => frozen!("v3", "redafp"),
        FileKind::Part => frozen!("v3", "redapart"),
        FileKind::FabPreset => frozen!("v3", "redafab"),
        FileKind::Rules => frozen!("v3", "redarules"),
        FileKind::BoardTemplate => frozen!("v3", "redaboard"),
    })
}

fn v4(kind: FileKind) -> Option<&'static Value> {
    Some(match kind {
        FileKind::Project => frozen!("v4", "reda"),
        FileKind::Pcb => frozen!("v4", "redapcb"),
        FileKind::Sheet => frozen!("v4", "redasch"),
        FileKind::Library => frozen!("v4", "redalib"),
        FileKind::Symbol => frozen!("v4", "redasym"),
        FileKind::Footprint => frozen!("v4", "redafp"),
        FileKind::Part => frozen!("v4", "redapart"),
        FileKind::FabPreset => frozen!("v4", "redafab"),
        FileKind::Rules => frozen!("v4", "redarules"),
        FileKind::BoardTemplate => frozen!("v4", "redaboard"),
    })
}
