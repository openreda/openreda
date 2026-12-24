//! Embedded Models on disk: each one a STEP
//! file stored as given, gzipped, as `models/<hash>.stpz` beside a Library's `footprints/`
//! or in a Project folder, `<hash>` the SHA-256 of its uncompressed text. A Model's
//! identity is its name: there is no index.
//!
//! One of REDA's own Models is a file per record instead: each of its Documents, finishes
//! and resources as `models/<sha256>.json`, named by the digest of its original bytes.
//! Two Models share the records they have
//! in common. Which ones a Body needs follows from the digest it names ([`Wanted`]).
//!
//! Attaching reads and checks a file ([`attach`]); saving writes each Model a Footprint
//! names into the folder that lacks it ([`embed`]) and deletes the ones no Footprint
//! names any more ([`prune`]). Between the two the text waits in the session's
//! [`Models`].

mod choices;
mod native;
mod parts;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reda_3d::{ContactShapes, Fault, Model, Placeable, Proofs};
use reda_command::{CommandError, Models};
use reda_model::{Body, ModelBox, ModelHash, ModelInfo, ModelUse, is_digest};
use schemars::JsonSchema;
use serde::Serialize;

pub use choices::choices_of;
pub use native::{AttachedPackage, package_folder, stored as stored_package};
pub use parts::parts_of;

/// The folder Models live in, in a Library and in a Project.
pub const FOLDER: &str = "models";

/// The extension of a STEP Model's file.
pub const EXTENSION: &str = "stpz";

/// The extension of a record of a native Model.
const RECORD: &str = "json";

/// A Model larger than this (uncompressed) is attached with a warning: 20 MB.
pub const LARGE_MODEL: usize = 20_000_000;

/// The name of STEP Model `hash`'s file under `folder` (a Library or Project folder).
pub fn file(folder: &Path, hash: &str) -> PathBuf {
    folder.join(FOLDER).join(format!("{hash}.{EXTENSION}"))
}

/// A Model's hash: SHA-256 over its uncompressed STEP text, in lowercase hex, with the
/// hasher the Output Manifest uses.
pub fn hash(text: &[u8]) -> ModelHash {
    ModelHash::new(reda_output::sha256_hex(text))
}

/// One record of a native Model, in `folder` (a Library or Project folder).
pub fn record_file(folder: &Path, digest: &str) -> PathBuf {
    folder.join(FOLDER).join(format!("{digest}.{RECORD}"))
}

/// Finds STEP text or a record by its hash.
pub type Find<'a> = &'a dyn Fn(&str) -> Option<Arc<[u8]>>;

/// The files some Footprints need in a `models/` folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    /// STEP Models, by hash.
    steps: BTreeSet<String>,
    /// Records of native Models, by digest.
    records: BTreeSet<String>,
    /// The `package.json` of a native Model is missing or damaged, so which records are its
    /// others isn't known: every record there may be one.
    unsure: bool,
}

impl Wanted {
    /// Everything the Bodies of `footprints` need. `find` gives the records that name
    /// others. Of a native Model whose `package.json` it hasn't, or has damaged, that one alone
    /// is wanted, and every record already there is held, so that putting that one file back
    /// is enough.
    pub fn of<'a>(
        footprints: impl IntoIterator<Item = &'a reda_model::Footprint>,
        find: Find<'_>,
    ) -> Wanted {
        let mut wanted = Wanted::default();
        for body in footprints.into_iter().flat_map(|f| &f.bodies) {
            let Body::Model(body) = body else {
                continue;
            };
            let Some(native) = &body.native else {
                wanted.steps.insert(body.model.to_string());
                continue;
            };
            let finishes = native.variants.iter().map(|v| v.record.to_string());
            wanted.records.extend(finishes);
            if !wanted.records.insert(body.model.to_string()) {
                continue;
            }
            match find(&body.model) {
                Some(manifest) if reda_package::sha256_hex(&manifest) == *body.model => {
                    (wanted.records).extend(reda_package::records_named_by(&manifest));
                }
                _ => wanted.unsure = true,
            }
        }
        wanted
    }

    /// These and those of `other`.
    pub fn and(&self, other: Wanted) -> Wanted {
        Wanted {
            steps: self.steps.union(&other.steps).cloned().collect(),
            records: self.records.union(&other.records).cloned().collect(),
            unsure: self.unsure || other.unsure,
        }
    }

    /// Adds the records that say how Parts look, by their digests
    /// ([`Part::appearance`](reda_model::Part)), and everything they name. While one of
    /// them is missing or damaged, every record there is held, as for a Model.
    pub fn with_looks<'a>(
        mut self,
        looks: impl IntoIterator<Item = &'a ModelHash>,
        find: Find<'_>,
    ) -> Wanted {
        let mut open: Vec<String> = looks.into_iter().map(ModelHash::to_string).collect();
        let mut seen = BTreeSet::new();
        while let Some(digest) = open.pop() {
            if !seen.insert(digest.clone()) {
                continue;
            }
            match find(&digest) {
                Some(bytes) if reda_package::sha256_hex(&bytes) == digest => {
                    open.extend(crate::appearance::named_by(&bytes));
                }
                _ => self.unsure = true,
            }
            self.records.insert(digest);
        }
        self
    }

    /// The STEP Models with these hashes.
    pub fn steps<'a>(hashes: impl IntoIterator<Item = &'a str>) -> Wanted {
        Wanted {
            steps: hashes.into_iter().map(str::to_owned).collect(),
            ..Wanted::default()
        }
    }

    /// Whether the file called `name` in `models/` is one of them; `None` for a file that is
    /// not named as a Model's is.
    fn holds(&self, name: &str) -> Option<(String, bool)> {
        let (hash, extension) = name.split_once('.')?;
        let held = match extension {
            EXTENSION => self.steps.contains(hash),
            RECORD => self.unsure || self.records.contains(hash),
            _ => return None,
        };
        is_digest(hash).then(|| (hash.to_owned(), held))
    }

    /// Each hash with its path under a folder with a `models/`.
    pub fn files(&self) -> impl Iterator<Item = (&str, String)> {
        let path = |hash: &str, extension| format!("{FOLDER}/{hash}.{extension}");
        let steps = (self.steps.iter()).map(move |h| (h.as_str(), path(h, EXTENSION)));
        let records = (self.records.iter()).map(move |h| (h.as_str(), path(h, RECORD)));
        steps.chain(records)
    }

    /// Those `keep` says to.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.steps.retain(|h| keep(h));
        self.records.retain(|h| keep(h));
    }
}

/// How large `model` is as it is used: the box a STEP file's mesh fills, or a native
/// Model's exact one. `None` when `find` hasn't got it. One that can't be read or draws
/// nothing has no box. A shape that `proofs` have isn't proved again.
pub fn info_of(model: &ModelUse, find: Find<'_>, proofs: &Proofs) -> Option<ModelInfo> {
    let Some(native) = &model.native else {
        let text = step_text(&model.model, find)?;
        // A file that no longer parses draws nothing.
        return Some(info(&text).unwrap_or(ModelInfo::sized(None)));
    };
    match Placeable::load(&model.model, native, find, proofs) {
        Ok(placed) => Some(ModelInfo {
            bounds: placed.bounds(),
            largest: placed.largest_bounds(),
        }),
        Err(Fault::NotFound) => None,
        Err(_) => Some(ModelInfo::sized(None)),
    }
}

/// Every point `model`'s mesh draws, in mm in its own coordinates. `None` when `find` hasn't
/// got it, `Err` when it can't be read.
pub fn points_of(
    model: &ModelUse,
    find: Find<'_>,
    proofs: &Proofs,
) -> Option<Result<Vec<[f64; 3]>, String>> {
    let Some(native) = &model.native else {
        return Some(points(&step_text(&model.model, find)?));
    };
    match Placeable::load(&model.model, native, find, proofs) {
        Ok(placed) => Some(Ok(Model::of_native(placed.model(&Default::default()))
            .points()
            .collect())),
        Err(Fault::NotFound) => None,
        Err(fault) => Some(Err(fault.to_string())),
    }
}

/// The contacts of `model`. `None` when `find` hasn't got it, `Err` when it can't be read or
/// is a STEP file, which has none.
pub fn contacts_of(
    model: &ModelUse,
    find: Find<'_>,
    proofs: &Proofs,
) -> Option<Result<ContactShapes, String>> {
    let Some(native) = &model.native else {
        return Some(Err("a STEP file has no contacts".into()));
    };
    match Placeable::load(&model.model, native, find, proofs) {
        Ok(placed) => Some(Ok(ContactShapes::of(&placed.package))),
        Err(Fault::NotFound) => None,
        Err(fault) => Some(Err(fault.to_string())),
    }
}

/// The STEP text with this hash; a record of a native Model is none.
fn step_text(hash: &str, find: Find<'_>) -> Option<Arc<[u8]>> {
    find(hash).filter(|text| text.first() != Some(&b'{'))
}

/// What meshing a Model's STEP text finds: the box around what it draws, or `None` for
/// one that parses but draws nothing. `Err` when the text is not STEP Part 21.
pub fn info(text: &[u8]) -> Result<ModelInfo, String> {
    let meshed = reda_3d::step::mesh(text)?;
    Ok(ModelInfo::sized(meshed.bounding_box().map(|b| ModelBox {
        min: b.min,
        max: b.max,
    })))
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
    /// `model_unreadable` (nothing in it can be drawn), `large_model` (over 20 MB
    /// uncompressed) or `contact_off_pad` (a contact of one of REDA's own Models isn't on
    /// the Pad with its number, or a Pad has none).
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
                "nothing in {file_name} can be drawn, so nothing is shown for it in 3D"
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

/// The STEP text of Model `hash` in `folder`'s `models/`, if it is there and unpacks, or the
/// record with that digest as it is there: a damaged one is found so by its digest.
pub fn read_file(folder: &Path, hash: &str) -> Option<Arc<[u8]>> {
    if let Ok(bytes) = std::fs::read(file(folder, hash)) {
        return Some(reda_3d::step::unpack(&bytes).ok()?.into_owned().into());
    }
    let bytes = std::fs::read(record_file(folder, hash)).ok()?;
    Some(reda_package::original(hash, bytes).into())
}

/// What the `models/` of some folders have by one name.
pub(crate) enum Held {
    /// STEP text, or a record that is what its name says.
    Whole(Arc<[u8]>),
    /// Only records that aren't: the first of them.
    Damaged(Arc<[u8]>),
}

/// [`read_file`] in each of `folders` in turn. A damaged record in one of them doesn't hide a
/// whole one in the next.
pub(crate) fn held_in<'a>(folders: impl IntoIterator<Item = &'a Path>, hash: &str) -> Option<Held> {
    let mut damaged = None;
    for text in folders.into_iter().filter_map(|f| read_file(f, hash)) {
        let is_record = text.first() == Some(&b'{');
        if !is_record || reda_package::sha256_hex(&text) == hash {
            return Some(Held::Whole(text));
        }
        damaged = damaged.or(Some(Held::Damaged(text)));
    }
    damaged
}

/// The text or record `folders` have by `hash`, a whole one before a damaged one. Whoever
/// uses a damaged one finds it so by its digest.
pub(crate) fn find_in<'a>(
    folders: impl IntoIterator<Item = &'a Path>,
    hash: &str,
) -> Option<Arc<[u8]>> {
    match held_in(folders, hash)? {
        Held::Whole(text) | Held::Damaged(text) => Some(text),
    }
}

/// What a file of `models/` holds for `bytes`: STEP text gzipped, a JSON record as it is and
/// any other resource wrapped in JSON.
fn stored(path: &str, bytes: &[u8]) -> Vec<u8> {
    match (path.ends_with(EXTENSION), bytes.first()) {
        (true, _) => reda_3d::step::pack(bytes).to_vec(),
        (false, Some(b'{')) => bytes.to_vec(),
        (false, _) => reda_package::wrap(bytes),
    }
}

/// What the file `path` of a [`Wanted`] is to hold, when `text` has it and it is what its
/// name says.
pub(crate) fn whole(hash: &str, path: &str, text: Find<'_>) -> Option<Arc<[u8]>> {
    text(hash).filter(|t| path.ends_with(EXTENSION) || reda_package::sha256_hex(t) == hash)
}

/// Each file of `wanted` that `folder`'s `models/` lacks, as the path under `folder` and the
/// bytes to write there, its text taken from `text`. A Model whose text is nowhere is
/// `not_found`, and so is a record that is not what its name says.
pub fn lacking(
    folder: &Path,
    wanted: &Wanted,
    text: Find<'_>,
) -> Result<Vec<(String, Vec<u8>)>, CommandError> {
    let mut out = Vec::new();
    for (hash, path) in wanted.files() {
        if folder.join(&path).is_file() {
            continue;
        }
        let text = whole(hash, &path, text).ok_or_else(|| {
            CommandError::not_found(format!(
                "Model {hash} is in no Library, Project or this session, so it cannot be \
                     saved with its Body"
            ))
        })?;
        let bytes = stored(&path, &text);
        out.push((path, bytes));
    }
    Ok(out)
}

/// Writes each file of `wanted` that `folder`'s `models/` lacks ([`lacking`]). Returns the
/// files written.
pub fn embed(folder: &Path, wanted: &Wanted, text: Find<'_>) -> Result<Vec<PathBuf>, CommandError> {
    let mut written = Vec::new();
    for (rel, bytes) in lacking(folder, wanted, text)? {
        let path = folder.join(rel);
        crate::fs::write_in_folder(&path, &bytes)
            .map_err(|e| CommandError::internal(format!("writing {}: {e}", path.display())))?;
        written.push(path);
    }
    Ok(written)
}

/// The names of the Model files in `folder`'s `models/`, sorted, with whether `wanted` holds
/// each. Files that are not named like a Model's are left out.
fn listed(folder: &Path, wanted: &Wanted) -> Result<Vec<(String, String, bool)>, CommandError> {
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
    let mut names: Vec<(String, String, bool)> = (entries.filter_map(Result::ok))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let (hash, held) = wanted.holds(&name)?;
            Some((name, hash, held))
        })
        .collect();
    names.sort();
    Ok(names)
}

/// The path under `folder` of every Model file in its `models/` that is not `used`, for
/// deleting: what each holds is kept in `models`, so an undo that brings its Body back can
/// still save it. Files that are not named like a Model are left alone.
pub fn unused(folder: &Path, used: &Wanted, models: &Models) -> Result<Vec<String>, CommandError> {
    let mut doomed = Vec::new();
    // What a link leads to isn't this folder's to clear.
    if crate::resolve::files::is_link(&folder.join(FOLDER)) {
        return Ok(doomed);
    }
    for (name, hash, held) in listed(folder, used)? {
        if held {
            continue;
        }
        if models.text(&hash).is_none()
            && let Some(text) = read_file(folder, &hash)
        {
            models.keep_text(&hash, text);
        }
        doomed.push(format!("{FOLDER}/{name}"));
    }
    Ok(doomed)
}

/// Keeps what every Model file in `folder`'s `models/` holds in `models`. A file that cannot
/// be read is left out: the Model is reported missing.
pub(crate) fn keep_all(folder: &Path, models: &Models) {
    for (_, hash, _) in listed(folder, &Wanted::default()).unwrap_or_default() {
        if models.text(&hash).is_none()
            && let Some(text) = read_file(folder, &hash)
        {
            models.keep_text(&hash, text);
        }
    }
}

/// Deletes every Model file in `folder`'s `models/` that is not `used` ([`unused`]).
/// Returns the files deleted.
pub fn prune(folder: &Path, used: &Wanted, models: &Models) -> Result<Vec<PathBuf>, CommandError> {
    let mut deleted = Vec::new();
    for rel in unused(folder, used, models)? {
        let path = folder.join(rel);
        std::fs::remove_file(&path)
            .map_err(|e| CommandError::internal(format!("deleting {}: {e}", path.display())))?;
        deleted.push(path);
    }
    Ok(deleted)
}
