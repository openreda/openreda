//! What may be in a collection: the records of Parts, fonts, and the pictures a Model's
//! surfaces need. No datasheet, photo, STEP file, script or logo.
//! The builder asks before it
//! packs a file, and the check of a finished file asks again.

use serde_json::Value;

use crate::resolve::{RecordKind, parse_strict};

/// What a file in one of these forms holds wherever it stands, also packed into text.
const FORBIDDEN: [(&[u8], &str); 4] = [
    (b"%PDF-", "a PDF"),
    (b"JVBERi0", "a PDF"),
    (b"ISO-10303-21;", "a STEP file"),
    (b"SVNPLTEwMzAzLTIx", "a STEP file"),
];

/// How each allowed binary file starts.
const ALLOWED: [&[u8]; 4] = [b"\x89PNG\r\n\x1a\n", b"\x00\x01\x00\x00", b"OTTO", b"true"];

/// Checks that no datasheet or STEP file is anywhere in `bytes`, the file `name`.
pub fn free_of_documents(name: &str, bytes: &[u8]) -> Result<(), String> {
    for (mark, what) in FORBIDDEN {
        if contains(bytes, mark) {
            return Err(format!("{what} is in {name}"));
        }
    }
    Ok(())
}

/// Checks the file `name` of a record of `kind`. `Err` says what it is that may not go in.
pub fn allowed(kind: RecordKind, name: &str, bytes: &[u8]) -> Result<(), String> {
    free_of_documents(name, bytes)?;
    let binary = kind == RecordKind::Resource || name.starts_with("resources/");
    if binary && bytes.first() != Some(&b'{') {
        return match ALLOWED.iter().any(|start| bytes.starts_with(start)) {
            true => Ok(()),
            false => Err(format!("{name} is {}", what_is(bytes))),
        };
    }
    let value = parse_strict(bytes).map_err(|why| format!("{name} {why}"))?;
    let rows = |table: &str| value[table].as_array().cloned().unwrap_or_default();
    if kind == RecordKind::Marking && (rows("markings").iter()).any(is_art) {
        return Err(format!(
            "{name} prints a picture, which may be a logo; those have a store of their own"
        ));
    }
    if rows("surfaces").iter().any(|row| !row["logo"].is_null()) {
        return Err(format!(
            "{name} draws a manufacturer's logo; those have a store of their own"
        ));
    }
    Ok(())
}

fn is_art(rule: &Value) -> bool {
    rule["content"]["kind"] == "art"
}

fn what_is(bytes: &[u8]) -> &'static str {
    match bytes {
        [0xff, 0xd8, 0xff, ..] => "a photo",
        [0x1f, 0x8b, ..] => "a compressed file",
        [b'P', b'K', ..] => "a zip",
        _ => "neither a font, a PNG nor a record of a Model",
    }
}

fn contains(bytes: &[u8], mark: &[u8]) -> bool {
    // The first byte is looked for by itself, which is much quicker.
    let mut rest = bytes;
    while let Some(at) = rest.iter().position(|b| *b == mark[0]) {
        if rest[at..].starts_with(mark) {
            return true;
        }
        rest = &rest[at + 1..];
    }
    false
}
