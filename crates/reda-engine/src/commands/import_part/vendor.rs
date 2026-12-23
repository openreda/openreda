//! Import part's KiCad files: a symbol and footprint pair, or a vendor **zip** or
//! **folder** as SnapMagic, Ultra Librarian and SamacSys hand them out.
//!
//! A download holds the part in several tools' formats, laid out as each vendor likes.
//! The KiCad symbol library and footprint are found by content, anywhere in it. Of
//! several symbols, `symbol` picks one; of several footprints, `footprint` picks one, else
//! the one the symbol's `Footprint` property names. Every file of the download is the
//! input of the model lookup's step 3 ([`kicad::Input`]), and a STEP file no footprint in
//! it names is attached at zero offset.
//!
//! A zip is read whole, with the limits of `reda_import_easyeda::archive`; a zip with no
//! KiCad files is left to the EasyEDA reader. A folder is walked to a bounded depth and
//! file count, not following symbolic links.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reda_command::CommandError;
use reda_import_easyeda::archive;
use reda_import_kicad::{KicadFile, footprint_summary, sniff, symbol_footprint, symbol_names};

use super::kicad::{self, InputFile, Source};
use super::{folder, read_input, utf8};

/// Most files a folder input may hold.
const MAX_FILES: usize = 4_096;

/// Deepest a folder input is walked.
const MAX_DEPTH: usize = 16;

/// How much of a file is read to tell whether it is a KiCad file.
const SNIFF: u64 = 256;

/// A KiCad symbol and footprint to import, and the files their models are looked for in.
pub(super) struct KicadFiles {
    pub symbol: String,
    pub footprint: String,
    /// The `.kicad_mod`: a path on disk, or for a zip entry the zip's path joined with the
    /// entry's, which the lookup's steps on disk do not find.
    pub footprint_file: PathBuf,
    pub input: kicad::Input,
    /// The symbol and footprint files' names in a download, for its errors.
    pub names: Option<(String, String)>,
}

impl KicadFiles {
    /// A loose `.kicad_sym` and `.kicad_mod`, whose models are looked for beside them.
    pub fn pair(symbol: &Path, footprint: &Path) -> Result<KicadFiles, CommandError> {
        Ok(KicadFiles {
            symbol: utf8(read_input(symbol, "symbol")?, symbol)?,
            footprint: utf8(read_input(footprint, "footprint")?, footprint)?,
            footprint_file: footprint.to_path_buf(),
            input: kicad::Input::beside(&[folder(footprint), folder(symbol)]),
            names: None,
        })
    }

    /// An error of `reda_import_kicad`, naming the download's file it is in.
    pub fn error(&self, e: &reda_import_kicad::ImportError) -> CommandError {
        match &self.names {
            None => CommandError::rejected(e.to_string()),
            Some((symbol, footprint)) => {
                let name = match e.file {
                    reda_import_kicad::SourceFile::Footprint => footprint,
                    _ => symbol,
                };
                CommandError::rejected(format!("{name}: {e}"))
            }
        }
    }
}

/// One file of a download.
struct Entry {
    file: InputFile,
    kind: Option<KicadFile>,
}

/// The KiCad part in the vendor zip or folder `file`: `None` for a file that is not a zip
/// holding KiCad files, which is left to the EasyEDA reader.
pub(super) fn open(
    file: &Path,
    symbol: Option<&str>,
    footprint: Option<&str>,
) -> Result<Option<KicadFiles>, CommandError> {
    let (entries, what) = if file.is_dir() {
        (walk(file)?, "folder")
    } else {
        let bytes = read_input(file, "part")?;
        if !archive::is_zip(&bytes) {
            return Ok(None);
        }
        let entries = archive::entries(&bytes)
            .map_err(|e| CommandError::rejected(format!("{}: {e}", file.display())))?;
        let entries = entries
            .into_iter()
            .map(|e| Entry {
                kind: sniff(&e.bytes),
                file: InputFile {
                    name: e.name,
                    source: Source::Bytes(Arc::from(e.bytes)),
                },
            })
            .collect();
        (entries, "zip")
    };
    let of = |kind| entries.iter().filter(move |e| e.kind == Some(kind));
    let symbols: Vec<&Entry> = of(KicadFile::SymbolLibrary).collect();
    let footprints: Vec<&Entry> = of(KicadFile::Footprint).collect();
    match (symbols.is_empty(), footprints.is_empty()) {
        (true, true) if what == "zip" => return Ok(None),
        (false, false) => {}
        (true, _) | (_, true) => {
            let missing = match symbols.is_empty() {
                true => "KiCad symbol library (`.kicad_sym`, KiCad 6 or later)",
                false => "KiCad footprint (`.kicad_mod`)",
            };
            return Err(CommandError::rejected(format!(
                "the {what} {} holds no {missing}; Import part reads a vendor download's \
                 KiCad files",
                file.display()
            )));
        }
    }
    let text = |entry: &Entry| -> Result<String, CommandError> {
        let bytes = match &entry.file.source {
            Source::Path(path) => read_input(path, "part")?,
            Source::Bytes(bytes) => bytes.to_vec(),
        };
        String::from_utf8(bytes)
            .map_err(|_| CommandError::rejected(format!("{} is not UTF-8 text", entry.file.name)))
    };
    let (symbol_entry, symbol_text) = pick_symbol(&symbols, symbol, what, &text)?;
    let mut summaries = Vec::new();
    for entry in &footprints {
        let footprint_text = text(entry)?;
        let summary = footprint_summary(&footprint_text)
            .map_err(|e| CommandError::rejected(format!("{}: {e}", entry.file.name)))?;
        summaries.push((*entry, footprint_text, summary));
    }
    let named = summaries
        .iter()
        .flat_map(|(_, _, s)| s.models.iter().map(|m| m.path.clone()))
        .collect();
    let wanted = match footprint {
        Some(name) => Some(name.to_owned()),
        None if summaries.len() == 1 => None,
        None => symbol_footprint(&symbol_text, symbol)
            .map_err(|e| CommandError::rejected(format!("{}: {e}", symbol_entry.file.name)))?,
    };
    let stem = |entry: &Entry| {
        Path::new(&entry.file.name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let chosen = match &wanted {
        None if summaries.len() == 1 => Some(0),
        None => None,
        Some(name) => {
            let is = |eq: &dyn Fn(&str, &str) -> bool| {
                summaries
                    .iter()
                    .position(|(entry, _, s)| eq(&s.name, name) || eq(&stem(entry), name))
            };
            is(&|a, b| a == b).or_else(|| is(&|a, b| a.eq_ignore_ascii_case(b)))
        }
    };
    let Some(chosen) = chosen else {
        let names: Vec<&str> = summaries.iter().map(|(_, _, s)| s.name.as_str()).collect();
        let why = match (footprint, &wanted) {
            (Some(name), _) => format!("the {what} holds no footprint {name:?}"),
            (None, Some(name)) => format!(
                "the {what} holds {} footprints and none is {name:?}, the one the symbol \
                 names",
                names.len()
            ),
            (None, None) => format!(
                "the {what} holds {} footprints and the symbol names none",
                names.len()
            ),
        };
        return Err(CommandError::invalid_params(
            "/footprint",
            format!("{why}; pick one of {} in `footprint`", names.join(", ")),
        ));
    };
    let (footprint_entry, footprint_text, _) = summaries.swap_remove(chosen);
    let footprint_file = match &footprint_entry.file.source {
        Source::Path(path) => path.clone(),
        Source::Bytes(_) => file.join(&footprint_entry.file.name),
    };
    let names = Some((
        symbol_entry.file.name.clone(),
        footprint_entry.file.name.clone(),
    ));
    Ok(Some(KicadFiles {
        symbol: symbol_text,
        footprint: footprint_text,
        footprint_file,
        input: kicad::Input {
            files: entries.into_iter().map(|e| e.file).collect(),
            named: Some(named),
        },
        names,
    }))
}

/// The symbol library to import from, with its text: the one holding `symbol` when
/// given, else the only one, or the first of several that all hold just one symbol of
/// the same name (a download's copies for several KiCad versions).
fn pick_symbol<'a>(
    libraries: &[&'a Entry],
    symbol: Option<&str>,
    what: &str,
    text: &dyn Fn(&Entry) -> Result<String, CommandError>,
) -> Result<(&'a Entry, String), CommandError> {
    let mut read = Vec::new();
    for entry in libraries {
        let lib = text(entry)?;
        let names = symbol_names(&lib)
            .map_err(|e| CommandError::rejected(format!("{}: {e}", entry.file.name)))?;
        read.push((*entry, lib, names));
    }
    let mut all: Vec<String> = Vec::new();
    for name in read.iter().flat_map(|(_, _, n)| n) {
        if !all.contains(name) {
            all.push(name.clone());
        }
    }
    let found = match symbol {
        Some(name) => read
            .iter()
            .position(|(_, _, n)| n.iter().any(|s| s == name)),
        None if read.len() == 1 || all.len() == 1 => Some(0),
        None => None,
    };
    match found.map(|i| read.swap_remove(i)) {
        Some((entry, lib, _)) => Ok((entry, lib)),
        None => Err(CommandError::invalid_params(
            "/symbol",
            match symbol {
                Some(name) => format!(
                    "the {what} holds no symbol {name:?}; it holds {}",
                    all.join(", ")
                ),
                None => format!(
                    "the {what} holds the symbols {}; pick one in `symbol`",
                    all.join(", ")
                ),
            },
        )),
    }
}

/// Every file under `root`, by path, sniffed for KiCad files.
fn walk(root: &Path) -> Result<Vec<Entry>, CommandError> {
    let mut paths = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| {
            CommandError::internal(format!("could not read the folder {}: {e}", dir.display()))
        })?;
        for entry in entries.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && depth < MAX_DEPTH {
                stack.push((entry.path(), depth + 1));
            } else if kind.is_file() {
                paths.push(entry.path());
                if paths.len() > MAX_FILES {
                    return Err(CommandError::rejected(format!(
                        "the folder {} holds more than {MAX_FILES} files; choose the part's \
                         own folder",
                        root.display()
                    )));
                }
            }
        }
    }
    paths.sort();
    Ok(paths
        .into_iter()
        .map(|path| {
            let mut head = Vec::new();
            let kind = std::fs::File::open(&path)
                .and_then(|f| f.take(SNIFF).read_to_end(&mut head))
                .ok()
                .and_then(|_| sniff(&head));
            Entry {
                kind,
                file: InputFile {
                    name: path.display().to_string(),
                    source: Source::Path(path),
                },
            }
        })
        .collect())
}
