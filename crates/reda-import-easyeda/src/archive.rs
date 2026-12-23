//! Zip inputs: an EasyEDA Std editor download and Pro's `.epro`/`.elibz` ones, read whole
//! into memory with limits, so a hostile file cannot make the reader take unbounded
//! memory. Public because Import part reads a vendor's KiCad zip through it too.

use std::io::{Cursor, Read};

use crate::{File, ImportError};

/// Most entries a zip may have.
const MAX_ENTRIES: usize = 4_096;

/// Most bytes one entry may unpack to: room for a large STEP Model.
const MAX_ENTRY: u64 = 256 * 1024 * 1024;

/// Most bytes all entries together may unpack to.
const MAX_TOTAL: u64 = 512 * 1024 * 1024;

/// Whether `bytes` begin as a zip (a local file header, or the end record of an empty one).
pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")
}

/// Every file entry, in the zip's order, but those named outside the zip.
pub fn entries(bytes: &[u8]) -> Result<Vec<File>, ImportError> {
    let bad = |e: zip::result::ZipError| ImportError::new(format!("the zip cannot be read: {e}"));
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(bad)?;
    if zip.len() > MAX_ENTRIES {
        return Err(ImportError::new(format!(
            "the zip has {} entries, more than the {MAX_ENTRIES} Import part reads",
            zip.len()
        )));
    }
    let mut out = Vec::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(bad)?;
        if entry.is_dir() {
            continue;
        }
        // The name as a path inside the zip, `/`-separated: one reaching outside it
        // (`../`) is left out, and a leading `/` or `./` and inner `..` are resolved, as
        // a vendor zip's footprint is placed beside the zip for its model lookup.
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let name = (enclosed.components())
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let mut data = Vec::new();
        let read = (&mut entry)
            .take(MAX_ENTRY + 1)
            .read_to_end(&mut data)
            .map_err(|e| ImportError::new(format!("{name} in the zip cannot be read: {e}")))?;
        if read as u64 > MAX_ENTRY {
            return Err(ImportError::new(format!(
                "{name} in the zip unpacks to more than {} MB",
                MAX_ENTRY / (1024 * 1024)
            )));
        }
        total += read as u64;
        if total > MAX_TOTAL {
            return Err(ImportError::new(format!(
                "the zip unpacks to more than {} MB",
                MAX_TOTAL / (1024 * 1024)
            )));
        }
        out.push(File { name, bytes: data });
    }
    Ok(out)
}
