//! What a Project, a Library or a file holds, without opening it:
//! each file with its format and
//! what a reader must know, and which REDA releases open it all.
//!
//! It reads and never writes, not even to settle a save that was interrupted. A file this
//! REDA doesn't fully understand is listed by its size, hash and format only: nothing in it
//! is read as something it might not be.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reda_command::{CommandError, Timestamp, check_schema};
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::backup::list;
use crate::format::{
    self, FORMAT, FileKind, LoadError, ProjectFile, RELEASES, first_release, library as elements,
    released_schema, unknown_requirements,
};
use crate::{models, store};

/// Hears how many files are done, of how many, and which is next; can stop it.
type Tick<'a> = &'a mut dyn FnMut(usize, usize, &str) -> Result<(), CommandError>;

/// What is inspected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Project,
    Library,
    /// One file by itself.
    File,
}

/// How far this REDA can read a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    /// It reads all of it.
    Readable,
    /// It has something this REDA doesn't know: a newer format, a field, a capability.
    Unsupported,
    /// The Project names it and it isn't there.
    Missing,
    /// It isn't what its name says, or isn't whole.
    Corrupt,
    /// REDA leaves it as it is and doesn't look inside.
    Unchecked,
}

/// One file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InspectedFile {
    /// Relative to the folder, `/`-separated.
    pub path: String,
    pub state: FileState,
    /// Whether the Project lists this Document. One it doesn't list has no say in what the
    /// Project needs. Left out for other files, and when the list can't be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listed: Option<bool>,
    /// The number of its format; left out for a file without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<u64>,
    /// Left out for a missing file, as is `sha256`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// What a reader must know to open it, as far as this REDA can tell.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// What is wrong with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Where in the file, as a JSON pointer such as `/project/colour`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

impl InspectedFile {
    /// Whether what it needs is needed to open the whole.
    fn counts(&self) -> bool {
        self.listed != Some(false)
    }

    /// Whether it keeps the whole from being read. A Model that isn't whole doesn't: the
    /// Body that places it is reported instead.
    fn blocks(&self) -> bool {
        matches!(self.state, FileState::Unsupported | FileState::Corrupt)
            && self.counts()
            && FileKind::of(Path::new(&self.path)).is_some()
    }
}

/// Something a reader must know, and the files that need it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Requirement {
    /// Such as `body.native/2` or `document.pcb/5`.
    pub id: String,
    /// The first REDA release that knew it; left out when this REDA doesn't know it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_release: Option<String>,
    /// The files that need it.
    pub files: Vec<String>,
}

/// An image saved with the design some time ago.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SavedPreview {
    /// Relative to the folder, `/`-separated.
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    /// When the file was written, in UTC. The design may have changed since.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}

/// What [`inspect`] finds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Inventory {
    pub kind: TargetKind,
    /// The Project file, the Library's folder or the file.
    pub path: PathBuf,
    /// The newest format this REDA reads.
    pub reads_format: u32,
    /// Whether this REDA opens it.
    pub opens: bool,
    /// Why it doesn't, or what else is wrong with it as a whole.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The first REDA release that opens every file as it is now. Left out when a file has
    /// something this REDA doesn't know, or isn't whole.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum_reda: Option<String>,
    /// The release the Project file itself names. It isn't checked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_minimum_reda: Option<String>,
    pub files: Vec<InspectedFile>,
    pub requires: Vec<Requirement>,
    /// A save was interrupted: opening it for editing settles that first.
    pub interrupted_save: bool,
    /// Images saved with it, such as Board Images from an Output Job. They may be older than
    /// the design.
    pub saved_previews: Vec<SavedPreview>,
}

/// The releases this REDA knows, oldest first.
pub fn releases() -> Vec<&'static str> {
    RELEASES.iter().map(|(release, _)| *release).collect()
}

/// Lists what is at `path`: a Project's folder or `.reda` file, a Library's folder, or one
/// REDA file. Writes nothing.
pub fn inspect(path: &Path, tick: Tick<'_>) -> Result<Inventory, CommandError> {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    if !path.exists() {
        return Err(LoadError::Missing(path).into());
    }
    let mut run = Run::default();
    if path.is_file() {
        return match FileKind::of(&path) {
            Some(FileKind::Project) => run.project(&path, tick),
            Some(FileKind::Library) => run.library(parent(&path), tick),
            Some(kind) => run.alone(&path, kind),
            None => Err(CommandError::rejected(format!(
                "{} is no REDA file",
                path.display()
            ))),
        };
    }
    let named = store::resolve_project_file(&path);
    if named.is_file() {
        return run.project(&named, tick);
    }
    let of_kind = |kind| -> Result<Vec<PathBuf>, CommandError> {
        let mut found: Vec<PathBuf> = (std::fs::read_dir(&path).map_err(|e| at(&path, &e))?)
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| p.is_file() && FileKind::of(p) == Some(kind))
            .collect();
        found.sort();
        Ok(found)
    };
    if !of_kind(FileKind::Library)?.is_empty() {
        return run.library(&path, tick);
    }
    match &of_kind(FileKind::Project)?[..] {
        [one] => run.project(one, tick),
        [] => Err(CommandError::rejected(format!(
            "{} holds neither a Project nor a Library",
            path.display()
        ))),
        _ => Err(CommandError::rejected(format!(
            "{} holds several .reda files; name one of them",
            path.display()
        ))),
    }
}

fn parent(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

fn at(path: &Path, e: &std::io::Error) -> CommandError {
    CommandError::internal(format!("reading {}: {e}", path.display()))
}

/// One inspection.
#[derive(Default)]
struct Run {
    files: Vec<InspectedFile>,
    /// This format's schemas, made when they are first needed.
    schemas: HashMap<FileKind, Value>,
}

impl Run {
    fn project(&mut self, file: &Path, tick: Tick<'_>) -> Result<Inventory, CommandError> {
        let folder = parent(file).to_owned();
        let name = |p: &Path| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        // The Documents by what is in the folder: a list this REDA can't read isn't used.
        let mut documents = BTreeSet::new();
        for entry in std::fs::read_dir(&folder).map_err(|e| at(&folder, &e))? {
            let path = entry.map_err(|e| at(&folder, &e))?.path();
            let is_document = matches!(FileKind::of(&path), Some(FileKind::Sheet | FileKind::Pcb));
            if path.is_file() && is_document && !name(&path).starts_with('.') {
                documents.insert(name(&path));
            }
        }
        let mut stored = BTreeSet::new();
        if folder.join(models::FOLDER).is_dir() {
            let prefix = format!("{}/", models::FOLDER);
            list(&folder.join(models::FOLDER), &prefix, &mut stored)?;
        }
        let total = 1 + documents.len() + stored.len();
        let project_file = name(file);
        tick(0, total, &project_file)?;
        let raw = self.read(&folder, &project_file, FileKind::Project)?;
        for (i, document) in documents.iter().enumerate() {
            tick(1 + i, total, document)?;
            let kind = FileKind::of(Path::new(document)).expect("a Document");
            self.read(&folder, document, kind)?;
        }
        self.models(&folder, &stored, &mut |i, file| {
            tick(1 + documents.len() + i, total, file)
        })?;

        if self.files[0].state == FileState::Readable {
            let listed = listed(file)?;
            for row in &mut self.files {
                if documents.contains(&row.path) {
                    row.listed = Some(listed.contains(&row.path));
                }
            }
            for path in listed.difference(&documents) {
                self.missing(
                    path.clone(),
                    "the Project lists this Document and it isn't there",
                );
                self.files.last_mut().expect("just added").listed = Some(true);
            }
        }
        let opened = store::open(file);
        if let Ok(opened) = &opened {
            let project = &opened.project;
            let footprints =
                (project.documents()).flat_map(|d| store::document_footprints(project, d.uuid));
            let looks = (project.documents()).flat_map(|d| store::document_looks(project, d.uuid));
            self.missing_models(&folder, footprints, looks);
        }
        let declared = (raw.as_ref()).and_then(|raw| raw["compatibility"]["minimum_reda"].as_str());
        let mut inventory = self.inventory(TargetKind::Project, file, opened.err());
        inventory.declared_minimum_reda = declared.map(str::to_owned);
        inventory.interrupted_save = store::transaction::is_interrupted(&folder);
        inventory.saved_previews = saved_previews(&folder);
        Ok(inventory)
    }

    fn library(&mut self, folder: &Path, tick: Tick<'_>) -> Result<Inventory, CommandError> {
        let mut all = BTreeSet::new();
        list(folder, "", &mut all)?;
        let prefix = format!("{}/", models::FOLDER);
        let (stored, all): (BTreeSet<_>, BTreeSet<_>) =
            all.into_iter().partition(|p| p.starts_with(&prefix));
        let total = all.len() + stored.len();
        let (mut footprints, mut looks) = (Vec::new(), Vec::new());
        for (i, path) in all.iter().enumerate() {
            tick(i, total, path)?;
            match FileKind::of(Path::new(path)) {
                Some(kind) => {
                    self.read(folder, path, kind)?;
                    if kind == FileKind::Footprint {
                        let file = folder.join(path);
                        let bytes = std::fs::read(&file).map_err(|e| at(&file, &e))?;
                        footprints.extend(elements::read_footprint(&file, &bytes).ok());
                    }
                    if kind == FileKind::Part {
                        let file = folder.join(path);
                        let bytes = std::fs::read(&file).map_err(|e| at(&file, &e))?;
                        let part = elements::read_part(&file, &bytes).ok();
                        looks.extend(part.and_then(|p| p.appearance));
                    }
                }
                None => {
                    self.unchecked(folder, path)?;
                }
            }
        }
        self.models(folder, &stored, &mut |i, file| {
            tick(all.len() + i, total, file)
        })?;
        self.missing_models(folder, &footprints, &looks);
        let mut inventory = self.inventory(TargetKind::Library, folder, None);
        inventory.interrupted_save = store::transaction::is_interrupted(folder);
        Ok(inventory)
    }

    fn alone(&mut self, path: &Path, kind: FileKind) -> Result<Inventory, CommandError> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        self.read(parent(path), &name, kind)?;
        Ok(self.inventory(TargetKind::File, path, None))
    }

    /// Everything found, put together. `failed` is why it doesn't open as a whole.
    fn inventory(&mut self, kind: TargetKind, path: &Path, failed: Option<LoadError>) -> Inventory {
        let files = std::mem::take(&mut self.files);
        let mut requires: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for file in files.iter().filter(|f| f.counts()) {
            for id in &file.requires {
                requires.entry(id).or_default().push(file.path.clone());
            }
        }
        let requires: Vec<Requirement> = (requires.into_iter())
            .map(|(id, files)| Requirement {
                id: id.to_owned(),
                first_release: first_release(id).map(str::to_owned),
                files,
            })
            .collect();
        let bad = files.iter().find(|f| f.blocks());
        let header =
            |f: &InspectedFile| FileKind::of(Path::new(&f.path)) == Some(FileKind::Library);
        let headless = files.iter().any(|f| header(f) && f.blocks());
        let problem = match (&failed, bad) {
            // The file's row says it with the field.
            (_, Some(file)) => (file.problem.as_ref()).map(|why| format!("{}: {why}", file.path)),
            (Some(e), None) => Some(e.to_string()),
            (None, None) => None,
        };
        let latest = |a: String, b: &str| match format::is_later(b, &a) {
            true => b.to_owned(),
            false => a,
        };
        let known = bad.is_none() && failed.is_none();
        Inventory {
            kind,
            path: path.to_owned(),
            reads_format: FORMAT,
            // A Library opens with the elements it can read.
            opens: known || kind == TargetKind::Library && !headless,
            problem,
            minimum_reda: (known)
                .then(|| {
                    (requires.iter())
                        .map(|r| r.first_release.as_deref())
                        .try_fold(RELEASES[0].0.to_owned(), |a, b| Some(latest(a, b?)))
                })
                .flatten(),
            declared_minimum_reda: None,
            files,
            requires,
            interrupted_save: false,
            saved_previews: Vec::new(),
        }
    }

    fn missing(&mut self, path: String, why: &str) {
        self.files.push(InspectedFile {
            path,
            state: FileState::Missing,
            listed: None,
            format: None,
            bytes: None,
            sha256: None,
            requires: Vec::new(),
            problem: Some(why.to_owned()),
            field: None,
        });
    }

    /// The Models the Footprints place, and the records that say how Parts look, that aren't
    /// in the folder.
    fn missing_models<'a>(
        &mut self,
        folder: &Path,
        footprints: impl IntoIterator<Item = &'a reda_model::Footprint>,
        looks: impl IntoIterator<Item = &'a reda_model::ModelHash>,
    ) {
        let find = |hash: &str| -> Option<Arc<[u8]>> { models::read_file(folder, hash) };
        let wanted = models::Wanted::of(footprints, &find).with_looks(looks, &find);
        let there: BTreeSet<&str> = self.files.iter().map(|f| f.path.as_str()).collect();
        let missing: Vec<String> = (wanted.files())
            .filter(|(_, path)| !there.contains(path.as_str()))
            .map(|(_, path)| path)
            .collect();
        for path in missing {
            self.missing(path, "a Footprint or a Part needs it and it isn't there");
        }
    }

    /// Lists the files of `models/`, each against the hash it is named by.
    fn models(
        &mut self,
        folder: &Path,
        paths: &BTreeSet<String>,
        tick: &mut dyn FnMut(usize, &str) -> Result<(), CommandError>,
    ) -> Result<(), CommandError> {
        for (i, path) in paths.iter().enumerate() {
            tick(i, path)?;
            self.unchecked(folder, path)?;
            let row = self.files.last_mut().expect("just added");
            let hash = (Path::new(path).file_stem().unwrap_or_default()).to_string_lossy();
            if !reda_model::is_digest(&hash) {
                continue;
            }
            row.state = match models::read_file(folder, &hash) {
                Some(bytes) if sha256_hex(&bytes) == *hash => FileState::Readable,
                _ => {
                    row.problem = Some("its content isn't what its name says".into());
                    FileState::Corrupt
                }
            };
        }
        Ok(())
    }

    fn unchecked(&mut self, folder: &Path, path: &str) -> Result<Vec<u8>, CommandError> {
        let file = folder.join(path);
        let bytes = std::fs::read(&file).map_err(|e| at(&file, &e))?;
        self.files.push(InspectedFile {
            path: path.to_owned(),
            state: FileState::Unchecked,
            listed: None,
            format: None,
            bytes: Some(bytes.len() as u64),
            sha256: Some(sha256_hex(&bytes)),
            requires: Vec::new(),
            problem: None,
            field: None,
        });
        Ok(bytes)
    }

    /// Adds the REDA file `path`, and gives its content when it is JSON.
    fn read(
        &mut self,
        folder: &Path,
        path: &str,
        kind: FileKind,
    ) -> Result<Option<Value>, CommandError> {
        let bytes = self.unchecked(folder, path)?;
        let raw: Result<Value, _> = serde_json::from_slice(&bytes);
        let format = raw.as_ref().ok().and_then(|raw| raw["format"].as_u64());
        let checked = match &raw {
            Err(e) => Err(Finding::corrupt(format!("it is not valid JSON: {e}"))),
            Ok(raw) => self.check(&folder.join(path), kind, raw, format, &bytes),
        };
        let row = self.files.last_mut().expect("just added");
        row.format = format;
        (row.state, row.requires) = match checked {
            Ok(requires) => (FileState::Readable, requires),
            Err(finding) => {
                row.problem = Some(finding.why);
                row.field = finding.field;
                (finding.state, finding.requires)
            }
        };
        Ok(raw.ok())
    }

    /// What a reader of the file must know, or why this REDA can't read it.
    fn check(
        &mut self,
        path: &Path,
        kind: FileKind,
        raw: &Value,
        format: Option<u64>,
        bytes: &[u8],
    ) -> Result<Vec<String>, Finding> {
        let format = match format {
            None => return Err(Finding::corrupt("it has no \"format\" number".into())),
            Some(newer) if newer > u64::from(FORMAT) => {
                let mut finding = Finding::unsupported(format!(
                    "it is of format {newer}, and this REDA reads up to format {FORMAT}"
                ));
                finding.requires = vec![requirement(kind, newer)];
                return Err(finding);
            }
            Some(format) => format as u32,
        };
        // Said before its fields: what is new in it may be one of them.
        if kind == FileKind::Project {
            let unknown = unknown_requirements(raw);
            if !unknown.is_empty() {
                let mut finding = Finding::unsupported(format!(
                    "it needs what this REDA doesn't know: {}",
                    unknown.join(", ")
                ));
                finding.field = Some("/compatibility/required".into());
                finding.requires = unknown;
                return Err(finding);
            }
        }
        let schema = match format {
            FORMAT => Some(&*(self.schemas.entry(kind)).or_insert_with(|| format::schema(kind))),
            older => released_schema(older, kind),
        };
        let Some(schema) = schema else {
            let what = kind.extension();
            return Err(Finding::corrupt(format!(
                "format {format} had no .{what} files"
            )));
        };
        check_schema(schema, raw).map_err(|e| Finding::of_schema(e.pointer, e.message))?;
        let current = format::migrate(kind, raw.clone()).map_err(Finding::corrupt)?;
        read_whole(path, kind, &current, bytes)?;
        let mut requires = BTreeSet::from([requirement(kind, format.into())]);
        bodies(&current, &mut requires);
        Ok(requires.into_iter().collect())
    }
}

/// The files of the Documents the Project file `file` lists.
fn listed(file: &Path) -> Result<BTreeSet<String>, CommandError> {
    let bytes = std::fs::read(file).map_err(|e| at(file, &e))?;
    let project: ProjectFile = format::parse(FileKind::Project, file, &bytes)?;
    let invalid = |why| CommandError::from(LoadError::Invalid(file.to_owned(), why));
    (project.documents.iter())
        .map(|row| Ok(row.entry().map_err(invalid)?.file_name()))
        .collect()
}

/// Why a file can't be read.
struct Finding {
    state: FileState,
    why: String,
    field: Option<String>,
    requires: Vec<String>,
}

impl Finding {
    fn corrupt(why: String) -> Finding {
        Finding {
            state: FileState::Corrupt,
            why,
            field: None,
            requires: Vec::new(),
        }
    }

    fn unsupported(why: String) -> Finding {
        Finding {
            state: FileState::Unsupported,
            ..Finding::corrupt(why)
        }
    }

    /// A field, a kind or a choice this REDA doesn't have is something it doesn't support.
    /// Anything else that breaks the schema is damage.
    fn of_schema(pointer: String, message: String) -> Finding {
        let new = ["unknown field", "expected one of", "expected \""];
        let mut finding = match new.iter().any(|m| message.starts_with(m))
            || message.ends_with("does not fit any allowed form")
        {
            true => Finding::unsupported(message),
            false => Finding::corrupt(message),
        };
        finding.field = Some(pointer);
        finding
    }
}

/// The capability a reader needs for a file of this kind and format.
fn requirement(kind: FileKind, format: u64) -> String {
    let name = match kind {
        FileKind::Project => "project",
        FileKind::Sheet => "sheet",
        FileKind::Pcb => "pcb",
        FileKind::Library => "library",
        FileKind::Symbol => "symbol",
        FileKind::Footprint => "footprint",
        FileKind::Part => "part",
        FileKind::FabPreset => "fab_preset",
        FileKind::Rules => "rules",
        FileKind::BoardTemplate => "board_template",
    };
    format!("document.{name}/{format}")
}

/// Adds what the Bodies and the looks of Parts and Components anywhere in `file` need.
fn bodies(file: &Value, requires: &mut BTreeSet<String>) {
    match file {
        Value::Array(items) => items.iter().for_each(|item| bodies(item, requires)),
        Value::Object(map) => {
            for (key, value) in map {
                if key == "bodies" {
                    for body in value.as_array().into_iter().flatten() {
                        let id = match (body["kind"].as_str(), body["native"].is_object()) {
                            (Some("extruded"), _) => "body.extruded",
                            (Some("model"), true) => "body.native/2",
                            (Some("model"), false) => "body.step",
                            _ => continue,
                        };
                        requires.insert(id.to_owned());
                    }
                }
                if key == "appearance" {
                    // A Part's is a digest, a Component's has fields.
                    if value.is_string() || value["part"].is_string() {
                        requires.insert("appearance.part/1".to_owned());
                    }
                    if value["bodies"].as_array().is_some_and(|b| !b.is_empty()) {
                        requires.insert("appearance.bodies/1".to_owned());
                    }
                }
                bodies(value, requires);
            }
        }
        _ => {}
    }
}

/// Reads the file as opening it does, for what a schema can't say.
fn read_whole(path: &Path, kind: FileKind, raw: &Value, bytes: &[u8]) -> Result<(), Finding> {
    // Whether the Project lists a Document by its own UUID is found when it is opened.
    let own = |name: &str| {
        (raw[name]["uuid"].as_str().and_then(|s| s.parse().ok())).unwrap_or(reda_model::Uuid::NIL)
    };
    let read = match kind {
        // `store::open` reads it with its Documents.
        FileKind::Project => Ok(()),
        FileKind::Sheet => format::read_sheet_file(path, bytes, own("sheet")).map(drop),
        FileKind::Pcb => format::read_pcb_file(path, bytes, own("pcb")).map(drop),
        FileKind::Library => elements::read_library_info(path, bytes).map(drop),
        FileKind::Symbol => elements::read_symbol(path, bytes).map(drop),
        FileKind::Footprint => elements::read_footprint(path, bytes).map(drop),
        FileKind::Part => elements::read_part(path, bytes).map(drop),
        FileKind::FabPreset => format::read_fab_file(path, bytes).map(drop),
        FileKind::Rules => format::read_rules_file(path, bytes).map(drop),
        FileKind::BoardTemplate => format::read_board_template(path, bytes).map(drop),
    };
    read.map_err(|e| {
        Finding::corrupt(match e {
            LoadError::Invalid(_, why) => why,
            e => e.to_string(),
        })
    })
}

/// The PNG images in the Project's folder and three folders deep, newest first. Only their
/// headers are read.
fn saved_previews(folder: &Path) -> Vec<SavedPreview> {
    /// The most images listed, and the most entries looked at.
    const MOST: usize = 100;
    const LOOK_AT: usize = 10_000;
    let mut found = Vec::new();
    let mut seen = 0;
    let mut folders = vec![(folder.to_owned(), String::new(), 0)];
    while let Some((dir, prefix, depth)) = folders.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            seen += 1;
            if seen > LOOK_AT {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if name.starts_with('.') || depth == 0 && name == models::FOLDER {
                continue;
            }
            if kind.is_dir() && depth < 3 {
                folders.push((entry.path(), format!("{prefix}{name}/"), depth + 1));
            } else if kind.is_file()
                && name.to_ascii_lowercase().ends_with(".png")
                && let Some((width, height)) = png_size(&entry.path())
                && let Ok(meta) = entry.metadata()
            {
                let modified = meta.modified().ok();
                found.push((
                    modified,
                    SavedPreview {
                        path: format!("{prefix}{name}"),
                        width,
                        height,
                        bytes: meta.len(),
                        modified: modified.and_then(utc),
                    },
                ));
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));
    found.truncate(MOST);
    found.into_iter().map(|(_, preview)| preview).collect()
}

fn utc(time: std::time::SystemTime) -> Option<String> {
    let since = time.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(Timestamp(i64::try_from(since.as_millis()).ok()?).utc())
}

/// The size a PNG file says it has.
fn png_size(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read as _;
    let mut start = [0; 24];
    (std::fs::File::open(path).ok()?)
        .read_exact(&mut start)
        .ok()?;
    let number = |at: usize| u32::from_be_bytes(start[at..at + 4].try_into().expect("four"));
    (start.starts_with(b"\x89PNG\r\n\x1a\n") && &start[12..16] == b"IHDR")
        .then(|| (number(16), number(20)))
}

/// Whether a release opens a design as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Opens,
    /// Something in it is newer than the release, or is damaged.
    Blocked,
    /// This REDA doesn't know the release.
    Unknown,
}

/// Something in a design that a release can't open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Blocker {
    /// The file.
    pub path: String,
    /// What it needs, such as `document.pcb/5`; left out for damage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires: Option<String>,
    /// The first release that has it, when this REDA knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_release: Option<String>,
    pub why: String,
}

/// A file another program or an older REDA can take instead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Alternative {
    pub format: String,
    /// The Command that writes it.
    pub command: String,
    pub keeps: String,
    pub loses: String,
}

/// What [`compatibility`] says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Compatibility {
    pub target_release: String,
    pub verdict: Verdict,
    /// The newest format the release reads; left out for one this REDA doesn't know.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reads_format: Option<u32>,
    pub blockers: Vec<Blocker>,
    /// The first release that opens a Project that this REDA saves.
    pub saved_by_this_reda: String,
    /// What can be handed over instead. None of them can be edited as the design can.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<Alternative>,
    /// The releases this REDA knows, oldest first.
    pub known_releases: Vec<String>,
    pub inventory: Inventory,
}

/// Whether the REDA release `target` opens what `inventory` lists.
pub fn compatibility(inventory: Inventory, target: &str) -> Compatibility {
    let target = target.trim().trim_start_matches('v');
    let reads_format = (RELEASES.iter())
        .find(|(release, _)| *release == target)
        .map(|(_, format)| *format);
    let mut blockers = Vec::new();
    for file in inventory.files.iter().filter(|f| f.counts()) {
        let block = |requires: Option<&String>, first: Option<&str>, why: String| Blocker {
            path: file.path.clone(),
            requires: requires.cloned(),
            first_release: first.map(str::to_owned),
            why,
        };
        let why = || file.problem.clone().unwrap_or_default();
        if file.blocks() {
            // What this REDA can't read, no release it knows can: they are all older.
            blockers.push(block(file.requires.first(), None, why()));
        }
        for id in &file.requires {
            if reads_format.is_some()
                && let Some(first) = first_release(id)
                && format::is_later(first, target)
            {
                let why = format!("{id} came with REDA {first}");
                blockers.push(block(Some(id), Some(first), why));
            }
        }
    }
    if blockers.is_empty() && !inventory.opens {
        blockers.push(Blocker {
            path: inventory
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            requires: None,
            first_release: None,
            why: inventory.problem.clone().unwrap_or_default(),
        });
    }
    let verdict = match reads_format {
        None => Verdict::Unknown,
        Some(_) if blockers.is_empty() => Verdict::Opens,
        Some(_) => Verdict::Blocked,
    };
    if reads_format.is_none() {
        blockers.clear();
    }
    let has_board = inventory.opens
        && (inventory.files.iter())
            .any(|f| FileKind::of(Path::new(&f.path)) == Some(FileKind::Pcb));
    Compatibility {
        target_release: target.to_owned(),
        verdict,
        reads_format,
        blockers,
        saved_by_this_reda: format::FIRST_RELEASE.to_owned(),
        alternatives: match has_board && verdict != Verdict::Opens {
            true => alternatives(),
            false => Vec::new(),
        },
        known_releases: releases().into_iter().map(str::to_owned).collect(),
        inventory,
    }
}

fn alternatives() -> Vec<Alternative> {
    [
        (
            "STEP",
            "pcb.export_step",
            "the exact shape of the board and of every Model that has one",
            "tracks, Nets, print, surface finishes and everything that can be edited",
        ),
        (
            "DXF",
            "pcb.export_dxf",
            "flat outlines of the Layers you pick",
            "Nets, heights and everything that can be edited",
        ),
        (
            "PDF",
            "schematic.export_pdf",
            "the Schematic as it is drawn",
            "connections and everything that can be edited",
        ),
    ]
    .map(|(format, command, keeps, loses)| Alternative {
        format: format.into(),
        command: command.into(),
        keeps: keeps.into(),
        loses: loses.into(),
    })
    .into()
}
