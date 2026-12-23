//! Embedded Models on disk: each one a STEP
//! file stored as given, gzipped, as `models/<hash>.stpz` beside a Library's `footprints/`
//! or in a Project folder, `<hash>` the SHA-256 of its uncompressed text. A Model's
//! identity is its name: there is no index.
//!
//! Attaching reads and checks a file ([`attach`]); saving writes each Model a Footprint
//! names into the folder that lacks it ([`embed`]) and deletes the ones no Footprint
//! names any more ([`prune`]). Between the two the text waits in the session's
//! [`Models`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reda_command::{CommandError, Models};
use reda_model::{ModelBox, ModelHash, ModelInfo, is_model_hash};
use schemars::JsonSchema;
use serde::Serialize;

use crate::fs::write_atomic;

/// The folder Models live in, in a Library and in a Project.
pub const FOLDER: &str = "models";

/// The extension of a Model's file.
pub const EXTENSION: &str = "stpz";

/// A Model larger than this (uncompressed) is attached with a warning: 20 MB.
pub const LARGE_MODEL: usize = 20_000_000;

/// The name of Model `hash`'s file under `folder` (a Library or Project folder).
pub fn file(folder: &Path, hash: &str) -> PathBuf {
    folder.join(FOLDER).join(format!("{hash}.{EXTENSION}"))
}

/// A Model's hash: SHA-256 over its uncompressed STEP text, in lowercase hex, with the
/// hasher the Output Manifest uses.
pub fn hash(text: &[u8]) -> ModelHash {
    ModelHash::new(reda_output::sha256_hex(text))
}

/// What meshing a Model's STEP text finds: the box around what it draws, or `None` for
/// one that parses but draws nothing. `Err` when the text is not STEP Part 21.
pub fn info(text: &[u8]) -> Result<ModelInfo, String> {
    let meshed = reda_3d::step::mesh(text)?;
    Ok(ModelInfo {
        bounds: meshed.bounding_box().map(|b| ModelBox {
            min: b.min,
            max: b.max,
        }),
    })
}

/// Every point a Model's STEP text draws (the corners of its mesh at the default mesh
/// options), placed in the Model's own coordinates, in mm. Empty when it draws nothing;
/// `Err` when the text is not STEP Part 21.
pub fn points(text: &[u8]) -> Result<Vec<[f64; 3]>, String> {
    let meshed = reda_3d::step::mesh(text)?;
    let mut out = Vec::new();
    for i in meshed.instances() {
        for s in &i.part.solids {
            let mut seen = vec![false; s.mesh.positions.len()];
            for &v in s.mesh.triangles.iter().flatten() {
                if !std::mem::replace(&mut seen[v as usize], true) {
                    out.push(i.transform.apply(s.mesh.positions[v as usize]));
                }
            }
        }
    }
    Ok(out)
}

/// One thing the attach checks found about a file they accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ModelWarning {
    /// `model_unreadable` (nothing in it can be drawn: the Stand-in Body is shown) or
    /// `large_model` (over 20 MB uncompressed).
    pub code: String,
    pub message: String,
}

/// A STEP file read and checked for attaching.
#[derive(Clone, Debug)]
pub struct Attached {
    pub hash: ModelHash,
    /// The STEP text, uncompressed, as the file held it.
    pub text: Arc<[u8]>,
    pub info: ModelInfo,
    /// The file's own name, which the Model Body shows.
    pub file_name: String,
    pub warnings: Vec<ModelWarning>,
}

/// Reads the STEP file at `path` (`.step`, `.stp` or `.stpz`; a gzipped file is unpacked
/// first) and runs the attach checks (models.md#checks-when-a-file-is-attached): a file
/// that is not STEP Part 21 is `rejected` with the reason; one that draws nothing, or is
/// over 20 MB, is accepted with a warning. `pointer` is the param that named the path.
pub fn attach(path: &Path, pointer: &str) -> Result<Attached, CommandError> {
    let bytes = std::fs::read(path).map_err(|e| {
        CommandError::invalid_params(pointer, format!("cannot read {}: {e}", path.display()))
    })?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned();
    attach_bytes(&bytes, file_name)
}

/// [`attach`] for a file already in memory, such as an entry of a zip, called
/// `file_name`.
pub fn attach_bytes(bytes: &[u8], file_name: String) -> Result<Attached, CommandError> {
    let not_step = |why: String| {
        CommandError::rejected(format!(
            "{file_name} is not a STEP Part 21 file, so it cannot be a Model: {why}"
        ))
    };
    let text: Arc<[u8]> = reda_3d::step::unpack(bytes)
        .map_err(|e| not_step(e.message))?
        .into_owned()
        .into();
    let info = info(&text).map_err(not_step)?;
    let mut warnings = Vec::new();
    if info.bounds.is_none() {
        warnings.push(ModelWarning {
            code: "model_unreadable".into(),
            message: format!(
                "nothing in {file_name} can be drawn, so the Footprint shows its Stand-in Body"
            ),
        });
    }
    if text.len() > LARGE_MODEL {
        warnings.push(ModelWarning {
            code: "large_model".into(),
            message: format!(
                "{file_name} is {:.1} MB of STEP text, more than 20 MB; it is embedded in \
                 full and makes the Library and Project that much larger",
                text.len() as f64 / 1e6
            ),
        });
    }
    Ok(Attached {
        hash: hash(&text),
        text,
        info,
        file_name,
        warnings,
    })
}

/// The STEP text of Model `hash` in `folder`'s `models/`, if it is there and unpacks.
pub fn read_file(folder: &Path, hash: &str) -> Option<Arc<[u8]>> {
    let bytes = std::fs::read(file(folder, hash)).ok()?;
    Some(reda_3d::step::unpack(&bytes).ok()?.into_owned().into())
}

/// Writes each of `hashes` that `folder`'s `models/` lacks, taking its text from
/// `text`. Returns the files written. A Model whose text is nowhere is `not_found`.
pub fn embed<'a>(
    folder: &Path,
    hashes: impl IntoIterator<Item = &'a str>,
    text: &dyn Fn(&str) -> Option<Arc<[u8]>>,
) -> Result<Vec<PathBuf>, CommandError> {
    let mut written = Vec::new();
    for hash in hashes {
        let path = file(folder, hash);
        if path.is_file() {
            continue;
        }
        let text = text(hash).ok_or_else(|| {
            CommandError::not_found(format!(
                "Model {hash} is in no Library, Project or this session, so it cannot be \
                 saved with its Body"
            ))
        })?;
        let io =
            |e: std::io::Error| CommandError::internal(format!("writing {}: {e}", path.display()));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        write_atomic(&path, &reda_3d::step::pack(&text)).map_err(io)?;
        written.push(path);
    }
    Ok(written)
}

/// Deletes every Model file in `folder`'s `models/` that `used` does not name, first
/// keeping its text in `models` so an undo that brings its Body back can still save it.
/// Files that are not named like a Model are left alone. Returns the files deleted.
pub fn prune(
    folder: &Path,
    used: &BTreeSet<&str>,
    models: &Models,
) -> Result<Vec<PathBuf>, CommandError> {
    let dir = folder.join(FOLDER);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(CommandError::internal(format!(
                "listing {}: {e}",
                dir.display()
            )));
        }
    };
    let mut doomed: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let hash = name.strip_suffix(&format!(".{EXTENSION}"))?;
            (is_model_hash(hash) && !used.contains(hash)).then(|| (hash.to_owned(), entry.path()))
        })
        .collect();
    doomed.sort();
    let mut deleted = Vec::new();
    for (hash, path) in doomed {
        if models.text(&hash).is_none()
            && let Some(text) = read_file(folder, &hash)
        {
            models.keep_text(&hash, text);
        }
        std::fs::remove_file(&path)
            .map_err(|e| CommandError::internal(format!("deleting {}: {e}", path.display())))?;
        deleted.push(path);
    }
    Ok(deleted)
}
