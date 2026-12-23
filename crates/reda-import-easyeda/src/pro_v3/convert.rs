//! Pro v3 symbol and footprint records, rewritten as the Pro v2 records they correspond
//! to, so the v2 readers ([`crate::pro_v2::symbol`], [`crate::pro_v2::footprint`]) make
//! the REDA elements for both. V3 names each field (`{"centerX": …}`) where v2 puts it at
//! a fixed place in an array; the primitives, their units and meanings are the same.
//!
//! The field names follow the V3 specification, with the spellings EasyEDA's own files use
//! beside them where they differ: `x`/`y` for `positionX`/`positionY`, `["LAYER", n]` as a
//! layer's id, `Pin Name`/`Pin Number` for a pin's `NAME`/`NUMBER`, a symbol `POLY`'s
//! points as `{x, y}` objects, and a pad's shape and hole as objects (`{"padType":
//! "RECT", "width", "height", "radius"}`, `{"holeType": "ROUND" | "SLOT", "width",
//! "height"}`) rather than arrays. Enumerations come as numbers or as names (`"NORMAL"`,
//! `"NONE"`, `"IN"`).
//!
//! What v2 keeps file-wide, v3 keeps on each primitive: a symbol primitive names its unit
//! (`partId`) instead of following its `PART`, and carries its own stroke and font, which
//! become one `LINESTYLE` or `FONTSTYLE` per primitive here.

use serde_json::{Map, Value, json};

use super::stream::Doc;
use crate::pro_v2::doc::{Doc as V2Doc, Record as V2Record};

/// Records that set up the document or the editor and draw nothing.
const SETUP: &[&str] = &[
    "META",
    "META_CREATE",
    "META_MODIFY",
    "CANVAS",
    "ELE_PLACEHOLDER",
    "PANELIZE",
    "DELETE_DOC",
    "GROUP",
];

/// One record's fields by name.
struct Fields(Map<String, Value>);

impl Fields {
    /// The first of `keys` that is present and not null, else null.
    fn get(&self, keys: &[&str]) -> Value {
        keys.iter()
            .find_map(|k| self.0.get(*k).filter(|v| !v.is_null()))
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn text(&self, keys: &[&str]) -> String {
        crate::pro_v2::text(&self.get(keys)).unwrap_or_default()
    }
}

fn record(fields: Vec<Value>) -> V2Record {
    V2Record(fields)
}

fn doc(doc_type: &str, records: Vec<V2Record>) -> V2Doc {
    V2Doc {
        doc_type: doc_type.into(),
        head: Map::new(),
        records,
        unreadable: 0,
    }
}

/// A name for an enumeration value, upper case, or `None` for a number or nothing.
fn name_of(value: &Value) -> Option<String> {
    value.as_str().map(|s| s.trim().to_ascii_uppercase())
}

// ------------------------------------------------------------------------ symbols

/// A pin's `pinShape`: a number (1 clock, 2 dot, or both) or a name.
fn pin_shape(value: &Value) -> Value {
    match name_of(value) {
        Some(name) => {
            let clock = name.contains("CLOCK");
            let dot = name.contains("DOT") || name.contains("INVERT");
            json!(i64::from(clock) | (i64::from(dot) << 1))
        }
        None => value.clone(),
    }
}

/// A pin's `electric` type: a number (0 unknown, 1 input, 2 output, 3 bidirectional) or
/// a name.
fn electric(value: &Value) -> Value {
    match name_of(value).as_deref() {
        Some("IN" | "INPUT") => json!(1),
        Some("OUT" | "OUTPUT") => json!(2),
        Some("BI" | "BIDIRECTIONAL" | "IO") => json!(3),
        Some(_) => Value::Null,
        None => value.clone(),
    }
}

/// A symbol `ATTR`'s key: a pin's name and number in the spelling v2 reads.
fn attr_key(key: &str) -> &str {
    match key {
        "Pin Name" => "NAME",
        "Pin Number" => "NUMBER",
        other => other,
    }
}

/// `points` as v2's flat `[x, y, x, y, …]`: v3 writes either that or `{x, y}` objects.
fn flat_points(value: &Value) -> Value {
    let Some(items) = value.as_array() else {
        return Value::Null;
    };
    let mut out = Vec::with_capacity(items.len() * 2);
    for item in items {
        match item {
            Value::Object(point) => {
                out.push(point.get("x").cloned().unwrap_or(Value::Null));
                out.push(point.get("y").cloned().unwrap_or(Value::Null));
            }
            other => out.push(other.clone()),
        }
    }
    Value::Array(out)
}

/// The `LINESTYLE` a symbol primitive's own stroke and fill make, named `id`.
fn line_style(f: &Fields, id: &str) -> V2Record {
    record(vec![
        json!("LINESTYLE"),
        json!(id),
        f.get(&["strokeColor"]),
        f.get(&["strokeStyle"]),
        f.get(&["fillColor"]),
        f.get(&["strokeWidth"]),
    ])
}

/// One symbol primitive as v2 records: its style, if it has one, then itself.
fn symbol_primitive(kind: &str, id: &str, f: &Fields) -> Vec<V2Record> {
    let style = format!("{id}~style");
    let at = |x: &[&str], y: &[&str]| [f.get(x), f.get(y)];
    let styled = |mut fields: Vec<Value>| {
        fields.push(json!(style));
        vec![line_style(f, &style), record(fields)]
    };
    match kind {
        "PIN" => {
            let [x, y] = at(&["x", "positionX"], &["y", "positionY"]);
            vec![record(vec![
                json!("PIN"),
                json!(id),
                f.get(&["display"]),
                electric(&f.get(&["electric"])),
                x,
                y,
                f.get(&["length"]),
                f.get(&["rotation"]),
                f.get(&["color"]),
                pin_shape(&f.get(&["pinShape"])),
            ])]
        }
        "RECT" => styled(vec![
            json!("RECT"),
            json!(id),
            f.get(&["dotX1"]),
            f.get(&["dotY1"]),
            f.get(&["dotX2"]),
            f.get(&["dotY2"]),
            f.get(&["radiusX"]),
            f.get(&["radiusY"]),
            f.get(&["rotation"]),
        ]),
        "POLY" => styled(vec![
            json!("POLY"),
            json!(id),
            flat_points(&f.get(&["points"])),
            f.get(&["closed"]),
        ]),
        "CIRCLE" => styled(vec![
            json!("CIRCLE"),
            json!(id),
            f.get(&["centerX"]),
            f.get(&["centerY"]),
            f.get(&["radius"]),
        ]),
        // An ellipse with equal radii is a circle; REDA draws no other ellipse.
        "ELLIPSE" => {
            let rx = crate::number::value(&f.get(&["radiusX"]));
            let ry = crate::number::value(&f.get(&["radiusY"]));
            match (rx, ry) {
                (Some(rx), Some(ry)) if (rx.abs() - ry.abs()).abs() < 1e-9 => styled(vec![
                    json!("CIRCLE"),
                    json!(id),
                    f.get(&["centerX"]),
                    f.get(&["centerY"]),
                    json!(rx.abs()),
                ]),
                _ => vec![record(vec![json!("ELLIPSE"), json!(id)])],
            }
        }
        "ARC" => styled(vec![
            json!("ARC"),
            json!(id),
            f.get(&["startX"]),
            f.get(&["startY"]),
            f.get(&["referX"]),
            f.get(&["referY"]),
            f.get(&["endX"]),
            f.get(&["endY"]),
        ]),
        "TEXT" => {
            let font = format!("{id}~font");
            let [x, y] = at(&["x", "positionX"], &["y", "positionY"]);
            vec![
                record(vec![
                    json!("FONTSTYLE"),
                    json!(font),
                    Value::Null,
                    Value::Null,
                    Value::Null,
                    f.get(&["fontSize"]),
                ]),
                record(vec![
                    json!("TEXT"),
                    json!(id),
                    x,
                    y,
                    f.get(&["rotation"]),
                    f.get(&["value"]),
                    json!(font),
                ]),
            ]
        }
        other => vec![record(vec![json!(other), json!(id)])],
    }
}

/// A v3 symbol as the v2 records its reader takes: the attributes, then each `PART` with
/// the primitives that name it. A primitive naming no `PART` the symbol has goes to the
/// first.
pub fn symbol(v3: &Doc) -> V2Doc {
    let mut attrs = Vec::new();
    let mut parts: Vec<(String, Value, Vec<V2Record>)> = Vec::new();
    let mut loose: Vec<(String, Vec<V2Record>)> = Vec::new();
    for r in &v3.records {
        if SETUP.contains(&r.kind.as_str()) {
            continue;
        }
        let Some(fields) = r.object().map(Fields) else {
            continue;
        };
        match r.kind.as_str() {
            "PART" => parts.push((r.id.clone(), json!({"BBOX": fields.get(&["BBOX"])}), vec![])),
            "ATTR" => attrs.push(record(vec![
                json!("ATTR"),
                json!(r.id),
                fields.get(&["parentId"]),
                json!(attr_key(&fields.text(&["key"]))),
                fields.get(&["value"]),
                fields.get(&["keyVisible"]),
                fields.get(&["valueVisible"]),
            ])),
            kind => loose.push((
                fields.text(&["partId"]),
                symbol_primitive(kind, &r.id, &fields),
            )),
        }
    }
    for (part, records) in loose {
        match parts.iter_mut().position(|(id, _, _)| *id == part) {
            Some(i) => parts[i].2.extend(records),
            None if !parts.is_empty() => parts[0].2.extend(records),
            None => attrs.extend(records),
        }
    }
    let mut records = attrs;
    for (id, bbox, primitives) in parts {
        records.push(record(vec![json!("PART"), json!(id), bbox]));
        records.extend(primitives);
    }
    doc("SYMBOL", records)
}

// ------------------------------------------------------------------------ footprints

/// A layer's number: the record's `layerId`, else its id (a number, or `["LAYER", n]`).
fn layer_number(id: &str, f: &Fields) -> Value {
    let given = f.get(&["layerId"]);
    if !given.is_null() {
        return given;
    }
    match serde_json::from_str::<Value>(id) {
        Ok(Value::Array(items)) => items.get(1).cloned().unwrap_or(Value::Null),
        Ok(number @ Value::Number(_)) => number,
        _ => Value::Null,
    }
}

/// A pad's shape as v2's array: `["RECT", w, h, radius]`, `["ROUND" | "ELLIPSE" | "OVAL",
/// w, h]`, `["NGON", diameter, sides]` or `["POLY", polygon]`.
fn pad_shape(value: &Value) -> Value {
    let Value::Object(shape) = value else {
        return value.clone();
    };
    let f = Fields(shape.clone());
    let kind = f.text(&["padType", "type", "shape"]).to_ascii_uppercase();
    match kind.as_str() {
        "RECT" => json!([
            "RECT",
            f.get(&["width"]),
            f.get(&["height"]),
            f.get(&["radius", "round"])
        ]),
        "NGON" => json!([
            "NGON",
            f.get(&["diameter", "width"]),
            f.get(&["sides", "edges", "number"])
        ]),
        "POLY" | "POLYGON" => json!(["POLY", f.get(&["path", "polygon", "points"])]),
        _ => json!([kind, f.get(&["width"]), f.get(&["height"])]),
    }
}

/// A pad's hole as v2's `["ROUND" | "RECT", w, h]`: a v3 `SLOT` is v2's long round hole.
fn hole(value: &Value) -> Value {
    let Value::Object(hole) = value else {
        return value.clone();
    };
    let f = Fields(hole.clone());
    let kind = match f
        .text(&["holeType", "type", "shape"])
        .to_ascii_uppercase()
        .as_str()
    {
        "RECT" => "RECT",
        _ => "ROUND",
    };
    json!([kind, f.get(&["width"]), f.get(&["height"])])
}

/// A pad's function: 0 an ordinary pad, 1 a test point, 2 a fiducial.
fn pad_function(value: &Value) -> Value {
    match name_of(value) {
        Some(name) if name.contains("TEST") => json!(1),
        Some(name) if name.contains("FIDUCIAL") || name.contains("MARK") => json!(2),
        Some(_) => json!(0),
        None => value.clone(),
    }
}

/// One footprint record as the v2 record it corresponds to.
fn footprint_record(kind: &str, id: &str, f: &Fields) -> V2Record {
    let group = || match f.get(&["groupId"]) {
        Value::Null => json!(0),
        other => other,
    };
    let layer = || f.get(&["layerId"]);
    let net = || f.get(&["netName"]);
    let fields = match kind {
        "LAYER" => vec![
            json!("LAYER"),
            layer_number(id, f),
            f.get(&["layerType"]),
            f.get(&["layerName"]),
        ],
        "PAD" => vec![
            json!("PAD"),
            json!(id),
            group(),
            net(),
            layer(),
            f.get(&["num"]),
            f.get(&["centerX"]),
            f.get(&["centerY"]),
            f.get(&["padAngle"]),
            hole(&f.get(&["hole"])),
            pad_shape(&f.get(&["defaultPad"])),
            f.get(&["specialPad"]),
            f.get(&["padOffsetX"]),
            f.get(&["padOffsetY"]),
            f.get(&["relativeAngle"]),
            f.get(&["plated"]),
            pad_function(&f.get(&["padType"])),
            f.get(&["topSolderExpansion"]),
            f.get(&["bottomSolderExpansion"]),
            f.get(&["topPasteExpansion"]),
            f.get(&["bottomPasteExpansion"]),
        ],
        "LINE" => vec![
            json!("LINE"),
            json!(id),
            group(),
            net(),
            layer(),
            f.get(&["startX"]),
            f.get(&["startY"]),
            f.get(&["endX"]),
            f.get(&["endY"]),
            f.get(&["width"]),
        ],
        "ARC" | "CARC" => vec![
            json!(kind),
            json!(id),
            group(),
            net(),
            layer(),
            f.get(&["startX"]),
            f.get(&["startY"]),
            f.get(&["endX"]),
            f.get(&["endY"]),
            f.get(&["angle"]),
            f.get(&["width"]),
        ],
        "POLY" => vec![
            json!("POLY"),
            json!(id),
            group(),
            net(),
            layer(),
            f.get(&["width"]),
            f.get(&["path"]),
        ],
        "FILL" => vec![
            json!("FILL"),
            json!(id),
            group(),
            net(),
            layer(),
            f.get(&["width"]),
            Value::Null,
            f.get(&["path"]),
        ],
        "STRING" => vec![
            json!("STRING"),
            json!(id),
            group(),
            layer(),
            f.get(&["x", "positionX"]),
            f.get(&["y", "positionY"]),
            f.get(&["text"]),
            f.get(&["fontFamily"]),
            f.get(&["fontSize"]),
            f.get(&["strokeWidth"]),
            f.get(&["bold"]),
            f.get(&["italic"]),
            f.get(&["origin"]),
            f.get(&["angle"]),
        ],
        "ATTR" => vec![
            json!("ATTR"),
            json!(id),
            group(),
            f.get(&["parentId"]),
            layer(),
            f.get(&["x", "positionX"]),
            f.get(&["y", "positionY"]),
            f.get(&["key"]),
            f.get(&["value"]),
            f.get(&["keyVisible"]),
            f.get(&["valueVisible"]),
            f.get(&["fontFamily"]),
            f.get(&["fontSize"]),
            f.get(&["strokeWidth"]),
            f.get(&["bold"]),
            f.get(&["italic"]),
            f.get(&["origin"]),
            f.get(&["angle"]),
        ],
        // Everything else is counted by the v2 reader as it counts its own: dropped, or
        // passed over as setup.
        other => vec![json!(other), json!(id)],
    };
    record(fields)
}

/// A v3 footprint as the v2 records its reader takes.
pub fn footprint(v3: &Doc) -> V2Doc {
    let records = v3
        .records
        .iter()
        .filter(|r| !SETUP.contains(&r.kind.as_str()))
        .filter_map(|r| {
            let fields = Fields(r.object()?);
            Some(footprint_record(&r.kind, &r.id, &fields))
        })
        .collect();
    doc("FOOTPRINT", records)
}
