//! What a STEP export writes: which holes are cut, which
//! Components and Bodies are written, and the name prefix. `pcb.export_step` takes these as
//! params (with `selection_only` besides) and an Output Job keeps them as its `step` block.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::geom::Nm;

/// A STEP export's options: an Output Job's `step` block. Each is left out of the file at
/// its default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepOptions {
    /// Through Via holes are cut in the board; off by default. Blind and buried Vias
    /// never reach both faces, so they are never cut.
    #[serde(default, skip_serializing_if = "is_false")]
    pub via_holes: bool,
    /// Round holes under this diameter are not cut; every hole is cut when unset (the
    /// default). Slots are always cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_holes_under: Option<Nm>,
    /// Not Fitted Components are written too; off by default.
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_not_fitted: bool,
    /// Text put in front of every product name, so two boards in one MCAD file do not
    /// collide; none by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_prefix: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl StepOptions {
    /// Whether these are the defaults, so a job leaves its `step` block out.
    pub fn is_default(&self) -> bool {
        *self == StepOptions::default()
    }

    /// The prefix as product names take it: empty when unset.
    pub fn prefix(&self) -> &str {
        self.name_prefix.as_deref().unwrap_or("")
    }
}
