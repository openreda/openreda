//! What a revision of a native Model physically is, apart from how it looks,
//! read from its records
//! alone. A new `package.json` says nothing about that: another Material changes it too.

use std::collections::BTreeSet;

use reda_model::ModelHash;
use reda_model::look::ModelParts;
use serde_json::{Value, json};

use super::Find;
use super::choices::record;

/// What is only said of a surface or a configuration, and isn't its shape.
const LOOKS: [&str; 5] = ["material", "logo", "role", "name", "layer"];

/// The parts of the native Model whose `package.json` is `model`. `None` when one of its
/// records is missing or damaged.
pub fn parts_of(model: &ModelHash, find: Find<'_>) -> Option<ModelParts> {
    let read = |digest: &str| record(digest, &find(digest)?).ok();
    let manifest = read(model)?;
    let package = &manifest["package"][0];
    let table = |name: &str| -> Option<Vec<Value>> {
        let whole = read(package["files"][name].as_str()?)?;
        let mut rows = whole[name].as_array()?.clone();
        // Another order of the rows is the same Model.
        rows.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        Some(rows)
    };
    let bare = |mut rows: Vec<Value>| -> Vec<Value> {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            row.retain(|key, _| !LOOKS.contains(&key.as_str()));
        }
        rows
    };
    let contacts = table("contacts")?;
    let seats = (contacts.iter()).flat_map(|c| c["seats"].as_array().into_iter().flatten());
    let regions: BTreeSet<&str> = seats.filter_map(|seat| seat["region"].as_str()).collect();
    let mut surfaces = table("surfaces")?;
    surfaces.retain(|row| row["id"].as_str().is_some_and(|id| regions.contains(id)));
    let digest = |value: Value| reda_package::sha256_hex(value.to_string().as_bytes());
    Some(ModelParts {
        geometry: digest(json!([package["tolerance"], table("geometry")?])),
        configurations: digest(Value::Array(bare(table("configurations")?))),
        contacts: digest(json!([contacts, bare(surfaces)])),
    })
}
