//! EasyEDA Std (format 1.7.5): one JSON document per symbol or footprint, its `head`
//! giving the document type, the canvas origin and the attributes (`c_para`), and its
//! `shape` list holding one `~`-separated string per primitive.
//!
//! Three inputs carry it:
//!
//! - an **LCSC part bundle** the user saved: `{result: {dataStr, packageDetail: {dataStr},
//!   lcsc: {number}, subparts?}}` (or the `result` object alone), where `dataStr` is the
//!   symbol and may itself be a JSON string;
//! - an **editor source** `.json` (one document), which needs its partner: a symbol and a
//!   footprint are imported as a loose pair ([`read_pair`]);
//! - an **editor `.zip`** of such documents, where each symbol finds its footprint by the
//!   head's `puuid`, else by its `package` name, else as the only pair.

mod footprint;
mod model;
pub(crate) mod symbol;

use serde_json::{Map, Value};

use crate::number::{Frame, STD_UNIT, num};
use crate::source::{Device, Drops, PartSource};
use crate::{Family, File, ImportError, Input};

/// What a Std document draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Symbol,
    Footprint,
    /// A schematic, board, project or other document Import part does not read.
    Other,
}

/// One Std document, its primitives not yet read.
#[derive(Clone, Debug)]
struct Doc {
    kind: Kind,
    doc_type: String,
    frame: Frame,
    /// Attributes in the order the file gives them.
    attributes: Vec<(String, String)>,
    uuid: String,
    /// A symbol's footprint, by the footprint's `uuid`.
    puuid: String,
    /// The title the container gives the document, if any.
    title: String,
    shapes: Vec<String>,
}

impl Doc {
    fn attribute(&self, key: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    }
}

fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// `value` as a JSON object, parsing it first when it is a string holding one, as some
/// bundles store `dataStr`.
fn object(value: &Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map.clone()),
        Value::String(s) => match serde_json::from_str(s) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        },
        _ => None,
    }
}

/// Reads one document object; `None` if it is not a Std document.
fn doc(value: &Value, title: &str) -> Option<Doc> {
    let map = object(value)?;
    let head = object(map.get("head")?)?;
    let doc_type = head.get("docType").and_then(text_of)?;
    let kind = match doc_type.trim() {
        "2" | "7" => Kind::Symbol,
        "4" => Kind::Footprint,
        _ => Kind::Other,
    };
    let canvas: Vec<String> = map
        .get("canvas")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split('~')
        .map(str::to_owned)
        .collect();
    let coordinate = |key: &str, canvas_index: usize| {
        head.get(key)
            .and_then(text_of)
            .and_then(|s| num(&s))
            .or_else(|| canvas.get(canvas_index).and_then(|s| num(s)))
            .unwrap_or(0.0)
    };
    // The canvas string's origin: fields 16 and 17 in a footprint, 13 and 14 in a symbol.
    let (ix, iy) = if kind == Kind::Footprint {
        (16, 17)
    } else {
        (13, 14)
    };
    let frame = Frame {
        origin: (coordinate("x", ix), coordinate("y", iy)),
        unit: STD_UNIT,
    };
    let attributes = head
        .get("c_para")
        .and_then(object)
        .map(|c| {
            c.iter()
                .filter_map(|(k, v)| Some((k.clone(), text_of(v)?)))
                .collect()
        })
        .unwrap_or_default();
    let text = |key: &str| head.get(key).and_then(text_of).unwrap_or_default();
    let mut shapes = Vec::new();
    let mut push = |s: &str| {
        shapes.extend(
            s.split("#@$")
                .filter(|p| !p.trim().is_empty())
                .map(str::to_owned),
        )
    };
    match map.get("shape") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).for_each(&mut push),
        Some(Value::String(s)) => push(s),
        _ => {}
    }
    Some(Doc {
        kind,
        doc_type,
        frame,
        attributes,
        uuid: text("uuid"),
        puuid: text("puuid"),
        title: title.to_owned(),
        shapes,
    })
}

/// Whether `bytes` start like a Std JSON document or LCSC bundle.
pub fn looks_like_std(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(64 * 1024)];
    let text = String::from_utf8_lossy(head);
    text.trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('{')
        && (text.contains("\"head\"") || text.contains("\"dataStr\""))
}

fn parse(bytes: &[u8]) -> Option<Value> {
    let bytes = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(bytes);
    serde_json::from_slice(bytes).ok()
}

/// What one JSON file is.
enum Json {
    Bundle(Box<Device>),
    Doc(Doc),
}

fn classify(value: &Value) -> Result<Option<Json>, ImportError> {
    let Some(map) = value.as_object() else {
        return Ok(None);
    };
    let bundle = map
        .get("result")
        .and_then(Value::as_object)
        .filter(|r| r.contains_key("dataStr"))
        .or(Some(map).filter(|m| m.contains_key("dataStr")));
    if let Some(bundle) = bundle {
        return Ok(Some(Json::Bundle(Box::new(lcsc_bundle(bundle)?))));
    }
    Ok(doc(value, "").map(Json::Doc))
}

fn kind_error(doc: &Doc) -> ImportError {
    match doc.kind {
        Kind::Symbol => ImportError::new(
            "this is an EasyEDA Std symbol without its footprint: give the footprint file as \
             well, or the editor's zip that holds both",
        ),
        Kind::Footprint => ImportError::new(
            "this is an EasyEDA Std footprint without its symbol: give the symbol file as \
             well, or the editor's zip that holds both",
        ),
        Kind::Other => ImportError::new(format!(
            "this EasyEDA Std document (type {}) is not a symbol or a footprint; Import part \
             reads parts, not schematics or boards",
            doc.doc_type
        )),
    }
}

const NOT_EASYEDA: &str = "this is not an EasyEDA file: it is neither an EasyEDA Std \
                           document, an LCSC part bundle nor a zip of them";

pub fn read_json(bytes: &[u8]) -> Result<Input, ImportError> {
    let value = parse(bytes).ok_or_else(|| ImportError::new(NOT_EASYEDA))?;
    match classify(&value)? {
        Some(Json::Bundle(device)) => Ok(Input {
            family: Family::Std,
            devices: vec![*device],
            files: Vec::new(),
        }),
        Some(Json::Doc(doc)) => Err(kind_error(&doc)),
        None => Err(ImportError::new(NOT_EASYEDA)),
    }
}

pub fn read_pair(symbol: &[u8], footprint: &[u8]) -> Result<Input, ImportError> {
    let read = |bytes: &[u8], want: Kind, what: &str| -> Result<Doc, ImportError> {
        let doc = parse(bytes).and_then(|v| doc(&v, "")).ok_or_else(|| {
            ImportError::new(format!("the {what} file is not an EasyEDA Std document"))
        })?;
        if doc.kind != want {
            return Err(ImportError::new(format!(
                "the {what} file is an EasyEDA Std document of type {}, not a {what}",
                doc.doc_type
            )));
        }
        Ok(doc)
    };
    let symbol = read(symbol, Kind::Symbol, "symbol")?;
    let footprint = read(footprint, Kind::Footprint, "footprint")?;
    Ok(Input {
        family: Family::Std,
        devices: vec![device(
            std::slice::from_ref(&symbol),
            &symbol,
            &footprint,
            None,
            "",
        )?],
        files: Vec::new(),
    })
}

pub fn read_zip(entries: Vec<File>) -> Result<Input, ImportError> {
    let mut devices = Vec::new();
    let mut symbols = Vec::new();
    let mut footprints = Vec::new();
    let mut files = Vec::new();
    for entry in entries {
        let base = entry
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("")
            .to_owned();
        let extension = base
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        if crate::MODEL_EXTENSIONS.contains(&extension.as_str()) {
            files.push(entry);
            continue;
        }
        if extension != "json" {
            continue;
        }
        let title = base.trim_end_matches(".json").to_owned();
        match parse(&entry.bytes).map(|v| classify(&v)).transpose()? {
            Some(Some(Json::Bundle(device))) => devices.push(*device),
            Some(Some(Json::Doc(mut doc))) => {
                doc.title = title;
                match doc.kind {
                    Kind::Symbol => symbols.push(doc),
                    Kind::Footprint => footprints.push(doc),
                    Kind::Other => {}
                }
            }
            _ => {}
        }
    }
    let lone_pair = symbols.len() == 1 && footprints.len() == 1;
    for symbol in &symbols {
        let package = symbol.attribute("package").unwrap_or("");
        let footprint = footprints
            .iter()
            .find(|f| !symbol.puuid.is_empty() && f.uuid == symbol.puuid)
            .or_else(|| {
                footprints.iter().find(|f| {
                    !package.is_empty()
                        && (f.attribute("package") == Some(package) || f.title == package)
                })
            })
            .or_else(|| lone_pair.then(|| &footprints[0]));
        let Some(footprint) = footprint else {
            return Err(ImportError::new(format!(
                "the zip has no footprint for the symbol {}",
                symbol.attribute("name").unwrap_or(&symbol.title)
            )));
        };
        devices.push(device(
            std::slice::from_ref(symbol),
            symbol,
            footprint,
            None,
            "",
        )?);
    }
    if devices.is_empty() {
        return Err(if footprints.is_empty() {
            ImportError::new(
                "the zip holds no EasyEDA Std symbol and footprint, nor an LCSC part bundle",
            )
        } else {
            ImportError::new(
                "the zip holds EasyEDA Std footprints but no symbol to import with them",
            )
        });
    }
    Ok(Input {
        family: Family::Std,
        devices,
        files,
    })
}

fn lcsc_bundle(bundle: &Map<String, Value>) -> Result<Device, ImportError> {
    let bundle_title = bundle.get("title").and_then(text_of).unwrap_or_default();
    let symbol = bundle
        .get("dataStr")
        .and_then(|v| doc(v, &bundle_title))
        .filter(|d| d.kind == Kind::Symbol)
        .ok_or_else(|| ImportError::new("the LCSC bundle's `dataStr` is not a symbol"))?;
    // A multi-unit part draws each Unit in a subpart.
    let units: Vec<Doc> = bundle
        .get("subparts")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| {
                    let title = p.get("title").and_then(text_of).unwrap_or_default();
                    doc(p.get("dataStr")?, &title)
                })
                .filter(|d| d.kind == Kind::Symbol)
                .collect()
        })
        .unwrap_or_default();
    let package = bundle
        .get("packageDetail")
        .and_then(object)
        .ok_or_else(|| ImportError::new("the LCSC bundle has no `packageDetail` footprint"))?;
    let package_title = package.get("title").and_then(text_of).unwrap_or_default();
    let footprint = package
        .get("dataStr")
        .and_then(|v| doc(v, &package_title))
        .filter(|d| d.kind == Kind::Footprint)
        .ok_or_else(|| {
            ImportError::new("the LCSC bundle's `packageDetail.dataStr` is not a footprint")
        })?;
    let lcsc = bundle
        .get("lcsc")
        .and_then(|l| l.get("number"))
        .and_then(text_of)
        .filter(|n| !n.is_empty());
    let units = if units.is_empty() {
        vec![symbol.clone()]
    } else {
        units
    };
    device(&units, &symbol, &footprint, lcsc, &bundle_title)
}

/// The attribute names EasyEDA prefixes with `BOM_` in some files, without it.
fn attributes(doc: &Doc) -> Vec<(String, String)> {
    doc.attributes
        .iter()
        .map(|(k, v)| (k.strip_prefix("BOM_").unwrap_or(k).to_owned(), v.clone()))
        .collect()
}

fn device(
    units: &[Doc],
    symbol: &Doc,
    footprint: &Doc,
    lcsc: Option<String>,
    title: &str,
) -> Result<Device, ImportError> {
    let attributes = attributes(symbol);
    let attribute = |key: &str| {
        attributes
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let mut dropped = Drops::default();
    let mut warnings = Vec::new();
    let symbol_source = symbol::read(units, &mut dropped, &mut warnings);
    let (footprint_source, model) = footprint::read(footprint, &mut dropped, &mut warnings);
    let title = attribute("name")
        .or_else(|| (!title.is_empty()).then(|| title.to_owned()))
        .or_else(|| (!symbol.title.is_empty()).then(|| symbol.title.clone()))
        .unwrap_or_else(|| "Imported".into());
    let footprint_name = footprint
        .attribute("package")
        .map(str::to_owned)
        .or_else(|| (!footprint.title.is_empty()).then(|| footprint.title.clone()))
        .or_else(|| attribute("package"))
        .unwrap_or_else(|| "Imported".into());
    let lcsc = lcsc.or_else(|| attribute("Supplier Part").filter(|p| p.starts_with('C')));
    Ok(Device {
        key: lcsc.clone().unwrap_or_else(|| title.clone()),
        title,
        lcsc,
        footprint: footprint_name.clone(),
        model,
        part: PartSource {
            prefix: attribute("pre").unwrap_or_default(),
            attributes,
            symbol: symbol_source,
            footprint: crate::source::FootprintSource {
                name: footprint_name,
                ..footprint_source
            },
            dropped,
            warnings,
        },
    })
}
