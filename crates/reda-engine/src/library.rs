//! The registered Libraries on disk: which folders they are, and reading them for
//! `reda-library`'s scan, and writing generated Footprints into them.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use reda_command::{
    CommandError, Context, ElementLocation, FootprintCopyData, Models, PartCopy, PartSource,
    Session, UserDirs,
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
pub use reda_library::{
    Library, LibraryIndex, Matches, Origin as LibraryOrigin, PartRow, ScanProblem, SearchHit,
    SearchQuery,
};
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
use reda_library::{FamilyPart, LibraryFiles, Origin, Packed};
use reda_model::look::{Likeness, ModelParts};
use reda_model::{
    Appearance, Body, ComponentType, Fields, Footprint, LibraryElement, LibraryInfo, ModelHash,
    ModelInfo, ModelUse, Part, Symbol, Uuid,
};

use crate::collection::{opened, opened_at};
use crate::models::{Held, Wanted, held_in};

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
        symbol_in(path, &read(path)?)
    }

    fn read_footprint(&mut self, path: &Path) -> Result<Footprint, String> {
        footprint_in(path, &read(path)?)
    }

    fn read_part(&mut self, path: &Path) -> Result<Part, String> {
        part_in(path, &read(path)?)
    }

    fn read_board_template(&mut self, path: &Path) -> Result<reda_model::BoardTemplate, String> {
        crate::format::read_board_template(path, &read(path)?).map_err(|e| reason(path, e))
    }

    fn read_family_parts(&mut self, root: &Path) -> Result<Vec<FamilyPart>, String> {
        crate::resolve::family_parts(root)
    }

    fn open_packed(&mut self, path: &Path) -> Result<(LibraryInfo, Packed), String> {
        let packed = opened(path)?;
        Ok((packed.info(), Packed(packed)))
    }
}

/// The Symbol in `bytes`, which a file or a record at `path` holds.
pub(crate) fn symbol_in(path: &Path, bytes: &[u8]) -> Result<Symbol, String> {
    let element = |bytes: &[u8]| read_symbol(path, bytes).map(LibraryElement::Symbol);
    match read_element(path, bytes, element)? {
        LibraryElement::Symbol(symbol) => Ok(symbol),
        _ => unreachable!("read as a Symbol"),
    }
}

/// The Footprint in `bytes`, as [`symbol_in`].
pub(crate) fn footprint_in(path: &Path, bytes: &[u8]) -> Result<Footprint, String> {
    let element = |bytes: &[u8]| read_footprint(path, bytes).map(LibraryElement::Footprint);
    match read_element(path, bytes, element)? {
        LibraryElement::Footprint(footprint) => Ok(footprint),
        _ => unreachable!("read as a Footprint"),
    }
}

/// The Part in `bytes`, as [`symbol_in`].
pub(crate) fn part_in(path: &Path, bytes: &[u8]) -> Result<Part, String> {
    let element = |bytes: &[u8]| read_part(path, bytes).map(LibraryElement::Part);
    match read_element(path, bytes, element)? {
        LibraryElement::Part(part) => Ok(part),
        _ => unreachable!("read as a Part"),
    }
}

/// Reads the element in `bytes`, from the file at `path`, with `parse`. A file of an older format is checked
/// against the schemas of its release and migrated, which takes much longer than reading one
/// of the current format, so what it gave is remembered by its content.
fn read_element(
    path: &Path,
    bytes: &[u8],
    parse: impl FnOnce(&[u8]) -> Result<LibraryElement, crate::format::LoadError>,
) -> Result<LibraryElement, String> {
    /// The most elements remembered.
    const MOST: usize = 20_000;
    static OLDER: Mutex<BTreeMap<String, LibraryElement>> = Mutex::new(BTreeMap::new());
    let older = || OLDER.lock().unwrap_or_else(PoisonError::into_inner);
    let parsed = |bytes: &[u8]| parse(bytes).map_err(|e| reason(path, e));
    if crate::upgrade::format_of(bytes).is_none_or(|format| format >= crate::format::FORMAT) {
        return parsed(bytes);
    }
    let mut key = ContentHash::new();
    key.write((path.extension().unwrap_or_default()).as_encoded_bytes());
    key.write(bytes);
    let key = key.finish();
    if let Some(element) = older().get(&key) {
        return Ok(element.clone());
    }
    let element = parsed(bytes)?;
    let mut older = older();
    if older.len() >= MOST {
        older.clear();
    }
    older.insert(key, element.clone());
    Ok(element)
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
/// its `.reda` file, the user's from Preferences, the Starter Library, then the Library
/// collection. A user Library
/// or the Starter Library whose Active checkbox is off is left out. A Project not yet
/// given a folder has no Project Libraries to find.
pub fn registered_roots(session: &Session) -> Vec<LibraryRoot> {
    DiskParts::new(session).read_roots()
}

/// Settles an upgrade of a Library that was stopped, so that its files are read as they were
/// or as they were to be, never some of each. One that can't be settled is read as it is;
/// changing that Library says why.
pub(crate) fn settle(root: &Path) {
    let _ = crate::resolve::put_right(root);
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
    if let Some(why) = library.origin.read_only() {
        return Err(CommandError::rejected(format!(
            "{why}; generate the Footprint into your own Library"
        )));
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
    let footprints: Vec<&Footprint> = match element {
        LibraryElement::Footprint(footprint) => vec![footprint],
        LibraryElement::BoardTemplate(template) => (template.footprint_copies.iter())
            .map(|c| &c.footprint)
            .collect(),
        LibraryElement::Part(_) => Vec::new(),
        LibraryElement::Symbol(_) => return Ok(Vec::new()),
    };
    let parts = DiskParts::new(session);
    let look = looking(element);
    if !look.is_empty() {
        // Nobody has the records of a family's Part before someone takes it.
        let index = scan(parts.roots(), &mut DiskLibraryFiles);
        look.iter()
            .for_each(|part| parts.keep_look_of(&index, part));
    }
    let find = |hash: &str| parts.model_text(hash);
    let look = look.iter().filter_map(|p| p.appearance.as_ref());
    let wanted = Wanted::of(footprints, &find).with_looks(look, &find);
    crate::models::embed(&library.root, &wanted, &find)
}

/// The Parts in `element` that say how they look: itself, or a Board Template's copies.
pub(crate) fn looking(element: &LibraryElement) -> Vec<&Part> {
    let mut parts: Vec<&Part> = match element {
        LibraryElement::Part(part) => vec![part],
        LibraryElement::BoardTemplate(t) => t.parts.iter().map(|p| &p.part).collect(),
        LibraryElement::Symbol(_) | LibraryElement::Footprint(_) => vec![],
    };
    parts.retain(|p| p.appearance.is_some());
    parts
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
    let parts = DiskParts::new(session);
    let find = |hash: &str| parts.model_text(hash);
    let open_elements = (session.elements().into_iter())
        .flat_map(|p| p.elements())
        .filter(|(source, _)| source.library == library.info.uuid)
        .flat_map(|(_, element)| looking(element));
    let looks = (index.libraries())
        .flat_map(|l| {
            let copies = l.board_templates.values().flat_map(|t| &t.parts);
            l.parts.values().chain(copies.map(|p| &p.part))
        })
        .chain(open_elements)
        .filter_map(|p| p.appearance.as_ref());
    let used = Wanted::of(on_disk.chain(open), &find).with_looks(looks, &find);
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

/// `library` with every element its folder holds. In the index of all the Libraries it lacks
/// those that one before it holds under the same UUID ([`scan`]).
pub(crate) fn whole(library: &Library) -> Result<Library, CommandError> {
    let only = LibraryRoot::new(&library.root, library.origin);
    let index = scan(&[only], &mut DiskLibraryFiles);
    index.library(library.info.uuid).cloned().ok_or_else(|| {
        let problem = index.problems().into_iter().next();
        let why = problem.map_or("it is gone".to_owned(), |p| p.message);
        CommandError::rejected(format!("{}: {why}", library.root.display()))
    })
}

/// The one writability rule for writing `kind` elements into `library` (save, copy,
/// delete, extract): some origins are read-only ([`Origin::read_only`]), and so is a folder the filesystem
/// won't let us write: the kind's folder when it exists, else the Library's own.
pub(crate) fn ensure_writable(library: &Library, kind: ElementKind) -> Result<(), CommandError> {
    if let Some(why) = library.origin.read_only() {
        return Err(CommandError::rejected(format!(
            "{why}; choose your own Library"
        )));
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
    /// The Library collection.
    collection: Option<PathBuf>,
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
            collection: session.collection.clone(),
            user_dirs: session.user_dirs.clone(),
            project,
            folder: session.location.clone(),
            models: session.models.clone(),
            roots: OnceLock::new(),
        }
    }

    /// Keeps the text of every Model `footprint` names in the session, from the Library
    /// that holds it, so the Project's `models/` gets them on save: placing a Footprint
    /// copies its Models into the Project. `part` is the Part it is placed with: one that a
    /// family makes may have a Footprint only its own Library knows.
    fn keep_models_of(&self, index: &LibraryIndex, footprint: &Footprint, part: Option<Uuid>) {
        let library = index.library_of(footprint.uuid);
        let Some(library) = library.or_else(|| index.library_of(part?)) else {
            return;
        };
        let find = |hash: &str| {
            (self.models.text(hash))
                .or_else(|| crate::models::read_file(&library.root, hash))
                .or_else(|| self.shape(&library.root, hash))
        };
        for (hash, _) in Wanted::of([footprint], &find).files() {
            if let Some(text) = find(hash) {
                self.models.keep_text(hash, text);
            }
        }
    }

    /// Keeps the record of how `part` looks in the session, with everything it names, from
    /// the Library that holds the Part, so the Project's `models/` gets them on save.
    fn keep_look_of(&self, index: &LibraryIndex, part: &Part) {
        let (Some(look), Some(library)) = (&part.appearance, index.library_of(part.uuid)) else {
            return;
        };
        if index
            .accepted_part(part.uuid)
            .is_some_and(|p| p.family.is_some())
        {
            let made = match opened_at(&library.root) {
                Some(packed) => packed.look_files(part.uuid, look),
                None => crate::resolve::look_files(&library.root, part.uuid, look),
            };
            for (digest, bytes) in made.into_iter().flatten() {
                self.models.keep_text(&digest, bytes.into());
            }
            return;
        }
        let find = |hash: &str| {
            (self.models.text(hash)).or_else(|| crate::models::read_file(&library.root, hash))
        };
        for (hash, _) in Wanted::default().with_looks([look], &find).files() {
            if let Some(text) = find(hash) {
                self.models.keep_text(hash, text);
            }
        }
    }

    /// The `package.json` with the digest `revision`, when it is a family's shape in the
    /// Library at `root`, a folder or one file. The rest of the shape is kept with it, so its other records are at
    /// hand from then on.
    fn shape(&self, root: &Path, revision: &str) -> Option<Arc<[u8]>> {
        let files = match opened_at(root) {
            Some(packed) => packed.shape_files(revision),
            None => crate::resolve::shape_files(root, revision),
        };
        for (digest, bytes) in files?.records() {
            self.models.keep_text(&digest, bytes.into());
        }
        self.models.text(revision)
    }

    fn proofs(&self) -> reda_3d::Proofs {
        crate::mesh_cache::proofs(self.user_dirs.as_ref())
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
        if prefs.collection_active {
            let own = self.user_dirs.as_ref().map(crate::collection::own_file);
            let own = own.filter(|file| file.is_file());
            // One that can't be opened is there too, to be listed as a problem.
            let usable = (own.as_ref()).is_some_and(|file| opened(file).is_ok());
            let built_in = self.collection.as_ref().filter(|_| !usable);
            let files = own.iter().chain(built_in);
            roots.extend(files.map(|file| LibraryRoot::new(file, Origin::Collection)));
        }
        for root in roots.iter().filter(|r| r.origin.read_only().is_none()) {
            settle(&root.path);
        }
        roots
    }
}

/// Where the user's own Library collection is, which they use in place of the built-in one,
/// whether or not there is one.
pub fn own_collection(dirs: &reda_command::UserDirs) -> PathBuf {
    crate::collection::own_file(dirs)
}

impl PartSource for DiskParts {
    fn part(&self, uuid: Uuid) -> Result<PartCopy, CommandError> {
        let index = scan(self.roots(), &mut DiskLibraryFiles);
        let copy = copy_part(&index, uuid)?;
        self.keep_look_of(&index, &copy.part);
        for f in &copy.footprints {
            self.keep_models_of(&index, &f.footprint, Some(uuid));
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
                self.keep_look_of(&index, &copy.part);
                for f in &copy.footprints {
                    self.keep_models_of(&index, &f.footprint, Some(uuid));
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
                self.keep_models_of(&index, footprint, None);
                copy_footprint(footprint)
            })
            .collect()
    }

    fn placing(
        &self,
        footprint: Uuid,
        placed: Option<(&Footprint, &Fields)>,
    ) -> Result<Vec<Uuid>, CommandError> {
        parts_placing(
            &scan(self.roots(), &mut DiskLibraryFiles),
            footprint,
            placed,
        )
    }

    fn model_text(&self, hash: &str) -> Option<Arc<[u8]>> {
        if let Some(text) = self.models.text(hash) {
            return Some(text);
        }
        let folders = self.roots().iter().map(|root| root.path.as_path());
        let damaged = match held_in(folders.chain(self.folder.as_deref()), hash) {
            Some(Held::Whole(text)) => return Some(text),
            Some(Held::Damaged(text)) => Some(text),
            None => None,
        };
        let mut roots = self.roots().iter();
        roots
            .find_map(|root| self.shape(&root.path, hash))
            .or(damaged)
    }

    fn model_info(&self, model: &ModelUse) -> Option<ModelInfo> {
        if let Some(info) = self.models.info(model) {
            return Some(info);
        }
        let info = crate::models::info_of(model, &|hash| self.model_text(hash), &self.proofs())?;
        self.models.keep_info(model, info);
        Some(info)
    }

    fn model_points(&self, model: &ModelUse) -> Option<Result<reda_command::Points, String>> {
        if let Some(points) = self.models.points(model) {
            return Some(Ok(points));
        }
        let points =
            crate::models::points_of(model, &|hash| self.model_text(hash), &self.proofs())?;
        Some(points.map(|points| {
            let points: reda_command::Points = points.into();
            self.models.keep_points(model, points.clone());
            points
        }))
    }

    fn model_contacts(&self, model: &ModelUse) -> Option<Result<reda_command::Contacts, String>> {
        if let Some(contacts) = self.models.contacts(model) {
            return Some(Ok(contacts));
        }
        let shapes =
            crate::models::contacts_of(model, &|hash| self.model_text(hash), &self.proofs())?;
        Some(shapes.map(|shapes| {
            let shapes: reda_command::Contacts = Arc::new(shapes);
            self.models.keep_contacts(model, shapes.clone());
            shapes
        }))
    }

    fn model_choices(
        &self,
        body: &reda_model::ModelBody,
    ) -> Option<Result<reda_command::ModelChoices, String>> {
        crate::models::choices_of(body, &|hash| self.model_text(hash))
    }

    fn model_parts(&self, model: &ModelHash) -> Option<ModelParts> {
        if let Some(parts) = self.models.parts(model) {
            return Some(parts);
        }
        let parts = crate::models::parts_of(model, &|hash| self.model_text(hash))?;
        self.models.keep_parts(model, parts.clone());
        Some(parts)
    }

    fn same_print(&self, a: Option<&ModelHash>, b: Option<&ModelHash>) -> bool {
        a == b
            || matches!((a, b), (Some(a), Some(b))
                if crate::appearance::same_print(a, b, &|hash| self.model_text(hash)))
    }

    fn keep_model(&self, hash: &str, text: Arc<[u8]>, info: ModelInfo) {
        self.models.keep_text(hash, text);
        self.models.keep_info(&hash.into(), info);
    }

    fn keep_record(&self, digest: &str, bytes: Arc<[u8]>) {
        self.models.keep_text(digest, bytes);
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
                    read_only: index.read_only(uuid).is_some(),
                })
            })
            .collect()
    }
}

impl Likeness for DiskParts {
    fn model_parts(&self, model: &ModelHash) -> Option<ModelParts> {
        PartSource::model_parts(self, model)
    }

    fn same_print(&self, a: Option<&ModelHash>, b: Option<&ModelHash>) -> bool {
        PartSource::same_print(self, a, b)
    }
}

/// Every placed Component's Library Status against the Libraries of `index`, as
/// `schematic.component.library_status` gives it, without running a Command: the Library
/// panel shows it per row. `alike` is [`Engine::likeness`](crate::Engine::likeness).
pub fn library_statuses(
    project: &reda_model::Project,
    index: &LibraryIndex,
    alike: &dyn Likeness,
) -> Vec<reda_schematic::ComponentStatus> {
    let parts = |uuids: &[Uuid]| uuids.iter().map(|u| copy_part(index, *u)).collect();
    reda_schematic::library_statuses(project, &parts, alike)
}

/// Historical prefix for content hashes embedded in Documents. The native file version
/// changes independently of a Library element's content. Keep the byte prefix used by
/// released Projects so placing an unchanged Part continues to share the same copies.
const CONTENT_HASH_FORMAT: u32 = 1;

/// The Part `uuid` of the scanned Libraries, copied with its Symbol and Footprints and
/// hashed: each Footprint over its canonical file bytes without its `generator`, the Part
/// over its own file without its manufacturer's logos, its Symbol's file and its Footprints'
/// hashes.
pub fn copy_part(index: &LibraryIndex, uuid: Uuid) -> Result<PartCopy, CommandError> {
    let internal = |e: crate::canonical::CanonicalError| CommandError::internal(e.to_string());
    let part = index.part(uuid).ok_or_else(|| {
        // It may be in a Library collection that is damaged there.
        let damaged = index.library_of(uuid).and_then(|library| {
            let packed = library.packed.as_ref()?;
            Some(format!(
                "Part {uuid} of {} can't be used: {}",
                library.info.name,
                packed.problems().join("; ")
            ))
        });
        match damaged {
            Some(why) => CommandError::rejected(why),
            None => CommandError::not_found(format!("no registered Library holds Part {uuid}")),
        }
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
                .symbol_of(part)
                .ok_or_else(|| missing("Symbol", symbol))?,
        ),
        None => None,
    };
    // A Part is the same one with and without its manufacturer's logos.
    let mut plain = std::borrow::Cow::Borrowed(part);
    if let Some(made) = index.accepted_part(uuid)
        && made.plain != part.appearance
    {
        plain.to_mut().appearance = made.plain.clone();
    }
    let mut hasher = ContentHash::new();
    hasher.write(&encode_part(&plain, CONTENT_HASH_FORMAT).map_err(internal)?);
    if let Some(symbol) = symbol {
        hasher.write(&encode_symbol(symbol, CONTENT_HASH_FORMAT).map_err(internal)?);
    }
    let mut footprints = Vec::with_capacity(part.footprints.len());
    for &footprint in &part.footprints {
        let footprint = index
            .footprint_of(part, footprint)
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

/// What [`PartSource::placing`] says of the Libraries in `index`.
fn parts_placing(
    index: &LibraryIndex,
    footprint: Uuid,
    placed: Option<(&Footprint, &Fields)>,
) -> Result<Vec<Uuid>, CommandError> {
    let version = |part: Uuid| {
        let mut own = index.accepted_part(part)?.footprints.iter();
        own.find(|f| f.uuid == footprint).map(Arc::as_ref)
    };
    let mpn = placed.map_or("", |(_, fields)| fields.mpn.trim());
    let mut parts: Vec<(Uuid, &Footprint)> = match mpn {
        "" => index
            .libraries()
            .flat_map(|l| l.family_parts.keys())
            .filter_map(|part| Some((*part, version(*part)?)))
            .collect(),
        mpn => (same_mpn(index, mpn, None).into_iter())
            .filter_map(|part| Some((part, version(part)?)))
            .collect(),
    };
    let made_by = |part: Uuid| {
        let part = index.accepted_part(part).map(|p| &p.part.fields);
        part.map_or("", |f| f.manufacturer.trim())
    };
    if let Some((copy, fields)) = placed {
        let maker = fields.manufacturer.trim();
        if !mpn.is_empty() && !maker.is_empty() {
            parts.retain(|(part, _)| made_by(*part).eq_ignore_ascii_case(maker));
        }
        // Without an order code only the Model tells the Parts from each other, and from one
        // that has the plain Footprint.
        let has = models(copy);
        let plain = index.footprint(footprint).map(models);
        if mpn.is_empty() && plain.is_some_and(|plain| plain == has) {
            return Ok(Vec::new());
        }
        if parts.iter().any(|(_, own)| models(own) == has) {
            parts.retain(|(_, own)| models(own) == has);
        }
    }
    if parts.windows(2).any(|two| two[0].1 != two[1].1) {
        return Err(CommandError::rejected(format!(
            "{} Parts place this Footprint with different Models, and nothing says which of \
             them this is; replace it with the Part it is",
            parts.len()
        )));
    }
    Ok(parts.into_iter().map(|(part, _)| part).collect())
}

/// The Models of `footprint`'s Bodies, in their order.
fn models(footprint: &Footprint) -> Vec<&ModelHash> {
    footprint.bodies.iter().filter_map(model_of).collect()
}

fn model_of(body: &Body) -> Option<&ModelHash> {
    match body {
        Body::Model(model) => Some(&model.model),
        Body::Extruded(_) => None,
    }
}

/// The Parts whose order code is `mpn`, in any Library of `index`, of one type or of any.
pub(crate) fn same_mpn(
    index: &LibraryIndex,
    mpn: &str,
    component_type: Option<ComponentType>,
) -> Vec<Uuid> {
    let mpn = mpn.trim();
    if mpn.is_empty() {
        return Vec::new();
    }
    // A search word has no spaces; the comparison below decides.
    let word: Vec<&str> = mpn.split_whitespace().collect();
    let query = SearchQuery {
        text: format!("mpn:{}", word.join("*")),
        component_type,
        ..SearchQuery::default()
    };
    let found = index.find(&query);
    let hits = (0..found.len()).filter_map(|i| found.get(index, i));
    hits.filter(|hit| reda_library::same_code(hit.part.field("mpn"), mpn))
        .map(|hit| hit.part.uuid())
        .collect()
}

/// The Library's version of a placed Footprint.
pub(crate) struct LibraryVersion {
    pub copy: FootprintCopyData,
    /// The Part it comes from, where that is known.
    pub part: Option<Uuid>,
    /// The record of what that Part prints; the one placed when the Part isn't known.
    pub look: Option<ModelHash>,
}

impl LibraryVersion {
    pub fn plain(copy: FootprintCopyData) -> LibraryVersion {
        LibraryVersion {
            copy,
            part: None,
            look: None,
        }
    }
}

/// The Library's version of the Footprint `footprint`, which `placed` is a copy of with the
/// look and the fields it has: the one of its Part, which has the Part's Model. The Part is
/// the one its look names, else the one its fields and its Model tell
/// ([`PartSource::placing`]). Without either it is the plain Footprint.
///
/// Whoever asks what the Library has for a Footprint that no Component names a Part for asks
/// here: the plain Footprint alone would take the Model off a family's Part.
pub(crate) fn footprint_version(
    cx: &Context<'_>,
    footprint: Uuid,
    placed: Option<(&Footprint, &Appearance, &Fields)>,
) -> Result<LibraryVersion, CommandError> {
    let old = placed.and_then(|(_, appearance, _)| appearance.part.clone());
    let of = |uuid: Uuid| {
        let part = cx.library_part(uuid).ok()?;
        let copy = (part.footprints.into_iter()).find(|c| c.footprint.uuid == footprint)?;
        Some((copy, part.part.appearance))
    };
    let find = |hash: &str| cx.model_text(hash);
    let named = (old.as_ref()).and_then(|look| crate::appearance::part_of(look, &find));
    if let Some(part) = named
        && let Some((copy, look)) = of(part)
    {
        return Ok(LibraryVersion {
            copy,
            part: Some(part),
            look,
        });
    }
    let placing = cx.library_parts_placing(footprint, placed.map(|(f, _, fields)| (f, fields)))?;
    if let Some(first) = placing.first()
        && let Some((copy, look)) = of(*first)
    {
        // Several that give the same Footprint may still print something else each.
        let one = placing.len() == 1;
        return Ok(LibraryVersion {
            copy,
            part: one.then_some(*first),
            look: if one { look } else { old },
        });
    }
    let found = cx.library_footprints(&[footprint]).into_iter().next();
    let copy = found.ok_or_else(|| CommandError::internal("no answer for a Footprint"))??;
    Ok(LibraryVersion {
        look: old,
        ..LibraryVersion::plain(copy)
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
