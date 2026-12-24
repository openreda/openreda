//! The configurations and finishes of a native Model by name,
//! read from its records alone:
//! a list needs no geometry.

use reda_command::{ModelChoice, ModelChoices};
use reda_model::{ModelBody, Uuid};
use reda_package::sha256_hex;
use serde_json::Value;

use super::Find;

/// What the native Model of `body` offers, its records found by `find`: `None` for a STEP
/// Model or one whose `package.json` isn't there, `Err` when it can't be read.
pub fn choices_of(body: &ModelBody, find: Find<'_>) -> Option<Result<ModelChoices, String>> {
    let native = body.native.as_ref()?;
    let manifest = find(&body.model)?;
    let read = || {
        let manifest = record(&body.model, &manifest)?;
        let digest = &manifest["package"][0]["files"]["configurations"];
        let digest = digest.as_str().unwrap_or_default();
        let bytes = find(digest).ok_or("the record of its configurations is missing")?;
        let whole = record(digest, &bytes)?;
        let rows = whole["configurations"].as_array().into_iter().flatten();
        let configurations = rows.filter_map(|row| Some((id(&row["id"])?, text(&row["name"]))));
        let finishes = native.variants.iter().map(|variant| {
            // One whose record is lost can still be told from the others.
            let row = (find(&variant.record))
                .and_then(|bytes| record(&variant.record, &bytes).ok())
                .map_or(Value::Null, |mut whole| whole["variants"][0].take());
            (
                variant.id,
                text(&row["name"]).or_else(|| text(&row["order"])),
            )
        });
        Ok(ModelChoices {
            configurations: named(configurations, "Configuration"),
            finishes: named(finishes, "Finish"),
        })
    };
    Some(read())
}

pub(super) fn record(digest: &str, bytes: &[u8]) -> Result<Value, String> {
    match sha256_hex(bytes) == digest {
        true => serde_json::from_slice(bytes).map_err(|e| e.to_string()),
        false => Err("a record of it is damaged".into()),
    }
}

fn id(value: &Value) -> Option<Uuid> {
    value.as_str()?.parse().ok()
}

fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// In the order of their names, and one without a name is counted.
fn named(rows: impl Iterator<Item = (Uuid, Option<String>)>, what: &str) -> Vec<ModelChoice> {
    let mut rows: Vec<ModelChoice> = rows
        .enumerate()
        .map(|(n, (id, name))| ModelChoice {
            id,
            name: name.unwrap_or_else(|| format!("{what} {}", n + 1)),
        })
        .collect();
    rows.sort_by(|a, b| {
        reda_schematic::natural_cmp(&a.name, &b.name).then_with(|| a.id.cmp(&b.id))
    });
    rows
}
