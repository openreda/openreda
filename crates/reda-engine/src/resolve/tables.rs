//! The JSON of an editable Library's records: strict parsing, their schemas and their
//! canonical bytes.
//!
//! The schemas in `schemas/editable/` are copies of the spec's; a test keeps them the
//! same.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use reda_package::{Document, Schema, check_row};
use serde::Deserialize;
use serde::de::{Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

/// The name each file keeps its rows or its one object under, and its schema.
const SCHEMAS: [(&str, &str); 10] = [
    ("codes", include_str!("../../schemas/editable/codes.json")),
    (
        "corrections",
        include_str!("../../schemas/editable/corrections.json"),
    ),
    (
        "dependencies",
        include_str!("../../schemas/editable/dependencies.json"),
    ),
    ("family", include_str!("../../schemas/editable/family.json")),
    ("font", include_str!("../../schemas/editable/font.json")),
    (
        "manifest",
        include_str!("../../schemas/editable/manifest.json"),
    ),
    (
        "markings",
        include_str!("../../schemas/editable/markings.json"),
    ),
    (
        "material",
        include_str!("../../schemas/editable/material.json"),
    ),
    ("parts", include_str!("../../schemas/editable/parts.json")),
    ("shape", include_str!("../../schemas/editable/source.json")),
];

/// A row, and what its schema finds wrong with it.
pub(crate) struct Row {
    pub value: Value,
    pub faults: Vec<String>,
}

/// The lines of the table `name` in canonical bytes, a row in each.
pub(crate) fn lines<'a>(name: &str, bytes: &'a [u8]) -> Result<Vec<&'a str>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "isn't text".to_owned())?;
    let head = format!("{{\"format\":1,\"{name}\":[\n");
    let rows = text.strip_prefix(&head);
    if let Some(rows) = rows.and_then(|rows| rows.strip_suffix("\n]}\n")) {
        return Ok(match rows {
            "" => Vec::new(),
            rows => rows.split(",\n").collect(),
        });
    }
    // Why, where the file as a whole says it.
    file(name, bytes)?;
    Err("isn't in its canonical form".into())
}

/// The row of the table `name` in `line`.
pub(crate) fn row(name: &'static str, line: &str) -> Result<Row, String> {
    let value = parse(line.as_bytes())?;
    let faults = schema(name).check(&value).into_iter().map(said).collect();
    Ok(Row { value, faults })
}

/// The rows of the table `name`. `Err` when the file as a whole can't be used; one bad
/// row is only that row's fault.
pub(crate) fn rows(name: &'static str, bytes: &[u8]) -> Result<Vec<Row>, String> {
    let (format, value) = file(name, bytes)?;
    let Value::Array(rows) = value else {
        return Err(format!("`{name}` must be a list"));
    };
    let faults = |value: &Value| {
        let found = match name {
            "evidence" => check_row(Document::Evidence, format, value).unwrap_or_default(),
            _ => schema(name).check(value),
        };
        found.into_iter().map(said).collect()
    };
    Ok((rows.into_iter())
        .map(|value| Row {
            faults: faults(&value),
            value,
        })
        .collect())
}

/// The one object of a file, such as `family.json`'s `family`.
pub(crate) fn object(name: &'static str, bytes: &[u8]) -> Result<Value, String> {
    let (_, value) = file(name, bytes)?;
    match schema(name).check(&value).into_iter().map(said).next() {
        Some(fault) => Err(fault),
        None => Ok(value),
    }
}

fn said((at, why): (String, String)) -> String {
    match at.is_empty() {
        true => why,
        false => format!("{at} {why}"),
    }
}

/// The format of a file and what it holds under `name`, and nothing beside them.
fn file(name: &str, bytes: &[u8]) -> Result<(i64, Value), String> {
    let Value::Object(mut fields) = parse(bytes)? else {
        return Err("must be a JSON object".into());
    };
    let newest = if name == "evidence" { 2 } else { 1 };
    let format = fields.remove("format").and_then(|f| f.as_i64());
    let format = format.ok_or("`format` is missing, or isn't an integer")?;
    if !(1..=newest).contains(&format) {
        return Err(format!(
            "is format {format}; this version of REDA reads up to {newest}"
        ));
    }
    let value = fields.remove(name);
    let value = value.ok_or_else(|| format!("`{name}` is missing"))?;
    match fields.keys().next() {
        Some(other) => Err(format!("`{other:.64}` is not a field here")),
        None => Ok((format, value)),
    }
}

/// The schema of a row of `name`, or of its one object.
fn schema(name: &str) -> &'static Schema {
    static ALL: OnceLock<BTreeMap<&str, Schema>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        SCHEMAS
            .iter()
            .map(|(name, text)| {
                let mut whole: Value = serde_json::from_str(text).expect("a schema is JSON");
                let mut held = whole["properties"][*name].take();
                if held["type"] == "array" {
                    held = held["items"].take();
                }
                plain(&mut held);
                (*name, Schema::compile(&held).expect("the schema compiles"))
            })
            .collect()
    });
    &all[name]
}

/// Takes out the rules between fields, which the readers check in code.
fn plain(schema: &mut Value) {
    match schema {
        Value::Object(fields) => {
            if fields.get("type").is_some_and(Value::is_string) {
                for rule in ["if", "then", "else", "not", "oneOf", "uniqueItems"] {
                    fields.remove(rule);
                }
            }
            fields.values_mut().for_each(plain);
        }
        Value::Array(items) => items.iter_mut().for_each(plain),
        _ => {}
    }
}

/// JSON in which no object has a key twice: a reader that takes the last one and a person
/// who reads the first would disagree about what it says.
pub(crate) fn parse(bytes: &[u8]) -> Result<Value, String> {
    let strict: Strict = serde_json::from_slice(bytes).map_err(|e| format!("isn't JSON: {e}"))?;
    Ok(strict.0)
}

struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Strict, D::Error> {
        d.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(v.into())
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(Strict(item)) = list.next_element()? {
            out.push(item);
        }
        Ok(out.into())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = Map::new();
        while let Some((key, Strict(value))) = map.next_entry::<String, _>()? {
            if out.contains_key(&key) {
                return Err(A::Error::custom(format!(
                    "the key `{key:.64}` is there twice"
                )));
            }
            out.insert(key, value);
        }
        Ok(out.into())
    }
}

/// The canonical bytes of a table: `{"format":1,"<name>":[`, a row per line, `]}`.
pub(crate) fn table(name: &str, format: i64, rows: &[Value]) -> Vec<u8> {
    let rows: Vec<String> = rows.iter().map(Value::to_string).collect();
    format!(
        "{{\"format\":{format},\"{name}\":[\n{}\n]}}\n",
        rows.join(",\n")
    )
    .into_bytes()
}

/// The canonical bytes of a file that holds one object: one line, its keys sorted.
pub(crate) fn single(name: &str, value: &Value) -> Vec<u8> {
    let mut whole = Map::new();
    whole.insert("format".into(), 1.into());
    whole.insert(name.into(), value.clone());
    format!("{}\n", Value::Object(whole)).into_bytes()
}
