//! The single format 1 to 2 migration. The chain stamps the new version.
use std::collections::BTreeSet;

use super::FileKind;
use reda_model::{Uuid, ViaType, geom::Nm};
use serde_json::{Value, json};

/// The chain has already checked `file` against the format-1 schemas.
pub(super) fn migrate(kind: FileKind, mut file: Value) -> Result<Value, String> {
    match kind {
        FileKind::Pcb => board(&mut file)?,
        FileKind::FabPreset => preset(&mut file)?,
        FileKind::Rules => {
            let rules = file["rules"].as_array_mut().ok_or("missing rules")?;
            for rule in rules
                .iter_mut()
                .filter(|r| r["kind"] == "via_size" && r["net_class"].is_null())
            {
                take_preferred(rule, "diameter")?;
                take_preferred(rule, "hole")?;
            }
        }
        FileKind::Project => {
            if let Some(copies) = file.get_mut("fab_presets") {
                for copy in copies
                    .as_array_mut()
                    .ok_or("fab_presets must be an array")?
                {
                    preset(copy)?;
                }
            }
        }
        _ => {}
    }
    Ok(file)
}

fn preset(preset: &mut Value) -> Result<(), String> {
    let object = preset
        .as_object_mut()
        .ok_or("expected a Fab Preset object")?;
    object.insert("placement_corrections".into(), json!([]));
    let seeds = object
        .remove("stackup")
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    object.insert(
        "constructions".into(),
        json!([reda_pcb::construction::two_layer(seeds)]),
    );
    let rules = object
        .get_mut("rules")
        .and_then(Value::as_object_mut)
        .ok_or("missing Fab Preset rules")?;
    rules.insert(
        "clearance_hole".into(),
        json!(reda_model::HoleClearance::GENERIC),
    );
    Ok(())
}

/// A hand-assigned UUID in the released file can coincide with the usual derived ID.
pub(super) fn existing_ids(value: &Value, used: &mut BTreeSet<Uuid>) {
    match value {
        Value::Object(map) => {
            if let Some(id) = map
                .get("uuid")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok())
            {
                used.insert(id);
            }
            for value in map.values() {
                existing_ids(value, used);
            }
        }
        Value::Array(rows) => {
            for value in rows {
                existing_ids(value, used);
            }
        }
        _ => {}
    }
}

pub(super) fn reserve(used: &mut BTreeSet<Uuid>, mut id: Uuid) -> Uuid {
    while !used.insert(id) {
        id = id.child("next");
    }
    id
}

fn board(file: &mut Value) -> Result<(), String> {
    let mut used = BTreeSet::new();
    existing_ids(file, &mut used);
    let document: Uuid =
        serde_json::from_value(file["pcb"]["uuid"].clone()).map_err(|e| e.to_string())?;
    let rules = file["rules"].as_array_mut().ok_or("missing rules")?;
    let via_size = rules
        .iter_mut()
        .find(|r| {
            let scope = &r["scope"];
            r["kind"] == "via_size" && (scope == &json!({}) || scope == &json!({"net_class": null}))
        })
        .ok_or("missing board-wide via_size record")?;
    let diameter = take_preferred(via_size, "diameter")?;
    let hole = take_preferred(via_size, "hole")?;
    for rule in reda_pcb::multilayer_rules(|kind| reserve(&mut used, document.child(kind.id()))) {
        rules.push(json!(rule));
    }
    for stack in file["stackups"].as_array_mut().ok_or("missing stackups")? {
        let id: Uuid = serde_json::from_value(stack["uuid"].clone()).map_err(|e| e.to_string())?;
        let entries = stack["entries"]
            .as_array_mut()
            .ok_or("missing Stackup entries")?;
        let mut copper = Vec::new();
        for entry in entries {
            if let Some(layer) = entry.get("layer") {
                copper.push(serde_json::from_value(layer.clone()).map_err(|e| e.to_string())?);
            } else if let Some(dielectric) = entry.as_object_mut() {
                dielectric.insert("kind".into(), json!("core"));
            } else {
                return Err("expected a Stackup entry object".into());
            }
        }
        let (Some(&from), Some(&to)) = (copper.first(), copper.last()) else {
            return Err("the Stackup has no copper".into());
        };
        let through = ViaType::through(
            reserve(&mut used, id.child("through")),
            from,
            to,
            hole,
            diameter,
        );
        stack["via_types"] = json!([through]);
    }
    if let Some(vias) = file.get_mut("vias") {
        for via in vias.as_array_mut().ok_or("vias must be an array")? {
            let start = via["diameter"].as_i64().ok_or("invalid Via diameter")?;
            via["diameter"] = json!({"start":start});
        }
    }
    Ok(())
}

fn take_preferred(rule: &mut Value, dimension: &str) -> Result<Nm, String> {
    rule.get_mut("values")
        .and_then(|v| v.get_mut(dimension))
        .and_then(Value::as_object_mut)
        .and_then(|bounds| bounds.remove("preferred"))
        .and_then(|n| n.as_i64())
        .map(Nm)
        .ok_or_else(|| format!("missing via_size {dimension}.preferred"))
}
