//! EasyEDA Pro v3 (format specification V3, 2025-10-21): a project (`.epro2`) or library
//! (`.elibz2`), each a zip around one change-log stream ([`stream`]): `<name>.epru` in a
//! project (with `project2.json` and images), `<name>.elibu` in a library (with
//! `device2.json`, `symbol2.json` and `footprint2.json`, which only index it).
//!
//! The stream holds every document of the project or library. Devices (`DEVICE`) are
//! read; each names its symbol and footprint documents by UUID in the `Symbol` and
//! `Footprint` attributes of its `META` record, beside its title and the 3D attributes. A
//! project's schematics and boards are left alone, and so is a board `COMPONENT`'s
//! override of a device's 3D attributes, since Bodies belong to the Footprint. Devices
//! whose symbol is not a part's (net flags, sheets, …) or that have no footprint are not
//! parts.
//!
//! Symbols and footprints carry the same primitives as Pro v2, in the same units (symbols
//! 0.01 inch, footprints and the 3D transform mil; y down), with each field named rather
//! than placed; [`convert`] rewrites them as v2 records and the v2 readers do the rest.
//! A document's `CANVAS` origin is display only, as in v2, and not subtracted.

mod convert;
mod stream;

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

use crate::pro_v2::{NOT_PARTS, Ordered, extension, text};
use crate::source::Device;
use crate::{Family, File, ImportError, Input};

/// Whether a zip's entries are a Pro v3 project or library: its stream, or its index.
pub fn is_zip(entries: &[File]) -> bool {
    entries.iter().any(|e| {
        matches!(extension(&e.name).as_str(), "epru" | "elibu")
            || matches!(
                e.name.as_str(),
                "project2.json" | "device2.json" | "symbol2.json" | "footprint2.json"
            )
    })
}

/// A device's `META` record.
#[derive(Default, Deserialize)]
#[serde(default)]
struct DeviceMeta {
    title: Option<Value>,
    name: Option<Value>,
    attributes: Ordered<Value>,
}

/// The first non-empty text among `values`.
fn first_text<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> Option<String> {
    values
        .into_iter()
        .flatten()
        .filter_map(text)
        .map(|t| t.trim().to_owned())
        .find(|t| !t.is_empty())
}

/// A symbol or footprint document's name, from its `META` (`title`, or the
/// specification's `name`).
fn doc_name(doc: &stream::Doc) -> Option<String> {
    let meta = doc.first("META")?.object()?;
    first_text([meta.get("title"), meta.get("name")])
}

/// A symbol document's type from its `META` (`docType` as EasyEDA writes it, `type` in the
/// specification).
fn symbol_type(doc: &stream::Doc) -> Option<i64> {
    let meta = doc.first("META")?.object()?;
    ["docType", "type"]
        .iter()
        .find_map(|k| meta.get(*k).and_then(crate::number::value))
        .map(|t| t.round() as i64)
}

pub fn read_zip(entries: Vec<File>) -> Result<Input, ImportError> {
    let mut files = Vec::new();
    let mut streams = Vec::new();
    for entry in entries {
        let extension = extension(&entry.name);
        if crate::MODEL_EXTENSIONS.contains(&extension.as_str()) {
            files.push(entry);
        } else if matches!(extension.as_str(), "epru" | "elibu") {
            let text = String::from_utf8(entry.bytes).map_err(|_| {
                ImportError::new(format!("{} in the zip is not UTF-8 text", entry.name))
            })?;
            streams.push(text);
        }
    }
    let docs: Vec<stream::Doc> = streams.iter().flat_map(|s| stream::parse(s)).collect();
    let by_uuid = |doc_type: &str| -> HashMap<&str, &stream::Doc> {
        docs.iter()
            .filter(|d| d.doc_type == doc_type)
            .map(|d| (d.uuid.as_str(), d))
            .collect()
    };
    let symbols = by_uuid("SYMBOL");
    let footprints = by_uuid("FOOTPRINT");
    let mut devices: Vec<Device> = Vec::new();
    for doc in docs.iter().filter(|d| d.doc_type == "DEVICE") {
        let Some(meta) = doc.first("META") else {
            continue;
        };
        let meta: DeviceMeta = serde_json::from_str(meta.inner).unwrap_or_default();
        let attributes: Vec<(String, String)> = meta
            .attributes
            .0
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), text(v)?)))
            .collect();
        let attribute = |key: &str| {
            attributes
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let (Some(symbol_id), Some(footprint_id)) = (attribute("Symbol"), attribute("Footprint"))
        else {
            continue;
        };
        // `Name` may be a formula (`={Manufacturer Part}`), which is no title.
        let title = first_text([meta.title.as_ref(), meta.name.as_ref()])
            .or_else(|| attribute("Name").filter(|n| !n.starts_with('=')))
            .unwrap_or_else(|| doc.uuid.clone());
        let symbol = symbols.get(symbol_id.as_str()).ok_or_else(|| {
            ImportError::new(format!(
                "the device {title} names the symbol {symbol_id}, which the file does not hold"
            ))
        })?;
        if symbol_type(symbol).is_some_and(|t| NOT_PARTS.contains(&t)) {
            continue;
        }
        let footprint = footprints.get(footprint_id.as_str()).ok_or_else(|| {
            ImportError::new(format!(
                "the device {title} names the footprint {footprint_id}, which the file does \
                 not hold"
            ))
        })?;
        let footprint_name = doc_name(footprint).unwrap_or_else(|| footprint_id.clone());
        devices.push(crate::pro_v2::device_of(
            title,
            attributes,
            &convert::symbol(symbol),
            &convert::footprint(footprint),
            footprint_name,
        ));
    }
    if devices.is_empty() {
        return Err(ImportError::new(
            "the EasyEDA Pro v3 file holds no device with a part's symbol and a footprint",
        ));
    }
    Ok(Input {
        family: Family::ProV3,
        devices,
        files,
    })
}
