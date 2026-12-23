//! EasyEDA Pro v2 (format specification V2.2): JSON Lines documents, one record per line
//! ([`doc`]).
//!
//! Three inputs carry it:
//!
//! - a **project** (`.epro`) or **library** (`.elibz`): a zip with an index (`project.json`,
//!   or `device.json` with `symbol.json` / `footprint.json` in a library) whose `devices`
//!   name each device's symbol and footprint by UUID in their `attributes` (`Symbol` and
//!   `Footprint`, or `symbol_uuid` and `footprint_uuid`), and folders `SYMBOL/<uuid>.esym`
//!   and `FOOTPRINT/<uuid>.efoo`. A project is read only for its devices: its schematics
//!   and boards, and a board `COMPONENT`'s 3D overrides, are left alone. Devices whose
//!   symbol is not a part's (net flags, sheets) or that have no footprint are not parts.
//! - a **loose pair**: an `.esym` and an `.efoo`, imported like the KiCad path's two files.
//!
//! The device's attributes give the Part fields, the designator prefix (`Designator`) and
//! the 3D model (`3D Model`, `3D Model Title`, `3D Model Transform`). Footprints and the
//! transform are in mil, symbols in 0.01 inch; y points down and is flipped.

pub(crate) mod doc;
pub(crate) mod footprint;
mod path;
pub(crate) mod symbol;

use std::collections::HashMap;

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::Value;

use crate::placement::EasyedaTransform;
use crate::source::{Device, Drops, FootprintSource, ModelRef, PartSource};
use crate::{Family, File, ImportError, Input};

pub use doc::looks_like;

/// Symbol types (`symbolType`, or the index's `type`) that are not a part's: Block, Net
/// Flag, Net Port, Sheet, Non-Electrical and Short symbols.
pub(crate) const NOT_PARTS: &[i64] = &[17, 18, 19, 20, 21, 22];

/// A JSON object's entries in file order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Ordered<T>(pub Vec<(String, T)>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Ordered<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = Ordered<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, T>()? {
                    out.push((k, v));
                }
                Ok(Ordered(out))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(Ordered(Vec::new()))
            }
        }
        d.deserialize_any(V(std::marker::PhantomData))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct IndexDevice {
    title: Option<Value>,
    attributes: Ordered<Value>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct IndexEntry {
    title: Option<Value>,
    #[serde(rename = "type")]
    kind: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Index {
    devices: Ordered<IndexDevice>,
    symbols: Ordered<IndexEntry>,
    footprints: Ordered<IndexEntry>,
}

pub(crate) fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn stem(path: &str) -> &str {
    let base = base_name(path);
    base.rsplit_once('.').map_or(base, |(s, _)| s)
}

pub(crate) fn extension(path: &str) -> String {
    base_name(path)
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Whether a zip's entries are a Pro v2 project or library rather than an Std download.
pub fn is_pro_zip(entries: &[File]) -> bool {
    entries.iter().any(|e| {
        matches!(extension(&e.name).as_str(), "esym" | "efoo")
            || matches!(e.name.as_str(), "project.json" | "device.json")
    })
}

/// A document read, with the name it goes by (its file's stem).
struct Named {
    name: String,
    doc: doc::Doc,
}

fn parse(name: &str, bytes: &[u8], want: &str, what: &str) -> Result<Named, ImportError> {
    let doc = doc::parse(bytes).ok_or_else(|| {
        ImportError::new(format!("the {what} file is not an EasyEDA Pro document"))
    })?;
    if doc.doc_type != want {
        return Err(ImportError::new(format!(
            "the {what} file is an EasyEDA Pro {} document, not a {what}",
            doc.doc_type
        )));
    }
    Ok(Named {
        name: stem(name).to_owned(),
        doc,
    })
}

/// One loose document read alone, which needs its partner.
pub fn read_doc(bytes: &[u8]) -> Result<Input, ImportError> {
    let doc = doc::parse(bytes)
        .ok_or_else(|| ImportError::new("this EasyEDA Pro document cannot be read"))?;
    Err(ImportError::new(match doc.doc_type.as_str() {
        "SYMBOL" => "this is an EasyEDA Pro symbol (.esym) without its footprint: give the \
                     .efoo file as well, or the .elibz or .epro that holds both"
            .to_owned(),
        "FOOTPRINT" => "this is an EasyEDA Pro footprint (.efoo) without its symbol: give \
                        the .esym file as well, or the .elibz or .epro that holds both"
            .to_owned(),
        other => format!(
            "this EasyEDA Pro document ({other}) is not a symbol or a footprint; Import part \
             reads parts, not schematics or boards"
        ),
    }))
}

pub fn read_pair(symbol: (&str, &[u8]), footprint: (&str, &[u8])) -> Result<Input, ImportError> {
    let symbol = parse(symbol.0, symbol.1, "SYMBOL", "symbol")?;
    let footprint = parse(footprint.0, footprint.1, "FOOTPRINT", "footprint")?;
    Ok(Input {
        family: Family::ProV2,
        devices: vec![loose_device(&symbol, &footprint)],
        files: Vec::new(),
    })
}

pub fn read_zip(entries: Vec<File>) -> Result<Input, ImportError> {
    let mut index = Index::default();
    let mut symbols: HashMap<String, Named> = HashMap::new();
    let mut footprints: HashMap<String, Named> = HashMap::new();
    let mut symbol_order = Vec::new();
    let mut footprint_order = Vec::new();
    let mut files = Vec::new();
    for entry in entries {
        let extension = extension(&entry.name);
        if crate::MODEL_EXTENSIONS.contains(&extension.as_str()) {
            files.push(entry);
            continue;
        }
        match extension.as_str() {
            "json" if !entry.name.contains('/') => {
                let bytes = entry
                    .bytes
                    .strip_prefix("\u{feff}".as_bytes())
                    .unwrap_or(&entry.bytes);
                let part: Index = serde_json::from_slice(bytes)
                    .map_err(|e| ImportError::new(format!("{} cannot be read: {e}", entry.name)))?;
                index.devices.0.extend(part.devices.0);
                index.symbols.0.extend(part.symbols.0);
                index.footprints.0.extend(part.footprints.0);
            }
            "esym" | "efoo" => {
                let Some(doc) = doc::parse(&entry.bytes) else {
                    continue;
                };
                let named = Named {
                    name: stem(&entry.name).to_owned(),
                    doc,
                };
                if extension == "esym" {
                    symbol_order.push(named.name.clone());
                    symbols.insert(named.name.clone(), named);
                } else {
                    footprint_order.push(named.name.clone());
                    footprints.insert(named.name.clone(), named);
                }
            }
            _ => {}
        }
    }
    let mut devices = Vec::new();
    if index.devices.0.is_empty() {
        // No index: a lone symbol and footprint are a pair.
        if let ([s], [f]) = (symbol_order.as_slice(), footprint_order.as_slice()) {
            devices.push(loose_device(&symbols[s], &footprints[f]));
        }
    }
    let title_of = |entries: &Ordered<IndexEntry>, uuid: &str| {
        entries
            .0
            .iter()
            .find(|(k, _)| k == uuid)
            .and_then(|(_, e)| e.title.as_ref().and_then(text))
            .filter(|t| !t.trim().is_empty())
    };
    for (uuid, device) in &index.devices.0 {
        let attributes: Vec<(String, String)> = device
            .attributes
            .0
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), text(v)?)))
            .collect();
        let attribute = |keys: &[&str]| {
            keys.iter().find_map(|key| {
                attributes
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            })
        };
        let (Some(symbol_id), Some(footprint_id)) = (
            attribute(&["Symbol", "symbol_uuid"]),
            attribute(&["Footprint", "footprint_uuid"]),
        ) else {
            continue;
        };
        let indexed_type = index
            .symbols
            .0
            .iter()
            .find(|(k, _)| *k == symbol_id)
            .and_then(|(_, e)| e.kind.as_ref().and_then(crate::number::value));
        let title = device
            .title
            .as_ref()
            .and_then(text)
            .filter(|t| !t.trim().is_empty())
            .or_else(|| attribute(&["Name"]))
            .unwrap_or_else(|| uuid.clone());
        let symbol = symbols.get(&symbol_id).ok_or_else(|| {
            ImportError::new(format!(
                "the device {title} names the symbol {symbol_id}, which the file does not hold"
            ))
        })?;
        let symbol_type = symbol.doc.head_num(&["symbolType"]).or(indexed_type);
        if symbol_type.is_some_and(|t| NOT_PARTS.contains(&(t.round() as i64))) {
            continue;
        }
        let footprint = footprints.get(&footprint_id).ok_or_else(|| {
            ImportError::new(format!(
                "the device {title} names the footprint {footprint_id}, which the file does \
                 not hold"
            ))
        })?;
        let footprint_name =
            title_of(&index.footprints, &footprint_id).unwrap_or_else(|| footprint.name.clone());
        devices.push(device_of(
            title,
            attributes,
            &symbol.doc,
            &footprint.doc,
            footprint_name,
        ));
    }
    if devices.is_empty() {
        return Err(ImportError::new(
            "the EasyEDA Pro file holds no device with a part's symbol and a footprint",
        ));
    }
    Ok(Input {
        family: Family::ProV2,
        devices,
        files,
    })
}

/// A loose pair's device: the symbol's own attributes, its name from its first `PART`
/// (without the `.1` unit suffix) or its file, the footprint's name from its file.
fn loose_device(symbol: &Named, footprint: &Named) -> Device {
    let mut dropped = Drops::default();
    let mut warnings = Vec::new();
    let read = symbol::read(&symbol.doc, &mut dropped, &mut warnings);
    let from_part = read
        .parts
        .first()
        .map(|p| without_unit_suffix(p).to_owned())
        .filter(|p| !p.trim().is_empty());
    let title = read
        .attributes
        .iter()
        .find(|(k, _)| k == "Name")
        .map(|(_, v)| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .or(from_part)
        .or_else(|| (!symbol.name.is_empty()).then(|| symbol.name.clone()))
        .unwrap_or_else(|| "Imported".into());
    let footprint_name = if footprint.name.is_empty() {
        "Imported".to_owned()
    } else {
        footprint.name.clone()
    };
    let attributes = read.attributes.clone();
    assemble(
        title,
        attributes,
        read,
        &footprint.doc,
        footprint_name,
        dropped,
        warnings,
    )
}

/// `name` without a trailing `.<digits>` unit suffix.
fn without_unit_suffix(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((base, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => base,
        _ => name,
    }
}

pub(crate) fn device_of(
    title: String,
    attributes: Vec<(String, String)>,
    symbol: &doc::Doc,
    footprint: &doc::Doc,
    footprint_name: String,
) -> Device {
    let mut dropped = Drops::default();
    let mut warnings = Vec::new();
    let read = symbol::read(symbol, &mut dropped, &mut warnings);
    assemble(
        title,
        attributes,
        read,
        footprint,
        footprint_name,
        dropped,
        warnings,
    )
}

fn assemble(
    title: String,
    attributes: Vec<(String, String)>,
    symbol: symbol::Read,
    footprint: &doc::Doc,
    footprint_name: String,
    mut dropped: Drops,
    mut warnings: Vec<String>,
) -> Device {
    let attribute = |key: &str| {
        attributes
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let footprint_source = footprint::read(footprint, &mut dropped, &mut warnings);
    let model = model(&attribute, &mut warnings);
    let lcsc = attribute("Supplier Part").filter(|p| p.starts_with('C'));
    let prefix = attribute("Designator")
        .or_else(|| {
            symbol
                .attributes
                .iter()
                .find(|(k, _)| k == "Designator")
                .map(|(_, v)| v.clone())
        })
        .unwrap_or_default();
    Device {
        key: lcsc.clone().unwrap_or_else(|| title.clone()),
        title,
        lcsc,
        footprint: footprint_name.clone(),
        model,
        part: PartSource {
            attributes,
            prefix,
            symbol: symbol.source,
            footprint: FootprintSource {
                name: footprint_name,
                ..footprint_source
            },
            dropped,
            warnings,
        },
    }
}

/// The device's 3D model, from its `3D Model` UUID, `3D Model Title` and `3D Model
/// Transform`.
fn model(
    attribute: &dyn Fn(&str) -> Option<String>,
    warnings: &mut Vec<String>,
) -> Option<ModelRef> {
    let uuid = attribute("3D Model").unwrap_or_default();
    let title = attribute("3D Model Title").unwrap_or_default();
    if uuid.is_empty() && title.is_empty() {
        return None;
    }
    let transform = match attribute("3D Model Transform") {
        None => EasyedaTransform::NONE,
        Some(text) => EasyedaTransform::from_pro(&text).unwrap_or_else(|| {
            warnings.push(format!(
                "the 3D Model Transform {text:?} is not nine numbers, so the model is placed \
                 at the Footprint's origin, unturned"
            ));
            EasyedaTransform::NONE
        }),
    };
    Some(ModelRef {
        title,
        uuid,
        transform,
    })
}
