//! `<name>.redarules`: a board's design rules made portable between boards.
//!
//! ```text
//! {
//!   "format": 5,
//!   "copper_layers": 4,
//!   "net_classes": [{"name":"Power"}],
//!   "matched_groups": [{"name":"Byte 0","tolerance":"0.5mm"}],
//!   "rules": [
//!     {"kind":"clearance","values":{"value":160000}},
//!     {"kind":"clearance","net_class":"Power","values":{"value":300000}},
//!     …
//!   ],
//!   "severities": {"clearance":"error",…}
//! }
//! ```
//!
//! `net_classes` lists the class names in rank order; a record names its class by name.
//! `matched_groups` lists the Matched Groups by name with their tolerance and `enabled`,
//! left out while there are none; a `length` record names its group by name. There is no
//! Net membership, no group member and no UUID, because they differ per board.

use std::path::Path;

use reda_model::{DrcSeverities, PortableClass, PortableGroup, PortableRule, RuleSet};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{FORMAT, FileKind, LoadError, parse};
use crate::canonical::{CanonicalError, CanonicalWriter};

/// A REDA rules file (`.redarules`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "REDA rules file")]
pub(crate) struct RulesFile {
    /// The file-format version. REDA writes only the current one.
    #[allow(dead_code, reason = "checked by the migration chain")]
    #[schemars(schema_with = "super::schema::format_version")]
    format: u32,
    /// Source copper count. Required for a record with Layer positions or allowed Via spans.
    /// A migrated file with position-independent rules can omit it.
    #[serde(
        default,
        deserialize_with = "source_count",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u8", range(min = 2, max = 32))]
    copper_layers: Option<u8>,
    /// The Net Classes the rules name, by name, highest rank first.
    net_classes: Vec<PortableClass>,
    /// The Matched Groups, by name, with their tolerance and `enabled`; left out while
    /// there are none. An import creates a missing one empty.
    #[serde(default)]
    matched_groups: Vec<PortableGroup>,
    /// The rule records: board-wide ones, then each class's, which name it.
    rules: Vec<PortableRule>,
    /// The DRC severities.
    severities: DrcSeverities,
}

// Missing is distinct from a supplied count of the wrong type.
fn source_count<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<u8>, D::Error> {
    u8::deserialize(de).map(Some)
}

pub(crate) fn read_rules_file(path: &Path, bytes: &[u8]) -> Result<RuleSet, LoadError> {
    let file: RulesFile = parse(FileKind::Rules, path, bytes)?;
    let copper_layers = match file.copper_layers {
        Some(count) => count,
        None if file.rules.iter().any(PortableRule::uses_copper_positions) => {
            return Err(LoadError::Invalid(
                path.to_owned(),
                "position-dependent rules require copper_layers".into(),
            ));
        }
        None => 2, // Format 1 had no position-dependent rules.
    };
    let set = RuleSet {
        copper_layers,
        net_classes: file.net_classes,
        matched_groups: file.matched_groups,
        rules: file.rules,
        severities: file.severities,
    };
    if let Some(why) = reda_pcb::rules::transfer::problem(&set) {
        return Err(LoadError::Invalid(path.to_owned(), why));
    }
    Ok(set)
}

pub(crate) fn write_rules_file(set: &RuleSet) -> Result<Vec<u8>, CanonicalError> {
    let mut w = CanonicalWriter::new(FORMAT);
    w.field("copper_layers", &set.copper_layers)?;
    w.field("net_classes", &set.net_classes)?;
    if !set.matched_groups.is_empty() {
        w.field("matched_groups", &set.matched_groups)?;
    }
    w.list("rules", &set.rules)?;
    w.field("severities", &set.severities)?;
    Ok(w.finish())
}
