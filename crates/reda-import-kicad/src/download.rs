//! What Import part reads to find the part in a vendor zip or folder, without importing
//! it: which files are KiCad symbol libraries and footprints (by content, as their names
//! vary between services), the symbols a library holds and the footprint each names, and
//! the models a footprint names.

use crate::model::FootprintModel;
use crate::{ImportError, SourceFile, footprint, sexpr, symbol};

/// A KiCad file, told by its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KicadFile {
    /// A symbol library (`.kicad_sym`).
    SymbolLibrary,
    /// A footprint (`.kicad_mod`), `(footprint …)` or legacy `(module …)`.
    Footprint,
}

/// Which KiCad file `bytes` begins as, if any: its first list's head, after any
/// byte-order mark and white space. Only the start is looked at, so a caller may pass
/// the first few bytes of a large file.
pub fn sniff(bytes: &[u8]) -> Option<KicadFile> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace())?;
    let rest = bytes[start..].strip_prefix(b"(")?;
    let head: Vec<u8> = rest
        .iter()
        .copied()
        .skip_while(u8::is_ascii_whitespace)
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .collect();
    match head.as_slice() {
        b"kicad_symbol_lib" => Some(KicadFile::SymbolLibrary),
        b"footprint" | b"module" => Some(KicadFile::Footprint),
        _ => None,
    }
}

/// The names of the symbols in the library `symbol_lib`, in file order.
pub fn symbol_names(symbol_lib: &str) -> Result<Vec<String>, ImportError> {
    let root = sexpr::parse(symbol_lib).map_err(|e| e.into_import(SourceFile::Symbol))?;
    if root.head() != Some("kicad_symbol_lib") {
        return Err(ImportError {
            file: SourceFile::Symbol,
            line: None,
            message: "this is not a KiCad symbol library (`kicad_symbol_lib`)".into(),
        });
    }
    Ok(root
        .children("symbol")
        .filter_map(|s| s.arg(0))
        .map(str::to_owned)
        .collect())
}

/// The footprint the symbol `pick` (or the only one) of `symbol_lib` names in its
/// `Footprint` property, without the library before `:`; `None` when it names none.
pub fn symbol_footprint(
    symbol_lib: &str,
    pick: Option<&str>,
) -> Result<Option<String>, ImportError> {
    let root = sexpr::parse(symbol_lib).map_err(|e| e.into_import(SourceFile::Symbol))?;
    let source = symbol::read(&root, pick).map_err(|e| e.into_import(SourceFile::Symbol))?;
    Ok(source
        .properties
        .iter()
        .find(|(key, _)| key == "Footprint")
        .map(|(_, value)| value.rsplit(':').next().unwrap_or(value).trim().to_owned())
        .filter(|name| !name.is_empty()))
}

/// A footprint's name (without a `<library>:` before it) and its models, as written.
#[derive(Clone, Debug, PartialEq)]
pub struct FootprintSummary {
    pub name: String,
    pub models: Vec<FootprintModel>,
}

/// The name and models of the footprint `footprint` (the text of a `.kicad_mod`).
pub fn footprint_summary(footprint: &str) -> Result<FootprintSummary, ImportError> {
    let root = sexpr::parse(footprint).map_err(|e| e.into_import(SourceFile::Footprint))?;
    let source = footprint::read(&root).map_err(|e| e.into_import(SourceFile::Footprint))?;
    Ok(FootprintSummary {
        name: source.name,
        models: source.models,
    })
}
