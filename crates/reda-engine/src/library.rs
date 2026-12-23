//! The registered Libraries on disk: which folders they are, and reading them for
//! `reda-library`'s scan, and writing generated Footprints into them.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use std::sync::{Arc, OnceLock};

use reda_command::{
    CommandError, ElementLocation, FootprintCopyData, Models, PartCopy, PartSource, Session,
    UserDirs,
};
/// Board Templates: their load checks, evaluation and frames, for front ends that preview.
pub use reda_library::board_template;
/// The Footprint generators' Command ids, and the Footprint one would write, for a
/// generator form's preview.
pub use reda_library::generate::{
    GENERATORS, GeneratorWarning, Lost as RegenerateChange, Preview as GeneratorPreview,
    Regenerated, WarningCode as GeneratorWarningCode, calculated as calculated_values,
    preview as preview_footprint, regenerate_footprint,
};
/// How `project.library.add` stores a Project Library path, for front ends that check a
/// path before running it.
pub use reda_library::normalise_library_path;
pub use reda_library::wizard;
/// Where an element is used in a Project, and the element kinds, for the Library panel.
pub use reda_library::{ComponentUse, ElementKind, components_using};
/// The scanned Libraries and their search, for front ends that list Parts.
pub use reda_library::{Library, LibraryIndex, Origin as LibraryOrigin, SearchHit, SearchQuery};
/// Scanning given Library folders, for tools and tests that name their own.
pub use reda_library::{LibraryRoot, scan};

/// A [`PartSource`] over Parts already copied out of the Libraries, so a Tool that
/// previews the same placement many times reads the disk once.
pub struct ReadyParts(Vec<PartCopy>);

impl ReadyParts {
    pub fn new(parts: Vec<PartCopy>) -> ReadyParts {
        ReadyParts(parts)
    }
}

impl PartSource for ReadyParts {
    fn part(&self, uuid: Uuid) -> Result<PartCopy, CommandError> {
        self.0
            .iter()
            .find(|c| c.part.uuid == uuid)
            .cloned()
            .ok_or_else(|| CommandError::not_found(format!("Part {uuid} is not at hand")))
    }
}
use reda_library::{LibraryFiles, Origin};
use reda_model::{Footprint, LibraryElement, LibraryInfo, ModelInfo, Part, Symbol, Uuid};

use crate::format::library::{
    encode_footprint, encode_part, encode_symbol, read_footprint, read_library_info, read_part,
    read_symbol, write_element, write_footprint,
};
use crate::fs::write_atomic;
use crate::preferences;

/// Library files read from disk and decoded with the file format.
pub struct DiskLibraryFiles;

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("could not read the file: {e}"))
}

impl LibraryFiles for DiskLibraryFiles {
    fn list(&mut self, dir: &Path) -> Result<Vec<String>, String> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(format!("could not list the folder: {e}")),
        };
        let mut names = vec![];
        for entry in entries {
            let entry = entry.map_err(|e| format!("could not list the folder: {e}"))?;
            let is_file = entry.file_type().is_ok_and(|t| t.is_file());
            if let (true, Some(name)) = (is_file, entry.file_name().to_str()) {
                names.push(name.to_owned());
            }
        }
        Ok(names)
    }

    fn read_library(&mut self, path: &Path) -> Result<LibraryInfo, String> {
        read_library_info(path, &read(path)?).map_err(|e| reason(path, e))
    }

    fn read_symbol(&mut self, path: &Path) -> Result<Symbol, String> {
        read_symbol(path, &read(path)?).map_err(|e| reason(path, e))
    }

    fn read_footprint(&mut self, path: &Path) -> Result<Footprint, String> {
        read_footprint(path, &read(path)?).map_err(|e| reason(path, e))
    }

    fn read_part(&mut self, path: &Path) -> Result<Part, String> {
        read_part(path, &read(path)?).map_err(|e| reason(path, e))
    }

    fn read_board_template(&mut self, path: &Path) -> Result<reda_model::BoardTemplate, String> {
        crate::format::read_board_template(path, &read(path)?).map_err(|e| reason(path, e))
    }
}

/// The error without its leading path, which the scan problem already carries.
fn reason(path: &Path, err: crate::format::LoadError) -> String {
    let text = err.to_string();
    let prefix = format!("{}: ", path.display());
    text.strip_prefix(&prefix)
        .map(str::to_owned)
        .unwrap_or(text)
}

/// The active registered Library folders, in resolution order: the open Project's from
/// its `.reda` file, the user's from Preferences, then the Starter Library. A user Library
/// or the Starter Library whose Active checkbox is off is left out. A Project not yet
/// given a folder has no Project Libraries to find.
pub fn registered_roots(session: &Session) -> Vec<LibraryRoot> {
    DiskParts::new(session).read_roots()
}

/// Scans every registered Library from disk.
pub fn scan_registered(session: &Session) -> LibraryIndex {
    scan(&registered_roots(session), &mut DiskLibraryFiles)
}

/// Writes a generated Footprint to `<library>/footprints/<name>.redafp` in a registered
/// Library: the [`reda_library::FootprintStore`] the generators write through.
pub fn store_footprint(
    session: &mut Session,
    library: Uuid,
    footprint: &Footprint,
) -> Result<PathBuf, CommandError> {
    let index = scan_registered(session);
    let library = index.library(library).ok_or_else(|| {
        CommandError::not_found(format!("no registered Library has UUID {library}"))
    })?;
    if library.origin == Origin::Starter {
        return Err(CommandError::rejected(
            "the starter Library is read-only; generate the Footprint into your own Library",
        ));
    }
    let kind = ElementKind::Footprint;
    let path =
        library
            .root
            .join(kind.folder())
            .join(format!("{}.{}", footprint.name, kind.extension()));
    if path.exists() {
        return Err(CommandError::rejected(format!(
            "{} already exists; give the Footprint another name",
            path.display()
        )));
    }
    let bytes = write_footprint(footprint).map_err(|e| CommandError::internal(e.to_string()))?;
    let io = |e: std::io::Error| CommandError::internal(format!("writing {}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    write_atomic(&path, &bytes).map_err(io)?;
    Ok(path)
}

/// The file `element` gets in `library`: `<library>/<folder>/<name>.<extension>`.
pub(crate) fn element_file(library: &Library, element: &LibraryElement) -> PathBuf {
    kind_file(library, ElementKind::of(element), element.name())
}

/// The file a `kind` element called `name` gets in `library` (see [`element_file`]).
pub(crate) fn kind_file(library: &Library, kind: ElementKind, name: &str) -> PathBuf {
    library
        .root
        .join(kind.folder())
        .join(format!("{name}.{}", kind.extension()))
}

/// Writes a new element to its file in `library` (see [`element_file`]), refusing a
/// Library it may not write ([`ensure_writable`]) and a file that exists already.
pub(crate) fn write_new_element(
    library: &Library,
    element: &LibraryElement,
) -> Result<PathBuf, CommandError> {
    ensure_writable(library, ElementKind::of(element))?;
    let path = element_file(library, element);
    if path.exists() {
        return Err(CommandError::rejected(format!(
            "{} already exists and holds another element",
            path.display()
        )));
    }
    let bytes = write_element(element).map_err(|e| CommandError::internal(e.to_string()))?;
    let io = |e: std::io::Error| CommandError::internal(format!("writing {}: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    write_atomic(&path, &bytes).map_err(io)?;
    Ok(path)
}

/// Writes every Model `element` (a Footprint, or a Board Template's Footprint copies)
/// places that `library`'s `models/` lacks,
/// from the session's Models, another Library's or the Project's. Returns the files
/// written. Saving or copying a Footprint embeds its Models with it.
pub(crate) fn embed_models(
    session: &Session,
    library: &Library,
    element: &LibraryElement,
) -> Result<Vec<PathBuf>, CommandError> {
    let hashes: Vec<&str> = match element {
        LibraryElement::Footprint(footprint) => footprint.models_str(),
        LibraryElement::BoardTemplate(template) => (template.footprint_copies.iter())
            .flat_map(|c| c.footprint.models_str())
            .collect(),
        LibraryElement::Symbol(_) | LibraryElement::Part(_) => return Ok(Vec::new()),
    };
    let parts = DiskParts::new(session);
    crate::models::embed(&library.root, hashes, &|hash| parts.model_text(hash))
}

/// Deletes every Model in `library`'s `models/` that no Footprint of it places any more,
/// counting its Footprints on disk and those open for editing (with their unsaved
/// changes). Returns the files deleted.
pub(crate) fn prune_models(
    session: &Session,
    library: &Library,
) -> Result<Vec<PathBuf>, CommandError> {
    let index = scan(
        &[LibraryRoot::new(&library.root, library.origin)],
        &mut DiskLibraryFiles,
    );
    let open: Vec<&Footprint> = session
        .elements()
        .into_iter()
        .flat_map(|p| p.elements())
        .filter(|(source, _)| source.library == library.info.uuid)
        .filter_map(|(_, element)| match element {
            LibraryElement::Footprint(f) => Some(f),
            _ => None,
        })
        .collect();
    // A Board Template's Footprint copies place Models from its Library too.
    let on_disk = index.libraries().flat_map(|l| {
        let copies = l.board_templates.values().flat_map(|t| &t.footprint_copies);
        l.footprints.values().chain(copies.map(|c| &c.footprint))
    });
    let used: std::collections::BTreeSet<&str> =
        on_disk.chain(open).flat_map(|f| f.models_str()).collect();
    crate::models::prune(&library.root, &used, &session.models)
}

/// The registered Library `uuid`, which must take `kind` elements ([`ensure_writable`]).
pub(crate) fn writable_library(
    index: &LibraryIndex,
    uuid: Uuid,
    kind: ElementKind,
) -> Result<&Library, CommandError> {
    let library = index
        .library(uuid)
        .ok_or_else(|| CommandError::not_found(format!("no registered Library has UUID {uuid}")))?;
    ensure_writable(library, kind)?;
    Ok(library)
}

/// The one writability rule for writing `kind` elements into `library` (save, copy,
/// delete, extract): the Starter Library is read-only, and so is a folder the filesystem
/// won't let us write: the kind's folder when it exists, else the Library's own.
pub(crate) fn ensure_writable(library: &Library, kind: ElementKind) -> Result<(), CommandError> {
    if library.origin == Origin::Starter {
        return Err(CommandError::rejected(
            "the starter Library is read-only; choose your own Library",
        ));
    }
    let folder = library.root.join(kind.folder());
    let dir = if folder.is_dir() {
        folder
    } else {
        library.root.clone()
    };
    if std::fs::metadata(dir).is_ok_and(|m| m.permissions().readonly()) {
        return Err(CommandError::rejected(format!(
            "Library {} is read-only; choose a Library you can write to",
            library.info.name
        )));
    }
    Ok(())
}

/// The engine's [`PartSource`]: the registered Libraries on disk, as they were when the
/// Command started. It scans only when a Command asks for a Part, and touches no disk
/// before it is asked for something, so it can be made here and asked on another thread.
#[derive(Clone, Debug)]
pub struct DiskParts {
    starter: Option<PathBuf>,
    user_dirs: Option<UserDirs>,
    /// The Project folder and its Library paths.
    project: Option<(PathBuf, Vec<String>)>,
    /// The Project folder, whose `models/` holds the Documents' Models.
    folder: Option<PathBuf>,
    /// The session's Models, shared.
    models: Models,
    /// The registered Library folders, once read from the Preferences.
    roots: OnceLock<Vec<LibraryRoot>>,
}

impl DiskParts {
    pub fn new(session: &Session) -> DiskParts {
        let project = match (&session.project, &session.location) {
            (Some(project), Some(folder)) if !project.props().libraries.is_empty() => {
                Some((folder.clone(), project.props().libraries.clone()))
            }
            _ => None,
        };
        DiskParts {
            starter: session.starter_library.clone(),
            user_dirs: session.user_dirs.clone(),
            project,
            folder: session.location.clone(),
            models: session.models.clone(),
            roots: OnceLock::new(),
        }
    }

    /// Keeps the text of every Model `footprint` names in the session, from the Library
    /// that holds it, so the Project's `models/` gets them on save: placing a Footprint
    /// copies its Models into the Project.
    fn keep_models_of(&self, index: &LibraryIndex, footprint: &Footprint) {
        let Some(library) = index.library_of(footprint.uuid) else {
            return;
        };
        for hash in footprint.models() {
            if self.models.text(hash).is_none()
                && let Some(text) = crate::models::read_file(&library.root, hash)
            {
                self.models.keep_text(hash, text);
            }
        }
    }

    /// The active registered Library folders, as [`registered_roots`] says.
    pub(crate) fn roots(&self) -> &[LibraryRoot] {
        self.roots.get_or_init(|| self.read_roots())
    }

    fn read_roots(&self) -> Vec<LibraryRoot> {
        let mut roots = vec![];
        if let Some((folder, libraries)) = &self.project {
            for path in libraries {
                roots.push(LibraryRoot::new(folder.join(path), Origin::Project));
            }
        }
        let prefs = preferences::current(self.user_dirs.as_ref()).libraries;
        for path in prefs.active_paths() {
            roots.push(LibraryRoot::new(path, Origin::User));
        }
        if let Some(starter) = self.starter.as_ref().filter(|_| prefs.starter_active) {
            roots.push(LibraryRoot::new(starter, Origin::Starter));
        }
        roots
    }
}

impl PartSource for DiskParts {
    fn part(&self, uuid: Uuid) -> Result<PartCopy, CommandError> {
        let index = scan(self.roots(), &mut DiskLibraryFiles);
        let copy = copy_part(&index, uuid)?;
        for f in &copy.footprints {
            self.keep_models_of(&index, &f.footprint);
        }
        Ok(copy)
    }

    fn parts(&self, uuids: &[Uuid]) -> Vec<Result<PartCopy, CommandError>> {
        if uuids.is_empty() {
            return vec![];
        }
        let index = scan(self.roots(), &mut DiskLibraryFiles);
        uuids
            .iter()
            .map(|&uuid| {
                let copy = copy_part(&index, uuid)?;
                for f in &copy.footprints {
                    self.keep_models_of(&index, &f.footprint);
                }
                Ok(copy)
            })
            .collect()
    }

    fn footprints(&self, uuids: &[Uuid]) -> Vec<Result<FootprintCopyData, CommandError>> {
        if uuids.is_empty() {
            return vec![];
        }
        let index = scan(self.roots(), &mut DiskLibraryFiles);
        uuids
            .iter()
            .map(|&uuid| {
                let footprint = index.footprint(uuid).ok_or_else(|| {
                    CommandError::not_found(format!("no registered Library holds Footprint {uuid}"))
                })?;
                self.keep_models_of(&index, footprint);
                copy_footprint(footprint)
            })
            .collect()
    }

    fn model_text(&self, hash: &str) -> Option<Arc<[u8]>> {
        if let Some(text) = self.models.text(hash) {
            return Some(text);
        }
        self.roots()
            .iter()
            .map(|root| root.path.as_path())
            .chain(self.folder.as_deref())
            .find_map(|folder| crate::models::read_file(folder, hash))
    }

    fn model_info(&self, hash: &str) -> Option<ModelInfo> {
        if let Some(info) = self.models.info(hash) {
            return Some(info);
        }
        let text = self.model_text(hash)?;
        // A file that no longer parses draws nothing.
        let info = crate::models::info(&text).unwrap_or(ModelInfo { bounds: None });
        self.models.keep_info(hash, info);
        Some(info)
    }

    fn model_points(&self, hash: &str) -> Option<Result<reda_command::Points, String>> {
        if let Some(points) = self.models.points(hash) {
            return Some(Ok(points));
        }
        let text = self.model_text(hash)?;
        Some(crate::models::points(&text).map(|points| {
            let points: reda_command::Points = points.into();
            self.models.keep_points(hash, points.clone());
            points
        }))
    }

    fn keep_model(&self, hash: &str, text: Arc<[u8]>, info: ModelInfo) {
        self.models.keep_text(hash, text);
        self.models.keep_info(hash, info);
    }

    fn board_template(&self, element: Uuid) -> Result<reda_model::BoardTemplate, CommandError> {
        let index = scan(self.roots(), &mut DiskLibraryFiles);
        crate::commands::board_template::find_board_template(&index, element)
            .map(|(_, template)| template.clone())
    }

    fn locate(&self, elements: &[Uuid]) -> Vec<Option<ElementLocation>> {
        if elements.is_empty() {
            return vec![];
        }
        let index = scan(self.roots(), &mut DiskLibraryFiles);
        elements
            .iter()
            .map(|&uuid| {
                let library = index.library_of(uuid)?;
                Some(ElementLocation {
                    library: library.info.uuid,
                    path: index.file_of(uuid)?.to_owned(),
                    read_only: library.origin == Origin::Starter,
                })
            })
            .collect()
    }
}

/// Every placed Component's Library Status against the Libraries of `index`, as
/// `schematic.component.library_status` gives it, without running a Command: the Library
/// panel shows it per row.
pub fn library_statuses(
    project: &reda_model::Project,
    index: &LibraryIndex,
) -> Vec<reda_schematic::ComponentStatus> {
    let parts = |uuids: &[Uuid]| uuids.iter().map(|u| copy_part(index, *u)).collect();
    reda_schematic::library_statuses(project, &parts)
}

/// Historical prefix for content hashes embedded in Documents. The native file version
/// changes independently of a Library element's content. Keep the byte prefix used by
/// released Projects so placing an unchanged Part continues to share the same copies.
const CONTENT_HASH_FORMAT: u32 = 1;

/// The Part `uuid` of the scanned Libraries, copied with its Symbol and Footprints and
/// hashed: each Footprint over its canonical file bytes without its `generator`, the Part
/// over its own file, its Symbol's file and its Footprints' hashes.
pub fn copy_part(index: &LibraryIndex, uuid: Uuid) -> Result<PartCopy, CommandError> {
    let internal = |e: crate::canonical::CanonicalError| CommandError::internal(e.to_string());
    let part = index.part(uuid).ok_or_else(|| {
        CommandError::not_found(format!("no registered Library holds Part {uuid}"))
    })?;
    let missing = |what: &str, element: Uuid| {
        CommandError::not_found(format!(
            "Part {} ({uuid}) names {what} {element}, which no registered Library holds",
            part.name
        ))
    };
    let symbol = match part.symbol {
        Some(symbol) => Some(
            index
                .symbol(symbol)
                .ok_or_else(|| missing("Symbol", symbol))?,
        ),
        None => None,
    };
    let mut hasher = ContentHash::new();
    hasher.write(&encode_part(part, CONTENT_HASH_FORMAT).map_err(internal)?);
    if let Some(symbol) = symbol {
        hasher.write(&encode_symbol(symbol, CONTENT_HASH_FORMAT).map_err(internal)?);
    }
    let mut footprints = Vec::with_capacity(part.footprints.len());
    for &footprint in &part.footprints {
        let footprint = index
            .footprint(footprint)
            .ok_or_else(|| missing("Footprint", footprint))?;
        let copy = copy_footprint(footprint)?;
        hasher.write(copy.hash.as_bytes());
        footprints.push(copy);
    }
    Ok(PartCopy {
        hash: hasher.finish(),
        part: part.clone(),
        symbol: symbol.cloned(),
        footprints,
    })
}

/// A Library Footprint as a Document copies it, with its content hash: over its canonical
/// file bytes, leaving out how it was generated and its Guides, which a Document's copy
/// doesn't hold.
fn copy_footprint(footprint: &Footprint) -> Result<FootprintCopyData, CommandError> {
    let footprint = footprint.as_copied();
    Ok(FootprintCopyData {
        hash: footprint_hash(&footprint)?,
        footprint,
    })
}

/// Hash shared by placed Library Footprints and local edits to their copies.
pub(crate) fn footprint_hash(footprint: &Footprint) -> Result<String, CommandError> {
    let bytes = encode_footprint(footprint, CONTENT_HASH_FORMAT)
        .map_err(|e| CommandError::internal(e.to_string()))?;
    let mut hasher = ContentHash::new();
    hasher.write(&bytes);
    Ok(hasher.finish())
}

/// A 128-bit FNV-1a content hash, written as 32 lowercase hex digits. It tells copies of
/// Library elements apart; it is not meant to resist tampering.
pub(crate) struct ContentHash(u128);

impl ContentHash {
    const OFFSET: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;

    pub(crate) fn new() -> ContentHash {
        ContentHash(Self::OFFSET)
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u128::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    pub(crate) fn finish(self) -> String {
        format!("{:032x}", self.0)
    }
}
