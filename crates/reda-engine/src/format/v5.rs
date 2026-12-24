//! The single format 4 to 5 migration. The chain stamps the new version.
//!
//! - An Output Job's `step` block loses `stand_ins`: Stand-in Bodies are no longer made. A
//!   block that held nothing else goes with it, as a block at its defaults is left out.
//! - Everything else keeps its bytes but for the number. An Extruded Body is stored in
//!   format 5 as it was in 4, by the values that were drawn, and a Model Body still places
//!   the same STEP, so no content hash
//!   of a Part or Footprint copy changes.
//! - `compatibility` is worked out when the file is written, so the step adds none.
use super::FileKind;
use serde_json::{Map, Value};

/// The chain has already checked `file` against the format-4 schemas.
pub(super) fn migrate(kind: FileKind, mut file: Value) -> Result<Value, String> {
    if kind == FileKind::Project {
        for job in jobs(&mut file) {
            retire_stand_ins(job);
        }
    }
    Ok(file)
}

fn jobs(file: &mut Value) -> impl Iterator<Item = &mut Map<String, Value>> {
    let rows = file.get_mut("output_jobs").and_then(Value::as_array_mut);
    rows.into_iter().flatten().filter_map(Value::as_object_mut)
}

fn retire_stand_ins(job: &mut Map<String, Value>) {
    let Some(step) = job.get_mut("step").and_then(Value::as_object_mut) else {
        return;
    };
    step.remove("stand_ins");
    if step.is_empty() {
        job.remove("step");
    }
}

/// The names of the Output Jobs of a `.reda` file of a format before 5 that made Stand-in
/// Bodies, which includes the ones that said nothing: they were on by default.
pub(crate) fn had_stand_ins(project: &Value) -> Vec<String> {
    if project["format"].as_u64().is_none_or(|n| n >= 5) {
        return Vec::new();
    }
    (project["output_jobs"].as_array().into_iter().flatten())
        .filter(|job| job["outputs"]["step"] == true)
        .filter(|job| job["step"]["stand_ins"] != false)
        .filter_map(|job| Some(job["name"].as_str()?.to_owned()))
        .collect()
}
