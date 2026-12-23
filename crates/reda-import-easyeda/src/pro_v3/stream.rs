//! A Pro v3 change-log stream (`.epru` in a project, `.elibu` in a library): every change
//! appends a line, so the same record may appear many times and only the last write
//! counts.
//!
//! Each line is two JSON values joined by `||` and closed by `|`: the outer one, `{"type",
//! "id", "ticket"}`, is what the "eventual consistency" layer keeps records apart by; the
//! inner one is the record itself. A `DOCHEAD` row (`{"docType", "uuid", "client"}`)
//! opens a document, and every row up to the next `DOCHEAD` belongs to it; a later
//! `DOCHEAD` with the same `uuid` carries on the same document.
//!
//! Within a document, rows of the same `type` and `id` are one record: the higher
//! `ticket` wins, and on equal tickets the smaller `client` of the `DOCHEAD` in effect.
//! An inner value of `""` deletes the record; a `DELETE_DOC` record whose `isDelete` is
//! true deletes the document. Merging needs only the outer value, so the inner one is kept
//! as text and parsed only when read.

use std::collections::HashMap;

use serde_json::{Map, Value};

/// One document after merging.
#[derive(Clone, Debug)]
pub struct Doc<'a> {
    /// `SYMBOL`, `FOOTPRINT`, `DEVICE`, `PCB`, …
    pub doc_type: String,
    pub uuid: String,
    /// The live records, in the order each first appeared.
    pub records: Vec<Record<'a>>,
}

/// One live record: its type, id and inner JSON text.
#[derive(Clone, Debug)]
pub struct Record<'a> {
    pub kind: String,
    pub id: String,
    pub inner: &'a str,
}

impl Record<'_> {
    /// The record as a JSON object; `None` when the inner text is not one.
    pub fn object(&self) -> Option<Map<String, Value>> {
        match serde_json::from_str(self.inner).ok()? {
            Value::Object(map) => Some(map),
            _ => None,
        }
    }
}

impl<'a> Doc<'a> {
    /// The first live record of `kind`.
    pub fn first(&self, kind: &str) -> Option<&Record<'a>> {
        self.records.iter().find(|r| r.kind == kind)
    }
}

/// Whether the inner text deletes its record.
fn deletes(inner: &str) -> bool {
    inner.trim() == "\"\""
}

struct Entry<'a> {
    kind: String,
    id: String,
    ticket: f64,
    client: String,
    inner: &'a str,
}

struct Building<'a> {
    doc_type: String,
    uuid: String,
    entries: Vec<Entry<'a>>,
    index: HashMap<(String, String), usize>,
}

/// A value used as an id or a client: a string as is, anything else as its JSON.
fn key_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Splits a line into its outer object and inner text.
fn split(line: &str) -> Option<(Map<String, Value>, &str)> {
    let at = line.find("||")?;
    let outer = match serde_json::from_str(&line[..at]).ok()? {
        Value::Object(map) => map,
        _ => return None,
    };
    let inner = line[at + 2..].trim_end();
    let inner = inner.strip_suffix('|').unwrap_or(inner).trim();
    Some((outer, inner))
}

/// Reads a stream into its documents, in the order each first appeared. Lines that are
/// not records, and records before any `DOCHEAD`, are skipped.
pub fn parse(text: &str) -> Vec<Doc<'_>> {
    let text = text.trim_start_matches('\u{feff}');
    let mut docs: Vec<Building> = Vec::new();
    let mut by_uuid: HashMap<String, usize> = HashMap::new();
    let mut current: Option<(usize, String)> = None;
    for line in text.lines() {
        let Some((outer, inner)) = split(line.trim()) else {
            continue;
        };
        let kind = key_text(outer.get("type"));
        if kind == "DOCHEAD" {
            let Ok(Value::Object(head)) = serde_json::from_str::<Value>(inner) else {
                current = None;
                continue;
            };
            let uuid = key_text(head.get("uuid"));
            let doc_type = key_text(head.get("docType")).trim().to_ascii_uppercase();
            let n = *by_uuid.entry(uuid.clone()).or_insert_with(|| {
                docs.push(Building {
                    doc_type: doc_type.clone(),
                    uuid,
                    entries: Vec::new(),
                    index: HashMap::new(),
                });
                docs.len() - 1
            });
            if docs[n].doc_type.is_empty() {
                docs[n].doc_type = doc_type;
            }
            current = Some((n, key_text(head.get("client"))));
            continue;
        }
        let Some((n, client)) = &current else {
            continue;
        };
        let id = key_text(outer.get("id"));
        let ticket = outer.get("ticket").and_then(Value::as_f64).unwrap_or(0.0);
        let doc = &mut docs[*n];
        match doc.index.get(&(kind.clone(), id.clone())) {
            Some(&i) => {
                let old = &mut doc.entries[i];
                if ticket > old.ticket || (ticket == old.ticket && *client < old.client) {
                    old.ticket = ticket;
                    old.client = client.clone();
                    old.inner = inner;
                }
            }
            None => {
                doc.index
                    .insert((kind.clone(), id.clone()), doc.entries.len());
                doc.entries.push(Entry {
                    kind,
                    id,
                    ticket,
                    client: client.clone(),
                    inner,
                });
            }
        }
    }
    docs.into_iter()
        .filter_map(|doc| {
            let records: Vec<Record> = doc
                .entries
                .into_iter()
                .filter(|e| !deletes(e.inner))
                .map(|e| Record {
                    kind: e.kind,
                    id: e.id,
                    inner: e.inner,
                })
                .collect();
            let deleted = records.iter().any(|r| {
                r.kind == "DELETE_DOC"
                    && r.object()
                        .and_then(|o| o.get("isDelete").cloned())
                        .is_some_and(|v| v == Value::Bool(true) || v == 1)
            });
            (!deleted).then_some(Doc {
                doc_type: doc.doc_type,
                uuid: doc.uuid,
                records,
            })
        })
        .collect()
}
