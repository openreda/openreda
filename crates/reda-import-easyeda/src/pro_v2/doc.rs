//! One Pro v2 document: JSON Lines, each line one array (a "primitive structure array")
//! whose first element names the record, every other element in a fixed place. The first
//! record is `["DOCTYPE", type, version]`, then `["HEAD", {…}]`.

use serde_json::{Map, Value};

use crate::number;

/// A document's records, in file order.
#[derive(Clone, Debug)]
pub struct Doc {
    /// `SYMBOL`, `FOOTPRINT`, `SCH`, `PCB`, …
    pub doc_type: String,
    pub head: Map<String, Value>,
    pub records: Vec<Record>,
    /// Lines that are not JSON arrays.
    pub unreadable: usize,
}

/// One record: its fields after the name.
#[derive(Clone, Debug)]
pub struct Record(pub Vec<Value>);

impl Record {
    pub fn kind(&self) -> &str {
        self.0.first().and_then(Value::as_str).unwrap_or("")
    }

    pub fn get(&self, i: usize) -> Option<&Value> {
        self.0.get(i).filter(|v| !v.is_null())
    }

    /// Field `i` as a number.
    pub fn num(&self, i: usize) -> Option<f64> {
        self.get(i).and_then(number::value)
    }

    /// Field `i` as text: a string, or a number written out.
    pub fn text(&self, i: usize) -> Option<String> {
        match self.get(i)? {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }

    /// Field `i` as a "yes or no" flag, written `1`/`0` or `true`/`false`.
    pub fn flag(&self, i: usize) -> Option<bool> {
        match self.get(i)? {
            Value::Bool(b) => Some(*b),
            other => number::value(other).map(|v| v != 0.0),
        }
    }

    pub fn array(&self, i: usize) -> Option<&Vec<Value>> {
        self.get(i).and_then(Value::as_array)
    }
}

/// Whether `bytes` start like a Pro v2 document: a JSON array opening with `"DOCTYPE"`.
pub fn looks_like(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(256)];
    let text = String::from_utf8_lossy(head);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    text.strip_prefix('[')
        .is_some_and(|rest| rest.trim_start().starts_with("\"DOCTYPE\""))
}

/// Reads a document; `None` when it does not start with a `DOCTYPE` record.
pub fn parse(bytes: &[u8]) -> Option<Doc> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first: Vec<Value> = serde_json::from_str(lines.next()?).ok()?;
    let first = Record(first);
    if first.kind() != "DOCTYPE" {
        return None;
    }
    let mut doc = Doc {
        doc_type: first.text(1)?.trim().to_ascii_uppercase(),
        head: Map::new(),
        records: Vec::new(),
        unreadable: 0,
    };
    for line in lines {
        match serde_json::from_str::<Vec<Value>>(line) {
            Ok(fields) if !fields.is_empty() => {
                let record = Record(fields);
                if record.kind() == "HEAD" && doc.head.is_empty() {
                    if let Some(Value::Object(head)) = record.get(1) {
                        doc.head = head.clone();
                    }
                    continue;
                }
                doc.records.push(record);
            }
            _ => doc.unreadable += 1,
        }
    }
    Some(doc)
}

impl Doc {
    /// A number in the head under any of `keys`.
    pub fn head_num(&self, keys: &[&str]) -> Option<f64> {
        keys.iter()
            .find_map(|k| self.head.get(*k).and_then(number::value))
    }
}
