//! The single format 3 to 4 migration. The chain stamps the new version.
//!
//! Each Stackup of a board gains its solder mask entries, `mask {top, bottom}`, holding the
//! values a new board gets, and the board gains an empty board-wide `diff_pair` record
//! and a board-wide `acute_angle` record of 45°.
//! Every other kind changes only its number. Everything else format 4 adds is an optional
//! key left out when empty, so the step adds nothing for it.
//! The step writes literal JSON rather than calling today's defaults, so it stays what
//! 0.4.0 shipped.
use std::collections::BTreeSet;

use super::FileKind;
use super::v2::{existing_ids, reserve};
use reda_model::Uuid;
use serde_json::{Value, json};

/// The chain has already checked `file` against the format-3 schemas.
pub(super) fn migrate(kind: FileKind, mut file: Value) -> Result<Value, String> {
    if kind == FileKind::Pcb {
        board(&mut file)?;
    }
    Ok(file)
}

/// One side's solder mask as 0.4.0 ships it: [`reda_model::SolderMask::DEFAULT`] when the
/// step was written.
fn mask_side() -> Value {
    json!({"thickness": 30000, "thickness_over_copper": 15000, "dk": 3800, "df": 20000})
}

fn board(file: &mut Value) -> Result<(), String> {
    let mut used = BTreeSet::new();
    existing_ids(file, &mut used);
    let document: Uuid =
        serde_json::from_value(file["pcb"]["uuid"].clone()).map_err(|e| e.to_string())?;
    let pair = reserve(&mut used, document.child("diff_pair"));
    let angle = reserve(&mut used, document.child("acute_angle"));
    let rules = file["rules"].as_array_mut().ok_or("missing rules")?;
    rules.push(json!({"uuid": pair, "kind": "diff_pair", "scope": {}, "values": {}}));
    rules
        .push(json!({"uuid": angle, "kind": "acute_angle", "scope": {}, "values": {"min": 45000}}));
    let stackups = file["stackups"].as_array_mut().ok_or("missing stackups")?;
    for stackup in stackups {
        stackup
            .as_object_mut()
            .ok_or("expected a Stackup object")?
            .insert(
                "mask".into(),
                json!({"top": mask_side(), "bottom": mask_side()}),
            );
    }
    Ok(())
}
