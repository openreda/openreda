//! The canonical bytes of a package's Documents:
//! one row per line, sorted
//! by UUID, compact, keys sorted. A digest is over these bytes, so a Document that says
//! the same in other bytes is refused rather than read.

use serde::Serialize;
use serde_json::Value;

use crate::files::Document;

/// The canonical bytes of `document` in `format` holding `rows`, sorted here by `id`.
pub fn document(document: Document, format: u8, rows: &[Value]) -> Vec<u8> {
    let mut rows: Vec<&Value> = rows.iter().collect();
    rows.sort_by_key(|row| row["id"].as_str().unwrap_or_default());
    lines(document, i64::from(format), rows)
}

/// `rows` as a Document's bytes, in the order given.
pub(crate) fn lines<'a>(
    document: Document,
    format: i64,
    rows: impl IntoIterator<Item = &'a Value>,
) -> Vec<u8> {
    let mut out = format!("{{\"format\":{format},\"{}\":[\n", document.table()).into_bytes();
    write_rows(&mut out, rows);
    out.extend_from_slice(b"\n]}\n");
    out
}

fn write_rows<'a>(out: &mut Vec<u8>, rows: impl IntoIterator<Item = &'a Value>) {
    for (i, row) in rows.into_iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(b",\n");
        }
        write(out, row);
    }
}

/// `value` compact, its keys sorted: `serde_json`'s map is sorted, and its strings use
/// the escapes the format asks for.
fn write(out: &mut Vec<u8>, value: &Value) {
    let mut serializer = serde_json::Serializer::new(out);
    value
        .serialize(&mut serializer)
        .expect("a JSON value writes to memory");
}

/// The canonical bytes of a texture recipe:
/// its root keys in the
/// schema's order, one node per line. `None` when a root key is missing.
pub fn recipe(recipe: &Value) -> Option<Vec<u8>> {
    let object = recipe.as_object()?;
    let mut out = Vec::new();
    for (i, key) in ["format", "algorithm", "space", "origin", "axes"]
        .iter()
        .enumerate()
    {
        out.extend_from_slice(if i == 0 { b"{" } else { b"," });
        out.extend_from_slice(format!("\"{key}\":").as_bytes());
        write(&mut out, object.get(*key)?);
    }
    out.extend_from_slice(b",\"nodes\":[\n");
    write_rows(&mut out, object.get("nodes")?.as_array()?);
    out.extend_from_slice(b"\n],\"outputs\":");
    write(&mut out, object.get("outputs")?);
    out.extend_from_slice(b"}\n");
    Some(out)
}
