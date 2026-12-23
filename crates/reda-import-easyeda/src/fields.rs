//! EasyEDA device attributes to Part fields (easyeda-import.md#part-fields):
//!
//! | EasyEDA attribute | REDA |
//! |---|---|
//! | `Manufacturer Part` | MPN |
//! | `Manufacturer` | Manufacturer |
//! | `Datasheet` | Datasheet |
//! | `Value`, else `Manufacturer Part` | Value |
//! | `Supplier Part` | a free-form field named after `Supplier`, normally `LCSC` |
//! | `JLCPCB Part Class` and any other | a free-form field of the same name |
//!
//! The designator prefix, the device's own name and package, the 3D attributes and
//! EasyEDA's SPICE and editor bookkeeping are not fields.

use reda_model::text;
use reda_model::{Field, Fields};

/// Attributes that describe the elements, not the part, and so are no fields.
const NOT_FIELDS: &[&str] = &[
    "pre",
    "name",
    "package",
    "Supplier",
    "Supplier Part",
    "3DModel",
    "3D Model",
    "3D Model Title",
    "3D Model Transform",
    "spicePre",
    "spiceSymbolName",
    "nameAlias",
    "nameDisplay",
    "sourceId",
    "Symbol",
    "Footprint",
    "Designator",
    "symbol_uuid",
    "footprint_uuid",
    "Name",
    "NAME",
    "PREFIX",
    "Add into BOM",
    "Convert to PCB",
];

/// The Part's fields from `attributes` (names already without a `BOM_` prefix).
pub fn map(attributes: &[(String, String)]) -> Fields {
    let get = |key: &str| {
        attributes
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
    };
    // `${` is reserved in stored text, so values are kept escaped.
    let escaped = |v: &str| text::escape(v).into_owned();
    let mut fields = Fields {
        mpn: get("Manufacturer Part").map(escaped).unwrap_or_default(),
        manufacturer: get("Manufacturer").map(escaped).unwrap_or_default(),
        datasheet: get("Datasheet").map(escaped).unwrap_or_default(),
        value: get("Value")
            .or(get("Manufacturer Part"))
            .map(escaped)
            .unwrap_or_default(),
        ..Fields::default()
    };
    let mut custom = |name: &str, value: &str| {
        if !fields.custom.iter().any(|f| f.name == name) {
            fields.custom.push(Field {
                name: name.into(),
                value: escaped(value),
            });
        }
    };
    if let Some(part) = get("Supplier Part") {
        custom(get("Supplier").unwrap_or("LCSC"), part);
    }
    for (name, value) in attributes {
        let value = value.trim();
        let built_in = matches!(
            name.as_str(),
            "Manufacturer Part" | "Manufacturer" | "Datasheet" | "Value"
        );
        if value.is_empty() || built_in || NOT_FIELDS.contains(&name.as_str()) {
            continue;
        }
        custom(name, value);
    }
    fields
}
